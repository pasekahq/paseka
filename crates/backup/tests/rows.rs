//! The rows copy of ADR-0118 section 7.5: every value, object and pragma back after a rebuild, the
//! same bytes for the same rows, the refusals, and `copy = "rows"` through `backup` and `restore`.

mod common;

use std::fmt::Write as _;
use std::fs;
use std::path::{Path, PathBuf};

use common::{Root, add_rows, make_db, s, state, stderr, stdout, write};
use paseka_backup::rows::{HEADER, dump, load};
use paseka_backup::sqlite::CopyError;
use rusqlite::Connection;
use rusqlite::types::ValueRef;

const HOST: &str = "example-host";

/// The tables of [`tricky`] with what each one's rows are compared by.
const TABLES: [(&str, &str); 6] = [
    ("plain", "rowid, *"),
    ("\"we\"\"ird\"", "*"),
    ("keyed", "*"),
    ("gen", "rowid, a, b, c"),
    ("shadowed", "_rowid_, *"),
    ("sqlite_sequence", "*"),
];

/// A small generator of REAL bit patterns, the same every run.
struct Bits(u64);

impl Bits {
    fn next(&mut self) -> u64 {
        self.0 ^= self.0 << 13;
        self.0 ^= self.0 >> 7;
        self.0 ^= self.0 << 17;
        self.0
    }
}

/// A database with every storage class at its edges, a rowid table without an alias whose
/// rowids have gaps, an `AUTOINCREMENT` table with an odd name, a `WITHOUT ROWID` table,
/// generated columns, a column named `rowid`, an index, a view and a trigger over several lines,
/// a page size, an auto-vacuum mode, `user_version` and `application_id`, in WAL mode.
fn tricky(path: &Path) {
    fs::create_dir_all(path.parent().expect("parent")).expect("mkdir");
    let conn = Connection::open(path).expect("open");
    conn.execute_batch(
        "PRAGMA page_size = 8192;
         PRAGMA auto_vacuum = INCREMENTAL;
         CREATE TABLE plain (body TEXT, n REAL, b BLOB, any);
         CREATE TABLE \"we\"\"ird\" (id INTEGER PRIMARY KEY AUTOINCREMENT, v);
         CREATE TABLE keyed (k TEXT PRIMARY KEY, v) WITHOUT ROWID;
         CREATE TABLE gen (
             a INTEGER,
             b INTEGER GENERATED ALWAYS AS (a * 2) VIRTUAL,
             c INTEGER GENERATED ALWAYS AS (a + 1) STORED
         );
         CREATE TABLE shadowed (rowid TEXT, v);
         CREATE INDEX plain_body ON plain (body);
         CREATE VIEW doubled AS
             SELECT a, b FROM gen;
         CREATE TRIGGER gen_log AFTER INSERT ON gen
         BEGIN
             INSERT INTO plain (body) VALUES ('trigger');
         END;
         PRAGMA user_version = 7;
         PRAGMA application_id = 1234;
         PRAGMA journal_mode = WAL;",
    )
    .expect("schema");
    let texts = [
        "",
        "it's",
        "two\nlines\r\nand a tab\t",
        "quote '' and \"double\"",
        "unicode: \u{1F41D} \u{0436}",
        "nul \0 inside",
        "--not a comment",
    ];
    let mut bits = Bits(0x9E37_79B9_7F4A_7C15);
    let mut reals = vec![
        0.0,
        -0.0,
        0.1,
        1.0,
        1.0 / 3.0,
        1e16,
        -2.5e-300,
        5e-324,
        f64::MIN_POSITIVE,
        f64::MAX,
        f64::MIN,
        f64::INFINITY,
        f64::NEG_INFINITY,
    ];
    while reals.len() < 400 {
        let r = f64::from_bits(bits.next());
        if !r.is_nan() {
            reals.push(r);
        }
    }
    conn.execute_batch("BEGIN").expect("begin");
    let mut rowid = 3i64;
    for (i, r) in reals.iter().enumerate() {
        let body = texts[i % texts.len()];
        let blob: Vec<u8> = (0..i % 7)
            .map(|b| u8::try_from(b * 37 % 256).expect("byte"))
            .collect();
        conn.execute(
            "INSERT INTO plain (rowid, body, n, b, any) VALUES (?1, ?2, ?3, ?4, ?5)",
            (rowid, body, r, blob, r),
        )
        .expect("insert");
        rowid += 1 + i64::try_from(i % 5).expect("gap");
    }
    conn.execute_batch(
        "INSERT INTO plain (body, any) VALUES (CAST(X'ff00fe' AS TEXT), -9223372036854775808);
         INSERT INTO plain (body, any) VALUES (NULL, 9223372036854775807);
         INSERT INTO plain (body, b, any) VALUES ('empty blob', X'', -1);
         INSERT INTO \"we\"\"ird\" (v) VALUES ('a'), ('b'), ('c');
         DELETE FROM \"we\"\"ird\" WHERE v = 'c';
         INSERT INTO keyed VALUES ('z', 1), ('a', 2.5), ('m', NULL);
         INSERT INTO gen (a) VALUES (1), (2), (40);
         DELETE FROM gen WHERE a = 2;
         INSERT INTO shadowed (rowid, v) VALUES ('text in rowid', 1);
         INSERT INTO shadowed (_rowid_, rowid, v) VALUES (77, 'kept at 77', 2);
         COMMIT;",
    )
    .expect("rows");
}

/// One value with its storage class and exact bits.
fn cell(value: ValueRef<'_>) -> String {
    let hex = |bytes: &[u8]| {
        bytes.iter().fold(String::new(), |mut hex, b| {
            let _ = write!(hex, "{b:02x}");
            hex
        })
    };
    match value {
        ValueRef::Null => "null".into(),
        ValueRef::Integer(i) => format!("integer {i}"),
        ValueRef::Real(r) => format!("real {:016x}", r.to_bits()),
        ValueRef::Text(t) => format!("text {}", hex(t)),
        ValueRef::Blob(b) => format!("blob {}", hex(b)),
    }
}

/// Everything a rebuild must keep: the schema, the pragmas and every row of [`TABLES`].
fn contents(path: &Path) -> Vec<String> {
    let conn = Connection::open(path).expect("open");
    let mut out = Vec::new();
    let mut schema = conn
        .prepare("SELECT type, name, tbl_name, ifnull(sql, '') FROM sqlite_schema ORDER BY name")
        .expect("schema");
    let rows = schema
        .query_map([], |r| {
            Ok(format!(
                "{} {} {} {}",
                r.get::<_, String>(0)?,
                r.get::<_, String>(1)?,
                r.get::<_, String>(2)?,
                r.get::<_, String>(3)?
            ))
        })
        .expect("query");
    out.extend(rows.map(|r| r.expect("row")));
    for pragma in [
        "page_size",
        "auto_vacuum",
        "user_version",
        "application_id",
        "encoding",
    ] {
        let value: String = conn
            .query_row(&format!("SELECT * FROM pragma_{pragma}"), [], |r| {
                r.get_ref(0).map(cell)
            })
            .expect("pragma");
        out.push(format!("{pragma} {value}"));
    }
    for (table, columns) in TABLES {
        let mut stmt = conn
            .prepare(&format!("SELECT {columns} FROM {table}"))
            .expect("select");
        let width = stmt.column_count();
        let mut rows = stmt.query([]).expect("query");
        while let Some(row) = rows.next().expect("next") {
            let cells: Vec<String> = (0..width)
                .map(|i| cell(row.get_ref(i).expect("cell")))
                .collect();
            out.push(format!("{table}: {}", cells.join(" | ")));
        }
    }
    out
}

/// The database built from the rows copy `copy` beside it, after its `integrity_check`.
fn rebuilt(copy: &Path) -> PathBuf {
    let db = copy.with_extension("rebuilt.db");
    load(copy, &db).expect("load");
    let check: String = Connection::open(&db)
        .and_then(|c| c.query_row("PRAGMA integrity_check", [], |r| r.get(0)))
        .expect("integrity_check");
    assert_eq!(check, "ok");
    db
}

#[test]
fn a_rows_copy_rebuilds_every_value_object_and_pragma_and_dumps_the_same_again() {
    let root = Root::new();
    let db = root.srv.join("tricky.db");
    tricky(&db);
    let copy = root.path.join("spool/example/tricky.db.sql");
    dump(&db, &copy).expect("dump");
    let text = fs::read(&copy).expect("copy");
    assert!(text.starts_with(format!("{HEADER}\n").as_bytes()));
    assert!(text.ends_with(b"COMMIT;\n"));
    let leftovers: Vec<_> = fs::read_dir(copy.parent().expect("dir"))
        .expect("spool")
        .map(|e| e.expect("entry").file_name())
        .collect();
    assert_eq!(leftovers, ["tricky.db.sql"]);
    let restored = rebuilt(&copy);
    let before = contents(&db);
    assert!(before.len() > 400, "{before:?}");
    assert_eq!(contents(&restored), before);
    let again = root.path.join("again.sql");
    dump(&restored, &again).expect("dump the rebuilt");
    assert_eq!(fs::read(&again).expect("again"), text);
    let mode: String = Connection::open(&restored)
        .and_then(|c| c.query_row("PRAGMA journal_mode", [], |r| r.get(0)))
        .expect("journal mode");
    assert_eq!(mode, "delete");
}

#[test]
fn rows_written_once_keep_their_bytes_in_the_next_copy() {
    let root = Root::new();
    let db = root.srv.join("app.db");
    make_db(&db, "WAL", 2000);
    let first = root.path.join("first.sql");
    let same = root.path.join("same.sql");
    let next = root.path.join("next.sql");
    dump(&db, &first).expect("dump");
    dump(&db, &same).expect("dump");
    let first = fs::read_to_string(&first).expect("first");
    assert_eq!(fs::read_to_string(&same).expect("same"), first);
    add_rows(&Connection::open(&db).expect("open"), 10);
    dump(&db, &next).expect("dump");
    let next = fs::read_to_string(&next).expect("next");
    let last_row = first.rfind("INSERT INTO \"items\"").expect("a row");
    let kept = &first[..=last_row + first[last_row..].find('\n').expect("line")];
    assert!(next.starts_with(kept));
    assert_eq!(
        next.lines().filter(|l| l.starts_with("INSERT")).count(),
        2010
    );
    assert!(next.contains("INSERT INTO \"items\" VALUES(2010,'body-2010');\n"));
}

/// The `body` of every row of `notes` in the database `path`.
fn notes(path: &Path) -> Vec<String> {
    let conn = Connection::open(path).expect("open");
    let mut stmt = conn
        .prepare("SELECT body FROM notes ORDER BY rowid")
        .expect("select");
    stmt.query_map([], |row| row.get(0))
        .expect("query")
        .map(|body| body.expect("body"))
        .collect()
}

/// A text of `breaks` line breaks with the characters a quoted literal has to escape.
fn broken(breaks: usize) -> String {
    let mut text = String::from("it's '||char(10)||' as text");
    for n in 0..breaks {
        let _ = write!(text, "\n{}", ["", "'", "''", "\u{0436} \"x\""][n % 4]);
    }
    text
}

#[test]
fn a_text_with_any_number_of_line_breaks_comes_back() {
    let root = Root::new();
    let db = root.srv.join("notes.db");
    let texts: Vec<String> = [0, 1, 400, 401, 499, 500, 10_000]
        .into_iter()
        .map(broken)
        .chain(["\n".repeat(400), "\n".repeat(500)])
        .collect();
    let conn = Connection::open(&db).expect("open");
    conn.execute_batch("CREATE TABLE notes (body TEXT)")
        .expect("table");
    for text in &texts {
        conn.execute("INSERT INTO notes VALUES (?1)", [text])
            .expect("insert");
    }
    let copy = root.path.join("notes.sql");
    dump(&db, &copy).expect("dump");
    assert!(
        notes(&rebuilt(&copy)) == texts,
        "the texts came back changed"
    );
}

#[test]
fn a_copy_of_the_older_form_with_many_line_breaks_is_rebuilt() {
    let root = Root::new();
    let quoted = |text: &str| {
        format!(
            "'{}'",
            text.replace('\'', "''").replace('\n', "'||char(10)||'")
        )
    };
    let texts = [broken(1000), broken(3), "\n".repeat(500), String::new()];
    let copy = root.path.join("old.sql");
    write(
        &copy,
        format!(
            "{HEADER}\nBEGIN TRANSACTION;\nCREATE TABLE notes (body TEXT, \"o\"\"d'd\", b);\n{}COMMIT;\n",
            texts.iter().fold(String::new(), |mut rows, text| {
                let _ = writeln!(
                    rows,
                    "INSERT INTO \"notes\"(rowid,body,\"o\"\"d'd\",b) VALUES(NULL,{0},{0},X'00ff');",
                    quoted(text)
                );
                rows
            })
        ),
    );
    let db = rebuilt(&copy);
    assert!(notes(&db) == texts, "the texts came back changed");
    let same: i64 = Connection::open(&db)
        .and_then(|c| {
            c.query_row(
                "SELECT count(*) FROM notes WHERE body IS \"o\"\"d'd\" AND b = X'00ff'",
                [],
                |row| row.get(0),
            )
        })
        .expect("count");
    assert_eq!(same, 4);
}

#[test]
fn a_database_whose_autoincrement_table_was_dropped_is_rebuilt() {
    let root = Root::new();
    let db = root.srv.join("notes.db");
    Connection::open(&db)
        .and_then(|c| {
            c.execute_batch(
                "CREATE TABLE gone (id INTEGER PRIMARY KEY AUTOINCREMENT);
                 INSERT INTO gone VALUES (1);
                 DROP TABLE gone;
                 CREATE TABLE notes (body TEXT);
                 INSERT INTO notes VALUES ('AUTOINCREMENT');",
            )
        })
        .expect("database");
    let copy = root.path.join("notes.sql");
    dump(&db, &copy).expect("dump");
    let text = fs::read_to_string(&copy).expect("copy");
    assert!(!text.contains("sqlite_sequence"), "{text}");
    assert_eq!(notes(&rebuilt(&copy)), ["AUTOINCREMENT"]);

    // The copy as it was written before.
    let old = root.path.join("old.sql");
    write(
        &old,
        text.replace(
            "PRAGMA user_version",
            "DELETE FROM sqlite_sequence;\nPRAGMA user_version",
        ),
    );
    assert_eq!(notes(&rebuilt(&old)), ["AUTOINCREMENT"]);
}

#[test]
fn a_copy_that_cannot_be_rebuilt_leaves_the_previous_one() {
    let root = Root::new();
    let db = root.srv.join("notes.db");
    let conn = Connection::open(&db).expect("open");
    conn.execute_batch(
        "CREATE TABLE notes (body TEXT CHECK (body <> 'odd'));
         INSERT INTO notes VALUES ('kept');",
    )
    .expect("database");
    let copy = root.path.join("spool/notes.db.sql");
    dump(&db, &copy).expect("dump");
    let before = fs::read(&copy).expect("copy");
    conn.execute_batch(
        "PRAGMA ignore_check_constraints = ON;
         INSERT INTO notes VALUES ('odd');",
    )
    .expect("a row its own schema refuses");
    match dump(&db, &copy) {
        Err(CopyError::Failed(reason)) => assert!(
            reason.starts_with("the copy cannot be rebuilt: line ")
                && reason.contains("CHECK constraint failed"),
            "{reason}"
        ),
        other => panic!("{other:?}"),
    }
    assert_eq!(fs::read(&copy).expect("copy"), before);
    let names: Vec<_> = fs::read_dir(copy.parent().expect("spool"))
        .expect("spool")
        .map(|e| e.expect("entry").file_name())
        .collect();
    assert_eq!(names, ["notes.db.sql"]);
}

#[test]
fn a_virtual_table_or_another_encoding_is_refused_and_leaves_nothing() {
    let root = Root::new();
    let fts = root.srv.join("fts.db");
    fs::create_dir_all(&root.srv).expect("mkdir");
    Connection::open(&fts)
        .and_then(|c| c.execute_batch("CREATE VIRTUAL TABLE notes USING fts5(body);"))
        .expect("fts5");
    let utf16 = root.srv.join("utf16.db");
    Connection::open(&utf16)
        .and_then(|c| c.execute_batch("PRAGMA encoding = 'UTF-16le'; CREATE TABLE t (x);"))
        .expect("utf-16");
    let spool = root.path.join("spool");
    for (db, reason) in [
        (
            &fts,
            "the virtual table notes has no rows copy; copy the database with copy = \"pages\"",
        ),
        (
            &utf16,
            "its text encoding is UTF-16le; a rows copy needs UTF-8, copy it with copy = \"pages\"",
        ),
    ] {
        match dump(db, &spool.join("x.sql")) {
            Err(CopyError::Failed(got)) => assert_eq!(got, reason),
            other => panic!("{other:?}"),
        }
    }
    assert_eq!(fs::read_dir(&spool).expect("spool").count(), 0);
    assert!(matches!(
        dump(&root.srv.join("absent.db"), &spool.join("y.sql")),
        Err(CopyError::Gone)
    ));
}

#[test]
fn load_refuses_text_that_is_not_a_whole_rows_copy() {
    let root = Root::new();
    let db = root.srv.join("app.db");
    make_db(&db, "DELETE", 3);
    let copy = root.path.join("app.sql");
    dump(&db, &copy).expect("dump");
    let text = fs::read_to_string(&copy).expect("copy");
    let lines: Vec<&str> = text.lines().collect();
    let cut = format!("{}\n", lines[..lines.len() - 1].join("\n"));
    let broken = text.replacen("VALUES(2,", "VALUES(2,,", 1);
    let at = lines
        .iter()
        .position(|l| l.contains("VALUES(2,"))
        .expect("row 2")
        + 1;
    let comma = lines[at - 1].find("VALUES(2,").expect("the row") + "VALUES(2,".len();
    for (n, (body, reason)) in [
        (
            "SELECT 1;\n".to_owned(),
            format!("is not a rows copy: its first line is not {HEADER}"),
        ),
        (cut, "it ends before its COMMIT".to_owned()),
        (
            text[..text.len() - 1].to_owned(),
            format!("line {} is cut off", lines.len()),
        ),
        (
            broken,
            format!("line {at}: near \",\": syntax error at byte {comma}"),
        ),
    ]
    .into_iter()
    .enumerate()
    {
        let file = root.path.join(format!("bad-{n}.sql"));
        write(&file, body);
        let got = load(&file, &root.path.join(format!("bad-{n}.db")));
        assert_eq!(got, Err(reason));
    }
}

/// An initialised account whose one manifest holds `states`.
fn account(states: &str) -> Root {
    let root = Root::new();
    root.initialised();
    root.without_core(&format!("host = \"{HOST}\"\n"), states);
    root
}

/// `path` under `target`.
fn under(target: &Path, path: &Path) -> PathBuf {
    target.join(path.strip_prefix("/").expect("absolute"))
}

fn copy_tree(from: &Path, to: &Path) {
    fs::create_dir_all(to).expect("mkdir");
    for entry in fs::read_dir(from).expect("read") {
        let entry = entry.expect("entry");
        let dest = to.join(entry.file_name());
        if entry.file_type().expect("type").is_dir() {
            copy_tree(&entry.path(), &dest);
        } else {
            fs::copy(entry.path(), dest).expect("copy");
        }
    }
}

#[test]
fn copy_rows_goes_through_plan_backup_and_restore() {
    let root = Root::new();
    let db = root.srv.join("app.db");
    tricky(&db);
    let states = state(&db, "sqlite", "copy = \"rows\"\n");
    root.initialised();
    root.without_core(&format!("host = \"{HOST}\"\n"), &states);
    let spool_copy = root.spool().join("example/app.db.sql");

    let out = root.run(&["plan"]);
    assert_eq!(out.status.code(), Some(0), "{}", stderr(&out));
    let line = format!("sqlite example {} -> {} (rows)", s(&db), s(&spool_copy));
    assert!(
        stdout(&out).contains(&line),
        "{line} not in {:?}",
        stdout(&out)
    );

    let out = root.run(&["backup"]);
    assert_eq!(out.status.code(), Some(0), "{}", stderr(&out));
    let copied = format!("copied {} -> {} (rows, ", s(&db), s(&spool_copy));
    assert!(
        stdout(&out).iter().any(|l| l.starts_with(&copied)),
        "{copied} not in {:?}",
        stdout(&out)
    );
    let manifest: serde_json::Value =
        serde_json::from_slice(&fs::read(root.spool().join("manifest.json")).expect("manifest"))
            .expect("json");
    assert_eq!(
        manifest["files"][0],
        serde_json::json!({
            "spool": "example/app.db.sql",
            "source": s(&db),
            "kind": "sqlite",
            "module": "example",
            "copy": "rows",
        })
    );
    let out = root.run(&["backup"]);
    assert_eq!(out.status.code(), Some(0), "{}", stderr(&out));
    let reused = format!("reused {} -> {}", s(&db), s(&spool_copy));
    assert!(stdout(&out).contains(&reused), "{:?}", stdout(&out));

    copy_tree(&root.spool(), &root.stored(&root.spool()));
    let target = root.path.join("target");
    let out = root.run(&["restore", "local", &s(&target)]);
    assert_eq!(
        (out.status.code(), stderr(&out)),
        (Some(0), String::new()),
        "{:?}",
        stdout(&out)
    );
    let restored = under(&target, &db);
    let spool = under(&target, &root.spool());
    for line in [
        format!(
            "rebuilt {} -> {}: integrity_check ok",
            s(&spool.join("example/app.db.sql")),
            s(&restored)
        ),
        "restore: 1 of 1 databases moved and checked".to_owned(),
    ] {
        assert!(
            stdout(&out).contains(&line),
            "{line} not in {:?}",
            stdout(&out)
        );
    }
    assert_eq!(contents(&restored), contents(&db));
    assert!(!spool.join("example/app.db.sql").exists());
}

#[test]
fn a_rows_copy_that_cannot_be_rebuilt_is_a_failure_line_and_exit_1() {
    let root = account("");
    let spool = root.stored(&root.spool());
    write(
        &spool.join("manifest.json"),
        r#"{"files":[
            {"spool":"example/bad.sql","source":"/srv/example/bad.db","kind":"sqlite","module":"example","copy":"rows"},
            {"spool":"example/odd.db","source":"/srv/example/odd.db","kind":"sqlite","module":"example","copy":"lines"}
        ]}"#,
    );
    write(
        &spool.join("example/bad.sql"),
        format!("{HEADER}\nBEGIN TRANSACTION;\nCREATE TABLE t (x);\n"),
    );
    make_db(&spool.join("example/odd.db"), "DELETE", 1);
    let target = root.path.join("target");
    let out = root.run(&["restore", "local", &s(&target)]);
    assert_eq!(out.status.code(), Some(1));
    let restored = under(&target, &root.spool());
    assert_eq!(
        stderr(&out),
        format!(
            "paseka-backup: restore: {} -> {}: it ends before its COMMIT\n\
             paseka-backup: restore: {} -> {}: its copy lines is unknown\n",
            s(&restored.join("example/bad.sql")),
            s(&target.join("srv/example/bad.db")),
            s(&restored.join("example/odd.db")),
            s(&target.join("srv/example/odd.db")),
        )
    );
    let dir = target.join("srv/example");
    assert!(!dir.exists() || fs::read_dir(&dir).expect("dir").next().is_none());
    assert!(restored.join("example/bad.sql").exists());
}
