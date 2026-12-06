//! The store's schema (ADR-0175): a fresh install's migrations give exactly the tables, columns,
//! indexes, rows and version pinned in `tests/schema.txt`; a store v0.1.0-alpha.9 created (its
//! migrations as released, in `tests/alpha9/schema`) opens as it is and takes a later migration
//! like a fresh one; an older store is refused with one clear error and left as it was.

#![allow(missing_docs, clippy::unwrap_used)]

use std::fmt::Write as _;
use std::path::{Path, PathBuf};

use paseka_plugin_activity::store;
use rusqlite::types::ValueRef;

/// A row of the owner's data, the same in every store this test makes.
const SAMPLE: &str = "INSERT INTO kind (key, name, unit, aggregate, origin, created_at) VALUES ('push-ups', 'Push-ups', 'times', 'sum', 'owner', 1);";

struct Scratch(PathBuf);

impl Scratch {
    fn new(tag: &str) -> Self {
        let dir = std::env::temp_dir().join(format!(
            "paseka-activity-schema-{tag}-{}",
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
    Path::new(env!("CARGO_MANIFEST_DIR")).join("../../plugins/activity")
}

/// The package's migrations as v0.1.0-alpha.9 released them.
fn alpha9() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/alpha9")
}

/// The number of the package's last migration.
fn last() -> i64 {
    store::migrations(&package()).unwrap().last().unwrap().0
}

/// A package of the migrations of [`package`] and one more after them.
fn later(s: &Scratch) -> PathBuf {
    let schema = s.0.join("later/schema");
    std::fs::create_dir_all(&schema).unwrap();
    for (_, path) in store::migrations(&package()).unwrap() {
        std::fs::copy(&path, schema.join(path.file_name().unwrap())).unwrap();
    }
    std::fs::write(
        schema.join(format!("{:04}-later.sql", last() + 1)),
        "CREATE TABLE later (id INTEGER PRIMARY KEY);",
    )
    .unwrap();
    s.0.join("later")
}

/// A new store in `dir` migrated with the migrations of `package` up to `to`, holding [`SAMPLE`].
fn made(dir: &Path, package: &Path, to: i64) {
    std::fs::create_dir_all(dir).unwrap();
    let mut conn = store::open(dir).unwrap();
    assert_eq!(store::migrate(&mut conn, package).unwrap(), (0, to));
    conn.execute_batch(SAMPLE).unwrap();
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
fn an_alpha_9_store_opens_as_it_is_and_takes_a_later_migration() {
    let s = Scratch::new("alpha9");
    let (old, new) = (s.0.join("alpha9"), s.0.join("fresh"));
    made(&old, &alpha9(), store::OLDEST);
    // The package opens it at its version and applies only what came after v0.1.0-alpha.9.
    let mut conn = store::open(&old).unwrap();
    store::current(&conn).unwrap();
    assert_eq!(
        store::migrate(&mut conn, &package()).unwrap(),
        (store::OLDEST, last())
    );
    drop(conn);
    // A fresh store holding the same row is the same store: schema, version and the owner's row.
    made(&new, &package(), last());
    assert_eq!(dump(&old.join(store::FILE)), dump(&new.join(store::FILE)));
    // A later migration applies to both alike.
    let later = later(&s);
    for dir in [&old, &new] {
        let mut conn = store::open(dir).unwrap();
        assert_eq!(
            store::migrate(&mut conn, &later).unwrap(),
            (last(), last() + 1)
        );
    }
    assert_eq!(dump(&old.join(store::FILE)), dump(&new.join(store::FILE)));
}

#[test]
fn a_store_older_than_alpha_9_is_refused_and_left_alone() {
    let s = Scratch::new("older");
    let older = store::OLDEST - 1;
    let mut conn = store::open(&s.0).unwrap();
    conn.execute_batch(&format!(
        "CREATE TABLE old (id INTEGER PRIMARY KEY); PRAGMA user_version = {older};"
    ))
    .unwrap();
    let refused = store::migrate(&mut conn, &package()).unwrap_err();
    let head = format!(
        "{}: schema version {older}, older than {}, the store of v0.1.0-alpha.9: ",
        s.0.join(store::FILE).display(),
        store::OLDEST
    );
    assert!(refused.starts_with(&head), "{refused}");
    assert!(
        refused.contains("remove the plugin's store directory"),
        "{refused}"
    );
    assert_eq!(store::current(&conn).unwrap_err(), refused);
    assert_eq!(store::version(&conn).unwrap(), older);
}
