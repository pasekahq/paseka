//! The detach of a long top-level owner turn in `paseka-engine serve` (ADR-0140) through the
//! built binary on its C6 socket, its turns on the fake gateway: the `detached` event within the
//! detach time and a second, the session's next turn at once, the detached turn run once to its
//! end in its background session, the turns that stay attached, the owner call budget and the
//! marks of both turns.

#![allow(missing_docs, clippy::unwrap_used)]

mod c6_wire;
mod fake_gateway;

use std::fmt::Write as _;
use std::fs;
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

use c6_wire::{
    Engine, OWNER, config, ended, inject, interrupt, open_inbox, report, start, submit, turn_events,
};
use fake_gateway::{
    Answer, FakeGateway, Scratch, call, error_event, gateway_error, request, route, stop, text,
    text_step, tool_step, turns, usage,
};
use paseka_contracts::generated::c4g::{BlockType, ErrorClass, Role, StopReason};
use paseka_contracts::generated::c6::{TurnOutcome, TurnState};
use paseka_engine::agent::{Ended, Outcome, text_message};
use paseka_engine::journal::Journal;
use paseka_engine::serve::{HAND_OFF_EN, HAND_OFF_RU};
use serde_json::{Value, json};

/// The detach time of every engine of these tests but the ones that turn it off.
const AFTER: Duration = Duration::from_millis(500);
const CHANNEL: &str = "tg";
const SESSION: &str = "chat";
const SUMMARY: &str =
    "## Goal\nKeep the star count.\n\n## Completed Actions\n1. Counted the stars.";

/// The settings of an engine in `dir` on `fake` whose owner channel is [`CHANNEL`], with
/// `extra` in `[engine]`.
fn settings(dir: &Scratch, fake: &FakeGateway, extra: &str) -> PathBuf {
    let path = config(&dir.0, fake.socket(), &dir.path("c6.sock"));
    let mut text = fs::read_to_string(&path).unwrap();
    writeln!(text, "main_channel = \"{CHANNEL}\"\n{extra}").unwrap();
    fs::write(&path, text).unwrap();
    path
}

/// The `detach_after` line of [`AFTER`].
fn after() -> String {
    format!("detach_after = \"{}\"", AFTER.as_secs_f64())
}

/// A gateway with `script` and an engine detaching at [`AFTER`] with `extra` in `[engine]`, on
/// a journal `prepare` wrote first.
fn engine(
    script: Vec<Answer>,
    extra: &str,
    prepare: impl FnOnce(&mut Journal),
) -> (FakeGateway, Scratch, Engine) {
    let fake = FakeGateway::start(script);
    let dir = Scratch::new();
    prepare(&mut Journal::open(&dir.path("journal.sqlite3")).unwrap());
    let path = settings(&dir, &fake, &format!("{}\n{extra}", after()));
    let engine = start(&dir.0, &path);
    (fake, dir, engine)
}

/// Submits `prompt` to [`SESSION`] on the owner's channel; its turn id.
fn owner(socket: &Path, prompt: &str) -> String {
    let answer = submit(
        socket,
        &json!({"session": SESSION, "prompt": prompt, "channel": CHANNEL}),
    );
    assert!(answer.accepted);
    answer.turn.unwrap()
}

/// A turn the fake answers with `reply` once released.
fn held(reply: &str) -> Answer {
    Answer::Held(vec![route(), text(reply), usage(3), stop(StopReason::End)])
}

/// The events of turn `turn` of `session` read from the first until one is `detached`.
fn until_detached(socket: &Path, session: &str, turn: &str) -> Value {
    let mut events = Vec::new();
    loop {
        let page = turn_events(socket, session, turn, events.len() as u64);
        events.extend(page.events);
        let last = events.last().map(|e| e.r#type.as_str());
        assert_ne!(last, Some("end"), "{turn} ended attached");
        if last == Some("detached") {
            return serde_json::to_value(&events).unwrap();
        }
    }
}

/// The events of turn `turn` of `session` from the first.
fn events(socket: &Path, session: &str, turn: &str) -> Value {
    serde_json::to_value(turn_events(socket, session, turn, 0).events).unwrap()
}

/// `start` and `detached` with the hand-off, the events of a turn detached before any interim.
fn detached_at_once() -> Value {
    json!([
        {"seq": 1, "type": "start"},
        {"seq": 2, "type": "detached", "text": HAND_OFF_EN},
    ])
}

/// The journal of `dir`, read-only beside the engine's writer.
fn journal(dir: &Scratch) -> Journal {
    Journal::open_read_only(&dir.path("journal.sqlite3")).unwrap()
}

/// `(turn, role, text)` of every message of `session` that is one text block.
fn texts(journal: &Journal, session: u64) -> Vec<(u64, String, String)> {
    journal
        .records(session)
        .unwrap()
        .into_iter()
        .filter(|m| m.message["content"][0]["type"] == "text")
        .map(|m| {
            (
                m.turn,
                m.message["role"].as_str().unwrap().to_owned(),
                m.message["content"][0]["text"].as_str().unwrap().to_owned(),
            )
        })
        .collect()
}

fn said(turn: u64, role: &str, text: &str) -> (u64, String, String) {
    (turn, role.to_owned(), text.to_owned())
}

/// Appends to [`SESSION`] one turn per pair of `(question, answer)`.
fn converse(journal: &mut Journal, pairs: &[(&str, &str)]) {
    let session = journal.session(SESSION).unwrap().id;
    for (question, answer) in pairs {
        let turn = journal.next_turn(session).unwrap();
        let outcome = Outcome {
            messages: vec![text_message(Role::Assistant, answer)],
            steps: Vec::new(),
            ended: Ended::Stopped(StopReason::End),
            compacted: None,
        };
        journal
            .append(turn, &[text_message(Role::User, question)], &outcome, 1_000)
            .unwrap();
    }
}

/// The content and error flag of the result of call `id` in the `n`th turn request of `fake`.
fn result(fake: &FakeGateway, n: usize, id: &str) -> (String, bool) {
    let sent = request(&turns(fake)[n]);
    let block = sent
        .messages
        .iter()
        .flat_map(|m| &m.content)
        .find(|b| b.r#type == BlockType::ToolResult && b.id.as_deref() == Some(id))
        .unwrap_or_else(|| panic!("no result of {id}"));
    (block.content.clone().unwrap(), block.is_error.unwrap())
}

#[test]
fn a_slow_owner_turn_is_detached_within_n_and_a_second_with_one_hand_off_in_chat_and_journal() {
    let (fake, dir, engine) = engine(vec![held("There are 42.")], "", |_| {});
    let s = &engine.socket;

    let started = Instant::now();
    let turn = owner(s, "Count the stars.");
    let detached = until_detached(s, SESSION, &turn);

    assert!(started.elapsed() < AFTER + Duration::from_secs(1));
    assert_eq!(detached, detached_at_once());
    assert_eq!(report(s, SESSION, &turn).state, TurnState::Running);
    fake.release();
    assert_eq!(
        ended(s, SESSION, &turn).outcome,
        Some(TurnOutcome::Completed)
    );
    let after = turn_events(s, SESSION, &turn, 2);
    assert_eq!((after.state, after.events.len()), (TurnState::Ended, 0));
    let journal = journal(&dir);
    assert_eq!(
        texts(&journal, 1),
        [
            said(1, "user", "Count the stars."),
            said(1, "assistant", HAND_OFF_EN),
        ]
    );
    let background = journal.session_by_id(2).unwrap();
    assert_eq!(
        (
            background.key.as_str(),
            background.parent,
            background.detached_turn
        ),
        (SESSION, Some(1), Some(turn))
    );
    assert_eq!(
        texts(&journal, 2),
        [
            said(1, "user", "Count the stars."),
            said(1, "assistant", "There are 42."),
        ]
    );
}

#[test]
fn the_hand_off_is_the_install_language_s_in_the_event_and_in_the_owner_history() {
    let (fake, dir, engine) = engine(vec![held("Их 42.")], "language = \"ru\"", |_| {});
    let s = &engine.socket;

    let turn = owner(s, "Посчитай звёзды.");
    let detached = until_detached(s, SESSION, &turn);
    fake.release();
    ended(s, SESSION, &turn);

    assert_eq!(detached[1]["text"], HAND_OFF_RU);
    assert_eq!(
        texts(&journal(&dir), 1),
        [
            said(1, "user", "Посчитай звёзды."),
            said(1, "assistant", HAND_OFF_RU),
        ]
    );
}

#[test]
fn the_queued_and_the_next_owner_message_run_at_once_and_end_while_the_detached_turn_runs() {
    let (fake, dir, engine) = engine(
        vec![
            held("The long answer."),
            text_step("The queued answer."),
            text_step("The later answer."),
        ],
        "",
        |_| {},
    );
    let s = &engine.socket;

    let long = owner(s, "A long task.");
    let queued = submit(
        s,
        &json!({"session": SESSION, "prompt": "A quick question.", "channel": CHANNEL}),
    );
    assert_eq!(queued.position, Some(1));
    let queued = queued.turn.unwrap();
    until_detached(s, SESSION, &long);
    assert_eq!(
        ended(s, SESSION, &queued).outcome,
        Some(TurnOutcome::Completed)
    );
    let later = submit(
        s,
        &json!({"session": SESSION, "prompt": "A later question.", "channel": CHANNEL}),
    );
    assert_eq!(later.position, Some(0));
    let later = later.turn.unwrap();
    assert_eq!(
        ended(s, SESSION, &later).outcome,
        Some(TurnOutcome::Completed)
    );

    assert_eq!(report(s, SESSION, &long).state, TurnState::Running);
    assert_eq!(
        events(s, SESSION, &later),
        json!([
            {"seq": 1, "type": "start"},
            {"seq": 2, "type": "final", "text": "The later answer."},
            {"seq": 3, "type": "end", "outcome": "completed"},
        ])
    );
    fake.release();
    assert_eq!(
        ended(s, SESSION, &long).outcome,
        Some(TurnOutcome::Completed)
    );
    assert_eq!(
        texts(&journal(&dir), 1),
        [
            said(1, "user", "A long task."),
            said(1, "assistant", HAND_OFF_EN),
            said(2, "user", "A quick question."),
            said(2, "assistant", "The queued answer."),
            said(3, "user", "A later question."),
            said(3, "assistant", "The later answer."),
        ]
    );
}

#[test]
fn a_detached_turn_runs_once_to_its_end_its_tool_calls_once_and_its_later_interims_unsent() {
    let (fake, dir, engine) = engine(
        vec![
            tool_step(vec![
                text("Starting."),
                call(
                    "c1",
                    "terminal",
                    json!({"command": "echo first >> calls.txt; sleep 1"}),
                ),
            ]),
            tool_step(vec![
                text("Still going."),
                call(
                    "c2",
                    "terminal",
                    json!({"command": "echo second >> calls.txt"}),
                ),
            ]),
            text_step("Done."),
        ],
        "",
        |_| {},
    );
    let s = &engine.socket;

    let turn = owner(s, "Run both steps.");
    let detached = until_detached(s, SESSION, &turn);
    assert_eq!(
        ended(s, SESSION, &turn).outcome,
        Some(TurnOutcome::Completed)
    );

    assert_eq!(
        detached,
        json!([
            {"seq": 1, "type": "start"},
            {"seq": 2, "type": "interim", "text": "Starting."},
            {"seq": 3, "type": "detached", "text": HAND_OFF_EN},
        ])
    );
    assert_eq!(events(s, SESSION, &turn), detached);
    assert_eq!(
        fs::read_to_string(dir.path("calls.txt")).unwrap(),
        "first\nsecond\n"
    );
    assert_eq!(turns(&fake).len(), 3);
    let steps: Vec<String> = journal(&dir)
        .steps(2)
        .unwrap()
        .into_iter()
        .map(|s| s.request_id)
        .collect();
    assert_eq!(steps.len(), 3);
    assert!(steps.iter().all(|id| id.starts_with("s1-t1-")), "{steps:?}");
}

#[test]
fn a_detached_turn_compacts_only_its_background_session_and_neither_session_goes_stale() {
    let earlier: Vec<(String, String)> = (1..=14)
        .map(|n| {
            (
                format!("Count the stars of sector {n}."),
                format!("Sector {n} has {} stars.", n * 3),
            )
        })
        .collect();
    let pairs: Vec<(&str, &str)> = earlier
        .iter()
        .map(|(q, a)| (q.as_str(), a.as_str()))
        .collect();
    let (fake, dir, engine) = engine(
        vec![
            Answer::Held(vec![
                route(),
                error_event(gateway_error(ErrorClass::ContextTooLong)),
            ]),
            text_step("The short answer."),
            text_step(SUMMARY),
            text_step("The long answer."),
        ],
        "",
        |journal| converse(journal, &pairs),
    );
    let s = &engine.socket;
    let stored = journal(&dir).records(1).unwrap();

    let long = owner(s, "Sum every sector.");
    until_detached(s, SESSION, &long);
    let short = owner(s, "A short question.");
    assert_eq!(
        ended(s, SESSION, &short).outcome,
        Some(TurnOutcome::Completed)
    );
    fake.release();
    assert_eq!(
        ended(s, SESSION, &long).outcome,
        Some(TurnOutcome::Completed)
    );

    let journal = journal(&dir);
    let owner_records = journal.records(1).unwrap();
    assert_eq!(owner_records[..stored.len()], stored[..]);
    assert!(
        owner_records
            .iter()
            .all(|r| r.active == Some(true) && r.compacted == Some(false))
    );
    assert_eq!(
        texts(&journal, 1)[stored.len()..],
        [
            said(15, "user", "Sum every sector."),
            said(15, "assistant", HAND_OFF_EN),
            said(16, "user", "A short question."),
            said(16, "assistant", "The short answer."),
        ]
    );
    assert_eq!(journal.next_turn(1).unwrap().number, 17);
    let background = journal.records(2).unwrap();
    assert!(background.iter().any(|r| r.compacted == Some(true)));
    let live: Vec<String> = journal
        .messages(2)
        .unwrap()
        .iter()
        .map(paseka_engine::agent::text)
        .collect();
    assert!(
        live.iter().any(|t| t.contains("Keep the star count.")),
        "{live:?}"
    );
    assert_eq!(live.last().map(String::as_str), Some("The long answer."));
    assert_eq!(journal.next_turn(2).unwrap().number, 3);
    let routes: Vec<String> = turns(&fake).iter().map(|t| request(t).route).collect();
    assert_eq!(routes, ["main", "main", "compact", "main"]);
}

#[test]
fn with_the_detach_off_a_slow_owner_turn_holds_its_lane_to_its_end() {
    let fake = FakeGateway::start(vec![
        held("The slow answer."),
        text_step("The next answer."),
    ]);
    let dir = Scratch::new();
    let engine = start(&dir.0, &settings(&dir, &fake, "detach_after = 0"));
    let s = &engine.socket;

    let slow = owner(s, "A slow task.");
    let next = owner(s, "The next question.");
    std::thread::sleep(AFTER * 2);

    assert_eq!(report(s, SESSION, &slow).state, TurnState::Running);
    assert_eq!(report(s, SESSION, &next).state, TurnState::Queued);
    fake.release();
    assert_eq!(
        ended(s, SESSION, &slow).outcome,
        Some(TurnOutcome::Completed)
    );
    assert_eq!(
        events(s, SESSION, &slow),
        json!([
            {"seq": 1, "type": "start"},
            {"seq": 2, "type": "final", "text": "The slow answer."},
            {"seq": 3, "type": "end", "outcome": "completed"},
        ])
    );
    assert_eq!(
        ended(s, SESSION, &next).outcome,
        Some(TurnOutcome::Completed)
    );
    assert!(journal(&dir).session_by_id(2).is_err());
}

#[test]
fn an_owner_turn_interrupted_before_n_and_still_unwinding_past_it_ends_interrupted() {
    let fake = FakeGateway::start(vec![Answer::Hang(vec![route()])]);
    let dir = Scratch::new();
    let after = Duration::from_secs(1);
    let engine = start(
        &dir.0,
        &settings(
            &dir,
            &fake,
            &format!("detach_after = \"{}\"", after.as_secs()),
        ),
    );
    let s = &engine.socket;

    let started = Instant::now();
    let turn = owner(s, "A slow task.");
    assert!(fake.wait_hanging("s1-t1-"));
    fake.hold_cancels();
    assert!(interrupt(s, SESSION).interrupted);
    assert!(started.elapsed() < after);
    std::thread::sleep((after + after / 2).saturating_sub(started.elapsed()));
    assert_eq!(report(s, SESSION, &turn).state, TurnState::Running);
    fake.answer_cancels();

    assert_eq!(
        ended(s, SESSION, &turn).outcome,
        Some(TurnOutcome::Interrupted)
    );
    assert_eq!(
        events(s, SESSION, &turn),
        json!([
            {"seq": 1, "type": "start"},
            {"seq": 2, "type": "end", "outcome": "interrupted"},
        ])
    );
    let journal = journal(&dir);
    assert!(
        texts(&journal, 1)
            .iter()
            .all(|(_, _, text)| text != HAND_OFF_EN)
    );
    assert!(journal.session_by_id(2).is_err());
}

#[test]
fn an_inbox_event_turn_and_a_turn_of_another_channel_stay_attached_past_n() {
    let (fake, dir, engine) = engine(vec![held("The other answer."), held("Noted.")], "", |_| {});
    let s = &engine.socket;

    let other = submit(
        s,
        &json!({"session": SESSION, "prompt": "From the terminal.", "channel": "cli"}),
    )
    .turn
    .unwrap();
    let _inbox = open_inbox(s);
    let event = inject(s, "ev-1", 1).turn.unwrap();
    std::thread::sleep(AFTER * 2);

    for (session, turn) in [(SESSION, &other), (OWNER, &event)] {
        assert_eq!(report(s, session, turn).state, TurnState::Running);
        assert_eq!(
            events(s, session, turn),
            json!([{"seq": 1, "type": "start"}])
        );
    }
    fake.release();
    fake.release();
    for (session, turn) in [(SESSION, &other), (OWNER, &event)] {
        assert_eq!(
            ended(s, session, turn).outcome,
            Some(TurnOutcome::Completed)
        );
        let kinds: Vec<Value> = turn_events(s, session, turn, 0)
            .events
            .iter()
            .map(|e| json!(e.r#type.as_str()))
            .collect();
        assert_eq!(kinds, [json!("start"), json!("final"), json!("end")]);
    }
    let journal = journal(&dir);
    assert!((1..=2).all(|id| journal.session_by_id(id).unwrap().parent.is_none()));
    assert!(journal.session_by_id(3).is_err());
}

#[test]
fn the_owner_call_budget_stops_an_attached_call_and_lets_a_detached_one_end() {
    let script = || {
        vec![
            tool_step(vec![call(
                "c1",
                "terminal",
                json!({"command": "sleep 2; echo built"}),
            )]),
            text_step("Built."),
        ]
    };
    let budget = "owner_call_budget = \"1\"";
    let (detaching, _detaching_dir, detaching_engine) = engine(script(), budget, |_| {});
    let attached = FakeGateway::start(script());
    let attached_dir = Scratch::new();
    let attached_engine = start(
        &attached_dir.0,
        &settings(
            &attached_dir,
            &attached,
            &format!("detach_after = 0\n{budget}"),
        ),
    );

    let detached_turn = owner(&detaching_engine.socket, "Build it.");
    let attached_turn = owner(&attached_engine.socket, "Build it.");
    until_detached(&detaching_engine.socket, SESSION, &detached_turn);
    for (engine, turn) in [
        (&detaching_engine, &detached_turn),
        (&attached_engine, &attached_turn),
    ] {
        assert_eq!(
            ended(&engine.socket, SESSION, turn).outcome,
            Some(TurnOutcome::Completed)
        );
    }

    let (output, failed) = result(&detaching, 1, "c1");
    assert!(output.contains("built") && !failed, "{output}");
    let (output, failed) = result(&attached, 1, "c1");
    let output: Value = serde_json::from_str(&output).unwrap();
    assert_eq!((output["status"].as_str(), failed), (Some("timeout"), true));
}

#[test]
fn the_marks_of_a_detached_turn_and_of_the_next_owner_turn_keep_their_own_provenance() {
    let (fake, dir, engine) = engine(
        vec![
            Answer::Held(vec![
                route(),
                call(
                    "f1",
                    "forget",
                    json!({"refs": ["c8:1"], "reason": "Withdrawn."}),
                ),
                stop(StopReason::ToolUse),
            ]),
            tool_step(vec![call(
                "f2",
                "forget",
                json!({"refs": ["c8:2"], "reason": "Withdrawn too."}),
            )]),
            text_step("Forgotten."),
            text_step("Done."),
        ],
        "",
        |journal| converse(journal, &[("Seedlings by the fence.", "Fine.")]),
    );
    let s = &engine.socket;

    let detached = owner(s, "Forget the fence.");
    until_detached(s, SESSION, &detached);
    let next = owner(s, "Forget the answer.");
    assert_eq!(
        ended(s, SESSION, &next).outcome,
        Some(TurnOutcome::Completed)
    );
    fake.release();
    assert_eq!(
        ended(s, SESSION, &detached).outcome,
        Some(TurnOutcome::Completed)
    );

    let journal = journal(&dir);
    let prompt = |session: u64, turn: u64| {
        journal
            .records(session)
            .unwrap()
            .into_iter()
            .find(|r| r.turn == turn && r.message["role"] == "user")
            .and_then(|r| r.n)
            .unwrap()
    };
    assert_eq!(
        journal.marks(1).unwrap()[0].provenance,
        format!("s2-t2-n{}", prompt(2, 2))
    );
    assert_eq!(
        journal.marks(2).unwrap()[0].provenance,
        format!("s1-t3-n{}", prompt(1, 3))
    );
}
