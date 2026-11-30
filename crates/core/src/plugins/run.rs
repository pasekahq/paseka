//! One run of a plugin's program (ADR-0129 section 5): the launcher `paseka-plugins exec` with
//! the connectors' Landlock rules, one `Request` line on stdin, the program's `Call` lines relayed
//! and its `Response` line, all within the run's deadline.

use std::ffi::OsString;
use std::io::{BufRead, BufReader, Read, Write};
use std::os::unix::process::CommandExt;
use std::path::Path;
use std::process::{Child, ChildStderr, ChildStdin, ChildStdout, Command, Stdio};
use std::sync::mpsc::{self, Receiver, RecvTimeoutError};
use std::thread::{self, JoinHandle};
use std::time::{Duration, Instant};

use paseka_contracts::generated::c12::{
    Call, CallResult, CallResultType, Refusal, RefusalCode, Request, Response,
};
use serde_json::Value;

use crate::connectors::Launch;

/// The most time one run may take, a relayed call included.
pub const DEADLINE: Duration = Duration::from_secs(30);
/// The most bytes of one stdout line.
pub const MAX_LINE: usize = 1024 * 1024;
/// [`MAX_LINE`] plus one, the read limit that tells a long line.
const MAX_LINE_READ: u64 = 1024 * 1024 + 1;
/// The most bytes of stderr kept for the log.
pub const MAX_STDERR: usize = 64 * 1024;
/// How long a program may take to exit after its response.
const EXIT_GRACE: Duration = Duration::from_secs(2);

/// What runs: the launcher (this host's own binary) and the plugin's paths.
#[derive(Debug, Clone, Copy)]
pub struct Program<'a> {
    /// The `paseka-plugins` binary whose `exec` is the launcher.
    pub launcher: &'a Path,
    /// The plugin's name.
    pub name: &'a str,
    /// The program file.
    pub program: &'a Path,
    /// The package directory, read-only.
    pub package: &'a Path,
    /// The plugin's state directory, its one writable path.
    pub store: &'a Path,
}

/// A refusal of `code` with `message`.
pub fn refusal(code: RefusalCode, message: impl Into<String>) -> Refusal {
    Refusal {
        code,
        message: message.into(),
    }
}

/// The refusing answer to a `Call` of `tool`.
pub fn refused_call(tool: &str, refusal: Refusal) -> CallResult {
    CallResult {
        r#type: CallResultType::Result,
        tool: tool.to_owned(),
        ok: false,
        result: None,
        refusal: Some(refusal),
    }
}

/// The argv of the launcher after `exec`: the connectors' `Launch` form with the store as the
/// writable directory, the program file as the executable path, the package as a read grant
/// and no TCP connect port.
pub fn launch_argv(program: &Program<'_>) -> Vec<OsString> {
    vec![
        program.name.into(),
        program.store.into(),
        program.program.into(),
        "--read".into(),
        program.package.into(),
        "--direct".into(),
        "--".into(),
        program.program.into(),
    ]
}

/// The launcher: restricts this process with the connectors' Landlock rules for `launch` (no
/// TCP connect from ABI 4) and replaces it with the program in its store directory under a
/// fixed environment. Returns only on failure, with the reason.
pub fn exec(launch: &Launch) -> String {
    if let Err(reason) = crate::connectors::confine(launch) {
        return format!("landlock: {reason}");
    }
    let failed = Command::new(&launch.program)
        .args(&launch.args)
        .env_clear()
        .env("HOME", &launch.data_dir)
        .env("TMPDIR", &launch.data_dir)
        .env("PATH", "/usr/bin:/bin")
        .env("LANG", "C.UTF-8")
        .current_dir(&launch.data_dir)
        .exec();
    format!("{}: {failed}", Path::new(&launch.program).display())
}

/// One line read from the program's stdout.
enum Line {
    Text(Vec<u8>),
    TooLong,
    End,
}

/// Runs `program` on `request` until its `Response` or `deadline`, answering each `Call` line
/// with `relay` (or with a refusal when the request does not allow calls).
///
/// # Errors
/// The refusal the caller sees: the program could not start, wrote something else than the
/// wire, ended without a response or missed the deadline.
pub fn run(
    program: &Program<'_>,
    request: &Request,
    deadline: Instant,
    relay: &mut dyn FnMut(&Call) -> CallResult,
) -> Result<Response, Refusal> {
    let mut child = Command::new(program.launcher)
        .arg("exec")
        .args(launch_argv(program))
        .env_clear()
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .map_err(|e| {
            refusal(
                RefusalCode::Internal,
                format!("cannot start {}: {e}", program.launcher.display()),
            )
        })?;
    let (Some(mut input), Some(stdout), Some(stderr)) =
        (child.stdin.take(), child.stdout.take(), child.stderr.take())
    else {
        stop(&mut child);
        return Err(refusal(RefusalCode::Internal, "no pipes to the program"));
    };
    let lines = read_lines(stdout);
    let errors = keep_stderr(stderr);
    let outcome = converse(&mut input, &lines, request, deadline, relay);
    drop(input);
    if outcome.is_ok() {
        finish(&mut child);
    } else {
        stop(&mut child);
    }
    let text = errors
        .and_then(|handle| handle.join().ok())
        .unwrap_or_default();
    let text = text.trim();
    if !text.is_empty() {
        for line in text.lines() {
            eprintln!("paseka-plugins: {}: {line}", program.name);
        }
    }
    outcome
}

fn write_line(input: &mut ChildStdin, value: &impl serde::Serialize) -> Result<(), Refusal> {
    let mut bytes = serde_json::to_vec(value)
        .map_err(|e| refusal(RefusalCode::Internal, format!("encode: {e}")))?;
    bytes.push(b'\n');
    input
        .write_all(&bytes)
        .and_then(|()| input.flush())
        .map_err(|e| {
            refusal(
                RefusalCode::Internal,
                format!("the program stopped reading: {e}"),
            )
        })
}

fn converse(
    input: &mut ChildStdin,
    lines: &Receiver<Line>,
    request: &Request,
    deadline: Instant,
    relay: &mut dyn FnMut(&Call) -> CallResult,
) -> Result<Response, Refusal> {
    write_line(input, request)?;
    loop {
        let wait = deadline.saturating_duration_since(Instant::now());
        let line = match lines.recv_timeout(wait) {
            Ok(Line::Text(bytes)) => bytes,
            Ok(Line::TooLong) => {
                return Err(refusal(
                    RefusalCode::Internal,
                    "the program wrote a line over 1 MiB",
                ));
            }
            Ok(Line::End) | Err(RecvTimeoutError::Disconnected) => {
                return Err(refusal(
                    RefusalCode::Internal,
                    "the program ended without a response",
                ));
            }
            Err(RecvTimeoutError::Timeout) => {
                return Err(refusal(
                    RefusalCode::Timeout,
                    "the program did not answer within its deadline",
                ));
            }
        };
        let value: Value = serde_json::from_slice(&line).map_err(|e| {
            refusal(
                RefusalCode::Internal,
                format!("the program wrote a line that is not JSON: {e}"),
            )
        })?;
        match value.get("type").and_then(Value::as_str) {
            Some("call") => {
                let call: Call = serde_json::from_value(value).map_err(|e| {
                    refusal(
                        RefusalCode::Internal,
                        format!("the program wrote a malformed call: {e}"),
                    )
                })?;
                let answer = if request.may_call {
                    relay(&call)
                } else {
                    refused_call(
                        &call.tool,
                        refusal(
                            RefusalCode::NotAllowed,
                            "a relayed call may not call another plugin (depth one)",
                        ),
                    )
                };
                write_line(input, &answer)?;
            }
            Some("response") => {
                return serde_json::from_value(value).map_err(|e| {
                    refusal(
                        RefusalCode::Internal,
                        format!("the program wrote a malformed response: {e}"),
                    )
                });
            }
            _ => {
                return Err(refusal(
                    RefusalCode::Internal,
                    "the program wrote a line that is neither a call nor a response",
                ));
            }
        }
    }
}

/// The program's stdout as lines on a channel, ended by [`Line::End`] or [`Line::TooLong`].
fn read_lines(stdout: ChildStdout) -> Receiver<Line> {
    let (tx, rx) = mpsc::channel();
    let _ = thread::Builder::new()
        .name("plugin-stdout".into())
        .spawn(move || {
            let mut reader = BufReader::new(stdout);
            loop {
                let mut line = Vec::new();
                let read = (&mut reader)
                    .take(MAX_LINE_READ)
                    .read_until(b'\n', &mut line);
                match read {
                    Ok(0) | Err(_) => {
                        let _ = tx.send(Line::End);
                        return;
                    }
                    Ok(_) if line.len() > MAX_LINE => {
                        let _ = tx.send(Line::TooLong);
                        return;
                    }
                    Ok(_) => {
                        if line.last() == Some(&b'\n') {
                            line.pop();
                        }
                        if tx.send(Line::Text(line)).is_err() {
                            return;
                        }
                    }
                }
            }
        });
    rx
}

/// The first [`MAX_STDERR`] bytes of stderr, the rest read and dropped.
fn keep_stderr(mut stderr: ChildStderr) -> Option<JoinHandle<String>> {
    thread::Builder::new()
        .name("plugin-stderr".into())
        .spawn(move || {
            let mut kept = Vec::new();
            let mut piece = [0u8; 4096];
            loop {
                match stderr.read(&mut piece) {
                    Ok(0) | Err(_) => break,
                    Ok(n) => {
                        let room = MAX_STDERR.saturating_sub(kept.len());
                        kept.extend_from_slice(&piece[..n.min(room)]);
                    }
                }
            }
            String::from_utf8_lossy(&kept).into_owned()
        })
        .ok()
}

/// Waits a moment for the program to exit after its response, then kills it.
fn finish(child: &mut Child) {
    let until = Instant::now() + EXIT_GRACE;
    loop {
        match child.try_wait() {
            Ok(Some(_)) => return,
            Ok(None) if Instant::now() < until => thread::sleep(Duration::from_millis(5)),
            _ => {
                stop(child);
                return;
            }
        }
    }
}

fn stop(child: &mut Child) {
    let _ = child.kill();
    let _ = child.wait();
}
