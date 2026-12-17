//! A pipe is forward-only. Keep its bytes in a private, scoped workspace so
//! indexing, late-column discovery and compression use the same path as a file.
use crate::spill::{SpillFile, SpillWorkspace};
use crate::{SourceGuard, SourceStamp};
use std::io::{Read, Write};
use std::path::Path;

pub struct StreamInput {
    file: SpillFile,
    workspace: SpillWorkspace,
}

impl StreamInput {
    /// Read through EOF without holding the contents in memory. The reader can
    /// return an error to interrupt a stalled upstream producer.
    pub fn capture(mut reader: impl Read, dir: &Path, limit: Option<u64>) -> Result<Self, String> {
        const RECHECK: u64 = 32 * 1024 * 1024;
        let workspace = SpillWorkspace::create_in(dir, "stdin").map_err(|e| e.to_string())?;
        let (file, mut writer) = workspace.create_run().map_err(|e| e.to_string())?;
        let mut bytes = vec![0; 256 * 1024];
        let (mut total, mut checked) = (0u64, 0u64);
        loop {
            let len = match reader.read(&mut bytes) {
                Ok(0) => break,
                Ok(n) => n,
                Err(e) if e.kind() == std::io::ErrorKind::Interrupted => continue,
                Err(e) => return Err(format!("Cannot read standard input: {e}")),
            };
            total = total.checked_add(len as u64).ok_or("Input is too large.")?;
            if let Some(limit) = limit
                && total > limit
            {
                return Err(format!(
                    "Standard input exceeds --max-input-bytes ({limit} bytes)."
                ));
            }
            if checked < len as u64 {
                checked = crate::check_storage(dir, len as u64)
                    .map_err(|e| e.to_string())?
                    .available_bytes
                    .min(RECHECK);
            }
            writer
                .write_all(&bytes[..len])
                .map_err(|e| format!("Cannot store standard input: {e}"))?;
            checked -= len as u64;
        }
        writer
            .flush()
            .map_err(|e| format!("Cannot store standard input: {e}"))?;
        // Windows can defer the last-write timestamp until the writer closes.
        // Reopen through the workspace so a replacement cannot become our baseline.
        drop(writer);
        let stored = file.open().map_err(|e| e.to_string())?;
        let guard =
            SourceGuard::from_stamp(SourceStamp::from_file(&stored).map_err(|e| e.to_string())?);
        if guard.file_size() != total || !guard.matches_path(&file).map_err(|e| e.to_string())? {
            return Err("The private input changed before conversion.".into());
        }
        Ok(Self { file, workspace })
    }

    pub fn path(&self) -> &Path {
        &self.file
    }

    /// Surface any cleanup failure. Dropping early also removes the private copy.
    pub fn cleanup(self) -> Result<(), String> {
        self.workspace.cleanup().map_err(|e| e.to_string())
    }
}
