//! One request line out on a fresh connection to a Unix socket and its one answer line back,
//! shared by the clients of the plugin host ([`crate::plugin_host`]) and of the connectors runner
//! ([`crate::tools::connectors`]).

use std::io::{self, Read, Write};
use std::os::unix::net::UnixStream;
use std::path::Path;
use std::time::{Duration, Instant};

/// Why an exchange gave no answer.
#[derive(Debug)]
pub(crate) enum Error {
    /// Connecting, writing or reading failed.
    Io(io::Error),
    /// The budget ran out before the answer's last byte.
    Timeout,
    /// The answer is over its limit.
    TooLong,
}

/// Sends `line`, given without its newline, to the listener of `socket` and returns its answer of
/// at most `max_answer` bytes up to the newline that ends it, or up to the end of the stream; the
/// whole exchange takes at most `budget`.
///
/// # Errors
/// [`Error`] when nothing listens, or the answer is late or over its limit.
pub(crate) fn exchange(
    socket: &Path,
    mut line: Vec<u8>,
    budget: Duration,
    max_answer: usize,
) -> Result<Vec<u8>, Error> {
    let deadline = Instant::now() + budget;
    let left = || {
        deadline
            .checked_duration_since(Instant::now())
            .filter(|d| !d.is_zero())
            .ok_or(Error::Timeout)
    };
    let mut stream = UnixStream::connect(socket).map_err(Error::Io)?;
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
