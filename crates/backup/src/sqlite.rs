//! One database copy with SQLite's online backup API in one step (ADR-0118 section 7.1).

use std::fs::{self, File};
use std::io::ErrorKind;
use std::os::unix::fs::OpenOptionsExt;
use std::path::{Path, PathBuf};
use std::time::Duration;

use rusqlite::backup::{Backup, StepResult};
use rusqlite::{Connection, OpenFlags};

use crate::config::Check;
use crate::spool::{replace, temporary};

/// The copy size above which `check = "auto"` runs `quick_check` instead of `integrity_check`.
pub const QUICK_ABOVE: u64 = 1 << 30;

/// Why a copy was not made; the previous copy is left as it was.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum CopyError {
    /// The database no longer exists.
    Gone,
    /// Any other failure, as one line's reason.
    Failed(String),
}

/// Copies the database `source` over `dest` through a temporary file beside it and returns the
/// check that passed: `Integrity` or `Quick`, `Auto` resolved by the copy's size against
/// `quick_above`, or `None` when the state asked for no check.
///
/// # Errors
/// [`CopyError::Gone`] when `source` does not exist when it is opened, else the failure of the
/// open, the copy, the check or the rename.
pub fn copy(
    source: &Path,
    dest: &Path,
    check: Check,
    quick_above: u64,
) -> Result<Check, CopyError> {
    let failed = |what: &str, e: &dyn std::fmt::Display| CopyError::Failed(format!("{what}: {e}"));
    let (Some(dir), Some(tmp)) = (dest.parent(), temporary(dest)) else {
        return Err(CopyError::Failed("the copy has no file name".into()));
    };
    fs::create_dir_all(dir).map_err(|e| failed("the spool directory cannot be made", &e))?;
    remove(&tmp);
    let result = copy_into(source, &tmp, check, quick_above).and_then(|used| {
        replace(&tmp, dest)
            .map(|()| used)
            .map_err(|e| failed("the copy cannot be put in place", &e))
    });
    if result.is_err() {
        remove(&tmp);
    }
    result
}

fn copy_into(
    source: &Path,
    tmp: &Path,
    check: Check,
    quick_above: u64,
) -> Result<Check, CopyError> {
    let failed = |what: &str, e: &dyn std::fmt::Display| CopyError::Failed(format!("{what}: {e}"));
    let src = match Connection::open_with_flags(
        source,
        OpenFlags::SQLITE_OPEN_READ_ONLY | OpenFlags::SQLITE_OPEN_NO_MUTEX,
    ) {
        Ok(src) => src,
        Err(_) if gone(source) => return Err(CopyError::Gone),
        Err(e) => return Err(failed("cannot be opened", &e)),
    };
    src.busy_timeout(Duration::from_secs(30))
        .and_then(|()| bounded(&src))
        .map_err(|e| failed("cannot be opened", &e))?;
    File::options()
        .write(true)
        .create_new(true)
        .mode(0o600)
        .open(tmp)
        .map_err(|e| failed("the copy cannot be created", &e))?;
    let mut dst = Connection::open_with_flags(
        tmp,
        OpenFlags::SQLITE_OPEN_READ_WRITE | OpenFlags::SQLITE_OPEN_NO_MUTEX,
    )
    .map_err(|e| failed("the copy cannot be opened", &e))?;
    bounded(&dst).map_err(|e| failed("the copy cannot be opened", &e))?;
    let step = Backup::new(&src, &mut dst)
        .and_then(|backup| backup.step(-1))
        .map_err(|e| failed("cannot be copied", &e))?;
    match step {
        StepResult::Done => {}
        StepResult::Busy | StepResult::Locked => {
            return Err(CopyError::Failed(
                "cannot be copied: it stayed locked for 30 s".into(),
            ));
        }
        _ => {
            return Err(CopyError::Failed(
                "cannot be copied: pages were left after one step of all pages".into(),
            ));
        }
    }
    drop(src);
    let mode: String = dst
        .query_row("PRAGMA journal_mode = DELETE", [], |row| row.get(0))
        .map_err(|e| failed("the copy's journal mode cannot be set", &e))?;
    if !mode.eq_ignore_ascii_case("delete") {
        return Err(CopyError::Failed(format!(
            "the copy's journal mode stayed {mode}"
        )));
    }
    let size = fs::metadata(tmp)
        .map_err(|e| failed("the copy cannot be read", &e))?
        .len();
    let used = match check {
        Check::Auto if size > quick_above => Check::Quick,
        Check::Auto => Check::Integrity,
        other => other,
    };
    let pragma = match used {
        Check::None => None,
        Check::Quick => Some("quick_check"),
        Check::Auto | Check::Integrity => Some("integrity_check"),
    };
    if let Some(pragma) = pragma {
        checked(&dst, pragma)
            .map_err(|reason| CopyError::Failed(format!("{pragma} of the copy {reason}")))?;
    }
    dst.close()
        .map_err(|(_, e)| failed("the copy cannot be closed", &e))?;
    Ok(used)
}

/// Runs `PRAGMA <pragma>(20)`, `integrity_check` or `quick_check`, on `conn`.
///
/// # Errors
/// `cannot run: <reason>` or `failed: <its first 20 rows>`.
pub(crate) fn checked(conn: &Connection, pragma: &str) -> Result<(), String> {
    let rows = conn
        .prepare(&format!("PRAGMA {pragma}(20)"))
        .and_then(|mut stmt| {
            stmt.query_map([], |row| row.get::<_, String>(0))?
                .collect::<Result<Vec<_>, _>>()
        })
        .map_err(|e| format!("cannot run: {e}"))?;
    if rows == ["ok"] {
        Ok(())
    } else {
        Err(format!("failed: {}", rows.join("; ")))
    }
}

/// A 4 MiB page cache and no memory map.
fn bounded(conn: &Connection) -> rusqlite::Result<()> {
    conn.pragma_update(None, "cache_size", -4096)?;
    conn.pragma_update(None, "mmap_size", 0)
}

/// Whether `path` no longer exists.
fn gone(path: &Path) -> bool {
    matches!(fs::metadata(path), Err(e) if e.kind() == ErrorKind::NotFound)
}

/// Removes a temporary copy and the files SQLite keeps beside it.
fn remove(tmp: &Path) {
    for suffix in ["", "-journal", "-wal", "-shm"] {
        let mut path = tmp.as_os_str().to_owned();
        path.push(suffix);
        let _ = fs::remove_file(PathBuf::from(path));
    }
}
