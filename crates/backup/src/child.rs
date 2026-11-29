//! The children of a run: restic, the `[[pre]]` commands and the command states (ADR-0118
//! sections 6 and 12.1). stdin is `/dev/null`, stdout is read in blocks until the reader stops,
//! and a child with a timeout is killed with its process group when the timeout passes.

use std::collections::VecDeque;
use std::io::{ErrorKind, PipeReader, Read};
use std::os::unix::process::CommandExt;
use std::process::{Command, ExitStatus, Stdio};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{self, RecvTimeoutError};
use std::sync::{Arc, Mutex, PoisonError};
use std::thread;
use std::time::Duration;

use rustix::io::Errno;
use rustix::process::{Pid, Signal, WaitId, WaitIdOptions, kill_process_group, waitid};

use crate::escape_controls;

/// How many of a child's last stderr lines are kept.
pub(crate) const KEEP: usize = 20;
/// The longest kept line, in characters.
pub(crate) const LINE_MAX: usize = 500;
/// The bytes of one line kept before its newline; the rest of a longer line is dropped.
const LINE_BYTES: usize = 64 << 10;
const BLOCK: usize = 64 << 10;

/// Where a child's stderr goes.
pub(crate) enum Stderr {
    /// Into the stdout pipe, read with it.
    Merged,
    /// Into a pipe of its own; its last [`KEEP`] lines are kept.
    Kept,
}

/// How a child ended.
pub(crate) struct Ended {
    pub(crate) status: ExitStatus,
    /// Killed when its timeout passed.
    pub(crate) timed_out: bool,
    /// The last lines of a [`Stderr::Kept`] stderr, escaped and clipped.
    pub(crate) stderr: VecDeque<String>,
}

/// Runs `command`, giving each block of its stdout to `sink` until `sink` returns false or the
/// output ends; then the pipe is closed and the child waited for, killed at `timeout` if given.
///
/// # Errors
/// A pipe or the child cannot be made, or the child cannot be waited for.
pub(crate) fn run(
    mut command: Command,
    stderr: &Stderr,
    timeout: Option<Duration>,
    mut sink: impl FnMut(&[u8]) -> bool,
) -> std::io::Result<Ended> {
    let (mut reader, writer) = std::io::pipe()?;
    let err_reader = match stderr {
        Stderr::Merged => {
            command.stderr(writer.try_clone()?);
            None
        }
        Stderr::Kept => {
            let (reader, writer) = std::io::pipe()?;
            command.stderr(writer);
            Some(reader)
        }
    };
    command.stdout(writer).stdin(Stdio::null());
    if timeout.is_some() {
        // A shell's children hold the pipe too; the timeout has to end them with it.
        command.process_group(0);
    }
    let mut child = command.spawn()?;
    drop(command);
    let drain = err_reader.map(|reader| thread::spawn(move || last_lines(reader)));

    let pid = Pid::from_child(&child);
    let reaped = Arc::new(Mutex::new(false));
    let timed_out = Arc::new(AtomicBool::new(false));
    let (done, wake) = mpsc::channel::<()>();
    let watchdog = timeout.map(|timeout| {
        let reaped = Arc::clone(&reaped);
        let timed_out = Arc::clone(&timed_out);
        thread::spawn(move || {
            if wake.recv_timeout(timeout) == Err(RecvTimeoutError::Timeout) {
                let reaped = reaped.lock().unwrap_or_else(PoisonError::into_inner);
                if !*reaped {
                    timed_out.store(true, Ordering::SeqCst);
                    let _ = kill_process_group(pid, Signal::KILL);
                }
            }
        })
    });

    let mut block = vec![0u8; BLOCK];
    loop {
        match reader.read(&mut block) {
            Ok(0) => break,
            Ok(n) => {
                if !sink(&block[..n]) {
                    break;
                }
            }
            Err(e) if e.kind() == ErrorKind::Interrupted => {}
            Err(_) => break,
        }
    }
    drop(reader);
    // Until it is reaped the child's pid, and so its group, cannot be another process's.
    while let Err(Errno::INTR) = waitid(
        WaitId::Pid(pid),
        WaitIdOptions::EXITED | WaitIdOptions::NOWAIT,
    ) {}
    *reaped.lock().unwrap_or_else(PoisonError::into_inner) = true;
    drop(done);
    if let Some(watchdog) = watchdog {
        let _ = watchdog.join();
    }
    let status = child.wait()?;
    let stderr = drain
        .and_then(|drain| drain.join().ok())
        .unwrap_or_default();
    Ok(Ended {
        status,
        timed_out: timed_out.load(Ordering::SeqCst),
        stderr,
    })
}

/// The last [`KEEP`] lines of `reader`, escaped and clipped.
fn last_lines(mut reader: PipeReader) -> VecDeque<String> {
    let mut kept = VecDeque::new();
    let mut keep = |line: &[u8]| {
        if kept.len() == KEEP {
            kept.pop_front();
        }
        kept.push_back(printable(line));
    };
    let mut lines = Lines::default();
    let mut block = vec![0u8; BLOCK];
    loop {
        match reader.read(&mut block) {
            Ok(0) => break,
            Ok(n) => lines.feed(&block[..n], &mut keep),
            Err(e) if e.kind() == ErrorKind::Interrupted => {}
            Err(_) => break,
        }
    }
    lines.finish(&mut keep);
    kept
}

/// Splits blocks of output into lines without their newline, at most [`LINE_BYTES`] each.
#[derive(Default)]
pub(crate) struct Lines {
    line: Vec<u8>,
}

impl Lines {
    /// Gives `each` every line `bytes` completes.
    pub(crate) fn feed(&mut self, mut bytes: &[u8], mut each: impl FnMut(&[u8])) {
        while let Some(at) = bytes.iter().position(|&b| b == b'\n') {
            self.push(&bytes[..at]);
            each(&self.line);
            self.line.clear();
            bytes = &bytes[at + 1..];
        }
        self.push(bytes);
    }

    /// Gives `each` the last line when the output did not end with a newline.
    pub(crate) fn finish(self, mut each: impl FnMut(&[u8])) {
        if !self.line.is_empty() {
            each(&self.line);
        }
    }

    fn push(&mut self, bytes: &[u8]) {
        let room = LINE_BYTES.saturating_sub(self.line.len());
        self.line.extend_from_slice(&bytes[..bytes.len().min(room)]);
    }
}

/// `line` as one output line: lossy UTF-8, controls escaped, cut to [`LINE_MAX`] characters.
pub(crate) fn printable(line: &[u8]) -> String {
    escape_controls(&String::from_utf8_lossy(line))
        .chars()
        .take(LINE_MAX)
        .collect()
}
