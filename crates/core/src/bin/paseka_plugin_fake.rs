//! `paseka-plugin-fake`: the tests' scripted plugin program (C12), not released. It answers
//! `migrate` and `seed` with `{}`, `fake_context` with the request's context, face and
//! `on_behalf_of`, and `fake_call` (`{"tool": ..., "args": {...}}`) by writing one `Call` line and
//! answering the host's `CallResult` as its result.

#![forbid(unsafe_code)]

use std::io::{self, BufRead, Write};
use std::process::ExitCode;

use serde_json::{Value, json};

fn main() -> ExitCode {
    let stdin = io::stdin();
    let mut lines = stdin.lock().lines();
    let Some(Ok(line)) = lines.next() else {
        return ExitCode::from(1);
    };
    let Ok(request) = serde_json::from_str::<Value>(&line) else {
        return ExitCode::from(1);
    };
    let mut out = io::stdout().lock();
    let tool = request["tool"].as_str().unwrap_or_default();
    let result = match (request["op"].as_str(), tool) {
        (Some("call"), "fake_context") => json!({
            "context": request["context"],
            "face": request["face"],
            "on_behalf_of": request["on_behalf_of"],
            "event": request["event"],
        }),
        (Some("call"), "fake_call") => {
            let call = json!({
                "type": "call",
                "tool": request["args"]["tool"],
                "args": request["args"]["args"],
            });
            if writeln!(out, "{call}").and_then(|()| out.flush()).is_err() {
                return ExitCode::from(1);
            }
            match lines.next() {
                Some(Ok(answer)) => serde_json::from_str(&answer).unwrap_or(Value::Null),
                _ => return ExitCode::from(1),
            }
        }
        _ => json!({}),
    };
    let response = json!({"type": "response", "ok": true, "result": result});
    match writeln!(out, "{response}").and_then(|()| out.flush()) {
        Ok(()) => ExitCode::SUCCESS,
        Err(_) => ExitCode::from(1),
    }
}
