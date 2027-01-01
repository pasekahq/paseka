//! One C6 call to a running `serve` over its Unix socket, for the programs of this package.

use std::fmt;
use std::time::Instant;

use paseka_contracts::generated::c6::{Error as WireError, ErrorCode};
use serde_json::Value;

use crate::gateway::{self, Client, MAX_BODY};

/// The start of the message of an `internal` error of a draining engine (C6 `ErrorCode`).
const STOPS: &str = "the engine is stopping";

/// Why a call has no result.
#[derive(Debug)]
pub(crate) enum Failure {
    /// No whole answer came.
    Unanswered(gateway::Error),
    /// The engine refused the call with this status and error.
    Refused(u16, WireError),
    /// An answer of status 200 that is not JSON.
    OffContract,
    /// An answer of this other status without a C6 error.
    NoError(u16),
}

impl Failure {
    /// Whether the engine is down, silent or stopping, so that the same call may pass later.
    pub(crate) fn passing(&self) -> bool {
        match self {
            Self::Unanswered(e) => {
                e.lost() || matches!(e, gateway::Error::Io(_) | gateway::Error::Timeout)
            }
            Self::Refused(_, e) => e.code == ErrorCode::Stopping || e.message.starts_with(STOPS),
            Self::OffContract | Self::NoError(_) => false,
        }
    }
}

impl fmt::Display for Failure {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Unanswered(e) => e.of("engine").fmt(f),
            Self::Refused(status, e) => write!(f, "{status} {}: {}", e.code.as_str(), e.message),
            Self::OffContract => f.write_str("answer off the contract"),
            Self::NoError(status) => write!(f, "status {status} without a C6 error"),
        }
    }
}

/// The `200` answer of C6 `method` with `input` through `client`, read before `deadline`.
pub(crate) fn call(
    client: &Client,
    method: &str,
    input: &Value,
    deadline: Option<Instant>,
) -> Result<Value, Failure> {
    let body = input.to_string();
    let (status, answer) = client
        .exchange(
            &format!("POST /v1/{method}"),
            Some(body.as_bytes()),
            deadline,
            MAX_BODY,
        )
        .map_err(Failure::Unanswered)?;
    if status == 200 {
        return serde_json::from_slice(&answer).map_err(|_| Failure::OffContract);
    }
    Err(match serde_json::from_slice(&answer) {
        Ok(error) => Failure::Refused(status, error),
        Err(_) => Failure::NoError(status),
    })
}
