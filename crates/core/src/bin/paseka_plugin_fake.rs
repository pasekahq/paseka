//! `paseka-plugin-fake`: the tests' scripted plugin program (C12), not released. It answers
//! `migrate` and `seed` with `{}`, `fake_context` with the request's context, face,
//! `on_behalf_of`, broker, secrets and subscribed types, `fake_call`
//! (`{"tool": ..., "args": {...}}`) by writing one `Call` line and answering the host's
//! `CallResult` as its result (without `args.tool`, the call of `call.json` in its store, its
//! `CallResult` added to `answers` there, or none without that file), `fake_connect` (`{"connect": "host:port"}`) with the run's broker's
//! reply line, `fake_touch` by adding a line to `touched` in its store, `fake_keep` by adding the
//! line `{face, args, event}` to `kept` in its store, `fake_data` with the events of
//! `args.events`, `fake_refuse` with a refusal, and `fake_import` by adding its args to `imports`
//! in its store and answering page `args.after` (0 when absent) of the array `import.json` there,
//! with `next` while more follow, or a refusal for a page that is not an object.

#![forbid(unsafe_code)]

use std::fs::OpenOptions;
use std::io::{self, BufRead, BufReader, Write};
use std::os::unix::net::UnixStream;
use std::path::Path;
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
    let answered = match (request["op"].as_str(), tool) {
        (Some("call"), "fake_data") => Some(json!({
            "type": "response", "ok": true, "result": {}, "events": request["args"]["events"],
        })),
        (Some("call"), "fake_refuse") => Some(json!({
            "type": "response", "ok": false,
            "refusal": {"code": "unavailable", "message": "the fake refuses"},
        })),
        _ => None,
    };
    if let Some(response) = answered {
        return match writeln!(out, "{response}").and_then(|()| out.flush()) {
            Ok(()) => ExitCode::SUCCESS,
            Err(_) => ExitCode::from(1),
        };
    }
    if (request["op"].as_str(), tool) == (Some("call"), "fake_import") {
        let response = import_page(&request);
        return match response.and_then(|r| writeln!(out, "{r}").and_then(|()| out.flush())) {
            Ok(()) => ExitCode::SUCCESS,
            Err(_) => ExitCode::from(1),
        };
    }
    if (request["op"].as_str(), tool) == (Some("call"), "fake_emit") {
        let days = request["args"]["days"].as_u64().unwrap_or(0).min(366);
        let events: Vec<Value> = (0..days)
            .map(|i| {
                let day = format!("2025-{:02}-{:02}", i / 28 + 1, i % 28 + 1);
                json!({"name": "fake.day_changed", "day": day, "payload": {"day": day}})
            })
            .collect();
        let response = json!({"type": "response", "ok": true, "result": {}, "events": events});
        return match writeln!(out, "{response}").and_then(|()| out.flush()) {
            Ok(()) => ExitCode::SUCCESS,
            Err(_) => ExitCode::from(1),
        };
    }
    let result = match (request["op"].as_str(), tool) {
        (Some("call"), "fake_context") => context_of(&request),
        (Some("call"), "fake_connect") => broker_reply(&request),
        (Some("call"), "fake_touch") => {
            let path = Path::new(request["store"].as_str().unwrap_or_default()).join("touched");
            let touched = OpenOptions::new()
                .create(true)
                .append(true)
                .open(path)
                .and_then(|mut f| writeln!(f, "{}", request["face"]));
            if touched.is_err() {
                return ExitCode::from(1);
            }
            json!({})
        }
        (Some("call"), "fake_keep") => {
            let path = Path::new(request["store"].as_str().unwrap_or_default()).join("kept");
            let line = json!({
                "face": request["face"],
                "args": request["args"],
                "event": request["event"],
            });
            let kept = OpenOptions::new()
                .create(true)
                .append(true)
                .open(path)
                .and_then(|mut f| writeln!(f, "{line}"));
            if kept.is_err() {
                return ExitCode::from(1);
            }
            json!({})
        }
        (Some("call"), "fake_call") => match relay(&request, &mut out, &mut lines) {
            Ok(answer) => answer,
            Err(_) => return ExitCode::from(1),
        },
        _ => json!({}),
    };
    let response = json!({"type": "response", "ok": true, "result": result});
    match writeln!(out, "{response}").and_then(|()| out.flush()) {
        Ok(()) => ExitCode::SUCCESS,
        Err(_) => ExitCode::from(1),
    }
}

/// The result of `fake_call`: the `CallResult` of the call of `args`, or of `call.json` in the
/// store (then also added to `answers` there), or `{}` without that file.
fn relay(
    request: &Value,
    out: &mut impl Write,
    lines: &mut impl Iterator<Item = io::Result<String>>,
) -> io::Result<Value> {
    let store = Path::new(request["store"].as_str().unwrap_or_default());
    let scripted = if request["args"]["tool"].is_string() {
        None
    } else {
        let Ok(text) = std::fs::read_to_string(store.join("call.json")) else {
            return Ok(json!({}));
        };
        Some(serde_json::from_str::<Value>(&text)?)
    };
    let asked = scripted.as_ref().unwrap_or(&request["args"]);
    let call = json!({"type": "call", "tool": asked["tool"], "args": asked["args"]});
    writeln!(out, "{call}")?;
    out.flush()?;
    let line = lines
        .next()
        .ok_or_else(|| io::Error::other("no CallResult"))??;
    let answer: Value = serde_json::from_str(&line)?;
    if scripted.is_some() {
        let mut kept = OpenOptions::new()
            .create(true)
            .append(true)
            .open(store.join("answers"))?;
        writeln!(kept, "{answer}")?;
    }
    Ok(answer)
}

/// The response of `fake_import`, after its args are added to `imports`.
fn import_page(request: &Value) -> io::Result<Value> {
    let store = Path::new(request["store"].as_str().unwrap_or_default());
    let mut log = OpenOptions::new()
        .create(true)
        .append(true)
        .open(store.join("imports"))?;
    writeln!(log, "{}", request["args"])?;
    let pages: Value = serde_json::from_str(&std::fs::read_to_string(store.join("import.json"))?)?;
    let index = request["args"]["after"]
        .as_str()
        .map_or(Ok(0), str::parse::<usize>)
        .map_err(io::Error::other)?;
    let count = pages.as_array().map_or(0, Vec::len);
    Ok(match &pages[index] {
        Value::Object(page) => {
            let mut page = page.clone();
            if index + 1 < count {
                page.insert("next".to_owned(), json!((index + 1).to_string()));
            }
            json!({"type": "response", "ok": true, "result": page})
        }
        _ => json!({
            "type": "response", "ok": false,
            "refusal": {"code": "unavailable", "message": "the fake's page is missing"},
        }),
    })
}

/// The answer of `fake_context`: the request's fields a test reads back.
fn context_of(request: &Value) -> Value {
    json!({
        "context": request["context"],
        "face": request["face"],
        "on_behalf_of": request["on_behalf_of"],
        "event": request["event"],
        "broker": request["broker"],
        "secrets": request["secrets"],
        "subscribed": request["subscribed"],
    })
}

/// The reply line of the run's broker to `{"connect": args.connect}`, or the error as text.
fn broker_reply(request: &Value) -> Value {
    let Some(path) = request["broker"].as_str() else {
        return json!("no broker");
    };
    let asked = json!({"connect": request["args"]["connect"]});
    let reply = UnixStream::connect(path).and_then(|mut stream| {
        writeln!(stream, "{asked}")?;
        let mut line = String::new();
        BufReader::new(stream).read_line(&mut line)?;
        Ok(line)
    });
    match reply {
        Ok(line) => serde_json::from_str(&line).unwrap_or(Value::String(line)),
        Err(e) => json!(e.to_string()),
    }
}
