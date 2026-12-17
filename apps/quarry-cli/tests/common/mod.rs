//! Synthetic input, scratch isolation and assertions shared by CLI subprocess suites.

use std::io::Write;
use std::path::{Path, PathBuf};
use std::process::{Command, Output};
use std::sync::atomic::{AtomicU64, Ordering};

use flate2::Compression;
use flate2::write::GzEncoder;

static NEXT: AtomicU64 = AtomicU64::new(0);

pub(super) const CSV: &[u8] = b"name,value\r\nalpha,1\r\nbeta,2\r\ngamma,3\r\ndelta,4\r\n";

/// A process-unique fixture folder with a separate scratch folder for private copies.
pub(super) struct Fixture(PathBuf);

impl Fixture {
    pub(super) fn new() -> Self {
        loop {
            let root = std::env::temp_dir().join(format!(
                "quarry-cli-fixture-{}-{}",
                std::process::id(),
                NEXT.fetch_add(1, Ordering::Relaxed)
            ));
            // PID reuse can leave a previous process's directory at this name.
            match std::fs::create_dir(&root) {
                Ok(()) => {
                    let fixture = Self(root);
                    std::fs::create_dir(fixture.scratch()).unwrap();
                    return fixture;
                }
                Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => continue,
                Err(e) => panic!("Cannot create {}: {e}", root.display()),
            }
        }
    }

    pub(super) fn path(&self, name: &str) -> PathBuf {
        self.0.join(name)
    }

    pub(super) fn scratch(&self) -> PathBuf {
        self.0.join("scratch")
    }

    /// Each command owns its temporary input and decompression workspaces.
    pub(super) fn leftovers(&self) -> Vec<String> {
        std::fs::read_dir(self.scratch())
            .unwrap()
            .map(|entry| entry.unwrap().file_name().to_string_lossy().into_owned())
            .collect()
    }

    /// Runs quarry with `--temp-dir` pointing at the scratch folder.
    pub(super) fn run(&self, args: &[&str]) -> Output {
        let output = Command::new(env!("CARGO_BIN_EXE_quarry"))
            .args(args)
            .arg("--temp-dir")
            .arg(self.scratch())
            .output()
            .unwrap();
        assert!(
            self.leftovers().is_empty(),
            "quarry {args:?} left temporary files: {:?}",
            self.leftovers()
        );
        output
    }
}

impl Drop for Fixture {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

pub(super) fn gzip(bytes: &[u8]) -> Vec<u8> {
    let mut encoder = GzEncoder::new(Vec::new(), Compression::default());
    encoder.write_all(bytes).unwrap();
    encoder.finish().unwrap()
}

pub(super) fn text(path: &Path) -> String {
    path.to_string_lossy().into_owned()
}

pub(super) fn success(output: &Output) -> String {
    assert!(
        output.status.success(),
        "stdout:\n{}\nstderr:\n{}",
        String::from_utf8_lossy(&output.stdout),
        String::from_utf8_lossy(&output.stderr)
    );
    String::from_utf8(output.stdout.clone()).unwrap()
}

pub(super) fn failure(output: &Output) -> String {
    assert!(
        !output.status.success(),
        "expected failure, got:\n{}",
        String::from_utf8_lossy(&output.stdout)
    );
    String::from_utf8_lossy(&output.stderr).into_owned()
}

/// A two-member gzip file, so every command also covers concatenated members.
pub(super) fn write_source(fixture: &Fixture) -> PathBuf {
    let source = fixture.path("sales.csv.gz");
    let split = CSV.len() / 2;
    let mut bytes = gzip(&CSV[..split]);
    bytes.extend(gzip(&CSV[split..]));
    std::fs::write(&source, bytes).unwrap();
    source
}

pub(super) fn zstd_bytes(data: &[u8], checksum: bool) -> Vec<u8> {
    use zstd_safe::{CCtx, CParameter, InBuffer, OutBuffer, zstd_sys::ZSTD_EndDirective};

    let mut cctx = CCtx::create();
    cctx.set_parameter(CParameter::ChecksumFlag(checksum))
        .unwrap();
    cctx.set_pledged_src_size(Some(data.len() as u64)).unwrap();
    let mut out = Vec::new();
    let mut chunk = vec![0_u8; 64 * 1024];
    let mut in_buf = InBuffer::around(data);
    loop {
        let mut out_buf = OutBuffer::around(chunk.as_mut_slice());
        let remaining = cctx
            .compress_stream2(&mut out_buf, &mut in_buf, ZSTD_EndDirective::ZSTD_e_end)
            .unwrap();
        let written = out_buf.pos();
        out.extend_from_slice(&chunk[..written]);
        if remaining == 0 && in_buf.pos == data.len() {
            break;
        }
    }
    out
}
