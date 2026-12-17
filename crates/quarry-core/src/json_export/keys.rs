//! Exact duplicate detection for keyed output. Small maps use one sorted run
//! in memory. Spill sorted runs to private scratch and merge equal-sized runs
//! immediately, so neither the row count nor the key cardinality drives RAM.
use super::Control;
use std::fs::File;
use std::io::{BufReader, BufWriter, Read, Seek, Write};
use std::path::{Path, PathBuf};

const MAX_ID: usize = 64 * 1024;
const RUN_BYTES: usize = 8 * 1024 * 1024;
const MAX_LEVELS: usize = 24;

type Entry = (String, u64);

pub(super) struct Keys {
    scratch: Option<PathBuf>,
    entries: Vec<Entry>,
    bytes: usize,
    runs: Vec<Option<File>>,
    limit: usize,
}

impl Keys {
    pub fn new(scratch: Option<PathBuf>) -> Self {
        Self {
            scratch,
            entries: vec![],
            bytes: 0,
            runs: vec![],
            limit: RUN_BYTES,
        }
    }

    pub fn add(&mut self, value: &str, row: u64, control: &Control) -> Result<(), String> {
        if value.len() > MAX_ID || value.trim().is_empty() {
            return Err(format!(
                "Data row {row} needs a nonblank ID of at most 64 KiB."
            ));
        }
        self.bytes += value.len() + std::mem::size_of::<Entry>();
        self.entries.push((value.to_owned(), row));
        if self.bytes >= self.limit {
            self.spill(control)?;
        }
        Ok(())
    }

    fn sort(&mut self) -> Result<(), String> {
        self.entries.sort_unstable();
        for pair in self.entries.windows(2) {
            if pair[0].0 == pair[1].0 {
                return Err(duplicate(pair[0].1, pair[1].1));
            }
        }
        Ok(())
    }

    fn spill(&mut self, control: &Control) -> Result<(), String> {
        self.sort()?;
        let dir = self.scratch.get_or_insert_with(crate::default_temp_dir);
        let mut file = BufWriter::new(temporary(dir, self.bytes as u64)?);
        for entry in self.entries.drain(..) {
            control.check()?;
            write_entry(&mut file, &entry)?;
        }
        self.bytes = 0;
        let mut run = file.into_inner().map_err(|e| e.to_string())?;
        for slot in &mut self.runs {
            if let Some(previous) = slot.take() {
                run = merge(previous, run, dir, control)?;
            } else {
                *slot = Some(run);
                return Ok(());
            }
        }
        if self.runs.len() == MAX_LEVELS {
            return Err("The keyed export exceeds the temporary storage run limit.".into());
        }
        self.runs.push(Some(run));
        Ok(())
    }

    pub fn finish(mut self, control: &Control) -> Result<(), String> {
        if self.runs.is_empty() {
            return self.sort();
        }
        if !self.entries.is_empty() {
            self.spill(control)?;
        }
        let dir = self.scratch.as_deref().expect("spill directory");
        let mut runs = self.runs.into_iter().flatten();
        if let Some(mut combined) = runs.next() {
            for next in runs {
                combined = merge(combined, next, dir, control)?;
            }
        }
        Ok(())
    }
}

fn duplicate(a: u64, b: u64) -> String {
    format!(
        "Duplicate ID in data rows {} and {}. Choose a unique key or use object rows.",
        a.min(b),
        a.max(b)
    )
}

fn temporary(dir: &Path, required: u64) -> Result<File, String> {
    crate::check_storage(dir, required).map_err(|e| e.to_string())?;
    tempfile::tempfile_in(dir).map_err(|e| format!("Could not create a private key run: {e}"))
}

fn write_entry(file: &mut impl Write, entry: &Entry) -> Result<(), String> {
    file.write_all(&(entry.0.len() as u32).to_le_bytes())
        .and_then(|_| file.write_all(&entry.1.to_le_bytes()))
        .and_then(|_| file.write_all(entry.0.as_bytes()))
        .map_err(|e| e.to_string())
}

fn read_entry(reader: &mut impl Read) -> Result<Option<Entry>, String> {
    let mut len = [0; 4];
    if reader.read(&mut len[..1]).map_err(|e| e.to_string())? == 0 {
        return Ok(None);
    }
    reader
        .read_exact(&mut len[1..])
        .map_err(|e| e.to_string())?;
    let len = u32::from_le_bytes(len) as usize;
    if !(1..=MAX_ID).contains(&len) {
        return Err("Invalid temporary key length.".into());
    }
    let mut row = [0; 8];
    let mut value = vec![0; len];
    reader
        .read_exact(&mut row)
        .and_then(|_| reader.read_exact(&mut value))
        .map_err(|e| e.to_string())?;
    Ok(Some((
        String::from_utf8(value).map_err(|e| e.to_string())?,
        u64::from_le_bytes(row),
    )))
}

fn merge(mut left: File, mut right: File, dir: &Path, control: &Control) -> Result<File, String> {
    let bytes = |file: &File| file.metadata().map(|m| m.len()).map_err(|e| e.to_string());
    let mut output = BufWriter::new(temporary(
        dir,
        bytes(&left)?.saturating_add(bytes(&right)?),
    )?);
    left.rewind()
        .and_then(|_| right.rewind())
        .map_err(|e| e.to_string())?;
    let mut left = BufReader::new(left);
    let mut right = BufReader::new(right);
    let mut a = read_entry(&mut left)?;
    let mut b = read_entry(&mut right)?;
    loop {
        control.check()?;
        let (entry, reader) = match (&a, &b) {
            (None, None) => break,
            (Some(x), Some(y)) if x.0 == y.0 => return Err(duplicate(x.1, y.1)),
            (Some(x), Some(y)) if x.0 > y.0 => (&mut b, &mut right),
            (Some(_), _) => (&mut a, &mut left),
            _ => (&mut b, &mut right),
        };
        write_entry(&mut output, entry.as_ref().unwrap())?;
        *entry = read_entry(reader)?;
    }
    output.into_inner().map_err(|e| e.to_string())
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn catches_duplicates_across_private_runs_and_cleans_up() {
        let scratch = tempfile::tempdir().unwrap();
        let control = Control::default();
        for repeated in [false, true] {
            let mut keys = Keys::new(Some(scratch.path().to_path_buf()));
            keys.limit = 128;
            let result = (0..31)
                .try_for_each(|i| {
                    let id = if i == 30 && repeated { 1 } else { i };
                    keys.add(&format!("id{id}"), i + 1, &control)
                })
                .and_then(|()| keys.finish(&control));
            assert_eq!(result.is_err(), repeated);
            if let Err(msg) = result {
                assert!(msg.contains("rows 2 and 31"), "{msg}");
            }
            assert_eq!(scratch.path().read_dir().unwrap().count(), 0);
        }
    }
}
