//! Step 7 of a run for the command states (ADR-0118 sections 6 and 12.1): stdout streamed into a
//! temporary file in the spool and put in place of the previous output only when it is whole.

use std::collections::VecDeque;
use std::fs::{self, File};
use std::io::Write;
use std::os::unix::fs::OpenOptionsExt;
use std::path::Path;
use std::process::Command;
use std::time::Duration;

use crate::child::{self, Stderr};
use crate::copy::MIB;
use crate::restic::ended;
use crate::spool::{replace, temporary};

/// What one command state gave.
pub(crate) struct Captured {
    /// The bytes of the new output in place, or why the previous output stays.
    pub(crate) bytes: Result<u64, String>,
    /// The last lines of its stderr.
    pub(crate) stderr: VecDeque<String>,
}

/// Runs `command` with its stdout into `dest` through a temporary file of mode 0600 beside it.
/// The output replaces `dest` only after exit 0 within `timeout_s` with 1 to `max_mb` MiB; past
/// `max_mb` the pipe is closed, so that the child ends by `EPIPE` or `SIGPIPE`. On any failure
/// the temporary file is removed and `dest` is left as it was.
pub(crate) fn capture(command: Command, dest: &Path, max_mb: u64, timeout_s: u64) -> Captured {
    let mut stderr = VecDeque::new();
    let bytes = match (dest.parent(), temporary(dest)) {
        (Some(dir), Some(tmp)) => {
            let result = fs::create_dir_all(dir)
                .map_err(|e| format!("the spool directory cannot be made: {e}"))
                .and_then(|()| {
                    File::options()
                        .write(true)
                        .create(true)
                        .truncate(true)
                        .mode(0o600)
                        .open(&tmp)
                        .map_err(|e| format!("the temporary output cannot be made: {e}"))
                })
                .and_then(|file| {
                    let (result, lines) = stream(command, file, max_mb, timeout_s);
                    stderr = lines;
                    result
                })
                .and_then(|bytes| {
                    replace(&tmp, dest)
                        .map(|()| bytes)
                        .map_err(|e| format!("the output cannot be put in place: {e}"))
                });
            if result.is_err() {
                let _ = fs::remove_file(&tmp);
            }
            result
        }
        _ => Err("the output has no file name".into()),
    };
    Captured { bytes, stderr }
}

/// The child's stdout into `file`; the byte count of a whole output or the reason it is not.
fn stream(
    command: Command,
    mut file: File,
    max_mb: u64,
    timeout_s: u64,
) -> (Result<u64, String>, VecDeque<String>) {
    let limit = max_mb.saturating_mul(MIB);
    let mut total: u64 = 0;
    let mut over = false;
    let mut unwritten = None;
    let ran = child::run(
        command,
        &Stderr::Kept,
        Some(Duration::from_secs(timeout_s)),
        |block| {
            total = total.saturating_add(u64::try_from(block.len()).unwrap_or(u64::MAX));
            if total > limit {
                over = true;
                return false;
            }
            match file.write_all(block) {
                Ok(()) => true,
                Err(e) => {
                    unwritten = Some(e);
                    false
                }
            }
        },
    );
    let done = match ran {
        Ok(done) => done,
        Err(e) => return (Err(format!("cannot be run: {e}")), VecDeque::new()),
    };
    let result = if done.timed_out {
        Err(format!("timed out after {timeout_s} s"))
    } else if let Some(e) = &done.unread {
        Err(format!("its output cannot be read: {e}"))
    } else if over {
        Err(format!("its output is longer than {max_mb} MiB"))
    } else if let Some(e) = unwritten {
        Err(format!("the output cannot be written: {e}"))
    } else if !done.status.success() {
        Err(ended(done.status))
    } else if total == 0 {
        Err("its output is empty".into())
    } else {
        Ok(total)
    };
    (result, done.stderr)
}
