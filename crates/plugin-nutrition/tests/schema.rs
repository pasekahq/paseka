//! The store's schema as a fresh install creates it (ADR-0175): the package's migrations give
//! exactly the tables, columns, indexes, rows and version pinned in `tests/schema.txt`, and a
//! store of an earlier release is refused with one clear error and left as it was.

#![allow(missing_docs, clippy::unwrap_used)]

use std::fmt::Write as _;
use std::path::{Path, PathBuf};

use paseka_plugin_nutrition::store;
use rusqlite::types::ValueRef;

/// The version of a store of an earlier release.
const EARLIER: i64 = 1;

struct Scratch(PathBuf);

impl Scratch {
    fn new(tag: &str) -> Self {
        let dir = std::env::temp_dir().join(format!(
            "paseka-nutrition-schema-{tag}-{}",
            std::process::id()
        ));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        Self(dir)
    }
}

impl Drop for Scratch {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

fn package() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("../../plugins/nutrition")
}

/// `sql` without its comments, each run of white space one space and none beside a bracket or a
/// comma, and without double quotes: the text SQLite keeps of a table is the statement as written,
/// and an `ALTER TABLE` rewrites it in its own layout.
fn normal(sql: &str) -> String {
    let text: Vec<&str> = sql
        .lines()
        .map(|line| line.split("--").next().unwrap_or_default())
        .collect();
    let mut out = text
        .join(" ")
        .split_whitespace()
        .collect::<Vec<_>>()
        .join(" ");
    out = out.replace('"', "");
    for mark in ["(", ")", ","] {
        out = out
            .replace(&format!(" {mark}"), mark)
            .replace(&format!("{mark} "), mark);
    }
    out
}

/// The store's version, every object of its schema and every row of its tables, one per line.
fn dump(path: &Path) -> String {
    let conn = rusqlite::Connection::open(path).unwrap();
    let version: i64 = conn
        .query_row("PRAGMA user_version", [], |r| r.get(0))
        .unwrap();
    let mut out = format!("user_version {version}\n");
    let objects: Vec<(String, String, String, Option<String>)> = conn
        .prepare("SELECT type, name, tbl_name, sql FROM sqlite_master ORDER BY type, name")
        .unwrap()
        .query_map([], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?)))
        .unwrap()
        .collect::<Result<_, _>>()
        .unwrap();
    for (ty, name, table, sql) in &objects {
        let sql = sql.as_deref().map_or_else(|| "-".to_owned(), normal);
        writeln!(out, "{ty} {name} on {table}: {sql}").unwrap();
    }
    for (_, name, ..) in objects.iter().filter(|o| o.0 == "table") {
        let mut stmt = conn.prepare(&format!("SELECT * FROM \"{name}\"")).unwrap();
        let columns = stmt.column_count();
        let mut rows: Vec<String> = stmt
            .query_map([], |r| {
                let mut values = Vec::new();
                for i in 0..columns {
                    values.push(match r.get_ref(i)? {
                        ValueRef::Null => "NULL".to_owned(),
                        ValueRef::Integer(n) => n.to_string(),
                        ValueRef::Real(x) => x.to_string(),
                        ValueRef::Text(t) => format!("'{}'", String::from_utf8_lossy(t)),
                        ValueRef::Blob(b) => format!("blob of {} bytes", b.len()),
                    });
                }
                Ok(values.join(", "))
            })
            .unwrap()
            .collect::<Result<_, _>>()
            .unwrap();
        rows.sort();
        for row in rows {
            writeln!(out, "row of {name}: {row}").unwrap();
        }
    }
    out
}

#[test]
fn a_fresh_store_has_the_pinned_schema() {
    let s = Scratch::new("fresh");
    let mut conn = store::open(&s.0).unwrap();
    let (before, _) = store::migrate(&mut conn, &package()).unwrap();
    assert_eq!(before, 0);
    drop(conn);
    let got = dump(&s.0.join(store::FILE));
    let pinned = Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/schema.txt");
    let want = std::fs::read_to_string(&pinned).unwrap_or_default();
    assert!(
        got == want,
        "the fresh store differs from {}; it is:\n{got}",
        pinned.display()
    );
    // Migrating again changes nothing.
    let mut conn = store::open(&s.0).unwrap();
    let (again, now) = store::migrate(&mut conn, &package()).unwrap();
    assert_eq!(again, now);
    drop(conn);
    assert_eq!(dump(&s.0.join(store::FILE)), got);
}

#[test]
fn a_store_of_an_earlier_release_is_refused_and_left_alone() {
    let s = Scratch::new("earlier");
    let mut conn = store::open(&s.0).unwrap();
    conn.execute_batch(&format!(
        "CREATE TABLE old (id INTEGER PRIMARY KEY); PRAGMA user_version = {EARLIER};"
    ))
    .unwrap();
    let refused = store::migrate(&mut conn, &package()).unwrap_err();
    let head = format!(
        "{}: schema version {EARLIER}, below this package's first migration ",
        s.0.join(store::FILE).display()
    );
    assert!(refused.starts_with(&head), "{refused}");
    assert!(
        refused.contains("remove the plugin's store directory"),
        "{refused}"
    );
    assert_eq!(store::current(&conn, &package()).unwrap_err(), refused);
    assert_eq!(store::version(&conn).unwrap(), EARLIER);
}
