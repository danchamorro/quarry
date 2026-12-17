//! One guarded scan feeds bounded projected batches into the shared engine pool.
//! A FIFO of one-shot receivers commits whole batches in source order. Each of
//! eight slots has <= 512 KiB of projected data/offsets and <= 4 MiB of output.
//! Over-sized records drain the queue and are encoded on the coordinator.
use super::Control;
use super::writer::Encoder;
use crate::pool::{JobExecutor, JobPriority, engine_pool};
use std::collections::VecDeque;
use std::sync::{Arc, mpsc};

const SLOTS: usize = 8;
const BATCH_INPUT: usize = 512 * 1024;
const BATCH_OUTPUT: usize = 4 * 1024 * 1024;
const MAX_BATCH_ROWS: usize = 4096;
type Encoded = Result<(String, u64), String>;

#[derive(Default)]
struct Batch {
    first: u64,
    rows: Vec<u64>,
    data: Vec<u8>,
    // The first offset is the starting byte, the second is the exclusive
    // end. A missing cell is distinguished from a present, empty string.
    offsets: Vec<(u32, u32)>,
    bound: usize,
}

impl Batch {
    fn input_size(&self) -> usize {
        self.data.len() + 8 * (self.offsets.len() + self.rows.len())
    }

    fn encode(self, encoder: &Encoder, control: &Control) -> Encoded {
        let mut out = String::with_capacity(self.bound);
        let columns = encoder.mapping.fields.len();
        for (index, &row) in self.rows.iter().enumerate() {
            control.check()?;
            encoder.row(
                &mut out,
                self.first + index as u64,
                row,
                None,
                |column| {
                    let (start, end) = self.offsets[index * columns + column];
                    (end != u32::MAX).then(|| &self.data[start as usize..end as usize])
                },
                &mut |_, _| {},
            )?;
        }
        debug_assert!(out.len() <= self.bound);
        Ok((out, self.rows.len() as u64))
    }
}

pub(super) struct Queue<'a> {
    pool: JobExecutor,
    encoder: Arc<Encoder>,
    control: &'a Control,
    batch: Batch,
    pending: VecDeque<mpsc::Receiver<Encoded>>,
}

impl<'a> Queue<'a> {
    pub fn new(
        encoder: Arc<Encoder>,
        control: &'a Control,
        workers: usize,
    ) -> Result<Self, String> {
        let pool = JobExecutor::new(engine_pool(), JobPriority::Background, workers.min(SLOTS))
            .map_err(|e| e.to_string())?;
        Ok(Self {
            pool,
            encoder,
            control,
            batch: Batch::default(),
            pending: VecDeque::new(),
        })
    }

    fn flush_one(
        &mut self,
        emit: &mut impl FnMut(&str, u64) -> Result<(), String>,
    ) -> Result<(), String> {
        let pending = self.pending.pop_front().expect("pending work");
        let (out, rows) = pending.recv().map_err(|_| "JSON worker stopped.")??;
        self.control.check()?;
        emit(&out, rows)
    }

    fn submit(
        &mut self,
        emit: &mut impl FnMut(&str, u64) -> Result<(), String>,
    ) -> Result<(), String> {
        if self.batch.rows.is_empty() {
            return Ok(());
        }
        while self.pending.len() >= self.pool.effective_workers() {
            self.flush_one(emit)?;
        }
        let batch = std::mem::take(&mut self.batch);
        let encoder = Arc::clone(&self.encoder);
        let control = self.control.clone();
        let (send, recv) = mpsc::sync_channel(1);
        if !self.pool.spawn(&self.control.cancel, move || {
            let _ = send.send(batch.encode(&encoder, &control));
        }) {
            return Err(super::stream::CANCELLED.into());
        }
        self.pending.push_back(recv);
        Ok(())
    }

    pub fn push<'b>(
        &mut self,
        ordinal: u64,
        row: u64,
        get: impl Fn(usize) -> Option<&'b [u8]>,
        emit: &mut impl FnMut(&str, u64) -> Result<(), String>,
    ) -> Result<(), String> {
        let columns = self.encoder.mapping.fields.len();
        let bytes: usize = (0..columns).filter_map(&get).map(<[u8]>::len).sum();
        let input = bytes + 8 * (columns + 1);
        let output = self.encoder.row_overhead + 6 * bytes;
        if input > BATCH_INPUT || output > BATCH_OUTPUT {
            self.finish(emit)?;
            let mut single = String::new();
            self.encoder
                .row(&mut single, ordinal, row, None, get, &mut |_, _| {})?;
            return emit(&single, 1);
        }
        if self.batch.input_size() + input > BATCH_INPUT
            || self.batch.bound + output > BATCH_OUTPUT
            || self.batch.rows.len() >= MAX_BATCH_ROWS
        {
            self.submit(emit)?;
        }
        let batch = &mut self.batch;
        if batch.rows.is_empty() {
            batch.first = ordinal;
        }
        batch.rows.push(row);
        batch.bound += output;
        for i in 0..columns {
            let start = batch.data.len() as u32;
            let end = if let Some(value) = get(i) {
                batch.data.extend_from_slice(value);
                batch.data.len() as u32
            } else {
                u32::MAX
            };
            batch.offsets.push((start, end));
        }
        Ok(())
    }

    pub fn finish(
        &mut self,
        emit: &mut impl FnMut(&str, u64) -> Result<(), String>,
    ) -> Result<(), String> {
        self.submit(emit)?;
        while !self.pending.is_empty() {
            self.flush_one(emit)?;
        }
        self.pool.drain().map_err(|e| e.to_string())
    }
}

impl Drop for Queue<'_> {
    fn drop(&mut self) {
        // Even a failed read, closed pipe or cancellation joins outstanding work.
        let _ = self.pool.drain();
    }
}
