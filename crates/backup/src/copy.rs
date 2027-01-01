//! Steps 6 and 7 of a run for the databases (ADR-0118 sections 7.2 to 7.4): which need a new
//! copy by fingerprint, the spool's free space, then the copies.

use std::fs;
use std::io::ErrorKind;
use std::os::unix::fs::MetadataExt;
use std::path::{Path, PathBuf};
use std::time::Instant;

use serde_json::{Map, Value, json};

use crate::config::Check;
use crate::plan::Database;
use crate::rows;
use crate::shown;
use crate::spool::{Spool, temporaries, write_atomic};
use crate::sqlite::{self, CopyError, Limits};

/// The fingerprint store, outside every module directory of the spool.
pub const FINGERPRINTS: &str = ".fingerprints.json";
/// The check of a rows copy in the fingerprint store and in its `copied` line.
const ROWS: &str = "rows";

/// One MiB in bytes.
pub const MIB: u64 = 1 << 20;

/// The outcome of the copies.
#[derive(Debug, Default, Clone, PartialEq, Eq)]
pub struct Copies {
    /// The stdout lines: `copied`, `reused` and `skipped`, in order.
    pub lines: Vec<String>,
    /// One stderr line per failure; the run exits 1 when there is any.
    pub failures: Vec<String>,
    /// The spool names of the found and optional databases skipped as gone; no state of the run
    /// names their old copies.
    pub dropped: Vec<PathBuf>,
}

/// Inode, size and modification time in nanoseconds of one file.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct Stat {
    ino: u64,
    size: u64,
    mtime: i64,
    mtime_nsec: i64,
}

impl Stat {
    fn of(meta: &fs::Metadata) -> Self {
        Self {
            ino: meta.ino(),
            size: meta.len(),
            mtime: meta.mtime(),
            mtime_nsec: meta.mtime_nsec(),
        }
    }

    fn to_json(self) -> Value {
        json!([self.ino, self.size, self.mtime, self.mtime_nsec])
    }

    fn from_json(value: &Value) -> Option<Self> {
        match value.as_array()?.as_slice() {
            [ino, size, mtime, nsec] => Some(Self {
                ino: ino.as_u64()?,
                size: size.as_u64()?,
                mtime: mtime.as_i64()?,
                mtime_nsec: nsec.as_i64()?,
            }),
            _ => None,
        }
    }
}

/// What a copy was taken from: the database file, its `-wal` when not empty, and the check, or
/// `rows` for a rows copy.
#[derive(Debug, Clone, PartialEq, Eq)]
struct Fingerprint {
    db: Stat,
    wal: Option<Stat>,
    check: &'static str,
}

/// One entry of the store: the source's fingerprint and the copy's own stat.
#[derive(Debug, Clone, PartialEq, Eq)]
struct Entry {
    source: Fingerprint,
    copy: Stat,
}

impl Entry {
    fn to_json(&self) -> Value {
        json!({
            "db": self.source.db.to_json(),
            "wal": self.source.wal.map_or(Value::Null, Stat::to_json),
            "check": self.source.check,
            "copy": self.copy.to_json(),
        })
    }

    fn from_json(value: &Value) -> Option<Self> {
        let check = match value.get("check")?.as_str()? {
            ROWS => ROWS,
            "auto" => Check::Auto.name(),
            "integrity" => Check::Integrity.name(),
            "quick" => Check::Quick.name(),
            "none" => Check::None.name(),
            _ => return None,
        };
        let wal = match value.get("wal")? {
            Value::Null => None,
            wal => Some(Stat::from_json(wal)?),
        };
        Some(Self {
            source: Fingerprint {
                db: Stat::from_json(value.get("db")?)?,
                wal,
                check,
            },
            copy: Stat::from_json(value.get("copy")?)?,
        })
    }
}

/// The fingerprint of `db`, or none when it does not exist.
fn fingerprint(db: &Database) -> std::io::Result<Option<Fingerprint>> {
    let resolved = match fs::canonicalize(&db.path) {
        Ok(path) => path,
        Err(e) if e.kind() == ErrorKind::NotFound => return Ok(None),
        Err(e) => return Err(e),
    };
    let meta = fs::metadata(&resolved)?;
    let mut wal = resolved.into_os_string();
    wal.push("-wal");
    let wal = match fs::metadata(&wal) {
        Ok(meta) if meta.len() > 0 => Some(Stat::of(&meta)),
        Ok(_) => None,
        Err(e) if e.kind() == ErrorKind::NotFound => None,
        Err(e) => return Err(e),
    };
    Ok(Some(Fingerprint {
        db: Stat::of(&meta),
        wal,
        check: if db.rows { ROWS } else { db.check.name() },
    }))
}

/// The store's entries by spool name, and a line when the file exists but cannot be read.
pub(crate) fn load(file: &Path) -> (Map<String, Value>, Option<String>) {
    let unreadable = |reason: String| {
        Some(format!(
            "fingerprints {} cannot be read: {reason}; every database is copied",
            shown(file)
        ))
    };
    match fs::read(file) {
        Ok(bytes) => match serde_json::from_slice::<Value>(&bytes) {
            Ok(Value::Object(map)) => (map, None),
            Ok(_) => (Map::new(), unreadable("not a JSON object".into())),
            Err(e) => (Map::new(), unreadable(e.to_string())),
        },
        Err(e) if e.kind() == ErrorKind::NotFound => (Map::new(), None),
        Err(e) => (Map::new(), unreadable(e.to_string())),
    }
}

/// Writes the store through a temporary file, mode 0600.
pub(crate) fn save(file: &Path, map: &Map<String, Value>) -> std::io::Result<()> {
    write_atomic(
        file,
        &serde_json::to_vec(map).map_err(std::io::Error::other)?,
    )
}

/// Copies the databases of a run into `spool`: an unchanged one with an intact copy is reused,
/// one gone is skipped (a required one is missing), and the copies of the others are made.
/// `reserve` is the bytes the run's command outputs may take in the spool besides the copies.
/// Before each copy its stale temporary files and a previous copy above
/// `limits.drop_previous_above` are removed, and the free space counts their bytes as free.
///
/// # Errors
/// The one line that stops the run before any copy: the spool's free space is below what the
/// copies and `reserve` need, or cannot be read.
pub fn copy_databases(
    spool: &Spool,
    databases: &[Database],
    reserve: u64,
    limits: &Limits,
) -> Result<Copies, String> {
    let mut out = Copies::default();
    let file = spool.dir().join(FINGERPRINTS);
    let (mut store, unreadable) = load(&file);
    out.lines.extend(unreadable);
    let mut todo = Vec::new();
    let mut need = reserve;
    let mut freed = 0u64;
    for db in databases {
        let copy = spool.dir().join(&db.spool_name);
        let source = match fingerprint(db) {
            Ok(Some(source)) => source,
            Ok(None) => {
                out.gone(db);
                continue;
            }
            Err(e) => {
                out.failures.push(format!(
                    "paseka-backup: copy: {}: cannot be read: {e}",
                    shown(&db.path)
                ));
                continue;
            }
        };
        let key = db.spool_name.to_str();
        let previous = key.and_then(|k| store.get(k)).and_then(Entry::from_json);
        let intact = previous.is_some_and(|entry| {
            entry.source == source
                && copy
                    .symlink_metadata()
                    .is_ok_and(|meta| meta.is_file() && Stat::of(&meta) == entry.copy)
        });
        if intact {
            out.lines
                .push(format!("reused {} -> {}", shown(&db.path), shown(&copy)));
            continue;
        }
        let removals = match removals(&copy, limits) {
            Ok(removals) => removals,
            Err(line) => {
                out.failures.push(line);
                continue;
            }
        };
        freed = freed.saturating_add(removals.iter().map(|(_, size)| size).sum());
        // A rows copy writes text, blobs in hex, so up to twice the database, and builds a database
        // from it to check it.
        let size = source
            .db
            .size
            .saturating_add(source.wal.map_or(0, |w| w.size));
        need = need.saturating_add(if db.rows {
            size.saturating_mul(3)
        } else {
            size
        });
        todo.push((db, copy, source, removals));
    }
    if need > 0 {
        room(spool, need, freed)?;
    }
    let mut changed = false;
    for (db, copy, source, removals) in todo {
        if let Err(line) = remove_all(&removals) {
            out.failures.push(line);
            continue;
        }
        if removals.iter().any(|(path, _)| *path == copy)
            && let Some(key) = db.spool_name.to_str()
        {
            changed |= store.remove(key).is_some();
        }
        let started = Instant::now();
        let made = if db.rows {
            rows::dump(&db.path, &copy).map(|()| ROWS.to_owned())
        } else {
            sqlite::copy(&db.path, &copy, db.check, limits)
                .map(|used| format!("check {}", used.name()))
        };
        match made {
            Ok(how) => changed |= out.copied(db, &copy, source, &how, started, &mut store),
            Err(CopyError::Gone) => out.gone(db),
            Err(CopyError::Failed(reason)) => out.failures.push(format!(
                "paseka-backup: copy: {}: {reason}",
                shown(&db.path)
            )),
        }
    }
    if changed && let Err(e) = save(&file, &store) {
        out.failures.push(format!(
            "paseka-backup: copy: {} cannot be written: {e}",
            shown(&file)
        ));
    }
    Ok(out)
}

/// The files to remove before `copy` is made again, with their sizes: its stale temporary files,
/// and `copy` itself when it is larger than `limits.drop_previous_above`.
///
/// # Errors
/// The failure line when the temporary files cannot be listed.
fn removals(copy: &Path, limits: &Limits) -> Result<Vec<(PathBuf, u64)>, String> {
    let mut found = temporaries(copy).map_err(|e| {
        format!(
            "paseka-backup: copy: {}: its temporary files cannot be listed: {e}",
            shown(copy)
        )
    })?;
    if let Ok(meta) = copy.symlink_metadata()
        && meta.is_file()
        && meta.len() > limits.drop_previous_above
    {
        found.push((copy.to_owned(), meta.len()));
    }
    Ok(found)
}

/// Removes the files of [`removals`]; one already gone counts as removed.
///
/// # Errors
/// The failure line of the first file that cannot be removed.
fn remove_all(files: &[(PathBuf, u64)]) -> Result<(), String> {
    for (path, _) in files {
        match fs::remove_file(path) {
            Err(e) if e.kind() != ErrorKind::NotFound => {
                return Err(format!(
                    "paseka-backup: copy: {} cannot be removed: {e}",
                    shown(path)
                ));
            }
            _ => {}
        }
    }
    Ok(())
}

/// The stop line when the spool's file system has fewer than `need` bytes free, counting the
/// `freed` bytes of the files removed before the copies.
fn room(spool: &Spool, need: u64, freed: u64) -> Result<(), String> {
    let free = spool
        .free_bytes()
        .map_err(|e| {
            format!(
                "paseka-backup: spool: {} free space cannot be read: {e}",
                shown(spool.dir())
            )
        })?
        .saturating_add(freed);
    if free < need {
        return Err(format!(
            "paseka-backup: spool: {} has {} MiB free, the copies of this run need up to {} MiB",
            shown(spool.dir()),
            free / MIB,
            need.div_ceil(MIB)
        ));
    }
    Ok(())
}

impl Copies {
    /// The line of a copy made and its entry in `store`; whether the store changed.
    fn copied(
        &mut self,
        db: &Database,
        copy: &Path,
        source: Fingerprint,
        how: &str,
        started: Instant,
        store: &mut Map<String, Value>,
    ) -> bool {
        self.lines.push(format!(
            "copied {} -> {} ({how}, {} ms)",
            shown(&db.path),
            shown(copy),
            started.elapsed().as_millis()
        ));
        let meta = match fs::metadata(copy) {
            Ok(meta) => meta,
            Err(e) => {
                self.failures.push(format!(
                    "paseka-backup: copy: {}: the copy cannot be read: {e}",
                    shown(copy)
                ));
                return false;
            }
        };
        // A spool name that is not UTF-8 has no key in the store and is copied every run.
        let Some(key) = db.spool_name.to_str() else {
            return false;
        };
        let entry = Entry {
            source,
            copy: Stat::of(&meta),
        };
        store.insert(key.to_owned(), entry.to_json());
        true
    }

    /// A database gone before its copy: a missing state when required, else skipped.
    fn gone(&mut self, db: &Database) {
        if db.required {
            self.failures.push(format!(
                "paseka-backup: copy: missing sqlite {} {}: it no longer exists",
                db.module,
                shown(&db.path)
            ));
        } else {
            self.lines
                .push(format!("skipped {}: it no longer exists", shown(&db.path)));
            self.dropped.push(db.spool_name.clone());
        }
    }
}
