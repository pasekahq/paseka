//! The assistant's mail and calendar tools (ADR-0194) over a fake of the connectors runner's
//! assistant socket: the exact `BrokerCall` lines they write, the deterministic message of a
//! draft and a send, the owner's gate with its one-time token from a later owner turn, the
//! refusal of a token outside the owner's own turn before anything connects, and the error of a
//! runner that is not running. Every call matches an operation the registry declares.

#![allow(missing_docs, clippy::unwrap_used)]

mod fake_assistant;
mod fake_gateway;

use std::path::Path;

use fake_assistant::{BANK_SUBJECT, FakeAssistant, TOKEN, decode_base64url};
use fake_gateway::Scratch;
use paseka_engine::journal::Turn;
use paseka_engine::policy::Origin;
use paseka_engine::tools::connectors::{self, Broker, Settings};
use paseka_engine::tools::{Context, Interrupt, Output, Registry};
use paseka_stash::connectors::{Check, find};
use serde_json::{Value, json};

/// The tools of turn `number` of session 7 of `origin`, over `socket`.
fn tools(socket: &Path, number: u64, origin: Origin) -> Registry {
    let mut registry = Registry::new();
    let settings = Settings {
        socket: socket.to_path_buf(),
        gmail: true,
        calendar: true,
    };
    let turn = Turn { session: 7, number };
    connectors::register(
        &mut registry,
        &settings,
        &Broker::new(socket.to_path_buf(), turn, origin),
    )
    .unwrap();
    registry
}

/// Runs `name` with `input` from `registry`.
fn run(registry: &Registry, name: &str, input: Value) -> Output {
    let Value::Object(input) = input else {
        panic!("not an object")
    };
    let interrupt = Interrupt::new();
    let ctx = Context {
        cwd: Path::new("/"),
        interrupt: &interrupt,
    };
    registry.execute(name, &input, ctx)
}

/// The JSON of an output that is not framed.
fn parsed(output: &Output) -> Value {
    serde_json::from_str(&output.content).unwrap_or_else(|e| panic!("{e}: {}", output.content))
}

/// The call line `call` without its body, for comparing.
fn line(call: &Value) -> Value {
    let mut call = call.clone();
    call.as_object_mut().unwrap().remove("body");
    call
}

#[test]
fn mail_search_lists_then_reads_each_message_on_one_connection_and_frames_it_untrusted() {
    let dir = Scratch::new();
    let fake = FakeAssistant::start(&dir.0);
    let output = run(
        &tools(&fake.socket, 3, Origin::TopLevelOwner),
        "mail_search",
        json!({"query": "from:bank", "limit": 5}),
    );
    assert!(!output.is_error, "{}", output.content);
    assert!(
        output
            .content
            .starts_with("<untrusted_tool_result source=\"mail_search\">"),
        "{}",
        output.content
    );
    assert!(output.content.contains(BANK_SUBJECT), "{}", output.content);
    assert_eq!(
        fake.calls(),
        [
            json!({"method": "GET", "host": "gmail.googleapis.com",
                   "path": "/gmail/v1/users/me/messages?maxResults=5&q=from%3Abank", "turn": "7:3"}),
            json!({"method": "GET", "host": "gmail.googleapis.com",
                   "path": "/gmail/v1/users/me/messages/m1?format=metadata&metadataHeaders=From&metadataHeaders=To&metadataHeaders=Subject&metadataHeaders=Date",
                   "turn": "7:3"}),
        ]
    );
    assert_eq!(fake.connections(), 1, "one connection a tool call");
}

#[test]
fn mail_read_decodes_the_plain_text_and_names_the_attachments() {
    let dir = Scratch::new();
    let fake = FakeAssistant::start(&dir.0);
    let output = run(
        &tools(&fake.socket, 3, Origin::TopLevelOwner),
        "mail_read",
        json!({"id": "m1"}),
    );
    assert!(!output.is_error, "{}", output.content);
    assert!(
        output
            .content
            .contains("Your December statement is ready.\\nBalance: 100.00\\n"),
        "{}",
        output.content
    );
    assert!(
        output.content.contains("statement.pdf"),
        "{}",
        output.content
    );
    assert_eq!(
        fake.calls()[0]["path"],
        "/gmail/v1/users/me/messages/m1?format=full"
    );
    let refused = run(
        &tools(&fake.socket, 3, Origin::TopLevelOwner),
        "mail_read",
        json!({"id": "../labels"}),
    );
    assert!(refused.is_error, "{}", refused.content);
    assert_eq!(fake.calls().len(), 1, "a bad id sends nothing");
}

#[test]
fn mail_draft_creates_the_same_plain_text_message_for_the_same_arguments() {
    let dir = Scratch::new();
    let fake = FakeAssistant::start(&dir.0);
    let registry = tools(&fake.socket, 3, Origin::TopLevelOwner);
    let input = json!({"to": ["Ann Example <ann@example.invalid>"], "subject": "Lunch",
                       "text": "See you at noon."});
    for _ in 0..2 {
        let output = run(&registry, "mail_draft", input.clone());
        assert!(!output.is_error, "{}", output.content);
        let answer = parsed(&output);
        assert_eq!(answer["draft_id"], "d1");
        assert_eq!(answer["sent"], false);
    }
    let calls = fake.calls();
    assert_eq!(calls.len(), 2);
    assert_eq!(calls[0], calls[1], "the same arguments make the same call");
    assert_eq!(
        line(&calls[0]),
        json!({"method": "POST", "host": "gmail.googleapis.com",
               "path": "/gmail/v1/users/me/drafts", "turn": "7:3"})
    );
    let raw = calls[0]["body"]["message"]["raw"].as_str().unwrap();
    assert!(
        !raw.contains(['+', '/', '=']),
        "URL-safe without padding: {raw}"
    );
    assert_eq!(
        String::from_utf8(decode_base64url(raw)).unwrap(),
        "To: \"Ann Example\" <ann@example.invalid>\r\nSubject: Lunch\r\nMIME-Version: 1.0\r\n\
         Content-Type: text/plain; charset=UTF-8\r\nContent-Transfer-Encoding: base64\r\n\r\n\
         U2VlIHlvdSBhdCBub29uLg==\r\n"
    );
}

#[test]
fn mail_send_is_gated_and_goes_once_with_the_token_from_the_owners_next_turn() {
    let dir = Scratch::new();
    let fake = FakeAssistant::start(&dir.0);
    let letter = json!({"to": ["ivan@example.invalid"], "cc": ["ann@example.invalid"],
                        "subject": "Meeting", "text": "The meeting moves to Friday."});

    // The turn of the owner's request: nothing goes out, the model gets the token and the preview.
    let asked = run(
        &tools(&fake.socket, 3, Origin::TopLevelOwner),
        "mail_send",
        letter.clone(),
    );
    assert!(!asked.is_error, "{}", asked.content);
    let answer = parsed(&asked);
    assert_eq!(answer["status"], "awaiting_confirmation");
    assert_eq!(answer["sent"], false);
    assert_eq!(answer["confirm"], TOKEN);
    assert_eq!(answer["preview"]["to"], json!(["ivan@example.invalid"]));
    assert_eq!(answer["preview"]["text"], "The meeting moves to Friday.");
    assert!(
        answer["note"]
            .as_str()
            .unwrap()
            .starts_with("Nothing was sent"),
        "{answer}"
    );
    assert!(fake.sent().is_empty(), "nothing reached Google");

    // The same turn cannot confirm itself: the fake gates it again.
    let mut confirmed = letter.clone();
    confirmed["confirm"] = json!(TOKEN);
    let same_turn = run(
        &tools(&fake.socket, 3, Origin::TopLevelOwner),
        "mail_send",
        confirmed.clone(),
    );
    assert_eq!(parsed(&same_turn)["status"], "awaiting_confirmation");
    assert!(parsed(&same_turn)["why_again"].is_string());
    assert!(fake.sent().is_empty());

    // The owner's next message confirms: the same call with the token goes out once.
    let sent = run(
        &tools(&fake.socket, 4, Origin::TopLevelOwner),
        "mail_send",
        confirmed,
    );
    assert!(!sent.is_error, "{}", sent.content);
    let answer = parsed(&sent);
    assert_eq!(answer["sent"], true);
    assert_eq!(answer["message_id"], "s1");
    let calls = fake.calls();
    assert_eq!(
        line(&calls[0]),
        json!({"method": "POST", "host": "gmail.googleapis.com",
               "path": "/gmail/v1/users/me/messages/send", "turn": "7:3"})
    );
    assert_eq!(calls[2]["confirm"], TOKEN);
    assert_eq!(calls[2]["turn"], "7:4");
    assert_eq!(calls[0]["body"], calls[2]["body"], "the confirmed bytes");
    assert_eq!(fake.sent().len(), 1);
    let raw =
        String::from_utf8(decode_base64url(calls[2]["body"]["raw"].as_str().unwrap())).unwrap();
    assert!(
        raw.starts_with(
            "To: ivan@example.invalid\r\nCc: ann@example.invalid\r\nSubject: Meeting\r\n"
        ),
        "{raw}"
    );
}

#[test]
fn a_token_outside_the_owners_own_turn_is_refused_before_anything_connects() {
    let dir = Scratch::new();
    let fake = FakeAssistant::start(&dir.0);
    let output = run(
        &tools(&fake.socket, 4, Origin::Other),
        "mail_send",
        json!({"to": ["ivan@example.invalid"], "subject": "s", "text": "t", "confirm": TOKEN}),
    );
    assert!(output.is_error, "{}", output.content);
    assert!(
        output.content.contains("only on the owner's own message"),
        "{}",
        output.content
    );
    let malformed = run(
        &tools(&fake.socket, 4, Origin::TopLevelOwner),
        "calendar_delete",
        json!({"id": "e1", "confirm": "yes"}),
    );
    assert!(malformed.is_error, "{}", malformed.content);
    assert_eq!(fake.connections(), 0);
}

#[test]
fn calendar_add_invites_nobody_and_notifies_nobody() {
    let dir = Scratch::new();
    let fake = FakeAssistant::start(&dir.0);
    let output = run(
        &tools(&fake.socket, 3, Origin::TopLevelOwner),
        "calendar_add",
        json!({"summary": "Call the bank", "start": "2026-12-21T10:00:00+03:00",
               "end": "2026-12-21T10:30:00+03:00", "location": "Home"}),
    );
    assert!(!output.is_error, "{}", output.content);
    assert_eq!(parsed(&output)["id"], "e2");
    assert_eq!(
        fake.calls(),
        [json!({
            "method": "POST", "host": "www.googleapis.com",
            "path": "/calendar/v3/calendars/primary/events?sendUpdates=none",
            "body": {"summary": "Call the bank", "location": "Home",
                     "start": {"dateTime": "2026-12-21T10:00:00+03:00"},
                     "end": {"dateTime": "2026-12-21T10:30:00+03:00"}},
            "turn": "7:3"
        })]
    );
    let all_day = run(
        &tools(&fake.socket, 3, Origin::TopLevelOwner),
        "calendar_add",
        json!({"summary": "Holiday", "start": "2026-12-31", "end": "2027-01-01"}),
    );
    assert!(!all_day.is_error, "{}", all_day.content);
    assert_eq!(
        fake.calls()[1]["body"],
        json!({"summary": "Holiday", "start": {"date": "2026-12-31"}, "end": {"date": "2027-01-01"}})
    );
}

#[test]
fn calendar_events_lists_a_window_of_the_primary_calendar() {
    let dir = Scratch::new();
    let fake = FakeAssistant::start(&dir.0);
    let output = run(
        &tools(&fake.socket, 3, Origin::TopLevelOwner),
        "calendar_events",
        json!({"from": "2026-12-21", "to": "2026-12-22", "query": "dentist"}),
    );
    assert!(!output.is_error, "{}", output.content);
    assert!(output.content.contains("Dentist"), "{}", output.content);
    assert_eq!(
        fake.calls()[0]["path"],
        "/calendar/v3/calendars/primary/events?timeMin=2026-12-21T00%3A00%3A00Z\
         &timeMax=2026-12-22T23%3A59%3A59Z&singleEvents=true&orderBy=startTime&maxResults=25\
         &q=dentist"
    );
}

#[test]
fn mail_label_creates_a_missing_label_and_leaves_the_trash_to_mail_trash() {
    let dir = Scratch::new();
    let fake = FakeAssistant::start(&dir.0);
    let registry = tools(&fake.socket, 3, Origin::TopLevelOwner);
    let output = run(
        &registry,
        "mail_label",
        json!({"id": "m1", "add": ["bank", "Taxes"], "remove": ["INBOX"]}),
    );
    assert!(!output.is_error, "{}", output.content);
    assert_eq!(parsed(&output)["created"], json!(["Taxes"]));
    let calls: Vec<Value> = fake.calls().iter().map(line).collect();
    let routes: Vec<(&str, &str)> = calls
        .iter()
        .map(|c| (c["method"].as_str().unwrap(), c["path"].as_str().unwrap()))
        .collect();
    assert_eq!(
        routes,
        [
            ("GET", "/gmail/v1/users/me/labels"),
            ("POST", "/gmail/v1/users/me/labels"),
            ("POST", "/gmail/v1/users/me/messages/m1/modify"),
        ]
    );
    assert_eq!(
        fake.calls()[2]["body"],
        json!({"addLabelIds": ["Label_1", "Label_2"], "removeLabelIds": ["INBOX"]})
    );
    let trash = run(
        &registry,
        "mail_label",
        json!({"id": "m1", "add": ["TRASH"]}),
    );
    assert!(trash.is_error, "{}", trash.content);
    assert!(trash.content.contains("mail_trash"), "{}", trash.content);
    assert_eq!(fake.calls().len(), 3);
}

#[test]
fn a_refusal_of_the_broker_reaches_the_model_as_an_error() {
    let dir = Scratch::new();
    let fake = FakeAssistant::start(&dir.0);
    fake.answer_next(json!({"error": "auth_failed",
                            "message": "the grant google lacks the service gmail"}));
    let output = run(
        &tools(&fake.socket, 3, Origin::TopLevelOwner),
        "mail_search",
        json!({"query": "from:bank"}),
    );
    assert!(output.is_error, "{}", output.content);
    assert!(
        output.content.contains("lacks the service gmail"),
        "{}",
        output.content
    );
    assert!(
        output.content.contains("Settings, Connectors"),
        "{}",
        output.content
    );
}

#[test]
fn a_runner_that_is_not_running_is_named() {
    let dir = Scratch::new();
    let output = run(
        &tools(&dir.path("assistant.sock"), 3, Origin::TopLevelOwner),
        "calendar_events",
        json!({}),
    );
    assert!(output.is_error, "{}", output.content);
    assert!(
        output
            .content
            .contains("the connectors runner (paseka-connectors serve) is not running"),
        "{}",
        output.content
    );
}

#[test]
fn only_the_enabled_connectors_tools_are_registered() {
    let socket = Path::new("/nonexistent/assistant.sock");
    let broker = Broker::new(
        socket.to_path_buf(),
        Turn {
            session: 1,
            number: 1,
        },
        Origin::TopLevelOwner,
    );
    let names = |gmail, calendar| {
        let mut registry = Registry::new();
        let settings = Settings {
            socket: socket.to_path_buf(),
            gmail,
            calendar,
        };
        connectors::register(&mut registry, &settings, &broker).unwrap();
        registry
            .definitions()
            .into_iter()
            .map(|t| t.name)
            .collect::<Vec<_>>()
    };
    assert_eq!(
        names(true, false),
        [
            "mail_search",
            "mail_read",
            "mail_draft",
            "mail_label",
            "mail_send",
            "mail_trash"
        ]
    );
    assert_eq!(
        names(false, true),
        ["calendar_events", "calendar_add", "calendar_delete"]
    );
}

/// Whether `route` matches the registry's `pattern`, a `{id}` segment one of ASCII letters,
/// digits, `-` and `_`.
fn matches(pattern: &str, route: &str) -> bool {
    let (want, got): (Vec<&str>, Vec<&str>) =
        (pattern.split('/').collect(), route.split('/').collect());
    want.len() == got.len()
        && want.iter().zip(&got).all(|(w, g)| {
            if *w == "{id}" {
                !g.is_empty()
                    && g.bytes()
                        .all(|b| b.is_ascii_alphanumeric() || b == b'-' || b == b'_')
            } else {
                w == g
            }
        })
}

#[test]
fn every_call_of_every_tool_is_an_operation_the_registry_declares() {
    let dir = Scratch::new();
    let fake = FakeAssistant::start(&dir.0);
    let registry = tools(&fake.socket, 3, Origin::TopLevelOwner);
    let letter = json!({"to": ["ivan@example.invalid"], "subject": "s", "text": "t"});
    let runs = [
        ("mail_search", json!({"query": "from:bank"})),
        ("mail_read", json!({"id": "m1"})),
        ("mail_draft", letter.clone()),
        (
            "mail_label",
            json!({"id": "m1", "add": ["New"], "remove": ["INBOX"]}),
        ),
        ("mail_send", letter),
        ("mail_trash", json!({"id": "m1"})),
        ("calendar_events", json!({})),
        (
            "calendar_add",
            json!({"summary": "s", "start": "2026-12-21", "end": "2026-12-22"}),
        ),
        ("calendar_delete", json!({"id": "e1"})),
    ];
    for (name, input) in runs {
        let output = run(&registry, name, input);
        assert!(!output.is_error, "{name}: {}", output.content);
    }
    let Check::OAuth(oauth) = &find("google").unwrap().check else {
        panic!("google is a grant")
    };
    let operations: Vec<_> = oauth.services.iter().flat_map(|s| s.operations).collect();
    let calls = fake.calls();
    assert_eq!(calls.len(), 12, "{calls:?}");
    for call in calls {
        let (method, host, path) = (
            call["method"].as_str().unwrap(),
            call["host"].as_str().unwrap(),
            call["path"].as_str().unwrap(),
        );
        let route = path.split_once('?').map_or(path, |(route, _)| route);
        assert!(
            operations
                .iter()
                .any(|op| op.method == method && op.host == host && matches(op.path, route)),
            "no operation declares {method} {host}{route}"
        );
    }
}
