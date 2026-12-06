//! The store `store.sqlite` (ADR-0133 section 3): opened in the directory the host names,
//! migrated forward from the package's `schema/NNNN-<slug>.sql`, seeded once from
//! `seed/products.json`.

use std::fs;
use std::path::{Path, PathBuf};

use rusqlite::{Connection, params};
use serde::Deserialize;

use crate::values::{self, Values};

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

/// Refuses a store of an earlier release (ADR-0175): a version above 0 and below `package`'s
/// first migration, which creates the whole schema. Such a store is never upgraded.
///
/// # Errors
/// The store is of an earlier release, or its version or the package's migrations cannot be
/// read.
pub fn current(conn: &Connection, package: &Path) -> Result<(), String> {
    of_this_release(conn, version(conn)?, &migrations(package)?)
}

fn of_this_release(
    conn: &Connection,
    version: i64,
    migrations: &[(i64, PathBuf)],
) -> Result<(), String> {
    match migrations.first() {
        Some((first, _)) if (1..*first).contains(&version) => Err(format!(
            "{}: schema version {version}, below this package's first migration {first}: a \
             store of an earlier release is not upgraded; remove the plugin's store directory \
             (its data is lost) or reinstall",
            conn.path().unwrap_or(FILE)
        )),
        _ => Ok(()),
    }
}

/// Applies every migration of `package` above the store's version, each in its own transaction;
/// answers the versions before and after. A new store gets the package's first migration, which
/// creates the whole schema, and those after it.
///
/// # Errors
/// The store is of an earlier release ([`current`]), or a migration failed; the store keeps the
/// versions applied before it.
pub fn migrate(conn: &mut Connection, package: &Path) -> Result<(i64, i64), String> {
    let before = version(conn)?;
    let migrations = migrations(package)?;
    of_this_release(conn, before, &migrations)?;
    let mut now = before;
    for (number, path) in migrations {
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

/// One product of the seed.
#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
struct SeedProduct {
    key: String,
    name: String,
    #[serde(default)]
    aliases: Vec<String>,
    #[serde(default = "grams")]
    unit: String,
    #[serde(default)]
    piece_g: Option<f64>,
    #[serde(default)]
    portion: Option<f64>,
    per_100: Values,
}

fn grams() -> String {
    "g".to_owned()
}

/// Loads `seed/products.json` of `package` into the catalogue, every value an `estimate`, skipping
/// keys the catalogue has; answers how many were added.
///
/// # Errors
/// The file is unreadable or malformed, a product lacks one of the seven values, or the
/// database failed.
pub fn seed(conn: &mut Connection, package: &Path, now: i64) -> Result<usize, String> {
    let path = package.join("seed").join("products.json");
    if !path.is_file() {
        return Ok(0);
    }
    let text = fs::read_to_string(&path).map_err(|e| format!("{}: {e}", path.display()))?;
    let products: Vec<SeedProduct> =
        serde_json::from_str(&text).map_err(|e| format!("{}: {e}", path.display()))?;
    let tx = conn.transaction().map_err(|e| sql(&e))?;
    let mut added = 0;
    for p in products {
        let what = format!("seed {}", p.key);
        values::check(&p.per_100, &what)?;
        let missing = values::missing(&p.per_100);
        if !missing.is_empty() {
            return Err(format!("{what}: missing {}", missing.join(", ")));
        }
        let exists: bool = tx
            .query_row(
                "SELECT EXISTS (SELECT 1 FROM product WHERE key = ?1)",
                params![p.key],
                |r| r.get(0),
            )
            .map_err(|e| sql(&e))?;
        if exists {
            continue;
        }
        let sources: serde_json::Map<String, serde_json::Value> = p
            .per_100
            .keys()
            .map(|k| (k.clone(), serde_json::Value::from("estimate")))
            .collect();
        let aliases: Vec<String> = p.aliases.iter().map(|a| a.to_lowercase()).collect();
        tx.execute(
            "INSERT INTO product (key, version, name, aliases, unit, piece_g, portion, per_100,
                                  sources, valid_from, origin)
             VALUES (?1, 1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, 'seed')",
            params![
                p.key,
                p.name,
                serde_json::to_string(&aliases).map_err(|e| e.to_string())?,
                p.unit,
                p.piece_g,
                p.portion,
                serde_json::to_string(&p.per_100).map_err(|e| e.to_string())?,
                serde_json::Value::Object(sources).to_string(),
                now
            ],
        )
        .map_err(|e| sql(&e))?;
        added += 1;
    }
    tx.commit().map_err(|e| sql(&e))?;
    Ok(added)
}
