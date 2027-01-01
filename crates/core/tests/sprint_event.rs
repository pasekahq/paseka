//! `paseka-inbox sprint-event` through the built binary against an owner inbox served in-process:
//! what it stores, which facts are one event, and what it refuses.

mod common;

use std::fs;
use std::io::Write;
use std::path::{Path, PathBuf};
use std::process::{Command, Output, Stdio};

use common::inbox::{
    inbox_config, inbox_down, inbox_event, payload_of, published, serve_inbox, sprint_question,
    sprint_state,
};
use common::{Scratch, refusal};
use serde_json::{Value, json};

/// An owner inbox and the config naming it in one scratch directory.
struct Stand {
    _scratch: Scratch,
    root: PathBuf,
    config: PathBuf,
}

impl Stand {
    /// The inbox served when `served`, else down.
    fn new(served: bool) -> Self {
        let scratch = Scratch::new();
        let (root, socket) = if served {
            serve_inbox(&scratch.0)
        } else {
            inbox_down(&scratch.0)
        };
        let config = inbox_config(&scratch.0, &root, &socket);
        Self {
            _scratch: scratch,
            root,
            config,
        }
    }

    /// The run that hands over the event of `kind` with `payload`.
    fn hand_over(&self, kind: &str, payload: &Value) -> Output {
        let input = json!({"kind": kind, "payload": payload}).to_string();
        sprint_event(&self.config, input.as_bytes())
    }

    /// The number of events in the store.
    fn stored(&self) -> i64 {
        inbox_event(&self.root, "").1
    }
}

/// `paseka-inbox sprint-event --config <config>` with `input` on its stdin.
fn sprint_event(config: &Path, input: &[u8]) -> Output {
    let mut child = Command::new(env!("CARGO_BIN_EXE_paseka-inbox"))
        .args(["sprint-event", "--config"])
        .arg(config)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .expect("spawn sprint-event");
    let mut stdin = child.stdin.take().expect("stdin");
    stdin.write_all(input).expect("write the event");
    drop(stdin);
    child.wait_with_output().expect("run sprint-event")
}

/// `payload` with `key` set to `value`.
fn with(mut payload: Value, key: &str, value: Value) -> Value {
    payload[key] = value;
    payload
}

/// `payload` without `key`.
fn without(mut payload: Value, key: &str) -> Value {
    payload
        .as_object_mut()
        .expect("payload")
        .remove(key)
        .expect("the key was there");
    payload
}

#[test]
fn a_question_and_a_state_are_stored_with_their_payload() {
    let stand = Stand::new(true);
    let question = sprint_question("shop-12", "evt_01");
    let stalled = sprint_state("sprint:14", "stalled", Some("2026-01-02T03:04:05Z"));
    let cases = [
        ("sprint_question", question.clone()),
        (
            "sprint_question",
            without(with(question, "card", json!("shop-13")), "sprint"),
        ),
        ("sprint_state", without(stalled.clone(), "reason")),
        ("sprint_state", with(stalled, "status", json!("stopped"))),
        ("sprint_state", sprint_state("sprint:14", "closed", None)),
    ];
    for (stored, (kind, payload)) in (1..).zip(&cases) {
        let id = published(&stand.hand_over(kind, payload));
        let (packet, count) = inbox_event(&stand.root, &id);
        assert_eq!(count, stored, "{payload}");
        let packet = packet.expect("stored packet");
        assert_eq!(packet["kind"], *kind);
        assert_eq!(packet["trust"], "untrusted-source-data");
        assert_eq!(payload_of(&packet), *payload);
    }
}

#[test]
fn a_question_is_one_event_per_card_and_handover() {
    let stand = Stand::new(true);
    let first = sprint_question("shop/12 \u{e9}", "evt_01");
    let id = published(&stand.hand_over("sprint_question", &first));
    let reworded = with(first.clone(), "title", json!("Another title"));
    for again in [&first, &reworded] {
        assert_eq!(published(&stand.hand_over("sprint_question", again)), id);
    }
    assert_eq!(stand.stored(), 1);

    for (stored, (card, handover)) in (2..).zip([
        ("shop/12 \u{e9}", "evt_02"),
        ("shop_12 \u{e9}", "evt_01"),
        ("shop/12 \u{e9}e", "vt_01"),
    ]) {
        let other = sprint_question(card, handover);
        assert_ne!(published(&stand.hand_over("sprint_question", &other)), id);
        assert_eq!(stand.stored(), stored, "{card} {handover}");
    }
}

#[test]
fn a_state_is_one_event_per_sprint_status_and_the_time_it_began() {
    let stand = Stand::new(true);
    let since = "2026-01-02T03:04:05+00:00";
    let first = sprint_state("sprint:14", "stalled", Some(since));
    let id = published(&stand.hand_over("sprint_state", &first));
    let moved = with(first.clone(), "met", json!(3));
    for again in [&first, &moved] {
        assert_eq!(published(&stand.hand_over("sprint_state", again)), id);
    }
    assert_eq!(stand.stored(), 1);

    for (stored, other) in (2..).zip([
        sprint_state("sprint:14", "stalled", Some("2026-01-03T03:04:05+00:00")),
        sprint_state("sprint:14", "stopped", Some(since)),
        sprint_state("sprint:15", "stalled", Some(since)),
        sprint_state("sprint:14", "closed", None),
    ]) {
        assert_ne!(published(&stand.hand_over("sprint_state", &other)), id);
        assert_eq!(stand.stored(), stored, "{other}");
    }
}

#[test]
fn a_text_over_4000_characters_is_cut_with_a_mark() {
    let stand = Stand::new(true);
    let whole = "\u{1}".repeat(4_000);
    let long = "\u{1}".repeat(4_001);
    let cut = format!("{}\u{2026}", "\u{1}".repeat(3_999));
    let state = sprint_state("sprint:14", "stopped", Some("2026-01-02T03:04:05Z"));
    for (kind, payload, text) in [
        (
            "sprint_question",
            sprint_question("shop-12", "evt_01"),
            "title",
        ),
        ("sprint_state", state, "goal"),
    ] {
        let given = with(with(payload, text, json!(whole)), "reason", json!(long));
        let id = published(&stand.hand_over(kind, &given));
        let packet = inbox_event(&stand.root, &id).0.expect("stored packet");
        assert_eq!(payload_of(&packet), with(given, "reason", json!(cut)));
    }
}

#[test]
fn an_unusable_input_is_refused_in_one_line_and_nothing_is_sent() {
    let stand = Stand::new(true);
    let question = || sprint_question("shop-12", "evt_01");
    let state = || sprint_state("sprint:14", "stalled", Some("2026-01-02T03:04:05Z"));
    let ask = |payload: Value| json!({"kind": "sprint_question", "payload": payload});
    let tell = |payload: Value| json!({"kind": "sprint_state", "payload": payload});
    let cases = [
        (json!([]), "expected a map"),
        (json!({"kind": "sprint_state"}), "missing field `payload`"),
        (
            json!({"kind": "sprint_state", "payload": []}),
            "expected a map",
        ),
        (
            with(ask(question()), "id", json!("core:sprint_question:mine")),
            "unknown field `id`",
        ),
        (
            json!({"kind": "sprint\nnews", "payload": question()}),
            "unknown variant `sprint news`",
        ),
        (
            json!({"kind": "weekly", "payload": question()}),
            "weekly is not an event of a sprint",
        ),
        (
            ask(without(question(), "handover_event")),
            "missing field `handover_event`",
        ),
        (
            ask(with(question(), "source", json!("hive"))),
            "unknown variant `hive`",
        ),
        (
            ask(with(question(), "card_kind", json!("code"))),
            "unknown variant `code`",
        ),
        (
            ask(with(question(), "status", json!("open"))),
            "unknown field `status`",
        ),
        (ask(with(question(), "card", json!(" "))), "card is blank"),
        (
            ask(with(question(), "card", json!("c".repeat(201)))),
            "card is over 200 characters",
        ),
        (
            ask(with(question(), "reason", json!("\n"))),
            "reason is blank",
        ),
        (
            tell(with(state(), "status", json!("open"))),
            "unknown variant `open`",
        ),
        (tell(with(state(), "met", json!(-1))), "invalid value"),
        (tell(without(state(), "total")), "missing field `total`"),
        (
            tell(without(state(), "since")),
            "a stalled sprint needs since",
        ),
        (
            tell(with(state(), "status", json!("closed"))),
            "a closed sprint has no since",
        ),
    ];
    let mut inputs: Vec<(Vec<u8>, &str)> = cases
        .iter()
        .map(|(input, reason)| (input.to_string().into_bytes(), *reason))
        .collect();
    inputs.push((Vec::new(), "EOF"));
    inputs.push((format!("{} {{}}", ask(question())).into_bytes(), "trailing"));
    for (input, reason) in inputs {
        let stderr = refusal(&sprint_event(&stand.config, &input), 2);
        assert!(
            stderr.starts_with("paseka-inbox sprint-event: "),
            "{stderr}"
        );
        assert!(stderr.contains(reason), "{reason}: {stderr}");
    }
    assert_eq!(stand.stored(), 0);
}

#[test]
fn a_config_without_an_inbox_is_refused_and_nothing_is_sent() {
    let stand = Stand::new(true);
    fs::write(&stand.config, "").expect("config");
    let question = sprint_question("shop-12", "evt_01");
    let stderr = refusal(&stand.hand_over("sprint_question", &question), 2);
    assert!(
        stderr.starts_with("paseka-inbox sprint-event: "),
        "{stderr}"
    );
    assert!(stderr.contains("inbox.root"), "{stderr}");
    assert_eq!(stand.stored(), 0);
}

#[test]
fn an_inbox_that_is_down_fails_the_run_with_one_line() {
    let stand = Stand::new(false);
    let closed = sprint_state("sprint:14", "closed", None);
    let stderr = refusal(&stand.hand_over("sprint_state", &closed), 1);
    assert!(
        stderr.starts_with("paseka-inbox: sprint-event: core:sprint_state:"),
        "{stderr}"
    );
    assert_eq!(stand.stored(), 0);
}
