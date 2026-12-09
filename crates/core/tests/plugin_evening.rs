//! The core's evening summary from the plugins' `evening = true` schedules (ADR-0139, ADR-0177
//! section 1) with the real inbox store and socket: each block is the first `notify` of the
//! evening run, that notify is never published alone, and a `notify` of any other run is dropped
//! with one audit line. Fixture packages run by the scripted `paseka-plugin-fake`. Fictional data
//! only.

#![allow(missing_docs, clippy::unwrap_used)]

mod common;

use std::fs;
use std::path::{Path, PathBuf};

use common::Scratch;
use common::inbox::{inbox_event, serve_inbox};
use common::packages::{head, settings, tool, write_package};
use paseka_contracts::generated::c12::Face;
use paseka_core::plugins::Host;
use paseka_core::plugins::host::evening::EVENT_PREFIX;
use paseka_core::plugins::host::{NOTIFY_LATER, now};
use serde_json::{Map, Value, json};

/// The evening schedule naming the read tool `fake_data`.
const EVENING: &str =
    "\n[[schedule]]\nid = \"day_line\"\nevening = true\ntool = \"fake_data\"\nquiet_hours = true\n";

/// A product `name` whose read tool `fake_data` answers the events of its store's `events.json`,
/// with the evening schedule when `evening`.
fn product(name: &str, evening: bool) -> String {
    let toml = head(name, "product") + &tool("fake_data", "read");
    if evening { toml + EVENING } else { toml }
}

/// A host over `packages` (name, evening) in `scratch`, all enabled, publishing to an inbox
/// served there; answers the host and the inbox's root.
fn host(scratch: &Scratch, packages: &[(&str, bool)]) -> (Host, PathBuf) {
    let mut settings = settings(scratch);
    for (name, evening) in packages {
        write_package(&settings.dir, name, &product(name, *evening));
    }
    let (root, socket) = serve_inbox(&scratch.0);
    settings.inbox = Some((root.clone(), socket));
    let host = Host::open(settings).unwrap();
    for (name, _) in packages {
        host.enable(name, "en").unwrap();
    }
    (host, root)
}

/// Makes `plugin`'s `fake_data` answer `events` when it is called without them.
fn answer_with(scratch: &Scratch, plugin: &str, events: &Value) {
    let store = scratch.0.join("state").join(plugin);
    fs::create_dir_all(&store).unwrap();
    fs::write(store.join("events.json"), events.to_string()).unwrap();
}

fn notify(text: &str) -> Value {
    json!({"name": "notify", "payload": {"text": text}})
}

/// The `notify` events the inbox holds, of every plugin.
fn published_notifies(root: &Path) -> i64 {
    let conn = rusqlite::Connection::open(root.join("events.sqlite3")).unwrap();
    conn.query_row(
        "SELECT COUNT(*) FROM events WHERE id LIKE 'plugin:%:notify:%'",
        [],
        |r| r.get(0),
    )
    .unwrap()
}

fn audit(host: &Host, plugin: &str) -> Vec<String> {
    host.audit_lines(plugin)
        .into_iter()
        .map(|(_, what)| what)
        .collect()
}

/// Runs the summary of the logical day of now at `21:45`; answers that day.
fn run_summary(host: &Host) -> String {
    host.set_core_setting("summary_time", "21:45", "en")
        .unwrap();
    let at = host.summary_at(now()).unwrap();
    host.evening(at + 60);
    host.day_of(at)
}

#[test]
fn the_summary_holds_the_first_notify_of_each_evening_run_and_nothing_else() {
    let scratch = Scratch::new();
    let (host, root) = host(
        &scratch,
        &[
            ("diary", true),
            ("ledger", true),
            ("plain", false),
            ("silent", true),
        ],
    );
    answer_with(
        &scratch,
        "diary",
        &json!([
            notify("Two pages written."),
            notify("A second line, ignored.")
        ]),
    );
    answer_with(
        &scratch,
        "ledger",
        &json!([{"name": "notify", "payload": {"text": "Spent 12 EUR.", "ref": "day:2026-01-14"}}]),
    );
    answer_with(&scratch, "plain", &json!([notify("Not an evening run.")]));
    answer_with(&scratch, "silent", &json!([]));

    let day = run_summary(&host);
    let (packet, _) = inbox_event(&root, &format!("{EVENT_PREFIX}{day}"));
    let packet = packet.unwrap();
    assert_eq!(packet["kind"], json!("evening_summary"));
    let payload: Value = serde_json::from_str(packet["payload"].as_str().unwrap()).unwrap();
    assert_eq!(payload["day"], json!(day));
    assert_eq!(
        payload["blocks"],
        json!([
            {"plugin": "diary", "title": "diary", "text": "Two pages written."},
            {"plugin": "ledger", "title": "ledger", "text": "Spent 12 EUR.", "ref": "day:2026-01-14"},
        ])
    );
}

#[test]
fn an_evening_notify_is_not_published_alone() {
    let scratch = Scratch::new();
    let (host, root) = host(&scratch, &[("diary", true)]);
    answer_with(&scratch, "diary", &json!([notify("Two pages written.")]));

    let day = run_summary(&host);
    let (summary, events) = inbox_event(&root, &format!("{EVENT_PREFIX}{day}"));
    assert!(summary.is_some());
    assert_eq!(events, 1);
    assert_eq!(published_notifies(&root), 0);
    assert!(!audit(&host, "diary").contains(&NOTIFY_LATER.to_owned()));
}

#[test]
fn a_notify_of_another_run_is_dropped_with_its_audit_line() {
    let scratch = Scratch::new();
    let (host, root) = host(&scratch, &[("diary", true)]);
    let mut args = Map::new();
    args.insert("events".to_owned(), json!([notify("Two pages written.")]));
    host.call("diary", "fake_data", args, Face::Client, "en")
        .unwrap();

    assert_eq!(
        audit(&host, "diary")
            .iter()
            .filter(|line| *line == NOTIFY_LATER)
            .count(),
        1
    );
    assert_eq!(inbox_event(&root, "").1, 0);
    let conn = rusqlite::Connection::open(scratch.0.join("state/host.sqlite")).unwrap();
    let outbox: i64 = conn
        .query_row("SELECT COUNT(*) FROM outbox", [], |r| r.get(0))
        .unwrap();
    assert_eq!(outbox, 0);
}
