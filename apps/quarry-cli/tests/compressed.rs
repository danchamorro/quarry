//! Subprocess checks for gzip-compressed inputs: read-only commands work through a
//! private copy, mutating commands refuse, and no temporary file outlives a command.

use std::io::Write;
use std::path::{Path, PathBuf};
use std::process::{Command, Output};
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{Duration, Instant};

use flate2::Compression;
use flate2::write::GzEncoder;

static NEXT: AtomicU64 = AtomicU64::new(0);

const CSV: &[u8] = b"name,value\r\nalpha,1\r\nbeta,2\r\ngamma,3\r\ndelta,4\r\n";

/// A process-unique fixture folder with a separate scratch folder for private copies.
struct Fixture(PathBuf);

impl Fixture {
    fn new() -> Self {
        let root = std::env::temp_dir().join(format!(
            "quarry-cli-compressed-{}-{}",
            std::process::id(),
            NEXT.fetch_add(1, Ordering::Relaxed)
        ));
        std::fs::create_dir_all(root.join("scratch")).unwrap();
        Self(root)
    }

    fn path(&self, name: &str) -> PathBuf {
        self.0.join(name)
    }

    fn scratch(&self) -> PathBuf {
        self.0.join("scratch")
    }

    /// Every private decompressed copy lives in a `.quarry-compressed-*` folder.
    fn leftovers(&self) -> Vec<String> {
        std::fs::read_dir(self.scratch())
            .unwrap()
            .map(|entry| entry.unwrap().file_name().to_string_lossy().into_owned())
            .collect()
    }

    /// Runs quarry with `--temp-dir` pointing at the scratch folder.
    fn run(&self, args: &[&str]) -> Output {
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

fn gzip(bytes: &[u8]) -> Vec<u8> {
    let mut encoder = GzEncoder::new(Vec::new(), Compression::default());
    encoder.write_all(bytes).unwrap();
    encoder.finish().unwrap()
}

fn text(path: &Path) -> String {
    path.to_string_lossy().into_owned()
}

fn success(output: &Output) -> String {
    assert!(
        output.status.success(),
        "stdout:\n{}\nstderr:\n{}",
        String::from_utf8_lossy(&output.stdout),
        String::from_utf8_lossy(&output.stderr)
    );
    String::from_utf8(output.stdout.clone()).unwrap()
}

fn failure(output: &Output) -> String {
    assert!(
        !output.status.success(),
        "expected failure, got:\n{}",
        String::from_utf8_lossy(&output.stdout)
    );
    String::from_utf8_lossy(&output.stderr).into_owned()
}

/// A two-member gzip file, so every command also covers concatenated members.
fn write_source(fixture: &Fixture) -> PathBuf {
    let source = fixture.path("sales.csv.gz");
    let split = CSV.len() / 2;
    let mut bytes = gzip(&CSV[..split]);
    bytes.extend(gzip(&CSV[split..]));
    std::fs::write(&source, bytes).unwrap();
    source
}

#[test]
fn read_only_commands_open_gzip_through_a_private_copy() {
    let fixture = Fixture::new();
    let source = write_source(&fixture);
    let source_bytes = std::fs::read(&source).unwrap();
    let gz = text(&source);

    let open = success(&fixture.run(&["open", &gz, "--jump", "2", "--jump-count", "2"]));
    assert!(open.contains("Compression: Gzip"), "{open}");
    assert!(open.contains(&format!(
        "Compressed size: {} B ({} bytes)",
        format_args!("{:.2}", source_bytes.len() as f64),
        source_bytes.len()
    )));
    assert!(open.contains(&format!(
        "Decompressed size: {:.2} B ({} bytes)",
        CSV.len() as f64,
        CSV.len()
    )));
    assert!(open.contains("Rows parsed: 5"), "{open}");
    assert!(open.contains("Columns: 2"), "{open}");
    assert!(
        open.contains("row 2 @") && open.contains("beta | 2"),
        "{open}"
    );
    assert!(open.contains("Decompression and indexing time:"), "{open}");

    let no_wait = success(&fixture.run(&["open", &gz, "--no-wait"]));
    assert!(no_wait.contains("Compression: Gzip"), "{no_wait}");
    assert!(
        no_wait.contains("Decompression skipped (--no-wait)"),
        "{no_wait}"
    );
    assert!(
        no_wait.contains("row 1 @") && no_wait.contains("alpha | 1"),
        "{no_wait}"
    );
    assert!(!no_wait.contains("Rows parsed"), "{no_wait}");

    let viewport = success(&fixture.run(&["viewport", &gz, "--iterations", "3", "--rows", "2"]));
    assert!(viewport.contains(&format!("File: {gz}")), "{viewport}");
    assert!(viewport.contains("Compression: Gzip") && viewport.contains("Rows indexed: 5"));

    let search = success(&fixture.run(&["search", &gz, "--query", "gamma"]));
    assert!(search.contains("Compression: Gzip"), "{search}");
    assert!(search.contains("Match: data row 3, column 1"), "{search}");

    let filter = success(&fixture.run(&[
        "filter",
        &gz,
        "--column",
        "2",
        "--operator",
        "gte",
        "--value",
        "3",
    ]));
    assert!(filter.contains("Matches found: 2"), "{filter}");

    let exported = fixture.path("filtered.csv");
    let export = success(&fixture.run(&[
        "export",
        &gz,
        "--output",
        &text(&exported),
        "--column",
        "1",
        "--operator",
        "equals",
        "--value",
        "beta",
    ]));
    assert!(export.contains(&format!("Source: {gz}")), "{export}");
    assert_eq!(
        std::fs::read(&exported).unwrap(),
        b"name,value\r\nbeta,2\r\n"
    );

    let converted = fixture.path("sales.csv");
    let convert = success(&fixture.run(&["convert-utf8", &gz, "--output", &text(&converted)]));
    assert!(convert.contains("Outcome: complete"), "{convert}");
    assert_eq!(std::fs::read(&converted).unwrap(), CSV);

    let inspect = success(&fixture.run(&["inspect", &gz]));
    assert!(inspect.contains(&format!("File: {gz}")), "{inspect}");
    assert!(inspect.contains("Inspection: Complete") && inspect.contains("Records: 5"));
    assert!(inspect.contains("Compression: Gzip"), "{inspect}");

    assert_eq!(std::fs::read(&source).unwrap(), source_bytes);
}

#[test]
fn decompression_limit_and_damage_fail_without_leftovers() {
    let fixture = Fixture::new();
    let source = write_source(&fixture);
    let gz = text(&source);
    let exported = fixture.path("out.csv");

    let limited = failure(&fixture.run(&["open", &gz, "--max-decompressed-bytes", "20"]));
    assert!(limited.contains("limit"), "{limited}");
    let limited = failure(&fixture.run(&[
        "search",
        &gz,
        "--query",
        "beta",
        "--max-decompressed-bytes",
        "40B",
    ]));
    assert!(limited.contains("limit"), "{limited}");
    success(&fixture.run(&["open", &gz, "--max-decompressed-bytes", "1KB"]));

    let valid = gzip(CSV);
    let mut truncated = valid.clone();
    truncated.truncate(valid.len() - 5);
    let mut bad_crc = valid.clone();
    let crc_at = valid.len() - 8;
    bad_crc[crc_at] ^= 0xff;
    let mut trailing = valid.clone();
    trailing.extend_from_slice(b"garbage");
    for (name, bytes) in [
        ("truncated.csv.gz", truncated),
        ("bad-crc.csv.gz", bad_crc),
        ("trailing.csv.gz", trailing),
        ("renamed.csv.gz", CSV.to_vec()),
    ] {
        let damaged = fixture.path(name);
        std::fs::write(&damaged, bytes).unwrap();
        let damaged = text(&damaged);
        for args in [
            vec!["open", damaged.as_str()],
            vec!["search", damaged.as_str(), "--query", "beta"],
            vec![
                "convert-utf8",
                damaged.as_str(),
                "--output",
                exported.to_str().unwrap(),
            ],
            vec!["inspect", damaged.as_str()],
        ] {
            let error = failure(&fixture.run(&args));
            assert!(error.starts_with("error:"), "{name} {args:?}: {error}");
            assert!(!exported.exists(), "{name} {args:?} published output");
        }
    }
}

#[test]
fn compressed_inputs_are_read_only_and_outputs_are_never_gzip() {
    let fixture = Fixture::new();
    let source = write_source(&fixture);
    let gz = text(&source);
    let plain = fixture.path("plain.csv");
    std::fs::write(&plain, CSV).unwrap();
    let plain = text(&plain);
    let output = fixture.path("out.csv");
    let out = text(&output);

    for args in [
        vec![
            "edit-save-as",
            gz.as_str(),
            "--output",
            out.as_str(),
            "--edit",
            "1",
            "1",
            "x",
        ],
        vec![
            "replace-all-save-as",
            gz.as_str(),
            "--output",
            out.as_str(),
            "--query",
            "a",
            "--replacement",
            "b",
        ],
        vec![
            "transform-save-as",
            gz.as_str(),
            "--output",
            out.as_str(),
            "--join",
            "1,2",
            "-",
        ],
        vec![
            "sort-save-as",
            gz.as_str(),
            out.as_str(),
            "--column",
            "1",
            "--order",
            "asc",
        ],
        vec!["duplicates", gz.as_str(), "--columns", "1"],
        vec![
            "convert-utf8",
            gz.as_str(),
            "--output",
            out.as_str(),
            "--edit",
            "1",
            "1",
            "x",
        ],
    ] {
        // Mutating commands do not take --temp-dir, so run them without it.
        let result = Command::new(env!("CARGO_BIN_EXE_quarry"))
            .args(&args)
            .output()
            .unwrap();
        let error = failure(&result);
        assert!(error.contains("read-only"), "{args:?}: {error}");
        assert!(!output.exists(), "{args:?} published output");
    }

    let gz_output = fixture.path("out.csv.gz");
    let gz_out = text(&gz_output);
    for (args, temp) in [
        (
            vec!["convert-utf8", gz.as_str(), "--output", gz_out.as_str()],
            true,
        ),
        (
            vec![
                "export",
                gz.as_str(),
                "--output",
                gz_out.as_str(),
                "--column",
                "1",
                "--operator",
                "equals",
                "--value",
                "beta",
            ],
            true,
        ),
        (
            vec!["convert-utf8", plain.as_str(), "--output", gz_out.as_str()],
            true,
        ),
        (
            vec![
                "sort-save-as",
                plain.as_str(),
                gz_out.as_str(),
                "--column",
                "1",
                "--order",
                "asc",
            ],
            false,
        ),
        (
            vec![
                "duplicates",
                plain.as_str(),
                "--columns",
                "1",
                "--output",
                gz_out.as_str(),
            ],
            false,
        ),
    ] {
        let result = if temp {
            fixture.run(&args)
        } else {
            Command::new(env!("CARGO_BIN_EXE_quarry"))
                .args(&args)
                .output()
                .unwrap()
        };
        let error = failure(&result);
        assert!(error.contains("without .gz"), "{args:?}: {error}");
        assert!(!gz_output.exists(), "{args:?} wrote a .gz output");
    }

    let live = failure(&fixture.run(&["viewport", &gz, "--live"]));
    assert!(live.contains("--live"), "{live}");
    let unsupported = fixture.path("data.csv.xz");
    std::fs::write(&unsupported, [0xfd, b'7', b'z', b'X', b'Z', 0x00, 0, 0]).unwrap();
    let error = failure(&fixture.run(&["open", &text(&unsupported)]));
    assert!(error.contains("gzip"), "{error}");
    assert!(error.contains("Zstandard"), "{error}");
}

/// Ctrl-C during decompression stops the job and removes the private copy.
#[cfg(unix)]
#[test]
fn interrupting_decompression_removes_the_private_copy() {
    let fixture = Fixture::new();
    let source = fixture.path("large.csv.gz");
    // Repeat one small compressed member: tiny on disk, 256 MiB once expanded, so the
    // job is still running when the signal arrives.
    let mut block = b"id,name,amount\n".to_vec();
    while block.len() < (1 << 20) - 64 {
        block.extend_from_slice(b"1,customer,7.00\n");
    }
    let member = gzip(&block);
    let mut file = std::fs::File::create(&source).unwrap();
    for _ in 0..256 {
        file.write_all(&member).unwrap();
    }
    drop(file);

    // `inspect` makes its private copy without parsing it; both stop the same way.
    for command in ["open", "inspect"] {
        let mut child = Command::new(env!("CARGO_BIN_EXE_quarry"))
            .arg(command)
            .arg(&source)
            .arg("--temp-dir")
            .arg(fixture.scratch())
            .stdout(std::process::Stdio::piped())
            .stderr(std::process::Stdio::piped())
            .spawn()
            .unwrap();
        let started = Instant::now();
        while fixture.leftovers().is_empty() {
            assert!(
                child.try_wait().unwrap().is_none(),
                "quarry {command} finished before it could be interrupted"
            );
            assert!(
                started.elapsed() < Duration::from_secs(60),
                "no private copy appeared for {command}"
            );
            std::thread::sleep(Duration::from_millis(5));
        }
        // SAFETY: the pid belongs to the child this test spawned and still owns.
        assert_eq!(
            unsafe { libc::kill(child.id() as libc::pid_t, libc::SIGINT) },
            0
        );
        let output = child.wait_with_output().unwrap();
        let error = failure(&output);
        assert!(error.contains("interrupted"), "{command}: {error}");
        assert!(
            fixture.leftovers().is_empty(),
            "{command}: {:?}",
            fixture.leftovers()
        );
    }
}

/// The finding lines of an inspection report, without the file-specific header.
fn findings(report: &str) -> &str {
    &report[report.find("\nFinding 1\n").expect("a finding")..]
}

#[test]
fn inspect_diagnoses_malformed_text_inside_valid_gzip() {
    let fixture = Fixture::new();
    let data = b"id,name\n1,good\n2,\"bad\"x\n";
    let plain = fixture.path("bad.csv");
    std::fs::write(&plain, data).unwrap();
    let source = fixture.path("bad.csv.gz");
    std::fs::write(&source, gzip(data)).unwrap();
    let gz = text(&source);

    // Opening parses the text, so it fails; inspection reads the raw private copy.
    let open = failure(&fixture.run(&["open", &gz]));
    assert!(open.starts_with("error:"), "{open}");

    let output = fixture.run(&["inspect", &gz]);
    let error = failure(&output);
    assert!(error.contains("inspection did not complete"), "{error}");
    let report = String::from_utf8(output.stdout).unwrap();
    for line in [
        format!("File: {gz}"),
        "Inspection: Stopped".into(),
        "Coverage: 22 of 24 source bytes".into(),
        "Findings: 1 (1 shown)".into(),
        "Compression: Gzip".into(),
        format!("Decompressed size: {} B ({} bytes)", "24.00", data.len()),
        "Unexpected text follows a closing quote.".into(),
        "Record: 3".into(),
        "Column: 2".into(),
        "Physical line: 3".into(),
        "Source byte offset (zero-based): 22".into(),
    ] {
        assert!(report.contains(&line), "missing {line:?} in:\n{report}");
    }
    // Exactly the diagnosis of the same text stored uncompressed.
    let plain_output = Command::new(env!("CARGO_BIN_EXE_quarry"))
        .args(["inspect", &text(&plain)])
        .output()
        .unwrap();
    let plain_report = String::from_utf8(plain_output.stdout).unwrap();
    assert_eq!(findings(&report), findings(&plain_report));

    // A structural stop cannot be recovered, exactly as for the uncompressed file.
    let recovered = fixture.path("recovered.csv");
    let error = failure(&fixture.run(&[
        "inspect",
        &gz,
        "--omit-findings",
        "1",
        "--output",
        &text(&recovered),
    ]));
    assert!(
        error.contains("recovery requires a completed inspection"),
        "{error}"
    );
    assert!(!recovered.exists());

    // A recoverable finding inside gzip: omit the record from an uncompressed copy.
    let encoded = fixture.path("encoding.csv.gz");
    std::fs::write(&encoded, gzip(b"id,name\n1,good\n2,b\xffd\n3,ok\n")).unwrap();
    let report = success(&fixture.run(&[
        "inspect",
        &text(&encoded),
        "--omit-findings",
        "1",
        "--output",
        &text(&recovered),
    ]));
    for line in [
        "Inspection: Complete",
        "Record: 3",
        "Column: 2",
        "Physical line: 3",
        "Source byte offset (zero-based): 18",
        "Removed records: 1",
        "Retained records: 3",
    ] {
        assert!(report.contains(line), "missing {line:?} in:\n{report}");
    }
    assert_eq!(
        std::fs::read(&recovered).unwrap(),
        b"id,name\n1,good\n3,ok\n"
    );

    // Recovery output must not claim to be compressed.
    for name in ["recovered.csv.gz", "recovered.TGZ"] {
        let destination = fixture.path(name);
        let error = failure(&fixture.run(&[
            "inspect",
            &text(&encoded),
            "--omit-findings",
            "1",
            "--output",
            &text(&destination),
        ]));
        assert!(
            error.contains("without .gz") && error.contains(".zst"),
            "{name}: {error}"
        );
        assert!(!destination.exists());
    }
}

#[test]
fn generate_and_other_writers_reject_compressed_output_names() {
    let fixture = Fixture::new();
    let plain = fixture.path("plain.csv");
    std::fs::write(&plain, CSV).unwrap();
    let plain = text(&plain);
    for name in [
        "out.csv.gz",
        "out.tgz",
        "OUT.CSV.GZ",
        "Out.Tgz",
        "out.csv.zst",
        "OUT.ZSTD",
        "out.tzst",
    ] {
        let destination = fixture.path(name);
        let out = text(&destination);
        for args in [
            vec!["generate", "--size", "1KB", "--output", out.as_str()],
            vec!["convert-utf8", plain.as_str(), "--output", out.as_str()],
            vec![
                "sort-save-as",
                plain.as_str(),
                out.as_str(),
                "--column",
                "1",
                "--order",
                "asc",
            ],
            vec![
                "duplicates",
                plain.as_str(),
                "--columns",
                "1",
                "--output",
                out.as_str(),
            ],
        ] {
            let result = Command::new(env!("CARGO_BIN_EXE_quarry"))
                .args(&args)
                .output()
                .unwrap();
            let error = failure(&result);
            assert!(
                error.contains("without .gz") && error.contains(".zst"),
                "{args:?}: {error}"
            );
            assert!(!destination.exists(), "{args:?} wrote {name}");
        }
    }
}

fn zstd_bytes(data: &[u8], checksum: bool) -> Vec<u8> {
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

#[test]
fn zstd_open_inspect_filter_export_and_require_checksum() {
    let fixture = Fixture::new();
    let zst_ck = fixture.path("sales_ck.csv.zst");
    std::fs::write(&zst_ck, zstd_bytes(CSV, true)).unwrap();
    let zst_nock = fixture.path("sales_nock.csv.zst");
    std::fs::write(&zst_nock, zstd_bytes(CSV, false)).unwrap();

    // 1. Checksummed .csv.zst succeeds with and without --require-checksum.
    let out = success(&fixture.run(&["open", &text(&zst_ck), "--require-checksum"]));
    assert!(out.contains("Compression: Zstandard"), "{out}");
    assert!(out.contains("Integrity: verified (checksum)"), "{out}");
    assert!(fixture.leftovers().is_empty());

    // 2. Checksum-free .csv.zst opens by default, reports structural-only integrity,
    //    and works with --no-wait.
    let out = success(&fixture.run(&["open", &text(&zst_nock), "--no-wait"]));
    assert!(out.contains("Compression: Zstandard"), "{out}");
    assert!(
        out.contains("Integrity: structural only (no checksum)"),
        "{out}"
    );
    assert!(fixture.leftovers().is_empty());

    // 3. Checksum-free .csv.zst is rejected when --require-checksum is passed across commands.
    for cmd in [
        vec!["open", &text(&zst_nock), "--require-checksum"],
        vec!["inspect", &text(&zst_nock), "--require-checksum"],
        vec![
            "filter",
            &text(&zst_nock),
            "--column",
            "2",
            "--operator",
            "equals",
            "--value",
            "north",
            "--require-checksum",
        ],
    ] {
        let err = failure(&fixture.run(&cmd));
        assert!(err.contains("content checksum"), "{cmd:?}: {err}");
        assert!(fixture.leftovers().is_empty());
    }

    // 4. Export from .csv.zst to uncompressed .csv succeeds and rejects .zst destination.
    let exported = fixture.path("beta.csv");
    let out = success(&fixture.run(&[
        "export",
        &text(&zst_ck),
        "--output",
        &text(&exported),
        "--column",
        "1",
        "--operator",
        "equals",
        "--value",
        "beta",
        "--require-checksum",
    ]));
    assert!(out.contains("Compression: Zstandard"), "{out}");
    assert_eq!(
        std::fs::read(&exported).unwrap(),
        b"name,value\r\nbeta,2\r\n"
    );
    let bad_out = fixture.path("beta.csv.zst");
    let err = failure(&fixture.run(&[
        "export",
        &text(&zst_ck),
        "--output",
        &text(&bad_out),
        "--column",
        "1",
        "--operator",
        "equals",
        "--value",
        "beta",
    ]));
    assert!(err.contains(".zst"), "{err}");
    assert!(!bad_out.exists());

    // 5. Inspect diagnoses malformed CSV inside valid .csv.zst and prints integrity summary.
    let bad_zst = fixture.path("bad.csv.zst");
    std::fs::write(
        &bad_zst,
        zstd_bytes(b"id,name\n1,good\n2,\"bad\"x\n", false),
    )
    .unwrap();
    let output = fixture.run(&["inspect", &text(&bad_zst)]);
    assert!(!output.status.success());
    let stdout = String::from_utf8_lossy(&output.stdout);
    assert!(stdout.contains("Compression: Zstandard"), "{stdout}");
    assert!(
        stdout.contains("Integrity: structural only (no checksum)"),
        "{stdout}"
    );
    assert!(stdout.contains("Finding 1"), "{stdout}");
    assert!(fixture.leftovers().is_empty());

    // 6. Large checksummed .csv.zst (> 1 MiB sample window) with --no-wait must NOT claim
    //    verified checksums before EOF, while full open rejects the corrupted late trailer.
    let mut large_csv = String::from("id,name,region,payload\n");
    for i in 0..60_000 {
        large_csv.push_str(&format!("{i},row_{i:05},north,padding_{i:010}\n"));
    }
    let large_zst = fixture.path("large_ck.csv.zst");
    let mut large_bytes = zstd_bytes(large_csv.as_bytes(), true);
    // Corrupt the final 4-byte checksum trailer so --no-wait cannot legitimately claim verified.
    let last = large_bytes.len() - 1;
    large_bytes[last] ^= 0xff;
    std::fs::write(&large_zst, &large_bytes).unwrap();
    let preview_out = success(&fixture.run(&["open", &text(&large_zst), "--no-wait"]));
    assert!(
        preview_out.contains("pending full-stream verification"),
        "{preview_out}"
    );
    assert!(
        !preview_out.contains("Integrity: verified (checksum)"),
        "preview must not claim verified checksum before EOF: {preview_out}"
    );
    let full_err = failure(&fixture.run(&["open", &text(&large_zst)]));
    assert!(full_err.contains("checksum"), "{full_err}");
    assert!(fixture.leftovers().is_empty());
}

#[test]
fn convert_gzip_and_zstd_share_presets_and_keep_stdout_pipe_clean() {
    let f = Fixture::new();
    let gz = text(&write_source(&f));
    let zst = text(&f.path("same.csv.zst"));
    std::fs::write(&zst, zstd_bytes(CSV, true)).unwrap();
    let preset = text(&f.path("my-export.json"));
    let options = [
        "--header",
        "first-row",
        "--to",
        "ndjson",
        "--rename",
        "value=order.value",
        "--nest",
        ".",
        "--type",
        "value=integer",
        "--columns",
        "value,name",
    ];
    let sample = f.run(
        &[
            &["convert", &gz][..],
            &options,
            &["--preview", "1", "--save-profile", &preset],
        ]
        .concat(),
    );
    assert_eq!(
        success(&sample),
        "{\"order\":{\"value\":1},\"name\":\"alpha\"}\n"
    );
    let mut result = vec![];
    for input in [&gz, &zst] {
        let args = [
            "convert",
            input,
            "--profile",
            &preset,
            "--header",
            "first-row",
            "--where",
            "value >= 2",
            "--offset",
            "1",
            "--limit",
            "1",
        ];
        let pipe = f.run(&[&args[..], &["--output", "-", "--progress"]].concat());
        assert_eq!(
            success(&pipe),
            "{\"order\":{\"value\":3},\"name\":\"gamma\"}\n"
        );
        let dry = success(&f.run(&[&args[..], &["--check"]].concat()));
        assert!(dry.contains(&format!("1 rows · {} bytes", pipe.stdout.len())));
        result.push(pipe.stdout);
    }
    assert_eq!(result[0], result[1]);
    let destination = text(&f.path("converted.jsonl"));
    let file = f.run(&[
        "convert",
        &gz,
        "--profile",
        &preset,
        "--output",
        &destination,
    ]);
    assert!(success(&file).is_empty());
    let bytes = std::fs::read(&destination).unwrap();
    assert_eq!(bytes.iter().filter(|b| **b == b'\n').count(), 4);
    failure(&f.run(&["convert", &gz, "--output", &destination]));
    assert_eq!(std::fs::read(&destination).unwrap(), bytes);
}

#[test]
fn convert_headerless_tsv_encoding_and_conflicting_rules() {
    let f = Fixture::new();
    let input = text(&f.path("names.tsv"));
    std::fs::write(
        &input,
        b"preamble\n007\tcaf\xe9\tred|blue\n008\tNA\tgreen\n",
    )
    .unwrap();
    let sample = f.run(&[
        "convert",
        &input,
        "--delimiter",
        "tab",
        "--header",
        "none",
        "--header-offset",
        "1",
        "--encoding",
        "windows1252",
        "--split",
        "#3=|",
        "--auto-types",
        "--null-value",
        "NA",
        "--output",
        "-",
    ]);
    assert_eq!(
        success(&sample),
        "[[\"007\",\"café\",[\"red\",\"blue\"]],[\"008\",null,[\"green\"]]]\n"
    );
    let gz = text(&write_source(&f));
    for extra in [
        &["--key", "name", "--to", "ndjson"][..],
        &["--shape", "map"],
        &["--preview", "1"],
        &["--type", "name=integer", "--type", "#1=string"],
        &["--repair-keys", "--shape", "arrays"],
        &["--type", "name=json-raw"],
        &["--columns", "name,name"],
        &["--rename", "value=name"],
        &["--to", "ndjson", "--pretty"],
        &["--key", "name", "--shape", "arrays"],
    ] {
        let path = text(&f.path("not-created.json"));
        let failed = f.run(&[&["convert", &gz, "--output", &path][..], extra].concat());
        assert!(!failure(&failed).is_empty());
        assert!(!Path::new(&path).exists());
    }
}

#[test]
fn convert_checks_bad_cells_across_columns_and_generates_types_from_the_same_rules() {
    let f = Fixture::new();
    let path = text(&f.path("orders.csv"));
    std::fs::write(
        &path,
        "id,active,qty\n007,true,2\n008,SECRET,unknown\n009,false,bad\n",
    )
    .unwrap();
    let base = [
        "convert",
        &path,
        "--header",
        "first-row",
        "--type",
        "active=boolean",
        "--type",
        "qty=integer",
        "--empty",
        "null",
        "--rename",
        "active=user.active",
        "--nest",
        ".",
    ];
    let review = f.run(&[&base[..], &["--check"]].concat());
    let errors = failure(&review);
    assert!(
        errors.contains("3 invalid cells across 2 columns."),
        "{errors}"
    );
    assert!(errors.contains("Data row 2, column 2"));
    assert!(errors.contains("Data row 2, column 3"));
    assert!(!errors.contains("SECRET"));
    assert!(review.stdout.is_empty());
    let out = f.run(&[&base[..], &["--typescript"]].concat());
    assert_eq!(
        success(&out),
        concat!(
            "export type Row = {\n  \"id\": string | null;\n  \"user\": {\n",
            "    \"active\": boolean | null;\n  };\n  \"qty\": number | null;\n};\n\n",
            "export type Output = Row[];\n"
        )
    );
    let conflict = f.run(&[&base[..], &["--typescript", "--output", "-"]].concat());
    assert!(failure(&conflict).contains("exactly one"));
}

#[test]
fn convert_infers_fixed_types_without_overriding_explicit_types_or_identifiers() {
    let f = Fixture::new();
    let path = text(&f.path("pipeline.csv"));
    let preset = text(&f.path("team.json"));
    std::fs::write(
        &path,
        "id,qty,price,active,flags\n247,2,1.20,TRUE,local|new\n248,5,2.00,FALSE,local|old\n",
    )
    .unwrap();
    let base = ["convert", &path, "--header", "first-row"];
    let inference = ["--infer-types", "--type", "price=string"];
    let sample = f.run(
        &[
            &base[..],
            &inference,
            &["--preview", "1", "--save-profile", &preset],
        ]
        .concat(),
    );
    assert!(
        sample.status.success(),
        "{}",
        String::from_utf8_lossy(&sample.stderr)
    );
    assert_eq!(
        sample.stdout,
        br#"[{"id":"247","qty":2,"price":"1.20","active":true,"flags":["local","new"]}]
"#
    );
    assert!(sample.stderr.is_empty());
    let repeat = f.run(&[&base[..], &["--profile", &preset, "--output", "-"]].concat());
    let direct = f.run(&[&base[..], &inference, &["--output", "-"]].concat());
    assert!(repeat.status.success() && direct.status.success());
    assert_eq!(repeat.stdout, direct.stdout);
    assert!(
        !f.run(&[&base[..], &inference, &["--auto-types", "--check"]].concat())
            .status
            .success()
    );
    std::fs::write(
        &path,
        "id,qty,price,active,flags\n249,late,1,true,pending\n",
    )
    .unwrap();
    let bad = f.run(&[&base[..], &["--profile", &preset, "--check"]].concat());
    assert!(!bad.status.success() && bad.stdout.is_empty());
    assert!(String::from_utf8_lossy(&bad.stderr).contains("expected an integer"));
}

#[test]
fn convert_schema_describes_records_in_json_lines_and_uses_saved_mapping_for_the_full_document() {
    let f = Fixture::new();
    let path = text(&f.path("schema.csv"));
    std::fs::write(&path, "id,stats.qty,value\n0001,7,new\n0002,9,done\n").unwrap();
    let preset = text(&f.path("orders.preset.json"));
    let base = ["convert", &path, "--header", "first-row"];
    let save = f.run(
        &[
            &base[..],
            &[
                "--infer-types",
                "--nest",
                ".",
                "--check",
                "--save-profile",
                &preset,
            ],
        ]
        .concat(),
    );
    assert!(
        save.status.success(),
        "{}",
        String::from_utf8_lossy(&save.stderr)
    );
    for (format, root) in [("json", "array"), ("jsonl", "object")] {
        let out = f.run(
            &[
                &base[..],
                &["--profile", &preset, "--to", format, "--schema"],
            ]
            .concat(),
        );
        assert!(out.status.success() && out.stderr.is_empty());
        let text = String::from_utf8(out.stdout).unwrap();
        assert!(text.lines().nth(2).unwrap().contains(root), "{text}");
        assert!(text.contains("\"qty\": {\"anyOf\": [{\"type\": [\"integer\", \"null\"]"));
        assert!(!text.contains("0001"));
    }
    assert!(
        !f.run(&[&base[..], &["--schema", "--check"]].concat())
            .status
            .success()
    );
}

fn pipe(f: &Fixture, bytes: &[u8], options: &[&str]) -> Output {
    use std::process::Stdio;
    let mut child = Command::new(env!("CARGO_BIN_EXE_quarry"))
        .args(["convert", "-", "--header", "first-row", "--temp-dir"])
        .arg(f.scratch())
        .args(options)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .unwrap();
    let result = child.stdin.take().unwrap().write_all(bytes);
    let output = child.wait_with_output().unwrap();
    if output.status.success() {
        result.unwrap();
    }
    assert!(f.leftovers().is_empty(), "left temporary input behind");
    output
}

#[test]
fn convert_stdin_matches_regular_and_compressed_input_and_cleans_up_on_error() {
    let f = Fixture::new();
    let args = ["--to", "ndjson", "--type", "value=integer", "--output", "-"];
    let expected = concat!(
        "{\"name\":\"alpha\",\"value\":1}\n",
        "{\"name\":\"beta\",\"value\":2}\n",
        "{\"name\":\"gamma\",\"value\":3}\n",
        "{\"name\":\"delta\",\"value\":4}\n"
    );
    for bytes in [CSV.to_vec(), gzip(CSV), zstd_bytes(CSV, true)] {
        let out = pipe(&f, &bytes, &args);
        assert_eq!(success(&out), expected);
        assert!(out.stderr.is_empty());
    }
    let path = text(&f.path("bounded.json"));
    let out = pipe(&f, CSV, &["--max-input-bytes", "20", "--output", &path]);
    assert!(!out.status.success() && out.stdout.is_empty());
    assert!(String::from_utf8_lossy(&out.stderr).contains("--max-input-bytes"));
    assert!(!Path::new(&path).exists());
    let out = pipe(
        &f,
        CSV,
        &[
            "--max-input-bytes",
            &CSV.len().to_string(),
            "--output",
            &path,
            "--type",
            "name=integer",
        ],
    );
    assert!(!out.status.success() && !Path::new(&path).exists());
    assert!(String::from_utf8_lossy(&out.stderr).contains("integer"));
    let out = pipe(
        &f,
        CSV,
        &["--max-input-bytes", &CSV.len().to_string(), "--check"],
    );
    assert!(out.status.success());
}

#[cfg(unix)]
#[test]
fn convert_interrupt_while_waiting_for_more_stdin_cleans_private_input() {
    use std::os::unix::fs::PermissionsExt;
    use std::process::Stdio;
    let f = Fixture::new();
    let target = f.path("result.json");
    let mut child = Command::new(env!("CARGO_BIN_EXE_quarry"))
        .args(["convert", "-", "--temp-dir"])
        .arg(f.scratch())
        .arg("--output")
        .arg(&target)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .unwrap();
    let mut writer = child.stdin.take().unwrap();
    writer.write_all(CSV).unwrap();
    let start = Instant::now();
    loop {
        if let Some(file) = f
            .leftovers()
            .first()
            .and_then(|name| std::fs::read_dir(f.scratch().join(name)).ok()?.next()?.ok())
        {
            assert_eq!(
                std::fs::metadata(file.path().parent().unwrap())
                    .unwrap()
                    .permissions()
                    .mode()
                    & 0o077,
                0
            );
            assert_eq!(file.metadata().unwrap().permissions().mode() & 0o077, 0);
            break;
        }
        assert!(
            start.elapsed() < Duration::from_secs(10) && child.try_wait().unwrap().is_none(),
            "no private stdin workspace"
        );
        std::thread::sleep(Duration::from_millis(10));
    }
    // SAFETY: the subprocess is our own live child.
    assert_eq!(unsafe { libc::kill(child.id() as i32, libc::SIGINT) }, 0);
    let start = Instant::now();
    while child.try_wait().unwrap().is_none() {
        if start.elapsed() > Duration::from_secs(4) {
            let _ = child.kill();
            panic!("did not stop while upstream was idle");
        }
        std::thread::sleep(Duration::from_millis(20));
    }
    let result = child.wait_with_output().unwrap();
    drop(writer);
    assert!(!result.status.success());
    assert!(String::from_utf8_lossy(&result.stderr).contains("interrupted"));
    assert!(result.stdout.is_empty() && f.leftovers().is_empty() && !target.exists());
}

#[test]
fn convert_example_binds_target_paths_and_freezes_a_repeatable_preset() {
    let f = Fixture::new();
    let input = text(&f.path("data.csv"));
    let example = text(&f.path("sample.json"));
    let preset = text(&f.path("rules.json"));
    std::fs::write(&input,b"Customer ID,Full Name,customer_city,Qty,Labels,Secret\n009,Ada,Lima,2,first;new,classified\n").unwrap();
    std::fs::write(
        &example,
        r#"{"customer":{"name":"Example only","id":"fake","city":""},"qty":0,"labels":["test"]}"#,
    )
    .unwrap();
    let base = ["convert", &input, "--header", "first-row", "--to", "ndjson"];
    let with_example = [&base[..], &["--example", &example]].concat();
    let result = f.run(&[&with_example[..], &["--output", "-"]].concat());
    assert!(failure(&result).contains("customer.name") && result.stdout.is_empty());
    let mapping = [
        &with_example[..],
        &[
            "--type",
            "Qty=integer",
            "--split",
            "Labels=;",
            "--bind",
            "customer.name=Full Name",
        ],
    ]
    .concat();
    let result = f.run(&[&mapping[..], &["--preview", "1", "--save-profile", &preset]].concat());
    let saved = success(&result);
    assert_eq!(
        saved,
        "{\"customer\":{\"name\":\"Ada\",\"id\":\"009\",\"city\":\"Lima\"},\"qty\":2,\"labels\":[\"first\",\"new\"]}\n"
    );
    let profile = std::fs::read_to_string(&preset).unwrap();
    for v in ["Example only", "fake", "classified", "Ada", "sample.json"] {
        assert!(!profile.contains(v));
    }
    std::fs::remove_file(example.as_str()).unwrap();
    assert_eq!(
        success(&f.run(&[&base[..], &["--profile", &preset, "--output", "-"]].concat())),
        saved
    );
    for conflict in ["--auto-types", "--infer-types", "--repair-keys"] {
        assert!(
            failure(&f.run(&[&mapping[..], &[conflict, "--check"]].concat()))
                .contains("--example supplies")
        );
    }
    assert!(
        failure(&f.run(&[&base[..], &["--bind", "a=b", "--check"]].concat()))
            .contains("requires --example")
    );
}

#[test]
fn convert_matches_reordered_presets_only_by_explicit_unique_header_name() {
    let f = Fixture::new();
    let source = text(&f.path("orders.csv"));
    let profile = text(&f.path("orders.json"));
    let revised = text(&f.path("revised.json"));
    let base = ["convert", &source, "--header", "first-row"];
    std::fs::write(&source, "order_id,qty,name,internal\n007,2,Ada,omit\n").unwrap();
    let original = f.run(
        &[
            &base[..],
            &[
                "--key",
                "order_id",
                "--columns",
                "name,qty",
                "--type",
                "qty=integer",
                "--rename",
                "name=buyer",
                "--preview",
                "1",
                "--save-profile",
                &profile,
            ],
        ]
        .concat(),
    );
    let expected = "{\"007\":{\"buyer\":\"Ada\",\"qty\":2}}\n";
    assert_eq!(success(&original), expected);
    let load = [&base[..], &["--profile", &profile]].concat();
    let adapt = [&load[..], &["--match-headers"]].concat();
    std::fs::write(
        &source,
        "name,secret,order_id,qty\nAda,do_not_export,007,2\n",
    )
    .unwrap();
    let strict = f.run(&[&load[..], &["--output", "-"]].concat());
    assert!(failure(&strict).contains("header mismatch") && strict.stdout.is_empty());
    let result = f.run(&[&adapt[..], &["--preview", "1", "--save-profile", &revised]].concat());
    assert_eq!(success(&result), expected);
    assert!(
        !std::fs::read_to_string(&revised)
            .unwrap()
            .contains("do_not_export")
    );
    assert_eq!(
        success(&f.run(&[&base[..], &["--profile", &revised, "--output", "-"]].concat())),
        expected
    );
    let standalone = f.run(&[&base[..], &["--match-headers", "--check"]].concat());
    assert!(failure(&standalone).contains("requires --profile"));
    for (header, reason) in [
        ("name,name,order_id,qty", "duplicate"),
        ("name,,order_id,qty", "blank"),
        ("name,other,Order_id,qty", "order_id"),
        ("name,other,order_id,total", "qty"),
    ] {
        std::fs::write(&source, format!("{header}\nAda,private,007,2\n")).unwrap();
        let result = f.run(&[&adapt[..], &["--output", "-"]].concat());
        let diagnostic = failure(&result);
        assert!(
            result.stdout.is_empty()
                && diagnostic.contains(reason)
                && !diagnostic.contains("private"),
            "{diagnostic}"
        );
    }
}

#[cfg(unix)]
#[test]
fn convert_interrupt_with_a_stalled_output_pipe_cleans_private_input() {
    use std::os::fd::AsRawFd;
    use std::process::Stdio;
    let f = Fixture::new();
    let path = f.path("orders.csv.gz");
    let mut csv = b"order_id,name\n".to_vec();
    csv.extend(b"00001,customer\n".repeat(150_000));
    std::fs::write(&path, gzip(&csv)).unwrap();
    let mut child = Command::new(env!("CARGO_BIN_EXE_quarry"))
        .arg("convert")
        .arg(path)
        .args([
            "--header",
            "first-row",
            "--to",
            "ndjson",
            "--output",
            "-",
            "--temp-dir",
        ])
        .arg(f.scratch())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .unwrap();
    // Wait for actual output, then leave the reader open without draining.
    // Closing it early would let even a blocking writer escape via EPIPE.
    let mut fd = libc::pollfd {
        fd: child.stdout.as_ref().unwrap().as_raw_fd(),
        events: libc::POLLIN,
        revents: 0,
    };
    // SAFETY: fd is initialized and the Child still owns the pipe.
    let ready = unsafe { libc::poll(&mut fd, 1, 10_000) };
    if ready != 1 || fd.revents & libc::POLLIN == 0 {
        let _ = child.kill();
        let _ = child.wait();
        panic!("no data reached the consumer");
    }
    std::thread::sleep(Duration::from_millis(100));
    assert!(!f.leftovers().is_empty());
    // SAFETY: signal only our own live and unreaped child.
    assert_eq!(unsafe { libc::kill(child.id() as i32, libc::SIGINT) }, 0);
    let start = Instant::now();
    while child.try_wait().unwrap().is_none() {
        if start.elapsed() > Duration::from_secs(4) {
            let _ = child.kill();
            let _ = child.wait();
            panic!("did not stop while downstream was idle");
        }
        std::thread::sleep(Duration::from_millis(20));
    }
    let result = child.wait_with_output().unwrap();
    assert!(!result.status.success());
    let error = String::from_utf8_lossy(&result.stderr);
    assert!(
        error.contains("interrupted") || error.contains("cancelled"),
        "{error}"
    );
    assert!(f.leftovers().is_empty());
}

#[test]
fn convert_can_explicitly_exclude_unnamed_columns_without_losing_a_named_field() {
    let f = Fixture::new();
    let path = f.path("feed.csv");
    std::fs::write(
        &path,
        "Export,from,supplier,with,extra,cells\nid, ,city\n007,hidden,Lima\n009,,Oslo,extra\n",
    )
    .unwrap();
    let input = text(&path);
    let convert = |options: &[&str]| {
        let mut args = vec![
            "convert",
            &input,
            "--header",
            "first-row",
            "--header-offset",
            "1",
            "--delimiter",
            ",",
        ];
        args.extend_from_slice(options);
        args.extend(["--output", "-"]);
        f.run(&args)
    };
    assert!(failure(&convert(&[])).contains("blank key"));
    let expected = r#"[{"id":"007","city":"Lima"},{"id":"009","city":"Oslo"}]"#;
    let profile = text(&f.path("named.json"));
    assert_eq!(success(&convert(&["--skip-unnamed"])).trim(), expected);
    assert!(failure(&convert(&["--skip-unnamed", "--key", "#2"])).contains("unnamed"));
    let checked = f.run(&[
        "convert",
        &input,
        "--header",
        "first-row",
        "--header-offset",
        "1",
        "--delimiter",
        ",",
        "--skip-unnamed",
        "--check",
        "--save-profile",
        &profile,
    ]);
    success(&checked);
    assert_eq!(success(&convert(&["--profile", &profile])).trim(), expected);
    assert!(
        failure(&f.run(&[
            "convert",
            &input,
            "--header",
            "none",
            "--skip-unnamed",
            "--check"
        ]))
        .contains("named")
    );
    std::fs::write(&path, "intro,info\nid,,id\n007,hidden,1\n").unwrap();
    assert!(failure(&convert(&["--skip-unnamed"])).contains("duplicate"));
}
