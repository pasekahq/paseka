//! The spool (ADR-0118 section 6 step 2): a directory of the account's own, mode 0700, not a
//! symbolic link, held for the run by a non-blocking `flock` on its `.lock`.

use std::ffi::OsString;
use std::fs::{self, DirBuilder, File, OpenOptions};
use std::io::{ErrorKind, Write};
use std::os::unix::ffi::OsStrExt;
use std::os::unix::fs::{DirBuilderExt, MetadataExt, OpenOptionsExt, PermissionsExt};
use std::path::{Path, PathBuf};

use rustix::fs::{FlockOperation, OFlags, flock, fstatvfs};
use rustix::io::Errno;

use crate::shown;

/// The lock file in the spool.
pub const LOCK: &str = ".lock";

/// The spool of one run; its lock is released when it is dropped.
#[derive(Debug)]
pub struct Spool {
    dir: PathBuf,
    lock: File,
}

impl Spool {
    /// Makes `dir` the spool and takes its lock.
    ///
    /// # Errors
    /// One line `paseka-backup: spool: <dir> <reason>`: the directory cannot be made, is a
    /// symbolic link, not a directory or another account's, or another run holds its lock.
    pub fn open(dir: &Path) -> Result<Self, String> {
        Self::locked(dir, None)
    }

    /// [`Spool::open`] that waits for a lock another run holds, calling `waiting` once before it
    /// waits.
    ///
    /// # Errors
    /// The lines of [`Spool::open`] but the lock held by another run.
    pub fn wait(dir: &Path, waiting: &mut dyn FnMut()) -> Result<Self, String> {
        Self::locked(dir, Some(waiting))
    }

    fn locked(dir: &Path, waiting: Option<&mut dyn FnMut()>) -> Result<Self, String> {
        let fail = |reason: String| format!("paseka-backup: spool: {} {reason}", shown(dir));
        if let Some(parent) = dir.parent() {
            fs::create_dir_all(parent).map_err(|e| fail(format!("cannot be made: {e}")))?;
        }
        match DirBuilder::new().mode(0o700).create(dir) {
            Err(e) if e.kind() != ErrorKind::AlreadyExists => {
                return Err(fail(format!("cannot be made: {e}")));
            }
            _ => {}
        }
        let meta = dir
            .symlink_metadata()
            .map_err(|e| fail(format!("cannot be read: {e}")))?;
        if meta.file_type().is_symlink() {
            return Err(fail("is a symbolic link".into()));
        }
        if !meta.is_dir() {
            return Err(fail("is not a directory".into()));
        }
        let uid = rustix::process::geteuid().as_raw();
        if meta.uid() != uid {
            return Err(fail(format!(
                "belongs to uid {}, not to this account (uid {uid})",
                meta.uid()
            )));
        }
        if meta.mode() & 0o7777 != 0o700 {
            fs::set_permissions(dir, fs::Permissions::from_mode(0o700))
                .map_err(|e| fail(format!("cannot be set to mode 0700: {e}")))?;
        }
        let lock = OpenOptions::new()
            .read(true)
            .write(true)
            .create(true)
            .mode(0o600)
            .custom_flags(OFlags::NOFOLLOW.bits().cast_signed())
            .open(dir.join(LOCK))
            .map_err(|e| fail(format!("lock cannot be opened: {e}")))?;
        let locked = match (
            flock(&lock, FlockOperation::NonBlockingLockExclusive),
            waiting,
        ) {
            (Err(Errno::WOULDBLOCK), Some(waiting)) => {
                waiting();
                flock(&lock, FlockOperation::LockExclusive)
            }
            (result, _) => result,
        };
        match locked {
            Ok(()) => Ok(Self {
                dir: dir.to_owned(),
                lock,
            }),
            Err(Errno::WOULDBLOCK) => Err(fail("is locked by another run".into())),
            Err(e) => Err(fail(format!("cannot be locked: {e}"))),
        }
    }

    /// The spool directory.
    pub fn dir(&self) -> &Path {
        &self.dir
    }

    /// The bytes an unprivileged writer may still use on the spool's file system.
    ///
    /// # Errors
    /// `fstatvfs` failed.
    pub fn free_bytes(&self) -> std::io::Result<u64> {
        let stat = fstatvfs(&self.lock)?;
        Ok(stat.f_bavail.saturating_mul(stat.f_frsize))
    }
}

/// Writes `bytes` to `file` through a temporary file beside it, mode 0600.
pub(crate) fn write_atomic(file: &Path, bytes: &[u8]) -> std::io::Result<()> {
    let mut tmp = file.as_os_str().to_owned();
    tmp.push(format!(".tmp-{}", std::process::id()));
    let tmp = PathBuf::from(tmp);
    let result = File::options()
        .write(true)
        .create(true)
        .truncate(true)
        .mode(0o600)
        .open(&tmp)
        .and_then(|mut f| f.write_all(bytes))
        .and_then(|()| replace(&tmp, file));
    if result.is_err() {
        let _ = fs::remove_file(&tmp);
    }
    result
}

/// What the name of a rows copy's temporary file gets for the database built from it to check it.
pub(crate) const CHECK: &str = "-check";

/// `.<name>.tmp-<pid>` beside `dest`: the temporary file of a spool copy or command output, which
/// no state names.
pub(crate) fn temporary(dest: &Path) -> Option<PathBuf> {
    let mut tmp = OsString::from(".");
    tmp.push(dest.file_name()?);
    tmp.push(format!(".tmp-{}", std::process::id()));
    Some(dest.parent()?.join(tmp))
}

/// The temporary files of `dest` left by any pid, with their sizes: `.<name>.tmp-<pid>`, the same
/// with [`CHECK`], and the `-journal`, `-wal` and `-shm` of both.
///
/// # Errors
/// The directory of `dest` exists but cannot be read.
pub(crate) fn temporaries(dest: &Path) -> std::io::Result<Vec<(PathBuf, u64)>> {
    let (Some(dir), Some(name)) = (dest.parent(), dest.file_name()) else {
        return Ok(Vec::new());
    };
    let mut prefix = OsString::from(".");
    prefix.push(name);
    prefix.push(".tmp-");
    let entries = match fs::read_dir(dir) {
        Ok(entries) => entries,
        Err(e) if e.kind() == ErrorKind::NotFound => return Ok(Vec::new()),
        Err(e) => return Err(e),
    };
    let mut found = Vec::new();
    for entry in entries {
        let entry = entry?;
        let file = entry.file_name();
        let Some(rest) = file.as_bytes().strip_prefix(prefix.as_bytes()) else {
            continue;
        };
        let digits = rest.iter().take_while(|b| b.is_ascii_digit()).count();
        let suffix = &rest[digits..];
        let suffix = suffix.strip_prefix(CHECK.as_bytes()).unwrap_or(suffix);
        let meta = entry.metadata()?;
        if digits > 0
            && [&b""[..], b"-journal", b"-wal", b"-shm"].contains(&suffix)
            && !meta.is_dir()
        {
            found.push((entry.path(), meta.len()));
        }
    }
    Ok(found)
}

/// Puts the written file `tmp` in place of `dest`: fsync, rename, fsync of the directory.
pub(crate) fn replace(tmp: &Path, dest: &Path) -> std::io::Result<()> {
    File::open(tmp)?.sync_all()?;
    fs::rename(tmp, dest)?;
    File::open(dest.parent().unwrap_or(Path::new("/")))?.sync_all()
}
