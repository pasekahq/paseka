//! A child process run to its end within a deadline, for the programs of this package.

use std::io::{self, Read as _, Write as _};
use std::process::{Command, ExitStatus, Stdio};
use std::thread::{self, JoinHandle};
use std::time::{Duration, Instant};

/// The most bytes kept of a child's stdout and of its stderr.
const OUTPUT: u64 = 64 * 1024;
/// How often a running child is checked for its end.
const POLL: Duration = Duration::from_millis(20);

/// A child that ended by itself.
pub(crate) struct Ended {
    pub(crate) status: ExitStatus,
    /// The first [`OUTPUT`] bytes of its stdout.
    pub(crate) stdout: String,
    /// The first [`OUTPUT`] bytes of its stderr.
    stderr: String,
}

impl Ended {
    /// Its status and the last line of its stderr.
    pub(crate) fn failure(&self) -> String {
        let why = self.stderr.lines().next_back().unwrap_or("no stderr");
        format!("failed ({}): {}", self.status, why.trim())
    }
}

/// Runs `command` with `input` on its stdin; none when it still ran at `deadline` and was killed.
pub(crate) fn run(
    command: &mut Command,
    input: Vec<u8>,
    deadline: Instant,
) -> io::Result<Option<Ended>> {
    let mut child = command
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()?;
    // On a thread of its own, so a child that reads nothing never holds its caller.
    if let Some(mut stdin) = child.stdin.take() {
        thread::spawn(move || stdin.write_all(&input));
    }
    let stdout = child.stdout.take().map(drain);
    let stderr = child.stderr.take().map(drain);
    let status = loop {
        if let Some(status) = child.try_wait()? {
            break status;
        }
        if Instant::now() >= deadline {
            let _ = child.kill();
            let _ = child.wait();
            return Ok(None);
        }
        thread::sleep(POLL);
    };
    let text = |pipe: Option<JoinHandle<String>>| {
        pipe.and_then(|read| read.join().ok()).unwrap_or_default()
    };
    Ok(Some(Ended {
        status,
        stdout: text(stdout),
        stderr: text(stderr),
    }))
}

/// Reads `pipe` to its end on a thread of its own, so a full pipe never holds the child, and
/// answers its first [`OUTPUT`] bytes.
fn drain(mut pipe: impl io::Read + Send + 'static) -> JoinHandle<String> {
    thread::spawn(move || {
        let mut kept = Vec::new();
        let _ = pipe.by_ref().take(OUTPUT).read_to_end(&mut kept);
        let _ = io::copy(&mut pipe, &mut io::sink());
        String::from_utf8_lossy(&kept).into_owned()
    })
}
