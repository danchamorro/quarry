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
    syntax::embedded(&mut out, raw).unwrap();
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
            syntax::embedded(&mut String::new(), bad).is_err(),
            "accepted {bad}"
        );
    }
    assert!(syntax::embedded(&mut out, &format!("{}0{}", "[".repeat(66), "]".repeat(66))).is_err());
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
