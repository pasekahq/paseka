//! A fake of the connectors runner's assistant socket (ADR-0194) for the mail and calendar tools:
//! a thread on a Unix listener answering C11 `BrokerCall` lines as a small fictional Google
//! behind the broker would, `act_external` calls gated until the same call comes back with the
//! token from a later turn. A test crate uses it with `mod fake_assistant;`.

#![allow(dead_code, reason = "each test crate uses its own part of the helpers")]

use std::collections::BTreeMap;
use std::io::{BufRead, BufReader, Write};
use std::os::unix::net::{UnixListener, UnixStream};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::thread;

use serde_json::{Value, json};

/// The one token the fake gives every gated call.
pub(crate) const TOKEN: &str = "0123456789abcdef0123456789abcdef";
/// The plain text of the fictional bank's letter `m1`.
pub(crate) const BANK_TEXT: &str = "Your December statement is ready.\r\nBalance: 100.00\r\n";
/// Its subject.
pub(crate) const BANK_SUBJECT: &str = "Your December statement";

/// What the fake shares with its thread.
#[derive(Default)]
struct State {
    /// Every call line, parsed, in order.
    calls: Vec<Value>,
    /// Calls that went through to the fictional Google, in order.
    sent: Vec<Value>,
    /// The pending gated call by token.
    pending: BTreeMap<String, Value>,
    /// Answers given instead of the fake's own, first first.
    overrides: Vec<Value>,
}

/// The fake socket at `socket`.
pub(crate) struct FakeAssistant {
    pub(crate) socket: PathBuf,
    state: Arc<Mutex<State>>,
    connections: Arc<AtomicUsize>,
}

impl FakeAssistant {
    /// Listens at `dir/assistant.sock`.
    pub(crate) fn start(dir: &Path) -> Self {
        let socket = dir.join("assistant.sock");
        let listener = UnixListener::bind(&socket).unwrap();
        let state = Arc::new(Mutex::new(State::default()));
        let connections = Arc::new(AtomicUsize::new(0));
        let (shared, counted) = (Arc::clone(&state), Arc::clone(&connections));
        thread::spawn(move || {
            for stream in listener.incoming() {
                let Ok(stream) = stream else { return };
                counted.fetch_add(1, Ordering::SeqCst);
                serve(stream, &shared);
            }
        });
        Self {
            socket,
            state,
            connections,
        }
    }

    /// Every call line the fake got.
    pub(crate) fn calls(&self) -> Vec<Value> {
        self.state.lock().unwrap().calls.clone()
    }

    /// The calls that reached the fictional Google.
    pub(crate) fn sent(&self) -> Vec<Value> {
        self.state.lock().unwrap().sent.clone()
    }

    /// How many connections the fake accepted.
    pub(crate) fn connections(&self) -> usize {
        self.connections.load(Ordering::SeqCst)
    }

    /// Answers the next call with the reply line `reply` and no body.
    pub(crate) fn answer_next(&self, reply: Value) {
        self.state.lock().unwrap().overrides.push(reply);
    }
}

/// Answers the call lines of one connection until it closes.
fn serve(stream: UnixStream, state: &Mutex<State>) {
    let mut writer = stream.try_clone().unwrap();
    let mut reader = BufReader::new(stream);
    let mut line = String::new();
    loop {
        line.clear();
        match reader.read_line(&mut line) {
            Ok(0) | Err(_) => return,
            Ok(_) => {}
        }
        let call: Value = serde_json::from_str(line.trim_end()).unwrap();
        let (reply, body) = {
            let mut state = state.lock().unwrap();
            state.calls.push(call.clone());
            if state.overrides.is_empty() {
                answer(&call, &mut state)
            } else {
                (state.overrides.remove(0), Vec::new())
            }
        };
        let mut out = serde_json::to_vec(&reply).unwrap();
        out.push(b'\n');
        out.extend_from_slice(&body);
        if writer.write_all(&out).is_err() {
            return;
        }
    }
}

/// The 200 answer of `value`.
fn ok(value: &Value) -> (Value, Vec<u8>) {
    let body = serde_json::to_vec(value).unwrap();
    (json!({"status": 200, "length": body.len()}), body)
}

/// URL-safe base64 of `bytes` with padding, as Gmail's `data`.
fn base64url(bytes: &[u8]) -> String {
    const ALPHABET: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789-_";
    let mut out = String::new();
    for chunk in bytes.chunks(3) {
        let b = [
            chunk[0],
            chunk.get(1).copied().unwrap_or(0),
            chunk.get(2).copied().unwrap_or(0),
        ];
        let n = (u32::from(b[0]) << 16) | (u32::from(b[1]) << 8) | u32::from(b[2]);
        for (i, shift) in [18, 12, 6, 0].into_iter().enumerate() {
            if i <= chunk.len() {
                out.push(char::from(ALPHABET[((n >> shift) & 63) as usize]));
            } else {
                out.push('=');
            }
        }
    }
    out
}

/// The bytes of URL-safe base64 with or without padding.
pub(crate) fn decode_base64url(text: &str) -> Vec<u8> {
    let sextet = |c: u8| -> u32 {
        u32::from(match c {
            b'A'..=b'Z' => c - b'A',
            b'a'..=b'z' => c - b'a' + 26,
            b'0'..=b'9' => c - b'0' + 52,
            b'-' | b'+' => 62,
            b'_' | b'/' => 63,
            _ => panic!("not base64: {c}"),
        })
    };
    let digits: Vec<u8> = text.bytes().filter(|&b| b != b'=').collect();
    let mut out = Vec::new();
    for group in digits.chunks(4) {
        let mut acc = 0u32;
        for (i, &c) in group.iter().enumerate() {
            acc |= sextet(c) << (18 - 6 * i);
        }
        let bytes = acc.to_be_bytes();
        out.extend_from_slice(&bytes[1..group.len()]);
    }
    out
}

/// The headers of the fictional bank's letter.
fn bank_headers() -> Value {
    json!([
        {"name": "From", "value": "Example Bank <notices@bank.example>"},
        {"name": "To", "value": "owner@example.invalid"},
        {"name": "Subject", "value": BANK_SUBJECT},
        {"name": "Date", "value": "Thu, 17 Dec 2026 09:00:00 +0000"}
    ])
}

/// The fictional Google's answer to `call`, gating its external acts.
fn answer(call: &Value, state: &mut State) -> (Value, Vec<u8>) {
    let method = call["method"].as_str().unwrap();
    let path = call["path"].as_str().unwrap();
    let (route, query) = path.split_once('?').unwrap_or((path, ""));
    let external = matches!(
        (method, route),
        ("POST", "/gmail/v1/users/me/messages/send")
            | ("DELETE", "/gmail/v1/users/me/messages/m1")
            | ("DELETE", "/calendar/v3/calendars/primary/events/e1")
    ) || (method == "POST" && route.ends_with("/trash"));
    if external {
        let confirmed = call["confirm"].as_str().and_then(|token| {
            let pending = state.pending.get(token)?;
            let same = ["method", "host", "path", "body"]
                .iter()
                .all(|k| pending[*k] == call[*k]);
            (same && pending["turn"] != call["turn"]).then(|| token.to_owned())
        });
        let Some(token) = confirmed else {
            state.pending.insert(TOKEN.to_owned(), call.clone());
            return (
                json!({"error": "gated", "operation": "gmail.messages.send",
                       "tag": "act_external", "confirm": TOKEN,
                       "message": "the assistant makes this call only with the owner's confirmation at the gate"}),
                Vec::new(),
            );
        };
        state.pending.remove(&token);
        state.sent.push(call.clone());
        return ok(&json!({"id": "s1", "threadId": "t1", "labelIds": ["SENT"]}));
    }
    state.sent.push(call.clone());
    match (method, route) {
        ("GET", "/gmail/v1/users/me/messages") => {
            ok(&json!({"messages": [{"id": "m1", "threadId": "t1"}], "resultSizeEstimate": 1}))
        }
        ("GET", "/gmail/v1/users/me/messages/m1") if query.starts_with("format=metadata") => {
            ok(&json!({"id": "m1", "threadId": "t1", "labelIds": ["INBOX"],
                       "snippet": "Your statement is ready",
                       "payload": {"headers": bank_headers()}}))
        }
        ("GET", "/gmail/v1/users/me/messages/m1") => ok(&json!({
            "id": "m1", "threadId": "t1", "labelIds": ["INBOX"],
            "snippet": "Your statement is ready",
            "payload": {
                "mimeType": "multipart/mixed",
                "headers": bank_headers(),
                "parts": [
                    {"mimeType": "multipart/alternative", "filename": "", "parts": [
                        {"mimeType": "text/plain", "filename": "",
                         "body": {"size": BANK_TEXT.len(), "data": base64url(BANK_TEXT.as_bytes())}},
                        {"mimeType": "text/html", "filename": "",
                         "body": {"size": 9, "data": base64url(b"<p>hi</p>")}}
                    ]},
                    {"mimeType": "application/pdf", "filename": "statement.pdf",
                     "body": {"size": 2048, "attachmentId": "a1"}}
                ]
            }
        })),
        ("POST", "/gmail/v1/users/me/drafts") => {
            ok(&json!({"id": "d1", "message": {"id": "m9", "threadId": "t9"}}))
        }
        ("GET", "/gmail/v1/users/me/labels") => ok(&json!({"labels": [
            {"id": "INBOX", "name": "INBOX", "type": "system"},
            {"id": "Label_1", "name": "Bank", "type": "user"}
        ]})),
        ("POST", "/gmail/v1/users/me/labels") => {
            ok(&json!({"id": "Label_2", "name": call["body"]["name"]}))
        }
        ("POST", "/gmail/v1/users/me/messages/m1/modify") => {
            ok(&json!({"id": "m1", "labelIds": call["body"]["addLabelIds"]}))
        }
        ("GET", "/calendar/v3/calendars/primary/events") => ok(&json!({"items": [{
            "id": "e1", "summary": "Dentist", "status": "confirmed",
            "start": {"dateTime": "2026-12-21T10:00:00+03:00"},
            "end": {"dateTime": "2026-12-21T11:00:00+03:00"},
            "organizer": {"email": "owner@example.invalid"}
        }]})),
        ("POST", "/calendar/v3/calendars/primary/events") => {
            ok(&json!({"id": "e2", "status": "confirmed", "summary": call["body"]["summary"]}))
        }
        _ => (
            json!({"error": "not_declared",
                   "message": format!("google declares no {method} {}{route}", call["host"].as_str().unwrap())}),
            Vec::new(),
        ),
    }
}
