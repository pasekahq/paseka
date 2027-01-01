//! The window of `draft_bug_report` on a synthetic journal and the fake gateway: what the drafter's
//! request and the answer carry of the session's last messages.

#![allow(missing_docs, clippy::unwrap_used)]

mod fake_archive;
mod fake_gateway;
mod journal_turns;

use fake_archive::event_text;
use fake_gateway::{FakeGateway, Scratch, request, text_step};
use journal_turns::append_turn;
use paseka_engine::agent;
use paseka_engine::feedback::draft_bug_report;
use paseka_engine::journal::Journal;
use paseka_engine::wire::c6::DraftBugReportRequest;
use serde_json::{Value, json};

const AT: i64 = 1_700_000_000;

#[test]
fn an_event_is_no_message_of_the_window_and_takes_no_place_in_it() {
    let dir = Scratch::new();
    let path = dir.path("journal.sqlite3");
    let mut journal = Journal::open(&path).unwrap();
    let session = journal.session("main").unwrap().id;
    let event = event_text("The boiler check is done.");
    for (prompt, reply) in [
        ("Good morning.", "Good morning!"),
        ("Show my reminders.", "It is sunny."),
        (event.as_str(), "The boiler is fine."),
        ("I asked for reminders.", "You have none."),
    ] {
        append_turn(&mut journal, session, prompt, reply, AT);
    }
    let story = json!({"title": "Reminders missing", "expected": "a list",
        "actual": "the weather", "steps": ["asked for reminders"]});
    let gateway = FakeGateway::start(vec![text_step(&story.to_string())]);

    // A window of 4 keeps the last 5 messages.
    let answer = draft_bug_report(
        &path,
        gateway.socket(),
        &DraftBugReportRequest {
            session,
            description: "No reminders.".into(),
            window: Some(4),
            route: None,
            language: None,
        },
    );

    let window = json!([
        {"from": "owner", "text": "Show my reminders."},
        {"from": "bot", "text": "It is sunny."},
        {"from": "bot", "text": "The boiler is fine."},
        {"from": "owner", "text": "I asked for reminders."},
        {"from": "bot", "text": "You have none."},
    ]);
    assert_eq!(answer.error, None);
    assert_eq!(serde_json::to_value(&answer.window).unwrap(), window);
    let requests = gateway.requests();
    assert_eq!(requests.len(), 1);
    let prompt = agent::text(&request(&requests[0].body).messages[0]);
    let record: Value = serde_json::from_str(prompt.lines().nth(1).unwrap()).unwrap();
    assert_eq!(
        record,
        json!({"owner_description": "No reminders.", "messages": window})
    );
}
