//! The note about encodings to try goes to stderr and never changes what a command reads.

// The shared helpers also serve the compressed and JSON suites.
#[allow(dead_code)]
mod common;

use std::path::Path;
use std::process::{Command, Output};

const LEGACY: &[u8] = b"id,city\n1,Boston\n2,M\xe1laga\n";

fn run(arguments: &[&str], path: &Path) -> (Output, String) {
    let output = Command::new(env!("CARGO_BIN_EXE_quarry"))
        .args(arguments)
        .arg(path)
        .output()
        .unwrap();
    let errors = String::from_utf8(output.stderr.clone()).unwrap();
    (output, errors)
}

#[test]
fn single_file_commands_note_the_encodings_to_try() {
    let fixture = common::Fixture::new();
    let plain = fixture.path("cities.csv");
    std::fs::write(&plain, LEGACY).unwrap();
    let compressed = fixture.path("cities.csv.gz");
    std::fs::write(&compressed, common::gzip(LEGACY)).unwrap();

    for path in [&plain, &compressed] {
        for command in ["open", "inspect"] {
            let (_, errors) = run(&[command], path);
            assert_eq!(errors.matches("note: the input").count(), 1, "{errors}");
            assert!(
                errors.contains("--encoding windows-1252 or --encoding iso-8859-1"),
                "{errors}"
            );
        }
        let (output, errors) = run(&["open", "--encoding", "windows-1252"], path);
        assert!(output.status.success());
        assert!(!errors.contains("note:"), "{errors}");
    }
}

#[test]
fn inspect_names_the_encoding_of_a_file_that_open_rejects() {
    let fixture = common::Fixture::new();
    let path = fixture.path("quoted.csv");
    let text: Vec<u8> = "id,city\n1,\"Bonn, West\"\n"
        .encode_utf16()
        .flat_map(u16::to_le_bytes)
        .collect();
    std::fs::write(&path, text).unwrap();
    for command in ["open", "inspect"] {
        let (_, errors) = run(&[command], &path);
        assert!(
            errors.contains("--encoding utf-16le"),
            "{command}: {errors}"
        );
    }
}

#[test]
fn the_note_leaves_the_output_alone() {
    let fixture = common::Fixture::new();
    let source = fixture.path("cities.csv");
    std::fs::write(&source, LEGACY).unwrap();
    let copy = fixture.path("sorted.csv");
    let output = Command::new(env!("CARGO_BIN_EXE_quarry"))
        .arg("sort-save-as")
        .arg(&source)
        .arg(&copy)
        .args(["--column", "1", "--order", "asc"])
        .output()
        .unwrap();
    let errors = String::from_utf8_lossy(&output.stderr).into_owned();
    assert!(errors.contains("Suggested from sample"), "{errors}");
    assert!(output.status.success(), "{errors}");
    assert_eq!(std::fs::read(&copy).unwrap(), LEGACY);
    assert_eq!(std::fs::read(&source).unwrap(), LEGACY);
}

#[test]
fn utf16_without_a_mark_names_an_option_that_works() {
    let fixture = common::Fixture::new();
    let path = fixture.path("wide.csv");
    let text: Vec<u8> = "id,city\n1,Málaga\n2,Łódź\n"
        .encode_utf16()
        .flat_map(u16::to_le_bytes)
        .collect();
    std::fs::write(&path, text).unwrap();
    let (_, errors) = run(&["open"], &path);
    assert!(errors.contains("add --encoding utf-16le."), "{errors}");
    let (output, _) = run(&["open", "--encoding", "utf-16le"], &path);
    assert!(output.status.success());
    assert!(String::from_utf8_lossy(&output.stdout).contains("Łódź"));
}
