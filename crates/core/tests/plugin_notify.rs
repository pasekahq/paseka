//! A plugin's `notify` into the owner inbox (ADR-0177 section 14) with the real inbox store and
//! socket: at most 6 events per plugin in any hour, the rest folded into one event once the
//! window has room, each plugin's limit its own, a long text cut, the packet untrusted data.

#![allow(missing_docs, clippy::unwrap_used)]

mod common;

use std::path::{Path, PathBuf};

use common::Scratch;
use common::inbox::{inbox_event, serve_inbox};
use paseka_core::plugins::host::notify::{MAX_TEXT, Notified, WINDOW};
use paseka_core::plugins::host::now;
use paseka_core::plugins::{Host, Settings};
use serde_json::Value;

/// An in-process host under `scratch` publishing to the inbox served at `inbox`.
fn host(scratch: &Scratch, inbox: (PathBuf, PathBuf)) -> Host {
    let root = &scratch.0;
    let launcher = Path::new(env!("CARGO_BIN_EXE_paseka-plugins")).to_path_buf();
    Host::open(Settings {
        dir: root.join("plugins"),
        state: root.join("state"),
        socket: root.join("plugins.sock"),
        listen: "127.0.0.1:0".parse().unwrap(),
        env_file: root.join("state/mcp.env"),
        skills_dir: None,
        timezone: None,
        day_start: 0,
        lang: "en",
        bin_dir: launcher.parent().unwrap().to_path_buf(),
        launcher,
        config: root.join("paseka.toml"),
        hive: None,
        inbox: Some(inbox),
        stash: None,
    })
    .unwrap()
}

/// The payload of the stored inbox event `id` as JSON, and its packet.
fn stored(root: &Path, id: &str) -> (Value, Value) {
    let packet = inbox_event(root, id).0.unwrap_or_else(|| panic!("no {id}"));
    let payload = serde_json::from_str(packet["payload"].as_str().unwrap()).unwrap();
    (payload, packet)
}

#[test]
fn seven_notifies_in_an_hour_give_six_events_and_one_fold_after_the_window() {
    let scratch = Scratch::new();
    let (root, socket) = serve_inbox(&scratch.0);
    let host = host(&scratch, (root.clone(), socket));
    let t = now();

    for (n, at) in (1..=6).zip((t + 10..).step_by(10)) {
        assert_eq!(
            host.plugin_notify("watcher", n, &format!("change {n}"), None, at),
            Ok(Notified::Published(format!("plugin:watcher:notify:{n}")))
        );
    }
    let (payload, packet) = stored(&root, "plugin:watcher:notify:1");
    assert_eq!(
        payload,
        serde_json::json!({"source": "plugin", "plugin": "watcher", "text": "change 1"})
    );
    assert_eq!(packet["kind"], "plugin_notify");
    assert_eq!(packet["trust"], "untrusted-source-data");

    // A retry after a lost answer keeps its id and its place: no seventh event, no fold.
    assert_eq!(
        host.plugin_notify("watcher", 3, "change 3", None, t + 70),
        Ok(Notified::Published("plugin:watcher:notify:3".to_owned()))
    );
    assert_eq!(inbox_event(&root, "").1, 6);

    assert_eq!(
        host.plugin_notify("watcher", 7, "change 7", None, t + 80),
        Ok(Notified::Folded)
    );
    assert_eq!(inbox_event(&root, "").1, 6);

    // Another plugin's limit is its own.
    assert_eq!(
        host.plugin_notify("tracker", 1, "due", Some("ticket-12"), t + 90),
        Ok(Notified::Published("plugin:tracker:notify:1".to_owned()))
    );
    let (payload, _) = stored(&root, "plugin:tracker:notify:1");
    assert_eq!(payload["ref"], "ticket-12");
    assert_eq!(inbox_event(&root, "").1, 7);

    // The fold waits for room: the first event leaves the window an hour after it.
    assert_eq!(host.notify_folds(t + 100), Some(t + 10 + WINDOW));
    assert_eq!(inbox_event(&root, "").1, 7);
    assert_eq!(host.notify_folds(t + 10 + WINDOW), None);
    let (payload, packet) = stored(&root, "plugin:watcher:notify:7");
    assert_eq!(
        payload,
        serde_json::json!({"source": "plugin", "plugin": "watcher", "folded": 1})
    );
    assert_eq!(packet["trust"], "untrusted-source-data");
    assert_eq!(inbox_event(&root, "").1, 8);
    assert_eq!(host.notify_folds(t + 20 + WINDOW), None);
    assert_eq!(inbox_event(&root, "").1, 8);
}

#[test]
fn a_text_over_the_limit_is_cut_to_its_first_characters() {
    let scratch = Scratch::new();
    let (root, socket) = serve_inbox(&scratch.0);
    let host = host(&scratch, (root.clone(), socket));
    let long = "\u{e9}".repeat(MAX_TEXT + 20);

    host.plugin_notify("watcher", 1, &long, None, now())
        .unwrap();
    let (payload, packet) = stored(&root, "plugin:watcher:notify:1");
    assert_eq!(payload["text"], "\u{e9}".repeat(MAX_TEXT));
    assert_eq!(packet["trust"], "untrusted-source-data");
}
