//! One request line out on a fresh connection to a Unix socket and its one answer line back,
//! shared by the clients of the plugin host ([`crate::plugin_host`]) and of the connectors runner
//! ([`crate::tools::connectors`]).

use std::io::{self, Read, Write};
use std::os::unix::net::UnixStream;
use std::path::Path;
use std::time::{Duration, Instant};

use crate::tools::Interrupt;

/// Why an exchange gave no answer.
#[derive(Debug)]
pub(crate) enum Error {
    /// Nothing was sent: the connection failed.
    Connect(io::Error),
    /// Writing or reading failed; the listener may have taken the line.
    Io(io::Error),
    /// The budget ran out before the answer's last byte.
    Timeout,
    /// The answer is over its limit.
    TooLong,
    /// The caller's interrupt fired before the answer's last byte.
    Interrupted,
}

/// Sends `line`, given without its newline, to the listener of `socket` and returns its answer of
/// at most `max_answer` bytes up to the newline that ends it, or up to the end of the stream; the
/// whole exchange takes at most `budget` and ends once `interrupt` fires.
///
/// # Errors
/// [`Error`] when nothing listens, the answer is late or over its limit, or `interrupt` fired.
pub(crate) fn exchange(
    socket: &Path,
    line: Vec<u8>,
    budget: Duration,
    max_answer: usize,
    interrupt: Option<&Interrupt>,
) -> Result<Vec<u8>, Error> {
    let deadline = Instant::now() + budget;
    let stream = UnixStream::connect(socket).map_err(Error::Connect)?;
    let Some(interrupt) = interrupt else {
        return converse(stream, line, deadline, max_answer);
    };
    let clone = stream.try_clone().map_err(Error::Connect)?;
    let unsent = || Error::Connect(io::Error::other("interrupted before the call was sent"));
    let running = interrupt.attach_socket(clone).ok_or_else(unsent)?;
    let answer = converse(stream, line, deadline, max_answer);
    interrupt.detach_socket(&running);
    match answer {
        Ok(answer) if answer.ends_with(b"\n") => Ok(answer),
        _ if interrupt.is_interrupted() => Err(Error::Interrupted),
        answer => answer,
    }
}

/// [`exchange`] over the connected `stream`.
fn converse(
    mut stream: UnixStream,
    mut line: Vec<u8>,
    deadline: Instant,
    max_answer: usize,
) -> Result<Vec<u8>, Error> {
    let left = || {
        deadline
            .checked_duration_since(Instant::now())
            .filter(|d| !d.is_zero())
            .ok_or(Error::Timeout)
    };
    line.push(b'\n');
    stream.set_write_timeout(Some(left()?)).map_err(Error::Io)?;
    stream.write_all(&line).map_err(timeout_or_io)?;
    let mut answer = Vec::new();
    let mut chunk = [0_u8; 4096];
    while !answer.ends_with(b"\n") {
        stream.set_read_timeout(Some(left()?)).map_err(Error::Io)?;
        let read = stream.read(&mut chunk).map_err(timeout_or_io)?;
        if read == 0 {
            break;
        }
        answer.extend_from_slice(&chunk[..read]);
        if answer.len() > max_answer {
            return Err(Error::TooLong);
        }
    }
    Ok(answer)
}

fn timeout_or_io(e: io::Error) -> Error {
    match e.kind() {
        io::ErrorKind::WouldBlock | io::ErrorKind::TimedOut => Error::Timeout,
        _ => Error::Io(e),
    }
}
