//! The owner inbox (C1) as a producer (ADR-0176 section 4): the event signed with
//! `producer.key` under `inbox.root`, as the garden signs its own, and posted to `inbox.socket`.

use std::collections::BTreeMap;
use std::fmt::Write as _;
use std::fs;
use std::io::{self, Read, Write};
use std::os::unix::fs::MetadataExt;
use std::os::unix::net::UnixStream;
use std::path::Path;
use std::time::Duration;

use hmac::{Hmac, KeyInit, Mac};
use paseka_contracts::generated::c1;
use serde_json::Value;
use sha2::Sha256;

use crate::config::Inbox;
use crate::shown;

/// The producer key under `inbox.root`.
pub const KEY_FILE: &str = "producer.key";
/// Its length in bytes.
const KEY_LEN: usize = 32;
/// The deadline of each read and write of a publish.
const TIMEOUT: Duration = Duration::from_secs(5);
/// The most bytes of an answer read.
const MAX_ANSWER: u64 = 64 * 1024;

/// Publishes one event of `kind` with `id`, `payload` and `source_ts` to `inbox`.
///
/// # Errors
/// One line without a prefix: the key cannot be read or is refused, or the inbox cannot be
/// reached, answers another status, or answers anything but this event's id.
pub fn publish(
    inbox: &Inbox,
    kind: c1::Kind,
    id: &str,
    payload: String,
    source_ts: f64,
) -> Result<(), String> {
    let key_file = inbox.root.join(KEY_FILE);
    let key = read_key(&key_file, rustix::process::geteuid().as_raw())
        .map_err(|e| format!("{}: {e}", shown(&key_file)))?;
    let event = sign(&key, kind, id.to_owned(), payload, source_ts);
    let body = serde_json::to_vec(&c1::PublishRequest { packet: event })
        .map_err(|e| format!("the event cannot be encoded: {e}"))?;
    let socket = shown(&inbox.socket);
    let (status, answer) =
        post(&inbox.socket, &body).map_err(|e| format!("inbox {socket} unreachable: {e}"))?;
    if status != 200 {
        return Err(format!("inbox {socket} answered {status}"));
    }
    match serde_json::from_slice::<c1::PublishResponse>(&answer) {
        Ok(stored) if stored.id == id => Ok(()),
        _ => Err(format!(
            "inbox {socket} answered with no publish response for {id}"
        )),
    }
}

/// The key in `path`: not a symlink, owned by `uid`, open to no other user, [`KEY_LEN`] bytes, as
/// the inbox requires of its own.
fn read_key(path: &Path, uid: u32) -> Result<Hmac<Sha256>, String> {
    let meta = fs::symlink_metadata(path).map_err(|e| e.to_string())?;
    if meta.file_type().is_symlink() {
        return Err("must not be a symlink".into());
    }
    if meta.uid() != uid {
        return Err(format!(
            "belongs to uid {}, it must belong to the backup's uid {uid}",
            meta.uid()
        ));
    }
    if meta.mode() & 0o077 != 0 {
        return Err(format!(
            "has mode {:04o}, it must be 0600 or stricter",
            meta.mode() & 0o777
        ));
    }
    let bytes = fs::read(path).map_err(|e| e.to_string())?;
    if bytes.len() != KEY_LEN {
        return Err(format!(
            "holds {} bytes, it must hold {KEY_LEN}",
            bytes.len()
        ));
    }
    Hmac::new_from_slice(&bytes).map_err(|e| e.to_string())
}

/// The packet of these fields, its MAC the lowercase hex HMAC-SHA256 of the canonical JSON of the
/// six other fields (sorted keys, no spaces, UTF-8).
fn sign(
    key: &Hmac<Sha256>,
    kind: c1::Kind,
    id: String,
    payload: String,
    source_ts: f64,
) -> c1::Event {
    let mut event = c1::Event {
        version: 1,
        kind,
        id,
        payload,
        source_ts,
        trust: c1::EventTrust::UntrustedSourceData,
        mac: String::new(),
    };
    let signed: BTreeMap<&str, Value> = BTreeMap::from([
        ("id", Value::from(event.id.as_str())),
        ("kind", Value::from(event.kind.as_str())),
        ("payload", Value::from(event.payload.as_str())),
        ("source_ts", Value::from(event.source_ts)),
        ("trust", Value::from(event.trust.as_str())),
        ("version", Value::from(event.version)),
    ]);
    let mut mac = key.clone();
    mac.update(Value::from_iter(signed).to_string().as_bytes());
    event.mac = mac
        .finalize()
        .into_bytes()
        .iter()
        .fold(String::with_capacity(64), |mut hex, b| {
            let _ = write!(hex, "{b:02x}");
            hex
        });
    event
}

/// `POST /v1/publish` with `body` on a new connection to `socket`: the status and the body of the
/// answer, read until the inbox closes the connection.
fn post(socket: &Path, body: &[u8]) -> io::Result<(u16, Vec<u8>)> {
    let mut stream = UnixStream::connect(socket)?;
    stream.set_write_timeout(Some(TIMEOUT))?;
    stream.set_read_timeout(Some(TIMEOUT))?;
    let mut request = format!(
        "POST /v1/publish HTTP/1.1\r\nHost: localhost\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
        body.len()
    )
    .into_bytes();
    request.extend_from_slice(body);
    stream.write_all(&request)?;
    let mut answer = Vec::new();
    stream.take(MAX_ANSWER).read_to_end(&mut answer)?;
    let malformed = || io::Error::new(io::ErrorKind::InvalidData, "the answer is not HTTP/1.1");
    let head_end = answer
        .windows(4)
        .position(|w| w == b"\r\n\r\n")
        .ok_or_else(malformed)?;
    let status = answer
        .strip_prefix(b"HTTP/1.1 ")
        .and_then(|rest| rest.get(..3))
        .and_then(|code| std::str::from_utf8(code).ok())
        .and_then(|code| code.parse::<u16>().ok())
        .ok_or_else(malformed)?;
    answer.drain(..head_end + 4);
    Ok((status, answer))
}
