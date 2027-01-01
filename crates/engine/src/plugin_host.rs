//! One call to the plugin host's client socket `plugins.socket` (C12 `ClientRequest`): a JSON
//! line out, a JSON line back, shared by the goal nudges ([`crate::goals`]) and the plugin tools
//! ([`crate::tools::plugins`]), each with its own answer limit.

use std::fmt;
use std::io;
use std::path::Path;
use std::time::Duration;

use paseka_contracts::plugin_client::ClientResponse;
use serde_json::Value;

use crate::line;

/// Why a call to the host failed.
#[derive(Debug)]
pub enum Error {
    /// Nothing was sent: the connection failed.
    Connect(io::Error),
    /// Writing or reading failed; the host may have taken the request.
    Io(io::Error),
    /// The deadline passed before the answer's last byte.
    Timeout,
    /// The answer is not a `ClientResponse` with the expected result.
    Malformed(String),
    /// The host refused the call.
    Refused(String),
}

impl fmt::Display for Error {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Connect(e) | Self::Io(e) => write!(f, "plugins socket: {e}"),
            Self::Timeout => f.write_str("the plugin host timed out"),
            Self::Malformed(what) => write!(f, "malformed plugin host answer: {what}"),
            Self::Refused(why) => write!(f, "the plugin host refused: {why}"),
        }
    }
}

impl std::error::Error for Error {}

/// One request line, the bytes `line` without its newline, to the host listening at `socket` and
/// its one answer line of at most `max_answer` bytes, the whole exchange within `budget`.
///
/// # Errors
/// [`Error`] when the host is down, late, refuses or answers out of contract.
pub(crate) fn call(
    socket: &Path,
    line: Vec<u8>,
    budget: Duration,
    max_answer: usize,
) -> Result<Value, Error> {
    let answer = line::exchange(socket, line, budget, max_answer, None).map_err(|e| match e {
        line::Error::Connect(e) => Error::Connect(e),
        line::Error::Io(e) => Error::Io(e),
        line::Error::Timeout | line::Error::Interrupted => Error::Timeout,
        line::Error::TooLong => Error::Malformed("answer too long".into()),
    })?;
    let response: ClientResponse =
        serde_json::from_slice(&answer).map_err(|e| Error::Malformed(e.to_string()))?;
    if !response.ok {
        return Err(Error::Refused(response.refusal.map_or_else(
            || "no reason".to_owned(),
            |r| format!("{}: {}", r.code.as_str(), r.message),
        )));
    }
    response
        .result
        .ok_or_else(|| Error::Malformed("no result".into()))
}
