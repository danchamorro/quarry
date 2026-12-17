//! End-to-end checks for CSV to JSON conversion, presets and pipelines.

mod common;

use common::*;
use std::io::Write;
use std::path::Path;
use std::process::{Command, Output};
#[cfg(unix)]
use std::time::{Duration, Instant};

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
