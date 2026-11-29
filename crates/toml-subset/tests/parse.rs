//! The subset of ADR-0118 section 4.1 through `paseka_toml_subset::parse`.

use paseka_toml_subset::{Document, Entry, Table, Value, parse};

fn entry(key: &str, value: Value, line: usize) -> Entry {
    Entry {
        key: key.into(),
        value,
        line,
    }
}

fn strs(items: &[&str]) -> Value {
    Value::Strs(items.iter().map(|s| (*s).to_owned()).collect())
}

/// Each text is refused on its line with a reason holding its words.
fn assert_refused(cases: &[(&str, usize, &str)]) {
    for &(text, line, reason) in cases {
        let e = parse(text).expect_err(text);
        assert_eq!(
            (e.line, e.reason.contains(reason)),
            (line, true),
            "{text:?}: {e:?}"
        );
    }
}

#[test]
fn decodes_each_value_form_under_both_headers() {
    let text = "# a comment\r\n\
                top = \"a\\tb\\nc\\\"d\\\\e\"  # after\r\n\
                \n\
                [backup]\n\
                zero = 0\n\
                big = 9223372036854775807\n\
                on = true\n\
                off = false # after\n\
                \n\
                [[state]]\n\
                names = [\"x\", \"y\"]\n\
                ports = [1, 22]\n\
                none = []\n\
                [[ state ]]\n";
    let doc = parse(text).expect("parses");
    assert_eq!(
        doc,
        Document {
            root: vec![entry("top", Value::Str("a\tb\nc\"d\\e".into()), 2)],
            tables: vec![
                Table {
                    name: "backup".into(),
                    array: false,
                    line: 4,
                    entries: vec![
                        entry("zero", Value::Int(0), 5),
                        entry("big", Value::Int(9_223_372_036_854_775_807), 6),
                        entry("on", Value::Bool(true), 7),
                        entry("off", Value::Bool(false), 8),
                    ],
                },
                Table {
                    name: "state".into(),
                    array: true,
                    line: 10,
                    entries: vec![
                        entry("names", strs(&["x", "y"]), 11),
                        entry("ports", Value::Ints(vec![1, 22]), 12),
                        entry("none", strs(&[]), 13),
                    ],
                },
                Table {
                    name: "state".into(),
                    array: true,
                    line: 14,
                    entries: vec![],
                },
            ],
        }
    );
}

#[test]
fn arrays_span_lines_with_comments_and_a_trailing_comma() {
    let text = "[[state]]\n\
                exclude = [\n\
                \x20 \"*.lock\",\n\
                \x20 # Rebuilt from the notes.\n\
                \x20 \"index\",  # inline\n\
                \x20 \"**/__pycache__\",\n\
                ]\n\
                ids = [ # first\n\
                \x20 1,\n\
                \n\
                \x20 2 , ]\n\
                after = \"x\"\n";
    let doc = parse(text).expect("parses");
    let entries = &doc.tables[0].entries;
    assert_eq!(
        entries,
        &[
            entry("exclude", strs(&["*.lock", "index", "**/__pycache__"]), 2),
            entry("ids", Value::Ints(vec![1, 2]), 8),
            entry("after", Value::Str("x".into()), 12),
        ]
    );
}

#[test]
fn each_refused_form_gives_its_line() {
    let cases: &[(&str, usize, &str)] = &[
        ("a = 1\nb = 'x'\n", 2, "literal strings"),
        ("a = 1\nb = \"\"\"x\"\"\"\n", 2, "multi-line strings"),
        ("a = 1\nb = '''x'''\n", 2, "multi-line strings"),
        ("a = 1\nb = { c = 1 }\n", 2, "inline tables"),
        ("a = 1\nb = [{ c = 1 }]\n", 2, "inline tables"),
        ("a = 1\nb.c = 1\n", 2, "dotted keys"),
        ("a = 1\n[b . c]\n", 2, "dotted keys"),
        ("a = 1\nb = 1.5\n", 2, "floats"),
        ("a = 1\nb = 1e3\n", 2, "floats"),
        ("a = 1\nb = -inf\n", 2, "floats"),
        ("a = 1\nb = [1, 2.5]\n", 2, "floats"),
        ("a = 1\nb = 1979-05-27\n", 2, "dates"),
        ("a = 1\nb = 1979-05-27T07:32:00Z\n", 2, "dates"),
        ("a = 1\nb = 1979-05-27 07:32:00\n", 2, "dates"),
        ("a = 1\nb = 07:32:00\n", 2, "dates"),
        ("a = 1\nb = [[1], [2]]\n", 2, "nested arrays"),
        ("a = 1\nb = [\n  1,\n  [2],\n]\n", 4, "nested arrays"),
        ("a = 1\n[t]\nb = 1\nc = 2\nb = 3\n", 5, "duplicate key b"),
        ("a = 1\na = 2\n", 2, "duplicate key a"),
        ("[t]\nb = 1\n[u]\n[t]\n", 4, "table [t] given twice"),
        ("[[t]]\n[t]\n", 2, "both a table and an array of tables"),
        ("[t]\n[[t]]\n", 2, "both a table and an array of tables"),
        ("t = 1\n[t]\n", 2, "both a key and a table"),
    ];
    assert_refused(cases);
}

#[test]
fn malformed_text_gives_its_line() {
    let cases: &[(&str, usize, &str)] = &[
        ("a = 1\n\"b\" = 1\n", 2, "quoted keys"),
        ("a = 1\nb\n", 2, "expected key = value"),
        ("a = 1\nb =\n", 2, "expected a value"),
        ("a = 1\nb = \"x\" y\n", 2, "unexpected text after the value"),
        ("a = 1\n[t] x\n", 2, "unexpected text after the header"),
        ("a = 1\n[t\n", 2, "expected ]"),
        ("a = 1\n[[t]\n", 2, "expected ]]"),
        ("a = 1\nb = \"x\\q\"\n", 2, "unsupported escape"),
        ("a = 1\nb = \"x\n", 2, "unterminated string"),
        ("a = 1\nb = \"x\u{1}\"\n", 2, "control character"),
        ("a = 1\nb = [\n  \"x\",\n", 2, "unterminated array"),
        ("a = 1\nb = [\"x\"\n\"y\"]\n", 3, "expected , or ]"),
        ("a = 1\nb = [\n  \"x\",\n  1,\n]\n", 4, "mixes"),
        ("a = 1\nb = [true]\n", 2, "only strings or only integers"),
        ("a = 1\nb = [1,,2]\n", 2, "expected a value"),
        ("a = 1\nb = -1\n", 2, "without a sign"),
        ("a = 1\nb = +1\n", 2, "without a sign"),
        ("a = 1\nb = 007\n", 2, "leading zero"),
        ("a = 1\nb = 1_000\n", 2, "underscore"),
        ("a = 1\nb = 0x1f\n", 2, "decimal digits"),
        ("a = 1\nb = 9223372036854775808\n", 2, "out of range"),
        ("a = 1\nb = yes\n", 2, "unsupported value"),
    ];
    assert_refused(cases);
}

#[test]
fn an_empty_text_is_an_empty_document() {
    assert_eq!(
        parse("\n# only a comment\n"),
        Ok(Document {
            root: vec![],
            tables: vec![]
        })
    );
}
