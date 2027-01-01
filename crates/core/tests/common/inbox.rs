//! An owner inbox served in-process on a socket, the config naming it, what a publishing run
//! prints, and the stored events read back.

use std::fs;
use std::path::{Path, PathBuf};
use std::process::Output;
use std::thread;
use std::time::Duration;

use paseka_core::inbox::{self, Inbox};
use paseka_core::serve;
use serde_json::{Value, json};

use super::text;

/// The root and socket of the owner inbox in `scratch`, the run directory made.
fn paths(scratch: &Path) -> (PathBuf, PathBuf) {
    fs::create_dir_all(scratch.join("run")).expect("run dir");
    (scratch.join("inbox"), scratch.join("run/inbox.sock"))
}

/// An owner inbox served on a socket in `scratch`: its root and socket.
pub(crate) fn serve_inbox(scratch: &Path) -> (PathBuf, PathBuf) {
    let (root, socket) = paths(scratch);
    let store = Inbox::open(&root).expect("inbox");
    let listener = serve::bind(&socket).expect("bind");
    let uid = inbox::own_uid().expect("uid");
    thread::spawn(move || {
        let mut server = serve::Server::new(store, uid, Duration::from_secs(5));
        server.run(&listener)
    });
    (root, socket)
}

/// The root and socket [`serve_inbox`] serves in `scratch`, its store made with its key and
/// nothing listening: an inbox that is down until [`serve_inbox`] serves it.
pub(crate) fn inbox_down(scratch: &Path) -> (PathBuf, PathBuf) {
    let (root, socket) = paths(scratch);
    drop(Inbox::open(&root).expect("inbox"));
    (root, socket)
}

/// Writes the config `paseka.toml` of the inbox of `root` on `socket` into `scratch`; its path.
pub(crate) fn inbox_config(scratch: &Path, root: &Path, socket: &Path) -> PathBuf {
    let config = scratch.join("paseka.toml");
    let lines = format!(
        "[inbox]\nroot = \"{}\"\nsocket = \"{}\"\n",
        root.display(),
        socket.display()
    );
    fs::write(&config, lines).expect("config");
    config
}

/// The event id a successful run printed.
pub(crate) fn published(out: &Output) -> String {
    assert_eq!(out.status.code(), Some(0), "{}", text(&out.stderr));
    assert_eq!(text(&out.stderr), "");
    let stdout = text(&out.stdout);
    let id = stdout.strip_suffix('\n').expect("one line");
    assert_eq!(id.matches('\n').count(), 0, "{stdout}");
    id.to_owned()
}

/// The decoded payload of a stored packet.
pub(crate) fn payload_of(packet: &Value) -> Value {
    serde_json::from_str(packet["payload"].as_str().expect("payload")).expect("payload JSON")
}

/// The payload of a synthetic `sprint_question` of `card` under `handover`.
pub(crate) fn sprint_question(card: &str, handover: &str) -> Value {
    json!({
        "source": "ummanu",
        "card": card,
        "card_kind": "decision",
        "title": "Which payment provider?",
        "sprint": "sprint:14",
        "handover_event": handover,
        "reason": "Provider A is cheaper, B is faster to set up. I recommend A.",
    })
}

/// The payload of a synthetic `sprint_state` of `sprint` in `status`, with `since` when given.
pub(crate) fn sprint_state(sprint: &str, status: &str, since: Option<&str>) -> Value {
    let mut payload = json!({
        "source": "ummanu",
        "sprint": sprint,
        "status": status,
        "goal": "A customer can pay by card.",
        "met": 2,
        "total": 5,
        "reason": "Two cards wait for a key.",
    });
    if let Some(since) = since {
        payload["since"] = json!(since);
    }
    payload
}

/// The packet of the inbox event `id` in the store of `root` and the number of its events.
pub(crate) fn inbox_event(root: &Path, id: &str) -> (Option<Value>, i64) {
    let conn = rusqlite::Connection::open(root.join("events.sqlite3")).expect("store");
    let packet: Option<Vec<u8>> = conn
        .query_row("SELECT packet FROM events WHERE id = ?1", [id], |r| {
            r.get(0)
        })
        .ok();
    let n: i64 = conn
        .query_row("SELECT COUNT(*) FROM events", [], |r| r.get(0))
        .expect("count");
    (
        packet.map(|p| serde_json::from_slice(&p).expect("packet")),
        n,
    )
}
