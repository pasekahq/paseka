//! An owner inbox served in-process on a socket, and its stored events read back.

use std::fs;
use std::path::{Path, PathBuf};
use std::thread;
use std::time::Duration;

use paseka_core::inbox::{self, Inbox};
use paseka_core::serve;
use serde_json::Value;

/// An owner inbox served on a socket in `scratch`: its root and socket.
pub(crate) fn serve_inbox(scratch: &Path) -> (PathBuf, PathBuf) {
    let root = scratch.join("inbox");
    let socket = scratch.join("run/inbox.sock");
    fs::create_dir_all(scratch.join("run")).expect("run dir");
    let store = Inbox::open(&root).expect("inbox");
    let listener = serve::bind(&socket).expect("bind");
    let uid = inbox::own_uid().expect("uid");
    thread::spawn(move || {
        let mut server = serve::Server::new(store, uid, Duration::from_secs(5));
        server.run(&listener)
    });
    (root, socket)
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
