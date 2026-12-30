//! The plugin host with a tool that hangs (issue #994): the other plugins' tools answer meanwhile,
//! the stuck call ends with a refusal at the run's deadline, and the journal names every call when
//! it starts, while it hangs and when it ends.

#![allow(missing_docs, clippy::unwrap_used)]

mod common;

use std::fs;
use std::io::{BufRead, BufReader};
use std::path::Path;
use std::process::{Child, Command, Stdio};
use std::sync::mpsc::{self, Receiver};
use std::thread;
use std::time::{Duration, Instant};

use common::packages::{config, head, settings, tool, write_package};
use common::{Scratch, client_request};
use paseka_contracts::generated::c12::RefusalCode;
use paseka_contracts::plugin_client::{ClientOp, ClientResponse};
use paseka_core::plugins::client;
use serde_json::json;

/// The most time a line or an answer that is due at once may take on a loaded runner.
const SOON: Duration = Duration::from_secs(20);

struct Daemon(Child);

impl Drop for Daemon {
    fn drop(&mut self) {
        let _ = self.0.kill();
        let _ = self.0.wait();
    }
}

/// `paseka-plugins serve` over `config` and the lines of its journal.
fn serve(config: &Path) -> (Daemon, Journal) {
    let mut child = Command::new(env!("CARGO_BIN_EXE_paseka-plugins"))
        .args(["serve", "--config"])
        .arg(config)
        .stdin(Stdio::null())
        .stderr(Stdio::piped())
        .spawn()
        .unwrap();
    let stderr = child.stderr.take().unwrap();
    let (tx, rx) = mpsc::channel();
    thread::spawn(move || {
        for line in BufReader::new(stderr).lines().map_while(Result::ok) {
            eprintln!("{line}");
            let _ = tx.send(line);
        }
    });
    let journal = Journal {
        lines: rx,
        seen: Vec::new(),
    };
    (Daemon(child), journal)
}

/// The daemon's journal, every line kept: lines of calls that run at once come in any order.
struct Journal {
    lines: Receiver<String>,
    seen: Vec<String>,
}

impl Journal {
    /// A line that starts with `paseka-plugins: <what>`, already written or within [`SOON`].
    fn line(&mut self, what: &str) -> String {
        let until = Instant::now() + SOON;
        let start = format!("paseka-plugins: {what}");
        loop {
            if let Some(line) = self.seen.iter().find(|l| l.starts_with(&start)) {
                return line.clone();
            }
            let left = until.saturating_duration_since(Instant::now());
            let line = self.lines.recv_timeout(left);
            self.seen
                .push(line.unwrap_or_else(|_| panic!("no line {start:?}: {:?}", self.seen)));
        }
    }
}

fn call(socket: &Path, plugin: &str, tool: &str) -> ClientResponse {
    let mut asked = client_request(ClientOp::Call, Some(plugin));
    asked.tool = Some(tool.to_owned());
    asked.args = json!({"private": "words"}).as_object().cloned();
    client::send(socket, &asked).unwrap()
}

#[test]
fn a_tool_that_hangs_is_named_ends_with_a_refusal_and_holds_no_other_plugin() {
    let scratch = Scratch::new();
    let settings = settings(&scratch);
    for (name, its_tool) in [("stuck", "fake_hang"), ("fine", "fake_touch")] {
        let toml = head(name, "product") + &tool(its_tool, "read") + &tool("fake_context", "read");
        write_package(&settings.dir, name, &toml);
    }
    let config = config(&scratch);
    let keys = fs::read_to_string(&config).unwrap();
    fs::write(&config, format!("{keys}listen = \"127.0.0.1:0\"\n")).unwrap();
    let (_daemon, mut journal) = serve(&config);
    journal.line("ready:");
    let socket = settings.socket;
    for name in ["stuck", "fine"] {
        let mut on = client_request(ClientOp::Toggle, Some(name));
        on.enabled = Some(true);
        assert!(client::send(&socket, &on).unwrap().ok);
    }

    let asked = Instant::now();
    let stuck = {
        let socket = socket.clone();
        thread::spawn(move || call(&socket, "stuck", "fake_hang"))
    };
    journal.line("fake_hang started");
    let fine = call(&socket, "fine", "fake_touch");
    assert!(fine.ok, "{fine:?}");
    assert!(!stuck.is_finished(), "the stuck call hangs meanwhile");
    journal.line("fake_touch started");
    let ended = journal.line("fake_touch ok in ");
    assert!(ended.ends_with(" s"), "{ended}");
    journal.line("fake_hang still runs after ");
    journal.line("stuck's program (fake_hang) still runs after ");

    let refusal = stuck.join().unwrap().refusal.unwrap();
    let took = asked.elapsed();
    assert_eq!(refusal.code, RefusalCode::Timeout, "{refusal:?}");
    assert!(refusal.message.contains("deadline"), "{refusal:?}");
    assert!(took < Duration::from_secs(30) + SOON, "{took:?}");
    let ended = journal.line("fake_hang timeout in ");
    assert!(!ended.contains("words"), "{ended}");
    // The lock of the stuck run is free again.
    let next = call(&socket, "stuck", "fake_context");
    assert!(next.ok, "{next:?}");
}
