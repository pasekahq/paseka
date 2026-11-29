//! Steps 6 and 7 of a run for the databases (ADR-0118 sections 7.2 to 7.4): which need a new
//! copy by fingerprint, the spool's free space, then the copies.

use std::fs::{self, File};
use std::io::{ErrorKind, Write};
use std::os::unix::fs::{MetadataExt, OpenOptionsExt};
use std::path::{Path, PathBuf};
use std::time::Instant;

use serde_json::{Map, Value, json};

use crate::config::Check;
use crate::plan::Database;
use crate::shown;
use crate::spool::{Spool, replace};
use crate::sqlite::{self, CopyError};

/// The fingerprint store, outside every module directory of the spool.
pub const FINGERPRINTS: &str = ".fingerprints.json";

const MIB: u64 = 1 << 20;

/// The outcome of the copies.
#[derive(Debug, Default, Clone, PartialEq, Eq)]
pub struct Copies {
    /// The stdout lines: `copied`, `reused` and `skipped`, in order.
    pub lines: Vec<String>,
    /// One stderr line per failure; the run exits 1 when there is any.
    pub failures: Vec<String>,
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

/// What a copy was taken from: the database file, its `-wal` when not empty, and the check.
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
            "auto" => Check::Auto,
            "integrity" => Check::Integrity,
            "quick" => Check::Quick,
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
                check: check.name(),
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
        check: db.check.name(),
    }))
}

/// The store's entries by spool name, and a line when the file exists but cannot be read.
fn load(file: &Path) -> (Map<String, Value>, Option<String>) {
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
fn save(file: &Path, map: &Map<String, Value>) -> std::io::Result<()> {
    let mut tmp = file.as_os_str().to_owned();
    tmp.push(format!(".tmp-{}", std::process::id()));
    let tmp = PathBuf::from(tmp);
    let result = File::options()
        .write(true)
        .create(true)
        .truncate(true)
        .mode(0o600)
        .open(&tmp)
        .and_then(|mut f| f.write_all(&serde_json::to_vec(map).map_err(std::io::Error::other)?))
        .and_then(|()| replace(&tmp, file));
    if result.is_err() {
        let _ = fs::remove_file(&tmp);
    }
    result
}

/// Copies the databases of a run into `spool`: an unchanged one with an intact copy is reused,
/// one gone is skipped (a required one is missing), and the copies of the others are made.
/// `quick_above` is [`sqlite::QUICK_ABOVE`] outside tests.
///
/// # Errors
/// The one line that stops the run before any copy: the spool's free space is below what the
/// copies need, or cannot be read.
pub fn copy_databases(
    spool: &Spool,
    databases: &[Database],
    quick_above: u64,
) -> Result<Copies, String> {
    let mut out = Copies::default();
    let file = spool.dir().join(FINGERPRINTS);
    let (mut store, unreadable) = load(&file);
    out.lines.extend(unreadable);
    let mut todo = Vec::new();
    let mut need: u64 = 0;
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
        need = need
            .saturating_add(source.db.size)
            .saturating_add(source.wal.map_or(0, |w| w.size));
        todo.push((db, copy, source));
    }
    if !todo.is_empty() {
        room(spool, need)?;
    }
    let mut changed = false;
    for (db, copy, source) in todo {
        let started = Instant::now();
        match sqlite::copy(&db.path, &copy, db.check, quick_above) {
            Ok(used) => {
                out.lines.push(format!(
                    "copied {} -> {} (check {}, {} ms)",
                    shown(&db.path),
                    shown(&copy),
                    used.name(),
                    started.elapsed().as_millis()
                ));
                let meta = match fs::metadata(&copy) {
                    Ok(meta) => meta,
                    Err(e) => {
                        out.failures.push(format!(
                            "paseka-backup: copy: {}: the copy cannot be read: {e}",
                            shown(&copy)
                        ));
                        continue;
                    }
                };
                // A spool name that is not UTF-8 has no key in the store and is copied every run.
                if let Some(key) = db.spool_name.to_str() {
                    let entry = Entry {
                        source,
                        copy: Stat::of(&meta),
                    };
                    store.insert(key.to_owned(), entry.to_json());
                    changed = true;
                }
            }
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

/// The stop line when the spool's file system has fewer than `need` bytes free.
fn room(spool: &Spool, need: u64) -> Result<(), String> {
    let free = spool.free_bytes().map_err(|e| {
        format!(
            "paseka-backup: spool: {} free space cannot be read: {e}",
            shown(spool.dir())
        )
    })?;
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
        }
    }
}
