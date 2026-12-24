//! Saved format profiles through the real CLI, with a private settings folder per test.

// The shared helpers also serve the compressed and JSON suites.
#[allow(dead_code)]
mod common;

use common::*;
use std::path::PathBuf;
use std::process::{Command, Output};

/// Two preamble rows, a header, semicolons and Windows-1252 text. "Total, all" has a comma,
/// so automatic detection cannot be right by accident.
const BANK: &[u8] = b"Bank export;;\nTotal, all;;\nName;City;Amount\nM\xfcller;K\xf6ln;10\nAda;Bonn;9\nZo\xeb;K\xf6ln;7\nAda;Bonn;9\n";
const BANK_HEAD: &[u8] = b"Bank export;;\nTotal, all;;\nName;City;Amount\n";

struct Profiles {
    fixture: Fixture,
    source: String,
}

impl Profiles {
    fn new() -> Self {
        let fixture = Fixture::new();
        let source = fixture.path("bank.csv");
        std::fs::write(&source, BANK).unwrap();
        Self {
            source: text(&source),
            fixture,
        }
    }

    fn with_bank() -> Self {
        let profiles = Self::new();
        success(&profiles.run(&[
            "format-profile",
            "save",
            "Bank export",
            "--delimiter",
            ";",
            "--header",
            "first-row",
            "--header-offset",
            "2",
            "--encoding",
            "windows1252",
        ]));
        profiles
    }

    fn folder(&self) -> PathBuf {
        self.fixture.path("config/quarry/formats")
    }

    fn output(&self, name: &str) -> String {
        text(&self.fixture.path(name))
    }

    fn run(&self, args: &[&str]) -> Output {
        Command::new(env!("CARGO_BIN_EXE_quarry"))
            .args(args)
            .env("HOME", self.fixture.path("home"))
            .env("XDG_CONFIG_HOME", self.fixture.path("config"))
            .env("APPDATA", self.fixture.path("config"))
            .env("TMPDIR", self.fixture.scratch())
            .output()
            .unwrap()
    }

    /// Runs `command FILE --format-profile "Bank export"` followed by `rest`.
    fn bank(&self, command: &str, rest: &[&str]) -> Output {
        let mut args = vec![
            command,
            self.source.as_str(),
            "--format-profile",
            "Bank export",
        ];
        args.extend(rest);
        self.run(&args)
    }
}

#[test]
fn profiles_are_saved_listed_shown_replaced_and_deleted() {
    let p = Profiles::with_bank();
    let line = "Bank export: delimiter ;, header first-row, header offset 2, encoding windows1252";
    assert_eq!(success(&p.run(&["format-profile", "list"])).trim(), line);
    assert_eq!(
        success(&p.run(&["format-profile", "show", "Bank export"])).trim(),
        line
    );
    assert_eq!(
        std::fs::read_to_string(p.folder().join("Bank export.toml")).unwrap(),
        "# Quarry format profile. Settings left out are detected automatically.\nversion = 1\ndelimiter = \";\"\nheader = \"first-row\"\nheader_offset = 2\nencoding = \"windows1252\"\n"
    );

    let save = [
        "format-profile",
        "save",
        "bank export",
        "--delimiter",
        "tab",
    ];
    let refused = failure(&p.run(&save));
    assert!(refused.contains("already exists"), "{refused}");
    assert!(refused.contains("--replace"), "{refused}");
    assert_eq!(success(&p.run(&["format-profile", "list"])).trim(), line);
    success(&p.run(&[&save[..], &["--replace"]].concat()));
    assert_eq!(
        success(&p.run(&["format-profile", "list"])).trim(),
        "Bank export: delimiter tab, header auto, header offset 0, encoding auto"
    );

    success(&p.run(&["format-profile", "delete", "Bank export"]));
    assert!(success(&p.run(&["format-profile", "list"])).starts_with("No format profiles in "));
    assert!(
        failure(&p.run(&["format-profile", "delete", "Bank export"]))
            .contains("No format profile named")
    );
}

#[test]
fn a_profile_can_start_from_another_one() {
    let p = Profiles::with_bank();
    let copied = success(&p.run(&[
        "format-profile",
        "save",
        "Bank tab",
        "--format-profile",
        "Bank export",
        "--delimiter",
        "tab",
    ]));
    assert_eq!(
        copied.trim(),
        "Bank tab: delimiter tab, header first-row, header offset 2, encoding windows1252"
    );
    let empty = failure(&p.run(&["format-profile", "save", "Nothing"]));
    assert!(empty.contains("at least one setting"), "{empty}");
}

#[test]
fn broken_and_missing_profiles_stop_before_anything_is_written() {
    let p = Profiles::with_bank();
    std::fs::write(
        p.folder().join("typo.toml"),
        "version = 1\ndelimeter = \";\"\n",
    )
    .unwrap();
    let listed = p.run(&["format-profile", "list"]);
    assert!(String::from_utf8_lossy(&listed.stdout).contains("Bank export: "));
    let error = failure(&listed);
    assert!(
        error.contains("typo.toml line 2: unknown setting `delimeter`"),
        "{error}"
    );

    let output = p.output("never.csv");
    for (name, expected) in [
        ("typo", "unknown setting"),
        ("missing", "No format profile named \"missing\""),
        ("../Bank export", "Profile names use"),
        ("/tmp/bank.toml", "Profile names use"),
    ] {
        let error = failure(&p.run(&[
            "convert-utf8",
            &p.source,
            "--output",
            &output,
            "--format-profile",
            name,
        ]));
        assert!(error.contains(expected), "{name}: {error}");
        assert!(!p.fixture.path("never.csv").exists());
    }
}

#[test]
fn a_profile_named_like_the_file_is_never_applied_by_itself() {
    let p = Profiles::new();
    success(&p.run(&["format-profile", "save", "bank", "--delimiter", "|"]));
    let opened = success(&p.run(&["open", &p.source, "--encoding", "windows1252"]));
    assert!(!opened.contains("Detected delimiter: |"), "{opened}");
}

#[test]
fn explicit_options_override_single_profile_settings() {
    let p = Profiles::with_bank();
    let opened = success(&p.bank("open", &[]));
    assert!(opened.contains("Detected delimiter: ;"), "{opened}");
    assert!(opened.contains("Encoding: Windows-1252"), "{opened}");
    assert!(opened.contains("Detected header: yes"), "{opened}");

    let overridden = success(&p.bank("open", &["--delimiter", ",", "--header", "none"]));
    assert!(overridden.contains("Detected delimiter: ,"), "{overridden}");
    assert!(overridden.contains("Detected header: no"), "{overridden}");
    assert!(
        overridden.contains("Encoding: Windows-1252"),
        "{overridden}"
    );

    // The order on the command line does not matter.
    let first = success(&p.run(&[
        "open",
        "--encoding",
        "latin1",
        "--format-profile",
        "Bank export",
        &p.source,
    ]));
    assert!(first.contains("Encoding: ISO-8859-1"), "{first}");
    assert!(first.contains("Detected delimiter: ;"), "{first}");
}

#[test]
fn reading_commands_count_data_rows_after_the_preamble() {
    let p = Profiles::with_bank();
    let found = success(&p.bank("search", &["--query", "Bonn"]));
    assert!(found.contains("Match: data row 2, column 2"), "{found}");
    // Starting below the first match finds the next one.
    let next = success(&p.bank("search", &["--query", "Bonn", "--start-row", "3"]));
    assert!(next.contains("Match: data row 4, column 2"), "{next}");

    let filtered = success(&p.bank("filter", &["--where", "City == \"Köln\" AND Amount < 9"]));
    assert!(
        filtered.contains("First match: ordinal 1, data row 3"),
        "{filtered}"
    );
    success(&p.bank("viewport", &["--iterations", "2", "--rows", "2"]));

    let json = success(&p.bank(
        "convert",
        &["--to", "ndjson", "--limit", "1", "--output", "-"],
    ));
    assert_eq!(
        json.trim(),
        r#"{"Name":"Müller","City":"Köln","Amount":"10"}"#
    );
}

#[test]
fn writing_commands_keep_the_preamble_and_encoding() {
    let p = Profiles::with_bank();
    let run = |command: &str, name: &str, rest: &[&str]| {
        let output = p.output(name);
        let mut args = rest.to_vec();
        if command == "sort-save-as" {
            args.insert(0, &output);
        } else {
            args.extend(["--output", &output]);
        }
        success(&p.bank(command, &args));
        std::fs::read(&output).unwrap()
    };
    let with_head = |rows: &[u8]| [BANK_HEAD, rows].concat();

    assert_eq!(
        run(
            "sort-save-as",
            "sorted.csv",
            &["--column", "3", "--order", "asc", "--mode", "number"]
        ),
        with_head(b"Zo\xeb;K\xf6ln;7\nAda;Bonn;9\nAda;Bonn;9\nM\xfcller;K\xf6ln;10\n")
    );
    assert_eq!(
        run("sort-save-as", "reversed.csv", &["--mode", "reverse"]),
        with_head(b"Ada;Bonn;9\nZo\xeb;K\xf6ln;7\nAda;Bonn;9\nM\xfcller;K\xf6ln;10\n")
    );
    assert_eq!(
        run("edit-save-as", "edited.csv", &["--edit", "2", "1", "Eve"]),
        with_head(b"M\xfcller;K\xf6ln;10\nEve;Bonn;9\nZo\xeb;K\xf6ln;7\nAda;Bonn;9\n")
    );
    assert_eq!(
        run("duplicates", "unique.csv", &["--all-fields"]),
        with_head(b"M\xfcller;K\xf6ln;10\nAda;Bonn;9\nZo\xeb;K\xf6ln;7\n")
    );
    assert_eq!(
        run(
            "replace-all-save-as",
            "replaced.csv",
            &["--query", "Bonn", "--replacement", "Mainz"]
        ),
        with_head(b"M\xfcller;K\xf6ln;10\nAda;Mainz;9\nZo\xeb;K\xf6ln;7\nAda;Mainz;9\n")
    );
    let exported = run("export", "filtered.csv", &["--where", "Name == \"Ada\""]);
    assert!(exported.ends_with(b"Name;City;Amount\nAda;Bonn;9\nAda;Bonn;9\n"));

    let utf8 = String::from_utf8(run("convert-utf8", "utf8.csv", &[])).unwrap();
    assert!(utf8.starts_with("Bank export;;\nTotal, all;;\nName;City;Amount\nMüller;Köln;10\n"));

    let joined = run(
        "transform-save-as",
        "joined.csv",
        &["--join", "1,2", " ", "--output-header", "Who"],
    );
    let joined: Vec<_> = joined.split(|b| *b == b'\n').collect();
    assert_eq!(joined[2], b"Who;Amount");
    assert_eq!(joined[3], b"M\xfcller K\xf6ln;10");

    // None of these commands changes its source.
    assert_eq!(std::fs::read(&p.source).unwrap(), BANK);
}

#[test]
fn commands_that_cannot_skip_a_preamble_say_so() {
    let p = Profiles::with_bank();
    let refused = failure(&p.bank("inspect", &[]));
    assert!(
        refused.contains("inspect cannot skip preamble rows"),
        "{refused}"
    );
    let inspected = success(&p.bank("inspect", &["--header-offset", "0"]));
    assert!(inspected.contains("Encoding: Windows-1252"), "{inspected}");
    assert!(inspected.contains("Delimiter: ';'"), "{inspected}");

    let refused = failure(&p.bank("combine", &[&p.source]));
    assert!(
        refused.contains("combine cannot skip preamble rows"),
        "{refused}"
    );

    let (a, b) = (p.output("a.csv"), p.output("b.csv"));
    std::fs::write(&a, b"x;y\n1;\xe4\n").unwrap();
    std::fs::write(&b, b"x;y\n2;\xf6\n").unwrap();
    let output = p.output("combined.csv");
    success(&p.run(&[
        "combine",
        &a,
        &b,
        "--format-profile",
        "Bank export",
        "--header-offset",
        "0",
        "--output",
        &output,
    ]));
    assert_eq!(std::fs::read(&output).unwrap(), b"x;y\n1;\xe4\n2;\xf6\n");
}

#[test]
fn compressed_files_use_profiles_too() {
    let p = Profiles::with_bank();
    let source = p.output("bank.csv.gz");
    std::fs::write(&source, gzip(BANK)).unwrap();
    let args = ["--format-profile", "Bank export"];
    let opened = success(&p.run(&[&["open", source.as_str()][..], &args[..]].concat()));
    assert!(opened.contains("Detected delimiter: ;"), "{opened}");
    let found = success(
        &p.run(
            &[
                &["search", source.as_str(), "--query", "Bonn"][..],
                &args[..],
            ]
            .concat(),
        ),
    );
    assert!(found.contains("Match: data row 2, column 2"), "{found}");
}

#[test]
fn compressed_filters_read_column_names_below_the_preamble() {
    let p = Profiles::with_bank();
    // The preamble names the same columns the other way round.
    let rows = "City,Name\nName,City\nParis,London\nAlice,Paris\n";
    for (name, bytes) in [
        ("swap.csv", rows.as_bytes().to_vec()),
        ("swap.csv.gz", gzip(rows.as_bytes())),
        ("swap.csv.zst", zstd_bytes(rows.as_bytes(), true)),
    ] {
        let source = p.output(name);
        std::fs::write(&source, bytes).unwrap();
        let format = ["--header", "first-row", "--header-offset", "1"];
        let filter = ["--where", "City == \"Paris\""];
        let output = p.output(&format!("{name}.out.csv"));
        let args = [
            &["export", source.as_str(), "--output", output.as_str()][..],
            &format[..],
            &filter[..],
        ]
        .concat();
        success(&p.run(&args));
        let exported = std::fs::read_to_string(&output).unwrap();
        assert!(
            exported.ends_with("Name,City\nAlice,Paris\n"),
            "{name}: {exported}"
        );
        assert!(!exported.contains("London"), "{name}: {exported}");

        let args = [
            &[
                "convert",
                source.as_str(),
                "--to",
                "ndjson",
                "--output",
                "-",
            ][..],
            &format[..],
            &filter[..],
        ]
        .concat();
        assert_eq!(
            success(&p.run(&args)).trim(),
            r#"{"Name":"Alice","City":"Paris"}"#,
            "{name}"
        );
    }
}

#[test]
fn a_file_shorter_than_its_preamble_fails_without_an_output() {
    let p = Profiles::new();
    let source = p.output("short.csv");
    std::fs::write(&source, "Report metadata\n").unwrap();
    let output = p.output("out.csv");
    let format = [
        "--delimiter",
        ",",
        "--header",
        "none",
        "--header-offset",
        "2",
    ];
    for command in [
        &["sort-save-as", &source, &output, "--mode", "reverse"][..],
        &["duplicates", &source, "--all-fields", "--output", &output][..],
    ] {
        let error = failure(&p.run(&[command, &format[..]].concat()));
        assert!(
            error.contains("the file ends after row 1, inside its 2 preamble and header rows"),
            "{error}"
        );
        assert!(!p.fixture.path("out.csv").exists(), "{command:?}");
    }
}

#[test]
fn wrong_format_settings_fail_before_standard_input_is_read() {
    let p = Profiles::new();
    success(&p.run(&[
        "format-profile",
        "save",
        "Sixteen",
        "--header",
        "none",
        "--header-offset",
        "16",
    ]));
    fails_with_open_input(
        &p,
        &["--format-profile", "Missing"],
        "No format profile named",
    );
    // Each setting is valid alone, but a header row leaves room for 15 preamble rows.
    fails_with_open_input(
        &p,
        &["--format-profile", "Sixteen", "--header", "first-row"],
        "at most 15 with a header row",
    );
}

fn fails_with_open_input(p: &Profiles, options: &[&str], expected: &str) {
    let mut child = Command::new(env!("CARGO_BIN_EXE_quarry"))
        .args(["convert", "-", "--to", "ndjson", "--output", "-"])
        .args(options)
        .env("HOME", p.fixture.path("home"))
        .env("XDG_CONFIG_HOME", p.fixture.path("config"))
        .env("APPDATA", p.fixture.path("config"))
        .stdin(std::process::Stdio::piped())
        .stdout(std::process::Stdio::piped())
        .stderr(std::process::Stdio::piped())
        .spawn()
        .unwrap();
    // Keep the pipe open. The command has to end without waiting for its end.
    let stdin = child.stdin.take();
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(20);
    while child.try_wait().unwrap().is_none() {
        if std::time::Instant::now() > deadline {
            child.kill().unwrap();
            panic!("quarry waited for standard input");
        }
        std::thread::sleep(std::time::Duration::from_millis(10));
    }
    drop(stdin);
    let error = failure(&child.wait_with_output().unwrap());
    assert!(error.contains(expected), "{error}");
}

#[test]
fn a_wide_preamble_does_not_limit_an_automatic_split() {
    let p = Profiles::new();
    let source = p.output("wide.csv");
    let wide = ",".repeat(65_535);
    std::fs::write(&source, format!("{wide}\nkey,n\na|b,1\n")).unwrap();
    let output = p.output("split.csv");
    success(&p.run(&[
        "transform-save-as",
        &source,
        "--output",
        &output,
        "--split-auto",
        "1",
        "|",
        "--delimiter",
        ",",
        "--header",
        "first-row",
        "--header-offset",
        "1",
    ]));
    let written = std::fs::read_to_string(&output).unwrap();
    assert!(written.starts_with(&wide));
    assert!(written.ends_with("\na,b,1\n"));
}
