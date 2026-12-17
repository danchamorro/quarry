//! End-to-end checks for CSV to JSON conversion, presets and pipelines.

mod common;

use common::*;
use std::io::Write;
use std::path::Path;
use std::process::{Command, Output};
#[cfg(unix)]
use std::time::{Duration, Instant};

/// Reap the subprocess even when a readiness or permission assertion panics.
#[cfg(unix)]
struct GuardedChild(Option<std::process::Child>);

#[cfg(unix)]
impl GuardedChild {
    fn spawn(command: &mut Command) -> Self {
        Self(Some(command.spawn().unwrap()))
    }

    fn child(&mut self) -> &mut std::process::Child {
        self.0.as_mut().unwrap()
    }

    fn finish(mut self, deadline: Instant) -> Output {
        while self.child().try_wait().unwrap().is_none() {
            assert!(
                Instant::now() < deadline,
                "quarry did not exit before the deadline"
            );
            std::thread::sleep(Duration::from_millis(10));
        }
        self.0.take().unwrap().wait_with_output().unwrap()
    }
}

#[cfg(unix)]
impl Drop for GuardedChild {
    fn drop(&mut self) {
        if let Some(child) = &mut self.0 {
            let _ = child.kill();
            let _ = child.wait();
        }
    }
}

#[test]
fn convert_flags_are_not_accidental_destinations() {
    let f = Fixture::new();
    let dir = f.path("output");
    std::fs::create_dir(&dir).unwrap();
    std::fs::write(dir.join("test.csv"), "a,b\n--check,2\n").unwrap();
    let run = |args: &[&str]| {
        Command::new(env!("CARGO_BIN_EXE_quarry"))
            .current_dir(&dir)
            .args(["convert", "test.csv", "--header", "first-row"])
            .args(args)
            .output()
            .unwrap()
    };
    for flag in [
        "--check",
        "--preview",
        "--schema",
        "--typescript",
        "--output",
        "--progress",
        "--help",
        "-h",
        "--unknown",
        "--",
    ] {
        assert!(failure(&run(&["--output", flag])).contains("--output"));
        assert!(failure(&run(&["--check", "--save-profile", flag])).contains("--save-profile"));
        assert!(!dir.join(flag).exists());
    }
    assert!(failure(&run(&["--check", "--save-profile", "-"])).contains("--save-profile"));
    assert!(!dir.join("-").exists());
    let output = success(&run(&["--null-value", "--check", "--output", "-"]));
    assert!(output.contains(r#""a":null"#));
    success(&run(&["--null-value", "--check", "--output", "./--check"]));
    assert_eq!(
        std::fs::read_to_string(dir.join("--check")).unwrap(),
        output
    );
    success(&run(&["--check", "--save-profile", "./--progress"]));
    success(&run(&["--profile", "./--progress", "--check"]));
}

#[test]
fn convert_binds_equals_in_both_paths_and_column_names() {
    let f = Fixture::new();
    let input = text(&f.path("data.csv"));
    let example = text(&f.path("example.json"));
    std::fs::write(&input, "id,old=name,other=key\n007,Ada,Oslo\n").unwrap();
    std::fs::write(
        &example,
        r#"{"account=id":"","name":"","address":{"home=city":""}}"#,
    )
    .unwrap();
    let base = ["convert", &input, "--header", "first-row"];
    let bindings = [
        "--bind-path",
        "account=id",
        "#1",
        "--bind",
        "name=old=name",
        "--bind-path",
        "address.home=city",
        "other=key",
    ];
    let with_example = [&base[..], &["--example", &example]].concat();
    let result = f.run(&[&with_example[..], &bindings, &["--output", "-"]].concat());
    assert_eq!(
        success(&result).trim(),
        r#"[{"account=id":"007","name":"Ada","address":{"home=city":"Oslo"}}]"#
    );
    let missing = f.run(&[&base[..], &bindings[..3], &["--check"]].concat());
    assert!(failure(&missing).contains("requires --example"));
    for invalid in [["--bind-path", "", "#1"], ["--bind-path", "account=id", ""]] {
        let result = f.run(&[&with_example[..], &invalid, &["--check"]].concat());
        assert!(failure(&result).contains("--bind-path expects PATH COL"));
    }
}

#[test]
fn convert_literal_paths_take_priority_over_dotted_aliases_in_either_order() {
    let f = Fixture::new();
    let input = text(&f.path("data.csv"));
    let example = text(&f.path("example.json"));
    std::fs::write(&input, "Literal,Nested\nX,Y\n").unwrap();
    for (template, expected) in [
        (
            r#"{"person.name":"","person":{"name":""}}"#,
            r#"[{"person.name":"X","person":{"name":"Y"}}]"#,
        ),
        (
            r#"{"person":{"name":""},"person.name":""}"#,
            r#"[{"person":{"name":"Y"},"person.name":"X"}]"#,
        ),
    ] {
        std::fs::write(&example, template).unwrap();
        let result = f.run(&[
            "convert",
            &input,
            "--header",
            "first-row",
            "--example",
            &example,
            "--bind",
            "person.name=Literal",
            "--bind",
            "person/name=Nested",
            "--output",
            "-",
        ]);
        assert_eq!(success(&result).trim(), expected);
    }
}

#[cfg(unix)]
#[test]
fn convert_a_full_stderr_cannot_block_cleanup_or_cancellation() {
    use std::os::fd::OwnedFd;
    use std::os::unix::net::UnixStream;
    use std::process::Stdio;
    let f = Fixture::new();
    let source = write_source(&f);
    for mode in ["interrupt", "complete", "error"] {
        let (reader, mut sink) = UnixStream::pair().unwrap();
        sink.set_nonblocking(true).unwrap();
        loop {
            match sink.write(&[0; 4096]) {
                Ok(0) => panic!("failed to fill stderr"),
                Ok(_) => (),
                Err(e) if e.kind() == std::io::ErrorKind::WouldBlock => break,
                Err(e) => panic!("{e}"),
            }
        }
        sink.set_nonblocking(false).unwrap();
        let mut cmd = Command::new(env!("CARGO_BIN_EXE_quarry"));
        cmd.arg("convert")
            .arg(if mode == "interrupt" {
                Path::new("-")
            } else {
                &source
            })
            .arg("--temp-dir")
            .arg(f.scratch())
            .arg("--progress")
            .stdin(Stdio::piped())
            .stdout(Stdio::null())
            .stderr(Stdio::from(OwnedFd::from(sink)));
        match mode {
            "interrupt" => {
                cmd.arg("--check");
            }
            "complete" => {
                cmd.arg("--output").arg(f.path("out.json"));
            }
            _ => {
                cmd.args(["--check", "--type", "name=integer"]);
            }
        }
        let mut process = GuardedChild::spawn(&mut cmd);
        let child = process.child();
        let mut stdin = child.stdin.take().unwrap();
        if mode == "interrupt" {
            stdin.write_all(CSV).unwrap();
            let start = Instant::now();
            while f.leftovers().is_empty() && start.elapsed() < Duration::from_secs(5) {
                std::thread::sleep(Duration::from_millis(10));
            }
            assert!(!f.leftovers().is_empty(), "no private stdin workspace");
            // SAFETY: signal only this test's own unreaped subprocess.
            assert_eq!(unsafe { libc::kill(child.id() as i32, libc::SIGINT) }, 0);
        }
        let result = process.finish(Instant::now() + Duration::from_secs(4));
        assert_eq!(
            result.status.code(),
            Some(i32::from(mode != "complete")),
            "{mode}"
        );
        assert!(f.leftovers().is_empty());
        drop((reader, stdin));
    }
}

#[test]
fn convert_distinguishes_duplicate_explicit_bindings_from_inferred_matches() {
    let f = Fixture::new();
    let file = text(&f.path("input.csv"));
    let example = text(&f.path("example.json"));
    std::fs::write(&file, "x,y\n1,2\n").unwrap();
    std::fs::write(&example, r#"{"a":"","y":""}"#).unwrap();
    let args = [
        "convert",
        &file,
        "--header",
        "first-row",
        "--example",
        &example,
        "--check",
    ];
    let duplicate = f.run(&[&args[..], &["--bind", "a=x", "--bind", "y=x"]].concat());
    let collision = f.run(&[&args[..], &["--bind", "a=y"]].concat());
    assert!(failure(&duplicate).contains(r#""a" and "y" both use column 1"#));
    assert!(failure(&collision).contains(r#"Choose a source column for "y""#));
}

#[test]
fn convert_requires_a_format_for_json_presets_with_json_lines_destinations() {
    let f = Fixture::new();
    let path = text(&f.path("data.csv"));
    let profile = text(&f.path("pretty.json"));
    std::fs::write(&path, "id,name\n01,Ada\n02,Kim\n").unwrap();
    let base = ["convert", &path, "--header", "first-row"];
    success(
        &f.run(
            &[
                &base[..],
                &["--pretty", "--check", "--save-profile", &profile],
            ]
            .concat(),
        ),
    );
    let args = [&base[..], &["--profile", &profile]].concat();
    let expected = "{\"id\":\"01\",\"name\":\"Ada\"}\n{\"id\":\"02\",\"name\":\"Kim\"}\n";
    for suffix in ["jsonl", "NDJSON"] {
        let out = f.path(&format!("data.{suffix}"));
        let name = text(&out);
        let export = [&args[..], &["--output", &name]].concat();
        let result = f.run(&export);
        assert!(failure(&result).contains("--to ndjson"));
        assert!(!out.exists());
        success(&f.run(&[&export[..], &["--to", "ndjson"]].concat()));
        assert_eq!(std::fs::read_to_string(out).unwrap(), expected);
    }
    let file = f.path("explicit.jsonl");
    success(&f.run(&[&args[..], &["--to", "json", "--output", &text(&file)]].concat()));
    assert!(std::fs::read_to_string(file).unwrap().starts_with("[\n  {"));
    assert!(success(&f.run(&[&args[..], &["--output", "-"]].concat())).starts_with("[\n  {"));
}

#[test]
fn convert_requires_explicit_positions_when_headers_are_present() {
    let f = Fixture::new();
    let file = text(&f.path("numbers.csv"));
    let example = text(&f.path("record.json"));
    std::fs::write(&example, r#"{"name":""}"#).unwrap();
    let base = [
        "convert",
        &file,
        "--header",
        "first-row",
        "--delimiter",
        ",",
    ];
    let project = ["--columns", "2", "--rename", "2=name"];
    let bind = ["--example", &example, "--bind", "name=2"];
    for flags in [project, bind] {
        let args = [&base[..], &flags, &["--output", "-"]].concat();
        std::fs::write(&file, "2,internal_note\nAna,NEVER_EXPORT\n").unwrap();
        assert_eq!(success(&f.run(&args)), "[{\"name\":\"Ana\"}]\n");
        std::fs::write(&file, "display_name,internal_note\nAna,NEVER_EXPORT\n").unwrap();
        let rejected = f.run(&args);
        assert!(failure(&rejected).contains("Unknown column"));
        assert!(rejected.stdout.is_empty());
        failure(&f.run(&[&base[..], &flags, &["--check"]].concat()));
    }
    let selected = f.run(&[&base[..], &["--columns", "#1", "--output", "-"]].concat());
    assert_eq!(success(&selected), "[{\"display_name\":\"Ana\"}]\n");
    let bare = f.run(&[
        "convert",
        &file,
        "--header",
        "none",
        "--columns",
        "1",
        "--output",
        "-",
    ]);
    assert_eq!(success(&bare), "[[\"display_name\"],[\"Ana\"]]\n");
}

#[test]
fn convert_offsets_beyond_filtered_rows_emit_complete_empty_results() {
    let f = Fixture::new();
    let path = text(&f.path("page.csv"));
    std::fs::write(&path, "id,name\n1,Ada\n2,Kim\n").unwrap();
    let base = ["convert", &path, "--header", "first-row", "--limit", "10"];
    for (shape, expected) in [
        (&["--shape", "objects"][..], "[]\n"),
        (&["--key", "id"], "{}\n"),
        (&["--to", "ndjson"], ""),
    ] {
        for page in [
            &["--offset", "2"][..],
            &["--offset", "18446744073709551615"],
            &["--where", "id > 99", "--offset", "1"],
        ] {
            let result = f.run(&[&base[..], shape, page, &["--output", "-"]].concat());
            assert_eq!(success(&result), expected);
            let check = f.run(&[&base[..], shape, page, &["--check"]].concat());
            assert!(success(&check).contains("0 rows"));
        }
    }
}

#[test]
fn convert_help_respects_values_and_the_end_of_options() {
    let f = Fixture::new();
    for help in ["-h", "--help"] {
        let result = f.run(&["convert", "absent.csv", help]);
        assert!(success(&result).contains("Convert a delimited file"));
    }
    let run = |args: &[&str]| {
        Command::new(env!("CARGO_BIN_EXE_quarry"))
            .current_dir(f.path("."))
            .args(["convert", "--header", "first-row", "--output", "-"])
            .args(args)
            .output()
            .unwrap()
    };
    std::fs::write(f.path("-input.csv"), "id,value\n1,--help\n").unwrap();
    let result = run(&["--null-value", "--help", "--", "-input.csv"]);
    assert_eq!(success(&result), "[{\"id\":\"1\",\"value\":null}]\n");
    std::fs::write(f.path("--help"), "id,value\n1,ok\n").unwrap();
    assert_eq!(
        success(&run(&["--", "--help"])),
        "[{\"id\":\"1\",\"value\":\"ok\"}]\n"
    );
    failure(&run(&["--", "-input.csv", "second.csv"]));
    failure(&run(&["--"]));
}

#[test]
fn convert_binds_leaves_even_when_a_parent_cell_contains_json() {
    let f = Fixture::new();
    let path = text(&f.path("nested.csv"));
    let example = text(&f.path("api.json"));
    std::fs::write(
        &path,
        "customer,customer.name,alias\n\"{\"\"secret\"\":true}\",Ana,Ada\n",
    )
    .unwrap();
    std::fs::write(&example, r#"{"customer":{"name":"sample"}}"#).unwrap();
    let args = [
        "convert",
        &path,
        "--header",
        "first-row",
        "--example",
        &example,
        "--output",
        "-",
    ];
    let run = |flags: &[&str]| f.run(&[&args[..], flags].concat());
    assert_eq!(success(&run(&[])), "[{\"customer\":{\"name\":\"Ana\"}}]\n");
    for flags in [
        &["--bind", "customer.name=#3"][..],
        &["--columns", "#1,#3", "--bind", "customer.name=alias"],
    ] {
        assert_eq!(
            success(&run(flags)),
            "[{\"customer\":{\"name\":\"Ada\"}}]\n"
        );
    }
    assert_eq!(
        success(&run(&["--bind", "customer=#1"])),
        "[{\"customer\":{\"secret\":true}}]\n"
    );
    failure(&run(&[
        "--bind",
        "customer=#1",
        "--bind",
        "customer.name=#2",
    ]));
    failure(&run(&["--columns", "#1,#2", "--bind", "customer.name=#3"]));
    failure(&run(&[
        "--bind",
        "customer.name=#2",
        "--bind",
        "customer.name=#3",
    ]));
    failure(&run(&["--bind", "customer.missing=#3"]));
}

#[test]
fn convert_nested_binding_keeps_its_spelling_beside_a_literal_dot() {
    let f = Fixture::new();
    let input = text(&f.path("addresses.csv"));
    let example = text(&f.path("address.json"));
    std::fs::write(
        &input,
        "order.id,location.city,delivery\n00042,Oslo,today\n",
    )
    .unwrap();
    std::fs::write(
        &example,
        r#"{"order.id":"","location":{"city":"","when":""}}"#,
    )
    .unwrap();
    let base = [
        "convert",
        &input,
        "--header",
        "first-row",
        "--example",
        &example,
        "--output",
        "-",
    ];
    for key in ["location.when=delivery", "location/when=delivery"] {
        let output = f.run(&[&base[..], &["--bind", key]].concat());
        assert_eq!(
            success(&output),
            "[{\"order.id\":\"00042\",\"location\":{\"city\":\"Oslo\",\"when\":\"today\"}}]\n"
        );
    }
    failure(
        &f.run(
            &[
                &base[..],
                &[
                    "--bind",
                    "location.when=delivery",
                    "--bind",
                    "location/when=delivery",
                ],
            ]
            .concat(),
        ),
    );
    std::fs::write(&example, r#"{"location.when":"","location":{"when":""}}"#).unwrap();
    let missing = f.run(&[&base[..], &["--bind", "location.when=delivery"]].concat());
    assert!(failure(&missing).contains(r#"Choose a source column for "location/when""#));
    assert!(missing.stdout.is_empty());
    // Neither nested target owns the dotted spelling. It remains ambiguous.
    std::fs::write(
        &example,
        r#"{"location.when":{"day":""},"location":{"when.day":""}}"#,
    )
    .unwrap();
    let ambiguous = f.run(&[&base[..], &["--bind", "location.when.day=delivery"]].concat());
    assert!(failure(&ambiguous).contains("Ambiguous example path"));
    assert!(ambiguous.stdout.is_empty());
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
        // Progress is best effort. Its delivery must not affect the data stream.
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
    let mut process = GuardedChild::spawn(
        Command::new(env!("CARGO_BIN_EXE_quarry"))
            .args(["convert", "-", "--temp-dir"])
            .arg(f.scratch())
            .arg("--output")
            .arg(&target)
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped()),
    );
    let child = process.child();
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
    let result = process.finish(Instant::now() + Duration::from_secs(4));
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
fn copied_desktop_commands_reproduce_export_bytes_for_files_and_filtered_selections() {
    use quarry_core::json_export::{Control, Format, Kind};
    use quarry_core::{
        CaseSensitivity, FilterOperator, FilterQuery, HeaderMode, OpenOptions, Session,
    };
    use quarry_workbench::{
        DisplayCellCoord, Document, DocumentId, FdBudgetLedger, json_export::Scope,
    };

    let f = Fixture::new();
    let path = f.path("it's orders.csv");
    let data = "id,total,tags,paid,note\n001,12.30,rush|a,true,YES\n002,3.40,b,false,no\n003,7.00,a||c,false,Yes\n004,21.00,d,true,yes\n";
    std::fs::write(&path, data).unwrap();
    let options = OpenOptions {
        header_mode: HeaderMode::FirstRow,
        ..Default::default()
    };
    let mut doc = Document::from_session(Session::open(&path, options).unwrap(), &path);
    doc.index_cache_enabled = false;
    doc.start_indexing().unwrap();
    let deadline = Instant::now() + Duration::from_secs(10);
    while doc.job.is_some() {
        doc.poll().unwrap();
        assert!(Instant::now() < deadline);
        std::thread::yield_now();
    }
    doc.start_filter(FilterQuery::single_with_case(
        4,
        FilterOperator::Equals,
        b"yes".to_vec(),
        CaseSensitivity::Insensitive,
    ))
    .unwrap();
    while doc.filter_job.is_some() || doc.filter_rows_loading() {
        doc.poll_filter().unwrap();
        assert!(Instant::now() < deadline);
        std::thread::yield_now();
    }
    doc.set_cell_range(DisplayCellCoord::new(1, 0), DisplayCellCoord::new(2, 3))
        .unwrap();
    let input = doc
        .json_input(DocumentId::new(1), FdBudgetLedger::default(), None)
        .unwrap();
    for (case, scope) in [Scope::All, Scope::View, Scope::Selection]
        .into_iter()
        .enumerate()
    {
        let i = input.scopes.iter().position(|p| p.scope == scope).unwrap();
        let mut m = input.default_mapping(i);
        m.nest = Some(".".into());
        m.fields[0].key = "order.customer's id".into();
        m.fields[1].kind = Kind::Auto;
        m.fields[2].kind = Kind::List;
        if case != 0 {
            m.fields[3].kind = Kind::Auto;
            if scope == Scope::View {
                m.fields[4].included = false;
            }
            m.format = Format::Ndjson;
            m.indent = 0;
        }
        let cmd = input.command(i, &m, None).unwrap();
        let desktop = f.path(&format!("export-{case}.json"));
        let report = input.scopes[i]
            .source
            .export(&m, &desktop, None, &Control::default())
            .unwrap();
        assert_eq!(report.rows, [4, 3, 2][case]);
        // Only the fixture and the test binary participate. Never resolve an installed CLI.
        let result = Command::new("/bin/sh")
            .current_dir(f.path("."))
            .env(
                "PATH",
                Path::new(env!("CARGO_BIN_EXE_quarry")).parent().unwrap(),
            )
            .args(["-c", &cmd])
            .output()
            .unwrap();
        assert!(
            result.status.success(),
            "{cmd}\n{}",
            String::from_utf8_lossy(&result.stderr)
        );
        assert_eq!(result.stdout, std::fs::read(desktop).unwrap(), "{cmd}");
    }
}

#[cfg(unix)]
#[test]
fn convert_slow_reader_receives_every_parallel_batch_in_order() {
    use std::io::Read;
    use std::os::fd::AsRawFd;
    use std::process::Stdio;
    let f = Fixture::new();
    let path = f.path("rows.csv");
    let mut csv = b"id,note\n".to_vec();
    let note = "record-".repeat(48);
    for id in 0..8_003 {
        writeln!(csv, "{id},{note}").unwrap();
    }
    std::fs::write(&path, csv).unwrap();
    for format in ["json", "ndjson"] {
        let file = f.path(&format!("reference.{format}"));
        let source = text(&path);
        let common = ["convert", &source, "--header", "first-row", "--to", format];
        success(&f.run(&[&common[..], &["--threads", "1", "--output", &text(&file)]].concat()));
        let expected = std::fs::read(file).unwrap();
        assert!(expected.len() > 2 * 1024 * 1024);
        let mut process = GuardedChild::spawn(
            Command::new(env!("CARGO_BIN_EXE_quarry"))
                .args(common)
                .args(["--threads", "4", "--output", "-", "--temp-dir"])
                .arg(f.scratch())
                .stdout(Stdio::piped()),
        );
        // Drain in irregularly sized reads with backpressure across several
        // worker buffer handoffs, including a final partial buffer.
        let deadline = Instant::now() + Duration::from_secs(20);
        let mut pipe = process.child().stdout.take().unwrap();
        let mut fd = libc::pollfd {
            fd: pipe.as_raw_fd(),
            events: libc::POLLIN,
            revents: 0,
        };
        let mut chunk = [0; 16_381];
        let mut actual = Vec::new();
        loop {
            let remaining = deadline
                .saturating_duration_since(Instant::now())
                .as_millis();
            assert!(remaining > 0, "timed out reading {format}");
            // SAFETY: pipe stays open until this loop consumes the final EOF.
            let ready = unsafe { libc::poll(&mut fd, 1, remaining as i32) };
            if ready < 0
                && std::io::Error::last_os_error().kind() == std::io::ErrorKind::Interrupted
            {
                continue;
            }
            assert_eq!(
                ready,
                1,
                "stalled {format} output after {} bytes",
                actual.len()
            );
            let n = pipe.read(&mut chunk).unwrap();
            if n == 0 {
                break;
            }
            actual.extend_from_slice(&chunk[..n]);
            assert!(actual.len() <= expected.len(), "extra {format} output");
            std::thread::sleep(Duration::from_micros(100));
        }
        assert!(process.finish(deadline).status.success());
        assert_eq!(actual.len(), expected.len(), "{format}");
        assert!(
            actual == expected,
            "piped {format} differed from a sequential file"
        );
        assert!(f.leftovers().is_empty());
    }
}

#[cfg(unix)]
#[test]
fn convert_observes_the_final_write_error_when_the_reader_is_already_gone() {
    use std::os::fd::OwnedFd;
    use std::os::unix::net::UnixStream;
    let f = Fixture::new();
    let file = f.path("input.csv");
    std::fs::write(&file, "id,name\n01,Ada\n").unwrap();
    for flags in [
        &["--output", "-"][..],
        &["--preview", "1"],
        &["--check"],
        &["--schema"],
        &["--typescript"],
    ] {
        // A single write fits in the first buffer. Its error must surface on flush.
        let (read, write) = UnixStream::pair().unwrap();
        drop(read);
        let result = Command::new(env!("CARGO_BIN_EXE_quarry"))
            .arg("convert")
            .arg(&file)
            .args(["--header", "first-row"])
            .args(flags)
            .stdout(OwnedFd::from(write))
            .output()
            .unwrap();
        let message = failure(&result).to_lowercase();
        assert!(
            message.contains("broken pipe") || message.contains("os error 32"),
            "{flags:?} {message}"
        );
    }
}

#[cfg(unix)]
#[test]
fn convert_reports_compressed_cleanup_failures_after_dropping_the_source() {
    use std::io::Read;
    use std::process::Stdio;
    let f = Fixture::new();
    let path = f.path("orders.csv.gz");
    let mut csv = b"id,name\n".to_vec();
    csv.extend(b"00001,customer\n".repeat(150_000));
    std::fs::write(&path, gzip(&csv)).unwrap();
    let mut child = Command::new(env!("CARGO_BIN_EXE_quarry"))
        .arg("convert")
        .arg(path)
        .args(["--header", "first-row", "--output", "-", "--temp-dir"])
        .arg(f.scratch())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .unwrap();
    // Keep the writer busy until an unrelated file prevents removing the directory.
    child.stdout.as_mut().unwrap().read_exact(&mut [0]).unwrap();
    let private = std::fs::read_dir(f.scratch())
        .unwrap()
        .next()
        .unwrap()
        .unwrap()
        .path();
    let sentinel = private.join("unowned");
    std::fs::write(&sentinel, b"keep").unwrap();
    let result = child.wait_with_output().unwrap();
    assert!(result.status.success());
    assert_eq!(std::fs::read(&sentinel).unwrap(), b"keep");
    assert_eq!(std::fs::read_dir(&private).unwrap().count(), 1);
    let stderr = String::from_utf8_lossy(&result.stderr);
    assert!(
        stderr.contains("warning: Could not remove private working files"),
        "{stderr}"
    );
}

#[cfg(unix)]
#[test]
fn convert_reports_a_late_error_even_when_the_reader_stops_draining_stdout() {
    use std::process::Stdio;
    let f = Fixture::new();
    let path = f.path("late.csv.gz");
    let mut csv = b"id,amount\n".to_vec();
    // The first 512 KiB can still be held by the writer when the next
    // (partial) buffer encounters a bad row. Never drain the read end.
    csv.extend(b"00001,0\n".repeat(22_500));
    csv.extend(b"00002,bad\n");
    std::fs::write(&path, gzip(&csv)).unwrap();
    for threads in ["1", "4"] {
        let process = GuardedChild::spawn(
            Command::new(env!("CARGO_BIN_EXE_quarry"))
                .arg("convert")
                .arg(&path)
                .args([
                    "--header",
                    "first-row",
                    "--type",
                    "amount=number",
                    "--to",
                    "ndjson",
                    "--threads",
                    threads,
                    "--output",
                    "-",
                    "--temp-dir",
                ])
                .arg(f.scratch())
                .stdout(Stdio::piped())
                .stderr(Stdio::piped()),
        );
        let deadline = Instant::now() + Duration::from_secs(5);
        let error = failure(&process.finish(deadline));
        assert!(
            error.contains("row 22501, column 2") && error.contains("number"),
            "{error}"
        );
        assert!(f.leftovers().is_empty());
    }
}

#[cfg(unix)]
#[test]
fn convert_interrupt_with_a_stalled_output_pipe_cleans_private_input() {
    check_interrupted_output(None);
}

#[cfg(any(target_os = "linux", target_os = "macos"))]
#[test]
fn convert_interrupt_with_a_paused_terminal_cleans_private_input() {
    use std::os::fd::{FromRawFd, OwnedFd};
    let (mut master, mut slave) = (-1, -1);
    // SAFETY: both fd outputs have storage. Null optional arguments select
    // default terminal settings and omit the device name.
    let result = unsafe {
        libc::openpty(
            &mut master,
            &mut slave,
            std::ptr::null_mut(),
            std::ptr::null_mut(),
            std::ptr::null_mut(),
        )
    };
    assert_eq!(result, 0, "{}", std::io::Error::last_os_error());
    // SAFETY: openpty succeeded and returns two newly owned descriptors.
    let pair = unsafe { (OwnedFd::from_raw_fd(master), OwnedFd::from_raw_fd(slave)) };
    check_interrupted_output(Some(pair));
}

#[cfg(unix)]
fn check_interrupted_output(terminal: Option<(std::os::fd::OwnedFd, std::os::fd::OwnedFd)>) {
    use std::os::fd::AsRawFd;
    use std::process::Stdio;
    let f = Fixture::new();
    let path = f.path("orders.csv.gz");
    let mut csv = b"order_id,name\n".to_vec();
    csv.extend(b"00001,customer\n".repeat(150_000));
    std::fs::write(&path, gzip(&csv)).unwrap();
    let (reader, output) = match terminal {
        Some((master, slave)) => (Some(master), Stdio::from(slave)),
        None => (None, Stdio::piped()),
    };
    let mut process = GuardedChild::spawn(
        Command::new(env!("CARGO_BIN_EXE_quarry"))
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
            .stdout(output)
            .stderr(Stdio::piped()),
    );
    let child = process.child();
    // Wait for actual output, then leave the reader open without draining.
    // Closing it early would let even a blocking writer escape via EPIPE.
    let mut fd = libc::pollfd {
        fd: reader.as_ref().map_or_else(
            || child.stdout.as_ref().unwrap().as_raw_fd(),
            AsRawFd::as_raw_fd,
        ),
        events: libc::POLLIN,
        revents: 0,
    };
    // SAFETY: fd is initialized and the pipe or PTY reader is still owned here.
    let ready = unsafe { libc::poll(&mut fd, 1, 10_000) };
    assert!(
        ready == 1 && fd.revents & libc::POLLIN != 0,
        "no data reached the consumer"
    );
    std::thread::sleep(Duration::from_millis(100));
    assert!(!f.leftovers().is_empty());
    // SAFETY: signal only our own live and unreaped child.
    assert_eq!(unsafe { libc::kill(child.id() as i32, libc::SIGINT) }, 0);
    let result = process.finish(Instant::now() + Duration::from_secs(4));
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
