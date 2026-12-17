use super::*;
use crate::{FilterEdits, FilterOperator, FilterQuery, HeaderMode, IndexConfig, OpenOptions};
use std::fmt::Write as _;
use std::fs;
use std::io::{self, Write};
use std::sync::Arc;
use tempfile::TempDir;

fn input(data: &[u8], header: bool) -> (TempDir, Source, Mapping) {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("input.csv");
    fs::write(&path, data).unwrap();
    let session = Arc::new(
        Session::open(
            path,
            OpenOptions {
                delimiter: Some(b','),
                header_mode: if header {
                    HeaderMode::FirstRow
                } else {
                    HeaderMode::NoHeader
                },
                ..Default::default()
            },
        )
        .unwrap(),
    );
    let index = Arc::new(
        session
            .start_indexing(IndexConfig::default())
            .unwrap()
            .wait()
            .unwrap(),
    );
    let width = index.maximum_width();
    let mapping = Mapping::new(&headers_for_session(&session, width).unwrap(), 0..width);
    let source = Source::new(session, index, width).unwrap();
    (dir, source, mapping)
}

fn render(source: &Source, mapping: &Mapping) -> String {
    let mut out = Vec::new();
    let control = Control::default();
    let report = source.write_to(mapping, &mut out, &control).unwrap();
    assert_eq!(report.rows, source.row_count());
    assert_eq!(report.bytes, out.len() as u64);
    assert_eq!(control.progress(), report);
    assert_eq!(source.check(mapping, &Control::default()).unwrap(), report);
    String::from_utf8(out).unwrap()
}

#[test]
fn stdin_capture_checks_closed_files_including_windows_write_times() {
    let dir = tempfile::tempdir().unwrap();
    // Exercise both a buffered final write and a capture spanning several writes.
    for size in [37, 800_001] {
        let bytes = vec![b'x'; size];
        let capture =
            StreamInput::capture(bytes.as_slice(), dir.path(), Some(size as u64)).unwrap();
        assert_eq!(fs::read(capture.path()).unwrap(), bytes);
        capture.cleanup().unwrap();
        assert!(fs::read_dir(dir.path()).unwrap().next().is_none());
    }
}

#[test]
fn cancelled_preset_does_not_publish_or_leave_staging_files() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("cancelled.json");
    let headers = [Some("id".to_owned())];
    let mapping = Mapping::new(&headers, [0]);
    let control = Control::default();
    control.cancel();
    let result = mapping.save_profile_with_control(&path, &headers, &control);
    assert!(!path.exists() && fs::read_dir(dir.path()).unwrap().next().is_none());
    assert!(result.unwrap_err().contains("cancelled"));
    mapping.save_profile(&path, &headers).unwrap();
    assert_eq!(
        fs::read_to_string(path).unwrap(),
        mapping.profile_json(&headers).unwrap()
    );
}

#[test]
fn depth_counts_empty_containers_and_allows_a_scalar_at_the_limit() {
    for (open, close, empty) in [("[", "]", "[]"), ("{\"k\":", "}", "{}")] {
        for (levels, leaf, ok) in [(64, "0", true), (63, empty, true), (64, empty, false)] {
            let text = format!("{}{leaf}{}", open.repeat(levels), close.repeat(levels));
            let result = syntax::embedded(&mut String::new(), &text, false);
            assert_eq!(result.is_ok(), ok, "{text}: {result:?}");
        }
    }
}

#[test]
fn example_numbers_only_supply_type_hints_even_inside_arrays() {
    let (_d, source, m) = input(b"amount,items\n42,[1]\n", true);
    let headers = ["amount", "items"].map(|s| Some(s.to_string()));
    let parse = |text| source.match_example(&m, &headers, text, &Control::default());
    let ex = parse(r#"{"amount":1e400,"items":[{"value":-1e999}]}"#).unwrap();
    assert_eq!(
        render(&source, &ex.apply(&m, 2).unwrap()),
        "[{\"amount\":42,\"items\":[1]}]\n"
    );
    for invalid in [
        r#"{"amount":1e}"#,
        r#"{"items":[1e+]}"#,
        r#"{"amount":Infinity}"#,
    ] {
        assert!(parse(invalid).is_err());
    }
    assert!(syntax::embedded(&mut String::new(), "[1e400]", false).is_err());
}

#[test]
fn nesting_separator_ignores_children_of_a_whole_cell_binding() {
    let (_d, source, m) = input(b"payload,user\n{},Ada\n", true);
    let headers = ["payload", "user"].map(|s| Some(s.to_string()));
    let text = r#"{"payload":{"./|→⁄›":0},"customer":{"name":""}}"#;
    let ex = source
        .match_example_with_bindings(
            &m,
            &headers,
            text,
            &[("payload", 0), ("customer.name", 1)],
            &Control::default(),
        )
        .unwrap();
    assert_eq!(ex.fields[1].key, "customer.name");
    assert_eq!(
        render(&source, &ex.apply(&m, 2).unwrap()),
        "[{\"payload\":{},\"customer\":{\"name\":\"Ada\"}}]\n"
    );
}

#[test]
fn displayed_paths_round_trip_after_a_whole_cell_hides_conflicting_separators() {
    let (_d, source, m) = input(b"payload,literal,nested\n{},one,two\n", true);
    let headers = ["payload", "literal", "nested"].map(|s| Some(s.to_string()));
    let text = r#"{"payload":{"field./|→⁄›":0},"person.name":"","person":{"name":""}}"#;
    let control = Control::default();
    let shown = source.match_example(&m, &headers, text, &control).unwrap();
    assert_eq!(shown.fields[2].key, "person/name");
    for explicit in [false, true] {
        let mut bindings = vec![("person.name", 1), ("person/name", 2)];
        if explicit {
            bindings.push(("payload", 0));
        }
        let ex = source
            .match_example_with_bindings(&m, &headers, text, &bindings, &control)
            .unwrap();
        assert_eq!(
            render(&source, &ex.apply(&m, 3).unwrap()),
            "[{\"payload\":{},\"person.name\":\"one\",\"person\":{\"name\":\"two\"}}]\n"
        );
    }
}

#[test]
fn repair_retries_a_suffix_that_creates_a_nested_path() {
    for sep in ["a_2", "a_"] {
        let headers = ["a", "a", "a_4"].map(|s| Some(s.to_string()));
        let mut m = Mapping::new(&headers, 0..2);
        m.nest = Some(sep.into());
        assert_eq!(m.repair_keys(), 1, "{sep}");
        if sep == "a_2" {
            assert_eq!(m.fields[1].key, "a_3");
        }
        assert!(!m.fields[1].key.contains(sep));
        m.validate(3).unwrap();
        assert_eq!(m.repair_keys(), 0);
    }
}

#[test]
fn acronyms_in_identifier_headers_protect_strings_only_on_word_boundaries() {
    let (_d, source, mut m) = input(
        b"customerIDNumber,customerId,paid,valid,SKUCode\n42,42,true,2,111\n",
        true,
    );
    let headers = m
        .fields
        .iter()
        .map(|f| Some(f.key.clone()))
        .collect::<Vec<_>>();
    source
        .suggest_types(&m, &headers, &Control::default())
        .unwrap()
        .apply(&mut m, |_| true);
    assert_eq!(
        render(&source, &m),
        "[{\"customerIDNumber\":\"42\",\"customerId\":\"42\",\"paid\":true,\"valid\":2,\"SKUCode\":\"111\"}]\n"
    );
}

#[test]
fn strings_first_escape_all_control_bytes_and_preserve_utf8() {
    let (_d, s, m) = input(
        "id,price,zip,x\r\n007,20.00,00110,\"line1\r\n雪\"\"😎\\\u{0}\t\u{1f}\"\r\n".as_bytes(),
        true,
    );
    let expected =
        r#"[{"id":"007","price":"20.00","zip":"00110","x":"line1\r\n雪\"😎\\\u0000\t\u001f"}]"#;
    assert_eq!(render(&s, &m), format!("{expected}\n"));
    let control_bytes: String = (0..32).map(char::from).collect();
    let mut quoted = String::new();
    syntax::quote(&mut quoted, &control_bytes);
    assert_eq!(
        syntax::Cursor::new(&quoted).string().unwrap(),
        control_bytes
    );
    assert!(quoted.bytes().all(|b| b >= 32));
}

#[test]
fn hash_headers_are_names_unless_they_specify_a_position() {
    let headers = ["#id", "#", "#2", "#id", "#0", "#8"].map(|s| Some(s.to_owned()));
    assert_eq!(resolve_column(&headers, "#"), Ok(1));
    assert_eq!(resolve_column(&headers[..3], "#id"), Ok(0));
    assert!(
        resolve_column(&headers, "#id")
            .unwrap_err()
            .contains("Ambiguous")
    );
    assert_eq!(resolve_column(&headers, "#2"), Ok(1));
    assert_eq!(resolve_column(&headers, "#3"), Ok(2));
    assert!(resolve_column(&headers, "#0").is_err());
    assert!(resolve_column(&headers, "#8").is_err());
}

#[test]
fn overflowing_numbers_stay_text_in_auto_and_fail_in_numeric_and_embedded_fields() {
    for value in [
        "1e309",
        "-1e309",
        "1.7976931348623159e308",
        &"9".repeat(309),
    ] {
        let (_d, s, mut m) = input(format!("v\n{value}\n").as_bytes(), true);
        m.fields[0].kind = Kind::Auto;
        assert_eq!(render(&s, &m), format!("[{{\"v\":\"{value}\"}}]\n"));
        for kind in [Kind::Number, Kind::Json] {
            m.fields[0].kind = kind;
            let error = s.check(&m, &Control::default()).unwrap_err();
            assert!(error.contains("range") && !error.contains(value), "{error}");
        }
    }
    for value in ["[1e400]", r#"{"a":-1e999}"#] {
        assert!(syntax::embedded(&mut String::new(), value, false).is_err());
    }
    for value in [
        "1.7976931348623157e308",
        "0.001e311",
        "0e9999999999999999999",
        "-1.00e-10",
    ] {
        let mut out = String::new();
        syntax::embedded(&mut out, value, false).unwrap();
        assert_eq!(out, value);
    }
}

#[test]
fn typed_safe_integers_and_auto_preserve_number_spelling() {
    let (_d, s, mut m) = input(
        b"code,id,total,paid,active\n007,18446744073709551616,2.3500e-10,true,FALSE\n",
        true,
    );
    for f in &mut m.fields {
        f.kind = Kind::Auto;
    }
    m.fields[4].kind = Kind::Boolean;
    assert_eq!(
        render(&s, &m).trim(),
        r#"[{"code":"007","id":18446744073709551616,"total":2.3500e-10,"paid":true,"active":false}]"#
    );
    m.safe_integers = true;
    assert!(render(&s, &m).contains(r#""id":"18446744073709551616""#));
    m.fields[1].kind = Kind::Integer;
    assert!(
        s.check(&m, &Control::default())
            .unwrap_err()
            .contains("safe range")
    );
    for (value, safe) in [
        ("9007199254740991", true),
        ("-9007199254740992", false),
        ("10000000000000000", false),
    ] {
        assert_eq!(syntax::js_safe_integer(value), safe);
    }
    for value in ["NaN", "Infinity", "-Infinity", "+Infinity"] {
        let (_d, s, mut m) = input(format!("x\n{value}\n").as_bytes(), true);
        m.fields[0].kind = Kind::Auto;
        assert!(
            s.check(&m, &Control::default())
                .unwrap_err()
                .contains("non-finite")
        );
        m.fields[0].kind = Kind::Number;
        assert!(s.check(&m, &Control::default()).is_err());
    }
    for value in ["1e", "1.", "-", "-.2", "+2", "010", "true", " -1", "34\n"] {
        assert!(!syntax::number(value));
    }
}

#[test]
fn raw_json_validates_unicode_duplicates_depth_and_trailing_content() {
    let raw = " {\n \"ok\" : [null, true, false, 10000000000000000999,\"\\uD83D\\uDE00\"] \n} \t";
    let mut out = String::new();
    syntax::embedded(&mut out, raw, false).unwrap();
    assert_eq!(
        out,
        r#"{"ok":[null,true,false,10000000000000000999,"\uD83D\uDE00"]}"#
    );
    for bad in [
        r#"{"x":1,"\u0078":2}"#,
        r#""\uD800""#,
        r#""\uDC00""#,
        r#""\uDC00\uDEAD""#,
        "true false",
        "[1,]",
        " {\"a\": 1, }",
        r#"{"a": 00}"#,
        "\\u",
        "[NaN]",
        "∞",
        "1e+",
        "\"\n\"",
        "nullx",
    ] {
        assert!(
            syntax::embedded(&mut String::new(), bad, false).is_err(),
            "accepted {bad}"
        );
    }
    assert!(
        syntax::embedded(
            &mut out,
            &format!("{}0{}", "[".repeat(66), "]".repeat(66)),
            false
        )
        .is_err()
    );
}

#[test]
fn nested_objects_omit_empty_parents_and_split_literal_lists() {
    let (_d,s,mut m) = input(b"user.First Name,tags,user.region.code,meta\nSky,red||blue,007,\"{\"\"x\"\":\n2}\"\n,NA,,null\n",true);
    m.nest = Some(".".into());
    m.key_style = KeyStyle::Camel;
    m.empty = Empty::Omit;
    m.null_values.push("NA".into());
    m.fields[1].kind = Kind::List;
    m.fields[3].kind = Kind::Json;
    m.format = Format::Ndjson;
    let out = render(&s, &m);
    assert_eq!(
        out,
        concat!(
            r#"{"user":{"firstName":"Sky","region":{"code":"007"}},"tags":["red","","blue"],"meta":{"x":2}}"#,
            "\n",
            r#"{"tags":null,"meta":null}"#,
            "\n"
        )
    );
    assert_eq!(
        s.preview(&m, 1, &Control::default()).unwrap(),
        format!("{}\n", out.lines().next().unwrap())
    );
}

#[test]
fn header_problems_are_explicit_and_array_positions_cannot_shift() {
    let (_d, s, mut m) = input(b"id,id,,id_2,column_3\n1,2,3,4,5\n", true);
    assert!(m.validate(5).is_err());
    m.repair_keys();
    assert_eq!(
        render(&s, &m).trim(),
        r#"[{"id":"1","id_3":"2","column_3_2":"3","id_2":"4","column_3":"5"}]"#
    );
    for (first, last) in [
        ("user", "user.id"),
        ("user.id", "user"),
        (".id", "age"),
        ("name..first", "ok"),
        ("First Name", "firstName"),
    ] {
        m.fields[0].key = first.into();
        m.fields[1].key = last.into();
        m.key_style = KeyStyle::Snake;
        m.nest = Some(".".into());
        assert!(m.validate(5).is_err());
    }
    m.shape = Shape::Arrays;
    assert_eq!(render(&s, &m).trim(), r#"[["1","2","3","4","5"]]"#);
    m.missing = Missing::Omit;
    assert!(m.validate(5).is_err());
    let (_d, s, mut m) = input(b"007,\n9\n", false);
    assert_eq!(m.shape, Shape::Arrays);
    assert_eq!(render(&s, &m), "[[\"007\",\"\"],[\"9\",null]]\n");
    m.empty = Empty::Null;
    assert_eq!(render(&s, &m), "[[\"007\",null],[\"9\",null]]\n");
}

#[test]
fn keyed_output_requires_unique_present_ids_even_when_id_is_projected_out() {
    let (_d, s, mut m) = input(b"id,n\n007,12\n7,5\n", true);
    m.shape = Shape::Map;
    m.key_column = Some(0);
    m.fields[0].included = false;
    m.fields[1].kind = Kind::Integer;
    m.indent = 2;
    assert_eq!(
        render(&s, &m),
        "{\n  \"007\": {\n    \"n\": 12\n  },\n  \"7\": {\n    \"n\": 5\n  }\n}\n"
    );
    m.format = Format::Ndjson;
    assert!(m.validate(2).is_err());
    m.format = Format::Json;
    for bad in ["007,1\n007,2\n", ",1\n", "NULL,1\n"] {
        let (dir, s, _) = input(format!("id,n\n{bad}").as_bytes(), true);
        m.null_values = vec!["NULL".into()];
        let mut pipe = vec![];
        assert!(s.write_to(&m, &mut pipe, &Control::default()).is_err());
        assert!(pipe.is_empty());
        assert!(
            s.export(&m, &dir.path().join("out.json"), None, &Control::default())
                .is_err()
        );
        assert_eq!(dir.path().read_dir().unwrap().count(), 1);
    }
}

#[test]
fn filtered_range_uses_physical_edit_coordinates_and_projection_order() {
    let (_d, s, mut m) = input(b"name,flag,num\nA,yes,1\nB,no,2\nC,no,3\nD,yes,4\n", true);
    let mut edits = FilterEdits::default();
    let values = Arc::make_mut(&mut edits);
    values.insert((3, 1), Arc::new(b"yes".to_vec()));
    values.insert((3, 0), Arc::new(b"edited".to_vec()));
    let session = Session::open(
        _d.path().join("input.csv"),
        OpenOptions {
            header_mode: HeaderMode::FirstRow,
            delimiter: Some(b','),
            ..Default::default()
        },
    )
    .unwrap();
    let filter = session
        .start_filter_with_edits(
            FilterQuery::single(1, FilterOperator::Equals, b"yes".to_vec()),
            edits.clone(),
        )
        .unwrap()
        .wait()
        .unwrap();
    let s = s
        .with_edits(edits)
        .filtered(Arc::new(filter))
        .unwrap()
        .range(1, 1)
        .unwrap();
    m.fields.swap(0, 2);
    m.fields[1].included = false;
    assert_eq!(render(&s, &m).trim(), r#"[{"num":"3","name":"edited"}]"#);
    assert!(s.range(1, 1).is_err());
}

#[test]
fn exact_size_and_no_clobber_even_on_late_errors_or_source_change() {
    let (d, s, mut m) = input(b"x,y\n1,abc\n2,def\nthree,secret-value\n", true);
    m.fields[0].kind = Kind::Integer;
    let dest = d.path().join("out.json");
    let control = Control::default();
    assert!(s.preview(&m, 2, &control).is_ok());
    let err = s.export(&m, &dest, None, &control).unwrap_err();
    assert!(
        err.contains("row 3, column 1") && !err.contains("three"),
        "{err}"
    );
    assert_eq!(d.path().read_dir().unwrap().count(), 1);
    m.fields[0].kind = Kind::Text;
    assert!(s.export(&m, &dest, Some(2), &control).is_err());
    assert!(!dest.exists());
    let expected = render(&s, &m);
    s.export(&m, &dest, Some(expected.len() as u64), &control)
        .unwrap();
    assert_eq!(fs::read_to_string(&dest).unwrap(), expected);
    assert!(s.export(&m, &dest, None, &control).is_err());
    assert_eq!(fs::read_to_string(&dest).unwrap(), expected);
    assert!(
        s.export(&m, &d.path().join("compressed.gz"), None, &control)
            .is_err()
    );
    control.cancel();
    assert!(
        s.export(&m, &d.path().join("cancel.json"), None, &control)
            .is_err()
    );
    fs::write(d.path().join("input.csv"), b"changed").unwrap();
    assert!(
        s.export(
            &m,
            &d.path().join("changed.json"),
            None,
            &Control::default()
        )
        .is_err()
    );
    assert_eq!(d.path().read_dir().unwrap().count(), 2);
}

#[test]
fn empty_scope_always_has_valid_framing() {
    let (_d, s, mut m) = input(b"id,name\n", true);
    assert_eq!(render(&s, &m), "[]\n");
    m.indent = 2;
    m.shape = Shape::Map;
    m.key_column = Some(0);
    assert_eq!(render(&s, &m), "{}\n");
    m.shape = Shape::Objects;
    m.indent = 0;
    m.format = Format::Ndjson;
    assert_eq!(render(&s, &m), "");
}

#[test]
fn presets_round_trip_only_settings_and_reject_schema_changes_and_ambiguous_keys() {
    let (d, _s, mut m) = input(b"id,name,tags\n1,secret-value,a|b\n", true);
    let headers = vec![
        Some("id".to_owned()),
        Some("name".to_owned()),
        Some("tags".to_owned()),
    ];
    m.fields[1].key = "profile.name".into();
    m.fields[2].kind = Kind::List;
    m.nest = Some(".".into());
    m.null_values = vec!["\\N".into(), "多字節".into()];
    m.indent = 4;
    let text = m.profile_json(&headers).unwrap();
    assert!(!text.contains("secret-value") && !text.contains("input.csv"));
    let path = d.path().join("preset.json");
    m.save_profile(&path, &headers).unwrap();
    assert_eq!(Mapping::load_profile(&path, &headers).unwrap(), m);
    assert!(m.save_profile(&path, &headers).is_err());
    for bad in [
        text.replace("\"version\": 1", "\"version\": 2"),
        text.replace("\"name\"", "\"last\""),
        text.replace("\"column\": 1", "\"column\": 0"),
        text.replace("\"keyStyle\"", "\"unknown\""),
        text.replace("\"indent\": 4", "\"indent\": 2, \"\\u0069ndent\": 4"),
        format!("{text}true"),
    ] {
        assert!(Mapping::from_profile_json(&bad, &headers).is_err());
    }
}

#[test]
fn parallel_matches_one_worker_across_batch_boundaries_and_oversized_rows() {
    let mut csv = String::from("id,a.b,s\n");
    for i in 0..19003 {
        let value = if i == 8211 {
            "x".repeat(800_000)
        } else {
            "a|b|c".into()
        };
        writeln!(csv, "{i},é,{value}").unwrap();
    }
    let (_d, s, mut m) = input(csv.as_bytes(), true);
    m.fields[0].kind = Kind::Integer;
    m.fields[2].kind = Kind::List;
    m.nest = Some(".".into());
    m.indent = 2;
    let parallel = s.clone().with_threads(Some(4));
    assert_eq!(
        render(&parallel, &m),
        render(&s.clone().with_threads(Some(1)), &m)
    );
    m.format = Format::Ndjson;
    m.indent = 0;
    let out = render(&parallel, &m);
    for (i, line) in out.lines().enumerate() {
        assert!(line.starts_with(&format!("{{\"id\":{i},")));
    }
    assert!(
        s.range(8211, 1)
            .unwrap()
            .preview(&m, 1, &Control::default())
            .is_err()
    );
    struct Stop(Control);
    impl Write for Stop {
        fn write(&mut self, data: &[u8]) -> io::Result<usize> {
            self.0.cancel();
            Ok(data.len())
        }
        fn flush(&mut self) -> io::Result<()> {
            Ok(())
        }
    }
    let control = Control::default();
    assert!(
        parallel
            .write_to(&m, Stop(control.clone()), &control)
            .unwrap_err()
            .contains("cancelled")
    );
}

#[test]
fn review_counts_cells_in_parallel_and_points_to_the_first_bad_row_for_each_field() {
    let mut csv = "id,qty,active,metadata\n".to_owned();
    for i in 1..=16000 {
        let quantity = if i % 3000 == 0 { "3.1" } else { "10" };
        let active = if i >= 9000 { "PRIVATE_VALUE" } else { "true" };
        let metadata = if i == 9999 { "{??" } else { "[]" };
        writeln!(csv, "{i},{quantity},{active},{metadata}").unwrap();
    }
    let (dir, s, mut m) = input(csv.as_bytes(), true);
    m.fields[1].kind = Kind::Integer;
    m.fields[2].kind = Kind::Boolean;
    m.fields[3].kind = Kind::Json;
    m.fields.swap(1, 3);
    let source = s.with_threads(Some(4));
    let Review::Invalid(issues) = source.review(&m, &Control::default()).unwrap() else {
        panic!("unexpected success")
    };
    assert_eq!((issues.cells, issues.columns), (7007, 3));
    assert_eq!(
        issues
            .examples
            .iter()
            .map(|issue| (issue.row, issue.column, issue.cells))
            .collect::<Vec<_>>(),
        [(3000, 1, 5), (9000, 2, 7001), (9999, 3, 1)]
    );
    assert!(!issues.to_string().contains("PRIVATE_VALUE"));
    assert!(source.preview(&m, 3, &Control::default()).is_ok());
    let dest = dir.path().join("bad.json");
    assert!(source.export(&m, &dest, None, &Control::default()).is_err());
    assert!(!dest.exists());
    for field in &mut m.fields {
        field.kind = Kind::Text;
    }
    let Review::Ready(report) = source.review(&m, &Control::default()).unwrap() else {
        panic!("unnecessary error")
    };
    assert_eq!(report.bytes, render(&source, &m).len() as u64);
}

#[test]
fn review_is_bounded_and_keeps_physical_row_and_column_coordinates() {
    let row = ["bad"; 42].join(",");
    let (_dir, s, mut m) = input(format!("{row}\n{row}\n").as_bytes(), false);
    for field in &mut m.fields {
        field.kind = Kind::Number;
    }
    m.fields.reverse();
    let Review::Invalid(issues) = s
        .range(1, 1)
        .unwrap()
        .review(&m, &Control::default())
        .unwrap()
    else {
        panic!("expected issues")
    };
    assert_eq!(issues.columns, 42);
    assert_eq!(issues.examples.len(), 20);
    assert_eq!(issues.examples[0].row, 2);
    assert_eq!(issues.examples[0].column, 0);
    assert_eq!(issues.examples[19].column, 19);
}

#[test]
fn preview_links_point_to_physical_columns_after_omissions_nesting_and_reordering() {
    let (_dir, s, mut m) = input(
        "id,name,other,city,value\n007,Ada,,Lima,\"{\"\"x\"\":1}\"\n008,Renée,,Montréal,[]\n"
            .as_bytes(),
        true,
    );
    m.nest = Some(".".into());
    m.indent = 2;
    m.empty = Empty::Omit;
    m.fields[1].key = "customer.name".into();
    m.fields[2].key = "omitted.missing".into();
    m.fields[3].key = "customer.city".into();
    m.fields[4].kind = Kind::Json;
    m.fields.swap(0, 4);
    let sample = s.sample(&m, 3, &Control::default()).unwrap();
    assert_eq!(sample.text, render(&s, &m));
    assert_eq!(
        sample.links.iter().map(|s| s.column).collect::<Vec<_>>(),
        [4, 1, 3, 0, 4, 1, 3, 0]
    );
    assert_eq!(
        &sample.text[sample.links[0].range.clone()],
        r#""value": {"x":1}"#
    );
    assert_eq!(
        &sample.text[sample.links[6].range.clone()],
        r#""city": "Montréal""#
    );
    m.shape = Shape::Arrays;
    m.format = Format::Ndjson;
    m.indent = 0;
    m.empty = Empty::Null;
    let sample = s.sample(&m, 2, &Control::default()).unwrap();
    assert_eq!(&sample.text[sample.links[6].range.clone()], "\"Renée\"");
    assert_eq!(&sample.text[sample.links[7].range.clone()], "null");
}

#[test]
fn typescript_describes_the_contract_instead_of_guessing_from_sample_rows() {
    let (_dir, s, mut m) = input(
        b"User.First Name,User.active,amount,items,metadata\nAda,true,2,a|b,[]\n",
        true,
    );
    m.nest = Some(".".into());
    m.key_style = KeyStyle::Camel;
    m.fields[1].kind = Kind::Boolean;
    m.fields[2].kind = Kind::Number;
    m.fields[3].kind = Kind::List;
    m.fields[4].kind = Kind::Json;
    let ts = m.typescript(s.width()).unwrap();
    assert!(ts.contains("export type JsonValue"));
    assert!(ts.contains(
        r#""user": {
    "firstName": string | null;
    "active": boolean | "" | null;
  };
  "amount": number | "" | null;
  "items": string[] | "" | null;
  "metadata": JsonValue;"#
    ));
    assert!(ts.ends_with("export type Output = Row[];\n"));
    assert!(!ts.contains("Ada"));
    m.empty = Empty::Omit;
    m.missing = Missing::Omit;
    m.fields[4].included = false;
    m.format = Format::Ndjson;
    let ts = m.typescript(s.width()).unwrap();
    assert!(ts.contains("\"user\"?: {\n    \"firstName\"?: string;"));
    assert!(!ts.contains("JsonValue"));
    assert!(ts.ends_with("export type JsonLine = Row;\n"));
    m.format = Format::Json;
    m.shape = Shape::Map;
    m.key_column = Some(0);
    m.key_style = KeyStyle::Original;
    m.fields[0].key = "enemy\";\n/*\u{2028}".into();
    let ts = m.typescript(s.width()).unwrap();
    assert!(ts.contains(r#""enemy\";\n/*\u2028"?: string;"#));
    assert!(ts.ends_with("export type Output = Record<string, Row>;\n"));
    m.shape = Shape::Arrays;
    m.empty = Empty::Null;
    m.missing = Missing::Null;
    assert!(
        m.typescript(s.width())
            .unwrap()
            .contains("Row = [\n  string | null,\n  boolean | null,")
    );
}

#[test]
fn safe_integers_cover_exponents_decimal_zeros_and_embedded_json() {
    for (value, safe) in [
        ("9.007199254740991e15", true),
        ("-9007199254740992.0000", false),
        ("90071992547409920e-1", false),
        ("0.009007199254740992E+18", false),
        ("1e999999999999999999999999999999999", false),
        ("0e999999999999999999999999999999999", true),
        ("1e-99999999999999999999999999", true),
        ("-9.007199254740991999e15", true), // not an integer
        ("9007199254740993.001", true),     // decimals need a string for exact JS parsing
    ] {
        let (_d, source, mut map) = input(format!("v\n{value}\n").as_bytes(), true);
        map.safe_integers = true;
        map.fields[0].kind = Kind::Auto;
        let value_json = if safe {
            value.to_owned()
        } else {
            format!("\"{value}\"")
        };
        assert_eq!(
            render(&source, &map).trim(),
            format!("[{{\"v\":{value_json}}}]")
        );
        map.fields[0].kind = Kind::Number;
        assert_eq!(
            source.check(&map, &Control::default()).is_ok(),
            safe,
            "{value}"
        );
    }
    let (_d, s, mut m) = input(b"doc\n\"{\"\"nested\"\":[1,9007199254740992]}\"\n", true);
    m.fields[0].kind = Kind::Json;
    assert!(render(&s, &m).contains("[1,9007199254740992]"));
    m.safe_integers = true;
    let error = s.check(&m, &Control::default()).unwrap_err();
    assert!(
        error.contains("safe range") && !error.contains("9007199254740992"),
        "{error}"
    );
}

#[test]
fn reject_compressed_output_names_and_explain_schema_drift() {
    let (dir, s, m) = input(b"customer,quantity\nAda,22\n", true);
    for path in ["out.json.gz", "out.jsonl.zst"] {
        let path = dir.path().join(path);
        assert!(s.export(&m, &path, None, &Control::default()).is_err());
        assert!(!path.exists());
    }
    let mut headers = vec![Some("customer".to_owned()), Some("quantity".to_owned())];
    let preset = m.profile_json(&headers).unwrap();
    headers[1] = Some("count\nchanged".into());
    let error = Mapping::from_profile_json(&preset, &headers).unwrap_err();
    assert!(
        error.contains("column 2")
            && error.contains("quantity")
            && error.contains("count")
            && !error.contains('\n'),
        "{error}"
    );
    headers.pop();
    let missing = Mapping::from_profile_json(&preset, &headers).unwrap_err();
    assert!(
        missing.contains("column 2") && missing.contains("quantity") && missing.contains("missing"),
        "{missing}"
    );
    let preset = Mapping::new(&headers, [0]).profile_json(&headers).unwrap();
    headers.push(Some("extra".into()));
    let extra = Mapping::from_profile_json(&preset, &headers).unwrap_err();
    assert!(
        extra.contains("column 2") && extra.contains("extra"),
        "{extra}"
    );
}

#[test]
fn embedded_values_stop_at_the_preview_budget_before_appending_a_large_token() {
    let (_, _, mut m) = input(b"value\nnull\n", true);
    m.fields[0].kind = Kind::Json;
    let mut encoder = writer::Encoder::compile(&m, 1).unwrap();
    encoder.record_limit = MAX_PREVIEW_BYTES;
    let long = "x".repeat(MAX_PREVIEW_BYTES * 2);
    for cell in [
        format!(r#"["{long}"]"#),
        format!(r#"{{"{long}":1}}"#),
        format!("0.{}", "1".repeat(MAX_PREVIEW_BYTES * 2)),
        format!("[{}null]", "null,".repeat(MAX_PREVIEW_BYTES / 3)),
    ] {
        let mut out = String::new();
        let err = encoder
            .row(
                &mut out,
                0,
                1,
                None,
                |_| Some(cell.as_bytes()),
                &mut |_, _| {},
            )
            .unwrap_err();
        assert!(err.contains("256 KiB"), "{err}");
        assert!(
            out.len() <= MAX_PREVIEW_BYTES,
            "wrote {} bytes before rejecting",
            out.len()
        );
    }
    let decimal = format!("0.{}", "3".repeat(MAX_PREVIEW_BYTES * 2));
    for kind in [Kind::Number, Kind::Auto] {
        encoder.mapping.fields[0].kind = kind;
        let mut out = String::new();
        let err = encoder
            .row(
                &mut out,
                0,
                1,
                None,
                |_| Some(decimal.as_bytes()),
                &mut |_, _| {},
            )
            .unwrap_err();
        assert!(err.contains("256 KiB"), "{err}");
        assert!(
            out.len() <= MAX_PREVIEW_BYTES,
            "wrote {} bytes before rejecting {kind:?}",
            out.len()
        );
    }
    // Check the compacted size, not the size of insignificant whitespace.
    let padded = format!("value\n[{}1]\n", " ".repeat(MAX_PREVIEW_BYTES));
    let (_dir, source, _) = input(padded.as_bytes(), true);
    assert_eq!(
        source.sample(&m, 1, &Control::default()).unwrap().text,
        "[{\"value\":[1]}]\n"
    );
}

#[test]
fn escaping_obeys_exact_byte_limits_and_does_not_block_streaming_larger_samples() {
    for value in ["", "a", "\0\n", "\u{0001}中\"💚\t", "\\", "\u{001f}"] {
        let mut quoted = String::new();
        syntax::quote(&mut quoted, value);
        assert!(syntax::quote_fits(value, quoted.len()));
        assert!(!syntax::quote_fits(value, quoted.len() - 1));
    }
    let raw = format!("value\n{}\n", "\u{0001}".repeat(65_536));
    let (_dir, source, mapping) = input(raw.as_bytes(), true);
    assert!(
        source
            .sample(&mapping, 1, &Control::default())
            .unwrap_err()
            .contains("256 KiB")
    );
    assert_eq!(
        source.check(&mapping, &Control::default()).unwrap().bytes,
        6 * 65_536 + 15
    );
}

#[test]
fn suggestions_only_propose_consistent_types_and_preserve_identifiers_and_overrides() {
    let csv = concat!(
        "orderId,postal_code,phone,qty,price,paid,tags,meta,mixed,large,code2,explicit,blank,skip\n",
        "467,02012,5614441111,2,2,TRUE,local|rush,\"{\"\"a\"\":1}\",4,9007199254740992,007,1,N/A,45\n",
        "468,88888,5612223333,4,1.50,false,gift|small,\"[true]\",other,2,102,2,3,82\n"
    );
    let (_d, s, mut m) = input(csv.as_bytes(), true);
    let headers: Vec<_> = m.fields.iter().map(|f| Some(f.key.clone())).collect();
    m.null_values.push("N/A".into());
    m.fields[0].key = "number".into();
    m.fields[11].kind = Kind::Null;
    m.fields[13].included = false;
    m.fields.swap(5, 6);
    let suggestions = s.suggest_types(&m, &headers, &Control::default()).unwrap();
    assert_eq!(suggestions.rows, 2);
    assert_eq!(
        suggestions
            .fields
            .iter()
            .map(|s| (s.column, s.kind, s.values))
            .collect::<Vec<_>>(),
        [
            (3, Kind::Integer, 2),
            (4, Kind::Number, 2),
            (6, Kind::List, 2),
            (5, Kind::Boolean, 2),
            (7, Kind::Json, 2),
            (12, Kind::Integer, 1)
        ]
    );
    suggestions.apply(&mut m, |column| column != 4);
    let out = render(&s, &m);
    for expected in [
        r#""number":"467""#,
        r#""qty":2"#,
        r#""price":"1.50""#,
        r#""paid":true"#,
        r#""tags":["gift","small"]"#,
        r#""meta":{"a":1}"#,
        r#""explicit":null"#,
        r#""blank":null"#,
    ] {
        assert!(out.contains(expected), "{expected} missing from {out}");
    }
    assert!(!out.contains("skip"));
    let cancelled = Control::default();
    cancelled.cancel();
    assert!(s.suggest_types(&m, &headers, &cancelled).is_err());
}

#[test]
fn suggestions_observe_the_current_range_and_stop_at_the_sample_budget() {
    let mut input_csv = "qty,active\n".to_owned();
    input_csv.push_str(&"2,true\n".repeat(1000));
    input_csv.push_str("late,false\n");
    let (_dir, s, mut m) = input(input_csv.as_bytes(), true);
    let headers = [Some("qty".to_owned()), Some("active".to_owned())];
    let c = Control::default();
    let subset = s
        .clone()
        .range(999, 2)
        .unwrap()
        .suggest_types(&m, &headers, &c)
        .unwrap();
    assert_eq!(subset.fields.len(), 1);
    assert_eq!(subset.fields[0].column, 1);
    let edits: FilterEdits = Arc::new([((2, 0), Arc::new(b"unsaved".to_vec()))].into());
    assert_eq!(
        s.clone()
            .with_edits(edits)
            .suggest_types(&m, &headers, &c)
            .unwrap()
            .fields
            .len(),
        1
    );
    let suggestions = s.suggest_types(&m, &headers, &c).unwrap();
    assert_eq!(suggestions.rows, 1000);
    suggestions.apply(&mut m, |_| true);
    assert!(s.check(&m, &c).unwrap_err().contains("row 1001"));
}

#[test]
fn json_schema_and_typescript_agree_about_optional_nested_keys_and_nullability() {
    let headers =
        ["ship.to", "ship.paid", "qty", "tags", "meta", "leaveOut"].map(|s| Some(s.to_string()));
    let mut m = Mapping::new(&headers, 0..headers.len());
    m.nest = Some(".".into());
    m.fields[1].kind = Kind::Boolean;
    m.fields[2].kind = Kind::Integer;
    m.fields[3].kind = Kind::List;
    m.fields[4].kind = Kind::Json;
    m.fields[5].included = false;
    m.safe_integers = true;
    let schema = m.json_schema(6).unwrap();
    syntax::embedded(&mut String::new(), &schema, false).unwrap();
    for term in [
        r#""required": ["ship", "qty", "tags", "meta"]"#,
        r#""required": ["to", "paid"]"#,
        r#""type": ["integer", "null"]"#,
        r#""type": ["boolean", "null"]"#,
        r#""maximum": 9007199254740991"#,
        r#"{"const": ""}"#,
        r#""meta": {}"#,
        r#""items": {"type": "string"}"#,
    ] {
        assert!(schema.contains(term), "missing {term} in {schema}");
    }
    assert!(!schema.contains("leaveOut"));
    m.empty = Empty::Omit;
    m.missing = Missing::Omit;
    m.format = Format::Ndjson;
    let schema = m.json_schema(6).unwrap();
    syntax::embedded(&mut String::new(), &schema, false).unwrap();
    assert!(schema.contains(r#""minProperties": 1"#));
    assert!(!schema.contains("required") && !schema.contains("const") && !schema.contains("null"));
    assert!(m.typescript(6).unwrap().contains(r#""ship"?:"#));
    m.format = Format::Json;
    m.shape = Shape::Map;
    m.key_column = Some(0);
    let schema = m.json_schema(6).unwrap();
    syntax::embedded(&mut String::new(), &schema, false).unwrap();
    assert!(schema.contains(r#""propertyNames": {"minLength": 1}"#));
    m.shape = Shape::Arrays;
    m.fields[0].kind = Kind::Auto;
    m.empty = Empty::Null;
    m.missing = Missing::Null;
    let schema = m.json_schema(6).unwrap();
    syntax::embedded(&mut String::new(), &schema, false).unwrap();
    assert!(schema.contains(r#""minItems": 5, "maxItems": 5"#));
    assert!(schema.contains(r#"["string", "boolean", "number", "null"]"#));
}

#[test]
fn estimated_size_counts_framing_once_and_never_substitutes_for_a_size_check() {
    let (_d, s, mut m) = input(b"id,value\n001,abc\n002,xyz\n003,def\n004,ghi\n", true);
    for shape in [Shape::Objects, Shape::Arrays, Shape::Map] {
        m.shape = shape;
        m.key_column = (shape == Shape::Map).then_some(0);
        for (fmt, indent) in [(Format::Json, 0), (Format::Json, 4), (Format::Ndjson, 0)] {
            if fmt == Format::Ndjson && shape == Shape::Map {
                continue;
            }
            m.format = fmt;
            m.indent = indent;
            for n in [1, 2, 4, 100] {
                let preview = s.sample(&m, n, &Control::default()).unwrap();
                assert_eq!(
                    preview.estimated_bytes,
                    render(&s, &m).len() as u64,
                    "{shape:?} {fmt:?} {indent} {n}"
                );
                let empty = s
                    .clone()
                    .range(0, 0)
                    .unwrap()
                    .sample(&m, n, &Control::default())
                    .unwrap();
                assert_eq!(empty.estimated_bytes, empty.text.len() as u64);
            }
        }
    }
    let (d, s, m) = input(b"name\nAmy\nCharles\n", true);
    let estimate = s
        .sample(&m, 1, &Control::default())
        .unwrap()
        .estimated_bytes;
    let file = d.path().join("result.json");
    let report = s.export(&m, &file, None, &Control::default()).unwrap();
    assert_ne!(estimate, report.bytes);
    assert_eq!(fs::read_to_string(file).unwrap(), render(&s, &m));
}

#[test]
fn example_prefers_requested_leaves_over_a_sampled_json_container() {
    let (_dir, source, m) = input(
        concat!(
            "customer,customer.name\n",
            "\"{\"\"name\"\":\"\"Ada\"\"}\",Ada\n",
            "\"{\"\"name\"\":\"\"Kim\"\",\"\"private\"\":true}\",Kim\n",
            "\"[\"\"unexpected\"\"]\",Eve\n"
        )
        .as_bytes(),
        true,
    );
    let headers = [Some("customer".into()), Some("customer.name".into())];
    let parse = |text| {
        source
            .match_example(&m, &headers, text, &Control::default())
            .unwrap()
    };
    let example = parse(r#"{"customer":{"name":"placeholder"}}"#);
    let result = example.apply(&m, 2).unwrap();
    assert_eq!(result.fields[0].column, 1);
    assert!(!result.fields[1].included);
    assert_eq!(
        render(&source, &result).trim(),
        r#"[{"customer":{"name":"Ada"}},{"customer":{"name":"Kim"}},{"customer":{"name":"Eve"}}]"#
    );
    // A partially matched object must still surface its missing child.
    let partial = parse(r#"{"customer":{"name":"","age":0}}"#);
    assert!(partial.apply(&m, 2).unwrap_err().contains("customer.age"));
    // An empty object is an explicit request for the entire JSON cell.
    let raw = parse(r#"{"customer":{}}"#).apply(&m, 2).unwrap();
    assert_eq!(raw.fields[0].kind, Kind::Json);
    assert!(render(&source, &raw).contains("private"));
}

#[test]
fn excluded_or_unmapped_lists_do_not_require_a_separator() {
    let (_dir, source, mut m) = input(b"tags,id\na|b,1\n", true);
    let headers = [Some("tags".into()), Some("id".into())];
    for invalid in [String::new(), "x".repeat(129)] {
        m.fields[0].kind = Kind::List;
        m.fields[0].separator = invalid;
        m.fields[0].included = true;
        assert!(m.validate(2).unwrap_err().contains("list separator"));
        let example = source
            .match_example(&m, &headers, r#"{"id":""}"#, &Control::default())
            .unwrap();
        let applied = example.apply(&m, 2).unwrap();
        assert_eq!(render(&source, &applied).trim(), r#"[{"id":"1"}]"#);
        m.fields[0].included = false;
        assert_eq!(render(&source, &m), render(&source, &applied));
        let saved =
            Mapping::from_profile_json(&m.profile_json(&headers).unwrap(), &headers).unwrap();
        assert_eq!(saved.fields[0].separator, "|");
        assert_eq!(render(&source, &saved), render(&source, &applied));
    }
    m.fields[0].separator = ";".into();
    assert_eq!(
        Mapping::from_profile_json(&m.profile_json(&headers).unwrap(), &headers).unwrap(),
        m
    );
    // The on-disk schema stays strict even for inactive rules.
    let oversized = m
        .profile_json(&headers)
        .unwrap()
        .replace("\";\"", &format!("\"{}\"", "x".repeat(129)));
    assert!(
        Mapping::from_profile_json(&oversized, &headers)
            .unwrap_err()
            .contains("separator")
    );
}

#[test]
fn example_recovers_an_empty_list_separator_and_keeps_a_custom_one() {
    let (_dir, source, mut m) = input(b"tags,id\na|b,1\n", true);
    let headers = [Some("tags".into()), Some("id".into())];
    m.fields[0].separator.clear();
    let example = source
        .match_example(&m, &headers, r#"{"tags":["sample"]}"#, &Control::default())
        .unwrap();
    let applied = example.apply(&m, 2).unwrap();
    assert_eq!(render(&source, &applied).trim(), r#"[{"tags":["a","b"]}]"#);
    m.fields[0].separator = ";".into();
    assert_eq!(example.apply(&m, 2).unwrap().fields[0].separator, ";");
    m.fields[0].separator = "x".repeat(129);
    assert_eq!(example.apply(&m, 2).unwrap().fields[0].separator, "|");
}

#[test]
fn example_from_api_binds_nested_columns_in_order_with_no_example_values() {
    let (_d, s, m) = input(
        concat!(
            "private,Customer City,paid,customer_name,Order_ID,total,tags,details\n",
            "do-not-export,Oslo,true,Ada,0001,19.50,x|y,\"{\"\"size\"\":\"\"S\"\"}\"\n"
        )
        .as_bytes(),
        true,
    );
    let headers = m
        .fields
        .iter()
        .map(|f| Some(f.key.clone()))
        .collect::<Vec<_>>();
    let payload = r#"[{"orderId":"example-only","customer":{"name":"example-person","city":"nowhere"},"total":0,"paid":false,"tags":["placeholder"],"details":{"size":"unused"}}]"#;
    let matched = s
        .match_example(&m, &headers, payload, &Control::default())
        .unwrap();
    let proposal = matched.apply(&m, 8).unwrap();
    assert_eq!(proposal.field_count(), 7);
    assert!(!proposal.fields.last().unwrap().included);
    let text = render(&s, &proposal);
    assert_eq!(
        text,
        concat!(
            r#"[{"orderId":"0001","customer":{"name":"Ada","city":"Oslo"},"total":19.50,"paid":true,"tags":["x","y"],"details":{"size":"S"}}]"#,
            "\n"
        )
    );
    let saved = proposal.profile_json(&headers).unwrap();
    for data in [
        "example-only",
        "example-person",
        "unused",
        "nowhere",
        "placeholder",
        "do-not-export",
        "Ada",
        "Oslo",
        "19.50",
    ] {
        assert!(!saved.contains(data));
    }
    assert_eq!(
        Mapping::from_profile_json(&saved, &headers).unwrap(),
        proposal
    );
    assert!(m.fields.iter().all(|f| f.included && f.kind == Kind::Text));
}

#[test]
fn example_matching_never_reuses_a_column_or_reads_excluded_data() {
    let (_d, s, mut m) = input(
        b"user-id,user_id,city,hidden,value\n001,003,Quito,classified,34\n",
        true,
    );
    let headers = m
        .fields
        .iter()
        .map(|f| Some(f.key.clone()))
        .collect::<Vec<_>>();
    m.fields[3].included = false;
    let payload = r#"{"userId":"","home":{"city":""},"job":{"city":""},"hidden":null}"#;
    let mut found = s
        .match_example(&m, &headers, payload, &Control::default())
        .unwrap();
    assert!(found.fields.iter().all(|f| f.column.is_none()));
    assert!(found.apply(&m, 5).unwrap_err().contains("userId"));
    for (i, f) in found.fields.iter_mut().enumerate() {
        f.column = Some(i);
    }
    assert!(found.apply(&m, 5).unwrap_err().contains("included"));
    found.fields[3].column = Some(2);
    assert!(
        found
            .apply(&m, 5)
            .unwrap_err()
            .contains("both use column 3")
    );
    found.fields[3].column = Some(4);
    assert!(!render(&s, &found.apply(&m, 5).unwrap()).contains("classified"));
    let one = s
        .match_example(
            &m,
            &headers,
            r#"{"user_id":"","home":{"city":""}}"#,
            &Control::default(),
        )
        .unwrap();
    assert_eq!(one.fields[0].column, Some(1));
    assert_eq!(one.fields[1].column, Some(2));
}

#[test]
fn example_literal_dots_raw_arrays_null_guesses_and_limits() {
    let (_d, s, m) = input(b"a.b,arr,x\nQ,\"[\"\"a\"\",\"\"b\"\"]\",005\n", true);
    let headers = m
        .fields
        .iter()
        .map(|f| Some(f.key.clone()))
        .collect::<Vec<_>>();
    let parse = |text: &str| s.match_example(&m, &headers, text, &Control::default());
    let found = parse(r#"{"a.b":"test","arr":["a"],"outer":{"x":null}}"#).unwrap();
    assert_eq!(found.fields[1].kind, Kind::Json);
    let out = render(&s, &found.apply(&m, 3).unwrap());
    assert_eq!(
        out,
        "[{\"a.b\":\"Q\",\"arr\":[\"a\",\"b\"],\"outer\":{\"x\":\"005\"}}]\n"
    );
    for invalid in [
        "",
        "[]",
        "[1]",
        "null",
        "{}",
        "[{},{}]",
        r#"{"x":1,"\u0078":2}"#,
        r#"{"x":"\uDEAD"}"#,
        r#"{"":null}"#,
        r#"{"k":true,}"#,
        r#"{"k":1}{}"#,
        r#"{"k":NaN}"#,
    ] {
        assert!(parse(invalid).is_err(), "{invalid}");
    }
    assert!(parse(&" ".repeat(MAX_EXAMPLE_BYTES + 1)).is_err());
    assert!(
        parse(&format!("{}1{}", "{\"x\":".repeat(33), "}".repeat(33)))
            .unwrap_err()
            .contains("32")
    );
    let cancelled = Control::default();
    cancelled.cancel();
    assert!(
        s.match_example(&m, &headers, r#"{"x":null}"#, &cancelled)
            .is_err()
    );
}

#[test]
fn example_rematches_previous_aliases_and_does_not_confuse_renamed_columns() {
    let (_d, s, mut m) = input(b"ship_city,order_id,other\nLima,007,ignored\n", true);
    let headers = m
        .fields
        .iter()
        .map(|f| Some(f.key.clone()))
        .collect::<Vec<_>>();
    let text = r#"{"customer":{"address":{"city":""}},"orderId":""}"#;
    let parse = |m: &Mapping| {
        s.match_example(m, &headers, text, &Control::default())
            .unwrap()
    };
    let mut first = parse(&m);
    assert_eq!(first.fields[0].column, None);
    first.fields[0].column = Some(0);
    let applied = first.apply(&m, headers.len()).unwrap();
    assert_eq!(
        parse(&applied).apply(&applied, headers.len()).unwrap(),
        applied
    );
    m.fields[0].key = "customer.address.city".into();
    m.fields[2].key = "customer.address.city".into();
    assert_eq!(parse(&m).fields[0].column, None);
}

#[test]
fn map_requires_a_nonblank_id_without_trimming_real_values() {
    let (_d, s, mut m) = input("id,x\n \u{2003},a\n 42 ,b\n".as_bytes(), true);
    m.shape = Shape::Map;
    m.key_column = Some(0);
    assert!(s.check(&m, &Control::default()).is_err());
    let (_d, s, _) = input(b"id,x\n 42 ,a\n42,b\n", true);
    assert!(render(&s, &m).starts_with("{\" 42 \":"));
}

#[test]
fn repair_blank_parent_paths_reserves_existing_keys_and_avoids_prefix_conflicts() {
    let (_dir, source, mut m) = input(
        b".id,user..name,user..,column_1,user.column_2.name,user.column_3.child\n1,Ada,3,4,5,6\n",
        true,
    );
    m.nest = Some(".".into());
    assert_eq!(m.repair_keys(), 3);
    assert_eq!(m.repair_keys(), 0);
    let out = render(&source, &m);
    assert!(out.contains(r#""column_1":"4""#), "{out}");
    assert!(out.contains(r#""column_2":{"name":"5"}"#), "{out}");
    assert!(out.contains(r#""column_3":{"child":"6"}"#), "{out}");
    assert!(out.contains(r#""id":"1""#) && out.contains(r#""name":"Ada""#));
    for f in &m.fields[..3] {
        assert!(!f.key.split('.').any(|s| s.trim().is_empty()));
    }
    let mut m = Mapping::new(&[Some("!!!.id".into()), Some("user.  .name".into())], 0..2);
    m.nest = Some(".".into());
    m.key_style = KeyStyle::Camel;
    assert_eq!(m.repair_keys(), 2);
    m.validate(2).unwrap();
    assert_eq!(m.repair_keys(), 0);
}

#[test]
fn key_repair_avoids_nested_suffixes_and_the_delimiter_itself() {
    for sep in [".", "_", "::", "1", "o", "→"] {
        let reserved = if sep == "_" { "id-2" } else { "id_2" };
        let headers = [
            "id".to_owned(),
            "id".to_owned(),
            format!("{reserved}{sep}real"),
            format!("{sep}leaf"),
        ]
        .map(Some);
        let mut m = Mapping::new(&headers, 0..4);
        m.nest = Some(sep.to_owned());
        assert_eq!(m.repair_keys(), 2, "separator {sep}");
        assert!(!m.fields[1].key.contains(sep));
        assert_ne!(m.fields[1].key, reserved);
        assert_eq!(m.fields[3].key.split(sep).count(), 2);
        m.validate(4).unwrap();
        assert_eq!(m.repair_keys(), 0);
    }
}

#[test]
fn explicit_key_repair_checks_final_paths_and_reserves_real_suffixes() {
    let (_d, s, mut m) = input(
        b"user.first name,User.firstName,user.first_name_2,!!!,user.age\nA,B,C,D,E\n",
        true,
    );
    m.nest = Some(".".into());
    m.key_style = KeyStyle::Camel;
    assert!(m.validate(5).is_err());
    m.repair_keys();
    assert_eq!(
        render(&s, &m).trim(),
        r#"[{"user":{"firstName":"A","firstName3":"B","firstName2":"C","age":"E"},"column4":"D"}]"#
    );
    let frozen = m.clone();
    m.repair_keys();
    assert_eq!(m, frozen);
    m.fields[1].key = "user".into();
    m.repair_keys();
    assert!(m.validate(5).unwrap_err().contains("conflicting"));
}
#[test]
fn unmapped_late_columns_follow_the_input_header_mode() {
    let headers = [Some("name".to_owned()), None];
    let mut mapping = Mapping::new(&headers, [1]);
    assert_eq!(mapping.shape, Shape::Objects);
    assert!(mapping.validate(2).is_err());
    mapping.repair_keys();
    assert!(mapping.validate(2).is_ok());
    assert_eq!(mapping.fields[0].key, "column_2");
}

#[test]
fn preset_rebind_is_exact_case_sensitive_and_never_creates_a_new_output_field() {
    let (dir, source, _) = input(b"extra,name,qty\nhidden,Lee,3\n", true);
    let saved = ["qty", "unused", "name"].map(|s| Some(s.to_owned()));
    let current = ["extra", "name", "qty"].map(|s| Some(s.to_owned()));
    let mut m = Mapping::new(&saved, 0..3);
    m.fields[0].kind = Kind::Integer;
    m.fields[1].included = false;
    let p = dir.path().join("rules.json");
    m.save_profile(&p, &saved).unwrap();
    let proposed = Mapping::review_profile(&p, &current).unwrap();
    assert_eq!(
        proposed.changes,
        [
            HeaderChange::Moved { from: 0, to: 2 },
            HeaderChange::Removed {
                from: 1,
                name: "unused".into()
            },
            HeaderChange::Moved { from: 2, to: 1 },
            HeaderChange::Added(0),
        ]
    );
    assert_eq!(proposed.mapping.fields[2].column, 0);
    assert!(!proposed.mapping.fields[2].included);
    assert_eq!(
        render(&source, &proposed.mapping),
        "[{\"qty\":3,\"name\":\"Lee\"}]\n"
    );
    assert!(Mapping::load_profile(&p, &current).is_err());
    assert_eq!(Mapping::load_profile(&p, &saved).unwrap(), m);
    let changed = ["extra", " name", "qty"].map(|s| Some(s.to_owned()));
    assert!(Mapping::review_profile(&p, &changed).is_err());
}

#[test]
fn preset_parses_fields_before_headers_and_refuses_indices_outside_saved_layout() {
    let headers = [Some("qty".to_owned())];
    let preset = r#"{"fields":[{"column":1,"key":"quantity"}],"version":1,"headers":["qty"]}"#;
    assert_eq!(
        Mapping::from_profile_json(preset, &headers).unwrap().shape,
        Shape::Objects
    );
    let (dir, _, _) = input(b"qty,new\n2,secret\n", true);
    let path = dir.path().join("bad.json");
    let current = [Some("qty".to_owned()), Some("new".to_owned())];
    std::fs::write(&path, preset.replace("\"column\":1", "\"column\":2")).unwrap();
    assert!(Mapping::review_profile(&path, &current).is_err());
    for ambiguous in [
        [Some("qty".to_owned()), Some("qty".to_owned())],
        [None, None],
    ] {
        let mut mapping = Mapping::new(&ambiguous, 0..2);
        mapping.shape = Shape::Arrays;
        std::fs::write(&path, mapping.profile_json(&ambiguous).unwrap()).unwrap();
        assert!(
            Mapping::review_profile(&path, &ambiguous)
                .unwrap()
                .changes
                .is_empty()
        );
        assert!(Mapping::load_profile_by_name(&path, &ambiguous).is_err());
        assert!(Mapping::review_profile(&path, &current).is_err());
    }
}
