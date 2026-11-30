//! The engine's C6 socket for the core's prompts (ADR-0138): HTTP/1.1 with a JSON body over a
//! Unix socket, one request per connection, the engine's `SO_PEERCRED` uid checked against this
//! process's own before a byte is sent, at most 1 MiB back within 30 s.

use std::io::{self, Read as _, Write as _};
use std::os::unix::net::UnixStream;
use std::path::{Path, PathBuf};
use std::time::Duration;

use paseka_contracts::generated::c6::Error as WireError;
use serde_json::Value;

use crate::host::Refusal;

/// The most bytes of one answer, head included.
pub const MAX_ANSWER: u64 = 1024 * 1024;
/// The longest one request may take.
pub const DEADLINE: Duration = Duration::from_secs(30);

/// What sends one C6 request to the engine: the socket, or a stand-in in tests.
pub trait Engine: Send + Sync {
    /// The engine's answer to C6 method `method` with input `body`.
    ///
    /// # Errors
    /// The engine's error as a refusal (`unknown_prompt`, `invalid` or `internal`), or
    /// `unavailable` when it does not answer.
    fn call(&self, method: &str, body: &Value) -> Result<Value, Refusal>;
}

/// The engine at a socket path.
#[derive(Debug, Clone)]
pub struct Socket {
    path: PathBuf,
}

impl Socket {
    /// The engine listening at `path`.
    pub fn new(path: &Path) -> Self {
        Self {
            path: path.to_path_buf(),
        }
    }
}

impl Engine for Socket {
    fn call(&self, method: &str, body: &Value) -> Result<Value, Refusal> {
        let unavailable =
            |e: io::Error| Refusal::new("unavailable", format!("the engine does not answer: {e}"));
        let mut stream = UnixStream::connect(&self.path).map_err(unavailable)?;
        let peer = rustix::net::sockopt::socket_peercred(&stream)
            .map_err(|e| unavailable(e.into()))?
            .uid
            .as_raw();
        let own = own_uid().map_err(unavailable)?;
        if peer != own {
            return Err(Refusal::new(
                "unavailable",
                format!("the engine runs as uid {peer}, not as this uid {own}"),
            ));
        }
        stream
            .set_read_timeout(Some(DEADLINE))
            .map_err(unavailable)?;
        stream
            .set_write_timeout(Some(DEADLINE))
            .map_err(unavailable)?;
        let body = serde_json::to_vec(body)
            .map_err(|e| Refusal::new("internal", format!("the request: {e}")))?;
        let mut raw = format!(
            "POST /v1/{method} HTTP/1.1\r\nHost: localhost\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
            body.len()
        )
        .into_bytes();
        raw.extend_from_slice(&body);
        stream.write_all(&raw).map_err(unavailable)?;
        let mut answer = Vec::new();
        (&mut stream)
            .take(MAX_ANSWER + 1)
            .read_to_end(&mut answer)
            .map_err(unavailable)?;
        if u64::try_from(answer.len()).unwrap_or(u64::MAX) > MAX_ANSWER {
            return Err(Refusal::new(
                "internal",
                "the engine's answer is over 1 MiB",
            ));
        }
        decode(&answer)
    }
}

/// The JSON body of a `200` answer, or the refusal of a C6 `Error` answer.
///
/// # Errors
/// `unknown_prompt` for `not_found`, `invalid` for `bad_request`, `internal` for any other error
/// or an answer that is not C6.
pub fn decode(answer: &[u8]) -> Result<Value, Refusal> {
    let bad = || Refusal::new("internal", "the engine's answer is not C6");
    let end = answer
        .windows(4)
        .position(|w| w == b"\r\n\r\n")
        .ok_or_else(bad)?;
    let head = std::str::from_utf8(&answer[..end]).map_err(|_| bad())?;
    let status: u16 = head
        .strip_prefix("HTTP/1.1 ")
        .and_then(|rest| rest.get(..3))
        .and_then(|code| code.parse().ok())
        .ok_or_else(bad)?;
    let body = &answer[end + 4..];
    if status == 200 {
        return serde_json::from_slice(body).map_err(|_| bad());
    }
    let error: WireError = serde_json::from_slice(body).map_err(|_| bad())?;
    let code = match error.code.as_str() {
        "not_found" => "unknown_prompt",
        "bad_request" => "invalid",
        _ => "internal",
    };
    Err(Refusal::new(code, error.message))
}

/// This process's effective uid, from the credentials of a socket pair.
fn own_uid() -> io::Result<u32> {
    let (ours, _peer) = UnixStream::pair()?;
    let cred = rustix::net::sockopt::socket_peercred(&ours).map_err(io::Error::from)?;
    Ok(cred.uid.as_raw())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn answers_and_errors_are_decoded() {
        let ok = b"HTTP/1.1 200 OK\r\nContent-Type: application/json\r\n\r\n{\"prompts\": []}";
        assert_eq!(decode(ok).unwrap(), serde_json::json!({"prompts": []}));
        let missing = b"HTTP/1.1 404 Not Found\r\n\r\n{\"code\": \"not_found\", \"message\": \"no core prompt has the id x\"}";
        let refused = decode(missing).unwrap_err();
        assert_eq!(refused.code, "unknown_prompt");
        assert_eq!(refused.status(), 404);
        let invalid = b"HTTP/1.1 400 Bad Request\r\n\r\n{\"code\": \"bad_request\", \"message\": \"the text is blank\"}";
        assert_eq!(decode(invalid).unwrap_err().status(), 400);
        assert_eq!(decode(b"garbage").unwrap_err().code, "internal");
    }
}
