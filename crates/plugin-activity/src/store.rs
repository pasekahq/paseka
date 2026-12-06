//! The store `store.sqlite` (ADR-0147 section 4): opened in the directory the host names and
//! migrated forward from the package's `schema/NNNN-<slug>.sql`. It is never seeded: the kinds
//! are the owner's own.

use std::fs;
use std::path::{Path, PathBuf};

use rusqlite::Connection;

/// The store's file name in the plugin's state directory.
pub const FILE: &str = "store.sqlite";

/// A store error as one line.
pub fn sql(e: &rusqlite::Error) -> String {
    format!("store: {e}")
}

/// Opens (creating) the store in `dir`.
///
/// # Errors
/// The file cannot be opened.
pub fn open(dir: &Path) -> Result<Connection, String> {
    let conn = Connection::open(dir.join(FILE)).map_err(|e| sql(&e))?;
    conn.busy_timeout(std::time::Duration::from_secs(5))
        .map_err(|e| sql(&e))?;
    conn.execute_batch(
        "PRAGMA journal_mode=DELETE; PRAGMA synchronous=FULL; PRAGMA foreign_keys=ON;",
    )
    .map_err(|e| sql(&e))?;
    Ok(conn)
}

/// The migrations of `package` as `(number, path)`, by number.
///
/// # Errors
/// The directory cannot be read, or a file name is not `NNNN-<slug>.sql` or repeats a number.
pub fn migrations(package: &Path) -> Result<Vec<(i64, PathBuf)>, String> {
    let dir = package.join("schema");
    let entries = fs::read_dir(&dir).map_err(|e| format!("{}: {e}", dir.display()))?;
    let mut out = Vec::new();
    for entry in entries {
        let path = entry.map_err(|e| format!("{}: {e}", dir.display()))?.path();
        let Some(name) = path.file_name().and_then(|n| n.to_str()) else {
            continue;
        };
        let Some(stem) = name.strip_suffix(".sql") else {
            continue;
        };
        let number = stem
            .get(..4)
            .filter(|n| {
                n.bytes().all(|b| b.is_ascii_digit()) && stem.as_bytes().get(4) == Some(&b'-')
            })
            .and_then(|n| n.parse::<i64>().ok())
            .ok_or_else(|| format!("{name}: a migration is named NNNN-<slug>.sql"))?;
        out.push((number, path));
    }
    out.sort();
    for pair in out.windows(2) {
        if pair[0].0 == pair[1].0 {
            return Err(format!("two migrations numbered {}", pair[0].0));
        }
    }
    Ok(out)
}

/// The store's schema version.
///
/// # Errors
/// A database error.
pub fn version(conn: &Connection) -> Result<i64, String> {
    conn.query_row("PRAGMA user_version", [], |r| r.get(0))
        .map_err(|e| sql(&e))
}

/// The version of the store v0.1.0-alpha.9 created, the oldest one this release opens
/// (ADR-0175): a store of a version above 0 and below it is refused, never upgraded.
pub const OLDEST: i64 = 8;

/// Refuses a store older than [`OLDEST`].
///
/// # Errors
/// The store is older than [`OLDEST`], or its version cannot be read.
pub fn current(conn: &Connection) -> Result<(), String> {
    of_this_release(conn, version(conn)?)
}

fn of_this_release(conn: &Connection, version: i64) -> Result<(), String> {
    if (1..OLDEST).contains(&version) {
        return Err(format!(
            "{}: schema version {version}, older than {OLDEST}, the store of v0.1.0-alpha.9: a \
             store of an earlier release is not upgraded; remove the plugin's store directory \
             (its data is lost) or reinstall",
            conn.path().unwrap_or(FILE)
        ));
    }
    Ok(())
}

/// Applies every migration of `package` above the store's version, each in its own transaction;
/// answers the versions before and after. A new store gets every migration.
///
/// # Errors
/// The store is older than [`OLDEST`] ([`current`]), or a migration failed; the store keeps the
/// versions applied before it.
pub fn migrate(conn: &mut Connection, package: &Path) -> Result<(i64, i64), String> {
    let before = version(conn)?;
    of_this_release(conn, before)?;
    let mut now = before;
    for (number, path) in migrations(package)? {
        if number <= now {
            continue;
        }
        let text = fs::read_to_string(&path).map_err(|e| format!("{}: {e}", path.display()))?;
        let tx = conn.transaction().map_err(|e| sql(&e))?;
        tx.execute_batch(&text)
            .map_err(|e| format!("{}: {e}", path.display()))?;
        tx.execute_batch(&format!("PRAGMA user_version = {number}"))
            .map_err(|e| sql(&e))?;
        tx.commit().map_err(|e| sql(&e))?;
        now = number;
    }
    Ok((before, now))
}

/// The key a name is unique by: trimmed, lower case, inner runs of white space as one space.
pub fn key_of(name: &str) -> String {
    name.split_whitespace()
        .collect::<Vec<_>>()
        .join(" ")
        .to_lowercase()
}
