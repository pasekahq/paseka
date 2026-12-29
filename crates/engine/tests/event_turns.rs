//! The turn of an inbox event in `paseka-engine serve` when the owner writes while it runs
//! (ADR-0140 section 12), through the built binary on its C6 socket with a fake gateway and a fake
//! hive: the owner answered before the event's turn ends, its result told by a turn of the owner
//! session and by nothing else, one card per event however often the owner writes, the telling that
//! ends attached, an engine restart while the turn runs and while its result is told, the tools
//! that would write to the chat, and a turn that stays attached.

#![allow(missing_docs, clippy::unwrap_used)]

mod c6_wire;
mod fake_gateway;
mod fake_mcp;

use std::fmt::Write as _;
use std::fs;
use std::path::Path;
use std::time::Duration;

use c6_wire::{
    Engine, OWNER, command, config, ended, events_until_over, hold_inbox, inject, inject_prompt,
    open_inbox, read_inbox, report, report_delivery, start, status, submit, turn_events,
};
use fake_gateway::{
    Answer, FakeGateway, Scratch, call, last_user_texts, request, route, stop, text, text_step,
    tool_step, turns, until, usage,
};
use fake_mcp::{FakeMcp, Reply, Spec};
use paseka_contracts::generated::c4g::{BlockType, StopReason};
use paseka_contracts::generated::c6::{
    BackgroundEvent, Delivery, TurnEvent, TurnEventType, TurnOutcome, TurnState,
};
use paseka_engine::hive::IN_BACKGROUND;
use paseka_engine::journal::Journal;
use paseka_engine::serve::EVENT_HAND_OFF;
use serde_json::{Value, json};

const CHANNEL: &str = "tg";
const CARD: &str = "h_0000002a";
const EVENT: &str = "hive:h_00000007:blocked";

fn tool_answer(output: &Value) -> Reply {
    Reply::Json(json!({
        "content": [{"type": "text", "text": output.to_string()}],
        "structuredContent": output,
        "isError": false,
    }))
}

/// A hive that registers every turn as [`CARD`], or refuses to, and lists `hive_ask` and
/// `hive_reminder`.
fn hive(registers: bool) -> FakeMcp {
    let ok = tool_answer(&json!({"ok": true}));
    let created =
        json!({"card_id": CARD, "created": true, "state": "running", "card_class": "turn"});
    let registered = if registers {
        tool_answer(&created)
    } else {
        Reply::Json(json!({"content": [{"type": "text", "text": "no"}], "isError": true}))
    };
    let mut spec = Spec::new(Vec::new())
        .reply("hive_register_turn", registered)
        .reply("hive_turn_ended", ok.clone())
        .reply("hive_cancel", ok.clone());
    for name in ["hive_ask", "hive_reminder"] {
        spec = spec.reply(name, ok.clone());
        spec.tools.push(
            json!({"name": name, "description": "A tool.", "inputSchema": {"type": "object"}}),
        );
    }
    spec.capabilities = json!({"tools": {}});
    FakeMcp::start(spec)
}

fn hive_calls(hive: &FakeMcp, tool: &str) -> Vec<Value> {
    hive.seen()
        .iter()
        .filter(|s| s.method() == "tools/call" && s.body["params"]["name"] == tool)
        .map(|s| s.body["params"]["arguments"].clone())
        .collect()
}

/// An engine on `fake` and `hive`; its detach time is the default, which no test here reaches.
fn engine(fake: &FakeGateway, hive: &FakeMcp) -> (Scratch, Engine) {
    let dir = Scratch::new();
    let path = config(&dir.0, fake.socket(), &dir.path("c6.sock"));
    let mut text = fs::read_to_string(&path).unwrap();
    writeln!(
        text,
        "main_channel = \"{CHANNEL}\"\nmcp_servers = \"hive\"\n\n[engine.mcp.hive]\nurl = \"{}\"",
        hive.url()
    )
    .unwrap();
    fs::write(&path, text).unwrap();
    let engine = start(&dir.0, &path);
    (dir, engine)
}

/// A turn step whose tool call writes `started <gate>` to `calls.txt`, runs until the test makes
/// the file `gate` and then writes `finished <gate>`.
fn gated(gate: &str) -> Answer {
    let command = format!(
        "echo started {gate} >> calls.txt; while [ ! -e {gate} ]; do sleep 0.02; done; \
         echo finished {gate} >> calls.txt"
    );
    tool_step(vec![call(gate, "terminal", json!({"command": command}))])
}

fn until_called(dir: &Scratch, gate: &str) {
    let line = format!("started {gate}\n");
    until(&format!("{gate} started"), || {
        let calls = fs::read_to_string(dir.path("calls.txt")).ok()?;
        calls.contains(&line).then_some(())
    });
}

fn open(dir: &Scratch, gate: &str) {
    fs::write(dir.path(gate), "").unwrap();
}

fn owner(socket: &Path, prompt: &str) -> String {
    let answer = submit(
        socket,
        &json!({"session": OWNER, "prompt": prompt, "channel": CHANNEL}),
    );
    assert!(answer.accepted);
    answer.turn.unwrap()
}

/// The `final` text of turn `turn`, which must end on its stream.
fn said(socket: &Path, turn: &str) -> String {
    let events = events_until_over(socket, OWNER, turn);
    assert_eq!(events.last().unwrap().r#type, TurnEventType::End);
    events
        .into_iter()
        .find(|e| e.r#type == TurnEventType::Final)
        .and_then(|e| e.text)
        .unwrap()
}

/// The events of `turn`, whose last must be `detached`.
fn detached(socket: &Path, turn: &str) -> Vec<TurnEvent> {
    let mut events = Vec::new();
    loop {
        events.extend(turn_events(socket, OWNER, turn, events.len() as u64).events);
        match events.last().map(|e| e.r#type) {
            Some(TurnEventType::Detached) => return events,
            Some(TurnEventType::End) => panic!("{turn} ended attached"),
            _ => {}
        }
    }
}

/// The data line of the `n`th turn request of `fake`, the telling of a result.
fn told(fake: &FakeGateway, n: usize) -> Value {
    let prompt = last_user_texts(fake, n).remove(0);
    assert!(prompt.starts_with("[INTERNAL BACKGROUND EVENT"), "{prompt}");
    serde_json::from_str(prompt.lines().last().unwrap()).unwrap()
}

/// The exit status and the JSON of the hive's `get` for turn `job`.
fn get(dir: &Scratch, job: &str) -> (i32, Value) {
    let config = dir.path("paseka.toml");
    let args = ["turn", "--config", config.to_str().unwrap(), "get", job];
    let out = command(&dir.0, &args).output().unwrap();
    let text = serde_json::from_slice(&out.stdout).unwrap_or(Value::Null);
    (out.status.code().unwrap(), text)
}

fn background(event: &str, turn: &str) -> Vec<BackgroundEvent> {
    vec![BackgroundEvent {
        event_id: event.to_owned(),
        turn: turn.to_owned(),
    }]
}

#[test]
fn the_owner_is_answered_while_an_event_s_turn_runs_and_a_turn_of_the_session_tells_its_result() {
    let fake = FakeGateway::start(vec![
        gated("go"),
        text_step("Good morning to you."),
        text_step("RAW: two files were skipped."),
        text_step("The backup skipped two files."),
    ]);
    let hive = hive(true);
    let (dir, engine) = engine(&fake, &hive);
    let s = &engine.socket;
    let inbox = open_inbox(s);
    let event = inject(s, EVENT, 1).turn.unwrap();
    assert_eq!(read_inbox(inbox).turn.as_ref(), Some(&event));
    until_called(&dir, "go");
    assert_eq!(status(s, OWNER, None).background_events, None);

    let asked = owner(s, "Good morning!");
    assert_eq!(said(s, &asked), "Good morning to you.");

    // The event's tool call still runs: the owner did not wait for it.
    assert_eq!(
        fs::read_to_string(dir.path("calls.txt")).unwrap(),
        "started go\n"
    );
    let left = detached(s, &event);
    assert_eq!(left.len(), 2, "nothing of it but its start: {left:?}");
    assert_eq!(
        left[1].text.as_deref(),
        Some(EVENT_HAND_OFF.replace("{card}", CARD).as_str())
    );
    let now = status(s, OWNER, Some(&event));
    assert_eq!(now.turn.unwrap().state, TurnState::Running);
    assert_eq!(now.background_events, Some(background(EVENT, &event)));
    assert_eq!(get(&dir, &event).0, 2);
    let block = last_user_texts(&fake, 1).pop().unwrap();
    assert!(
        block.contains(&format!("- card {CARD}: Internal event {EVENT}; running ")),
        "{block}"
    );

    let inbox = hold_inbox(s, OWNER);
    open(&dir, "go");
    let telling = read_inbox(inbox).turn.unwrap();
    assert_ne!(telling, event);
    assert_eq!(said(s, &telling), "The backup skipped two files.");
    let data = told(&fake, 3);
    assert!(!last_user_texts(&fake, 3)[0].contains("<event>"));
    assert_eq!(
        (&data["event_id"], &data["outcome"], &data["source_text"]),
        (
            &json!(EVENT),
            &json!("completed"),
            &json!("RAW: two files were skipped.")
        )
    );

    // Ended, and not settled before the channel said what became of the answer.
    assert_eq!(report(s, OWNER, &event).delivery, None);
    assert!(report_delivery(s, OWNER, &telling, "sent").ok);
    let settled = status(s, OWNER, Some(&event));
    let turn = settled.turn.unwrap();
    assert_eq!(
        (turn.state, turn.outcome, turn.delivery, turn.tools_ran),
        (
            TurnState::Ended,
            Some(TurnOutcome::Completed),
            Some(Delivery::Sent),
            Some(true)
        )
    );
    assert_eq!(settled.background_events, None);
    assert!(hive.wait_for_call("hive_turn_ended", 1));
    assert_eq!(
        hive_calls(&hive, "hive_turn_ended"),
        [json!({"turn_id": event})]
    );
    let (code, card) = get(&dir, &event);
    assert_eq!(
        (code, &card["text"]),
        (0, &json!("RAW: two files were skipped."))
    );
    let registered = hive_calls(&hive, "hive_register_turn");
    assert_eq!(registered.len(), 1);
    assert_eq!(
        (&registered[0]["event_id"], &registered[0]["turn_id"]),
        (&json!(EVENT), &json!(event))
    );
    // The same delivery offered again starts nothing.
    assert_eq!(inject(s, EVENT, 1).turn, Some(event));
    assert_eq!(turns(&fake).len(), 4);
    assert_eq!(
        fs::read_to_string(dir.path("calls.txt")).unwrap(),
        "started go\nfinished go\n"
    );
}

#[test]
fn an_owner_who_writes_again_and_again_gets_one_card_and_the_second_telling_stays_attached() {
    let fake = FakeGateway::start(vec![
        gated("one"),
        text_step("First answer."),
        text_step("The work is done."),
        gated("two"),
        text_step("Second answer."),
        text_step("A draft of the telling."),
        gated("three"),
        text_step("The telling."),
        text_step("Third answer."),
    ]);
    let hive = hive(true);
    let (dir, engine) = engine(&fake, &hive);
    let s = &engine.socket;
    let inbox = open_inbox(s);
    let event = inject(s, EVENT, 1).turn.unwrap();
    drop(read_inbox(inbox));
    until_called(&dir, "one");
    assert_eq!(said(s, &owner(s, "First.")), "First answer.");

    let inbox = hold_inbox(s, OWNER);
    open(&dir, "one");
    let telling = read_inbox(inbox).turn.unwrap();
    until_called(&dir, "two");
    assert_eq!(said(s, &owner(s, "Second.")), "Second answer.");
    detached(s, &telling);
    let now = status(s, OWNER, Some(&event));
    assert_eq!(now.turn.unwrap().state, TurnState::Running);
    assert_eq!(now.background_events, Some(background(EVENT, &event)));

    let inbox = hold_inbox(s, OWNER);
    open(&dir, "two");
    let last = read_inbox(inbox).turn.unwrap();
    until_called(&dir, "three");
    assert_eq!(
        told(&fake, 6)["source_text"],
        json!("A draft of the telling.")
    );
    let third = owner(s, "Third.");
    std::thread::sleep(Duration::from_millis(300));
    assert_eq!(report(s, OWNER, &third).state, TurnState::Queued);
    assert_eq!(turn_events(s, OWNER, &last, 0).events.len(), 1);
    assert_eq!(get(&dir, &event).0, 2);
    open(&dir, "three");
    assert_eq!(said(s, &last), "The telling.");
    assert_eq!(said(s, &third), "Third answer.");
    assert!(report_delivery(s, OWNER, &last, "sent").ok);

    let told = report(s, OWNER, &event);
    assert_eq!(
        (told.state, told.delivery),
        (TurnState::Ended, Some(Delivery::Sent))
    );
    assert!(hive.wait_for_call("hive_turn_ended", 1));
    assert_eq!(
        hive_calls(&hive, "hive_turn_ended"),
        [json!({"turn_id": event})]
    );
    assert_eq!(hive_calls(&hive, "hive_register_turn").len(), 1);
    assert_eq!(hive_calls(&hive, "hive_cancel"), Vec::<Value>::new());
}

#[test]
fn a_restart_while_an_event_s_turn_runs_in_the_background_neither_loses_nor_repeats_it() {
    let fake = FakeGateway::start(vec![
        tool_step(vec![call(
            "a",
            "terminal",
            json!({"command": "echo once >> calls.txt"}),
        )]),
        Answer::Hang(vec![route()]),
        text_step("Hello."),
        text_step("The card was checked: nothing is missing."),
    ]);
    let hive = hive(true);
    let (dir, first) = engine(&fake, &hive);
    let inbox = open_inbox(&first.socket);
    let event = inject(&first.socket, EVENT, 1).turn.unwrap();
    drop(read_inbox(inbox));
    assert!(fake.wait_hanging("s1-t1-"));
    assert_eq!(said(&first.socket, &owner(&first.socket, "Hi.")), "Hello.");
    drop(first);

    let path = dir.path("paseka.toml");
    let second = start(&dir.0, &path);
    let s = &second.socket;
    let telling = read_inbox(hold_inbox(s, OWNER)).turn.unwrap();
    assert_eq!(
        said(s, &telling),
        "The card was checked: nothing is missing."
    );
    let data = told(&fake, 3);
    assert_eq!(
        (&data["event_id"], &data["outcome"]),
        (&json!(EVENT), &json!("lost"))
    );
    assert!(report_delivery(s, OWNER, &telling, "sent").ok);
    let settled = report(s, OWNER, &event);
    assert_eq!(
        (settled.state, settled.delivery),
        (TurnState::Ended, Some(Delivery::Sent))
    );
    assert!(hive.wait_for_call("hive_turn_ended", 1));
    drop(second);

    let third = start(&dir.0, &path);
    assert_eq!(status(&third.socket, OWNER, None).background_events, None);
    let _inbox = open_inbox(&third.socket);
    assert_eq!(inject(&third.socket, EVENT, 1).turn, Some(event.clone()));
    assert_eq!(turns(&fake).len(), 4);
    assert_eq!(
        hive_calls(&hive, "hive_turn_ended"),
        [json!({"turn_id": event})]
    );
    assert_eq!(fs::read_to_string(dir.path("calls.txt")).unwrap(), "once\n");
}

#[test]
fn a_restart_while_the_result_is_told_tells_it_again_from_the_journal() {
    let fake = FakeGateway::start(vec![
        gated("go"),
        text_step("Hello."),
        text_step("Two files were skipped."),
        Answer::Hang(vec![route()]),
        text_step("NO_REPLY_DONE"),
    ]);
    let hive = hive(true);
    let (dir, first) = engine(&fake, &hive);
    let inbox = open_inbox(&first.socket);
    let event = inject(&first.socket, EVENT, 1).turn.unwrap();
    drop(read_inbox(inbox));
    until_called(&dir, "go");
    assert_eq!(said(&first.socket, &owner(&first.socket, "Hi.")), "Hello.");
    open(&dir, "go");
    assert!(fake.wait_hanging("s1-t3-"));
    drop(first);

    let second = start(&dir.0, &dir.path("paseka.toml"));
    let s = &second.socket;
    let telling = read_inbox(hold_inbox(s, OWNER)).turn.unwrap();
    assert_eq!(said(s, &telling), "NO_REPLY_DONE");
    let data = told(&fake, 4);
    assert_eq!(
        (&data["outcome"], &data["source_text"]),
        (&json!("completed"), &json!("Two files were skipped."))
    );
    assert!(report_delivery(s, OWNER, &telling, "silent_done").ok);
    assert_eq!(
        report(s, OWNER, &event).delivery,
        Some(Delivery::SilentDone)
    );
    assert_eq!(hive_calls(&hive, "hive_register_turn").len(), 1);
    assert_eq!(
        fs::read_to_string(dir.path("calls.txt")).unwrap(),
        "started go\nfinished go\n"
    );
}

#[test]
fn a_restart_with_two_open_events_tells_their_results_one_after_the_other() {
    let fake = FakeGateway::start(vec![
        Answer::Hang(vec![route()]),
        text_step("Hello."),
        Answer::Hang(vec![route()]),
        text_step("Hello again."),
        gated("tell"),
        text_step("NO_REPLY_DONE"),
        text_step("NO_REPLY_DONE"),
    ]);
    let hive = hive(true);
    let (dir, first) = engine(&fake, &hive);
    let s = &first.socket;
    let events = [("evt:1", "s1-t1-"), ("evt:2", "s1-t3-")].map(|(id, request)| {
        let inbox = open_inbox(s);
        let turn = inject(s, id, 1).turn.unwrap();
        drop(read_inbox(inbox));
        assert!(fake.wait_hanging(request));
        said(s, &owner(s, "Hi."));
        turn
    });
    drop(first);

    let second = start(&dir.0, &dir.path("paseka.toml"));
    let s = &second.socket;
    let open_now = status(s, OWNER, None).background_events.unwrap();
    assert_eq!(open_now.len(), 2);
    until_called(&dir, "tell");
    let first_told = read_inbox(hold_inbox(s, OWNER)).turn.unwrap();
    open(&dir, "tell");
    said(s, &first_told);
    assert!(report_delivery(s, OWNER, &first_told, "silent_done").ok);
    let then = read_inbox(hold_inbox(s, OWNER)).turn.unwrap();
    said(s, &then);
    assert!(report_delivery(s, OWNER, &then, "silent_done").ok);
    for turn in &events {
        assert_eq!(report(s, OWNER, turn).delivery, Some(Delivery::SilentDone));
    }
    assert_eq!(told(&fake, 4)["event_id"], json!("evt:1"));
    assert_eq!(told(&fake, 6)["event_id"], json!("evt:2"));
}

/// The owner's `/new` leaves the event in the session before: its result comes with the event.
#[test]
fn a_result_told_after_the_owner_started_a_new_session_carries_its_event() {
    let fake = FakeGateway::start(vec![
        gated("go"),
        text_step("A fresh start."),
        text_step("Two files were skipped."),
        text_step("NO_REPLY_DONE"),
    ]);
    let hive = hive(true);
    let (dir, engine) = engine(&fake, &hive);
    let s = &engine.socket;
    let inbox = open_inbox(s);
    inject(s, EVENT, 1);
    drop(read_inbox(inbox));
    until_called(&dir, "go");
    let anew = submit(
        s,
        &json!({"session": OWNER, "prompt": "Hi.", "channel": CHANNEL, "new": true}),
    );
    assert_eq!(said(s, &anew.turn.unwrap()), "A fresh start.");
    let inbox = hold_inbox(s, OWNER);
    open(&dir, "go");
    said(s, &read_inbox(inbox).turn.unwrap());

    let prompt = last_user_texts(&fake, 3).remove(0);
    let event = format!("<event>\nRESULT of {EVENT}.\n</event>\n");
    assert!(prompt.contains(&event), "{prompt}");
    assert_eq!(told(&fake, 3)["event_id"], json!(EVENT));
}

/// A silent delivery is one the inbox offers again later: the work is done, so only its result is.
#[test]
fn a_deferred_result_is_told_again_attached_and_the_event_s_turn_never_runs_anew() {
    let fake = FakeGateway::start(vec![
        gated("go"),
        text_step("Hello."),
        text_step("Two files were skipped."),
        text_step("NO_REPLY"),
        gated("later"),
        text_step("Two files were skipped last night."),
        text_step("Good."),
    ]);
    let hive = hive(true);
    let (dir, engine) = engine(&fake, &hive);
    let s = &engine.socket;
    let inbox = open_inbox(s);
    let event = inject(s, EVENT, 1).turn.unwrap();
    drop(read_inbox(inbox));
    until_called(&dir, "go");
    said(s, &owner(s, "Hi."));
    let inbox = hold_inbox(s, OWNER);
    open(&dir, "go");
    let telling = read_inbox(inbox).turn.unwrap();
    assert_eq!(said(s, &telling), "NO_REPLY");
    assert!(report_delivery(s, OWNER, &telling, "silent").ok);

    let _inbox = hold_inbox(s, OWNER);
    let again = inject(s, EVENT, 2).turn.unwrap();
    assert_ne!(again, event);
    until_called(&dir, "later");
    let asked = owner(s, "Anything new?");
    std::thread::sleep(Duration::from_millis(300));
    assert_eq!(report(s, OWNER, &asked).state, TurnState::Queued);
    open(&dir, "later");
    assert_eq!(said(s, &again), "Two files were skipped last night.");
    assert_eq!(said(s, &asked), "Good.");
    assert_eq!(
        told(&fake, 4)["source_text"],
        json!("Two files were skipped.")
    );
    assert_eq!(hive_calls(&hive, "hive_register_turn").len(), 1);
}

#[test]
fn a_background_turn_of_an_event_neither_asks_the_owner_nor_sends_a_reminder() {
    let hive_tool = |id: &str, name: &str, input: Value| call(id, name, input);
    let fake = FakeGateway::start(vec![
        gated("go"),
        text_step("Hello."),
        tool_step(vec![
            hive_tool("ask", "mcp__hive__hive_ask", json!({"question": "Which?"})),
            hive_tool(
                "send",
                "mcp__hive__hive_reminder",
                json!({"card_id": "h_00000009", "action": "send"}),
            ),
            hive_tool(
                "claim",
                "mcp__hive__hive_reminder",
                json!({"card_id": "h_00000009", "action": "claim"}),
            ),
        ]),
        text_step("To send: the reminder."),
        text_step("NO_REPLY_DONE"),
    ]);
    let hive = hive(true);
    let (dir, engine) = engine(&fake, &hive);
    let s = &engine.socket;
    let inbox = open_inbox(s);
    let event = inject(s, EVENT, 1).turn.unwrap();
    drop(read_inbox(inbox));
    until_called(&dir, "go");
    said(s, &owner(s, "Hi."));
    let inbox = hold_inbox(s, OWNER);
    open(&dir, "go");
    let telling = read_inbox(inbox).turn.unwrap();
    said(s, &telling);

    let sent = request(&turns(&fake)[3]);
    let failed: Vec<(String, bool)> = sent
        .messages
        .iter()
        .flat_map(|m| &m.content)
        .filter(|b| b.r#type == BlockType::ToolResult && b.id.as_deref() != Some("go"))
        .map(|b| {
            let refused = b.content.as_deref().unwrap().contains(IN_BACKGROUND);
            assert_eq!(refused, b.is_error.unwrap());
            (b.id.clone().unwrap(), refused)
        })
        .collect();
    assert_eq!(
        failed,
        [
            ("ask".to_owned(), true),
            ("send".to_owned(), true),
            ("claim".to_owned(), false)
        ]
    );
    assert_eq!(hive_calls(&hive, "hive_ask"), Vec::<Value>::new());
    assert_eq!(
        hive_calls(&hive, "hive_reminder"),
        [json!({"card_id": "h_00000009", "action": "claim"})]
    );
    assert_eq!(report(s, OWNER, &event).state, TurnState::Ended);
}

#[test]
fn an_event_s_turn_whose_card_is_refused_stays_attached_and_the_owner_s_message_follows_it() {
    let fake = FakeGateway::start(vec![
        Answer::Held(vec![
            route(),
            text("Noted."),
            usage(3),
            stop(StopReason::End),
        ]),
        text_step("Hello."),
    ]);
    let hive = hive(false);
    let (dir, engine) = engine(&fake, &hive);
    let s = &engine.socket;
    let _inbox = open_inbox(s);
    let event = inject(s, EVENT, 1).turn.unwrap();
    assert!(fake.wait_hanging("s1-t1-"));
    let asked = owner(s, "Hi.");
    assert!(hive.wait_for_call("hive_register_turn", 1));
    fake.release();
    assert_eq!(said(s, &event), "Noted.");
    assert_eq!(said(s, &asked), "Hello.");
    assert_eq!(ended(s, OWNER, &event).delivery, None);
    let journal = Journal::open_read_only(&dir.path("journal.sqlite3")).unwrap();
    assert!(journal.session_by_id(2).is_err());
    assert!(journal.detached(&event).unwrap().is_none());
}

/// The prompt of the hive's `task_result` of a card of `class`.
fn result_of(class: &str) -> String {
    let card = json!({"card_class": class, "state": "done", "text": "Two files changed."});
    let data = json!({"kind": "task_result", "source_text": card.to_string()});
    format!("[INTERNAL BACKGROUND EVENT]\nTell the owner.\n{data}")
}

#[test]
fn the_answer_of_a_detached_owner_turn_is_told_without_new_work_and_another_card_s_result_may_work()
{
    let check = || {
        tool_step(vec![call(
            "check",
            "terminal",
            json!({"command": "echo checked >> calls.txt"}),
        )])
    };
    let fake = FakeGateway::start(vec![
        check(),
        text_step("Two files changed."),
        check(),
        text_step("The report is in."),
    ]);
    let hive = hive(true);
    let (dir, engine) = engine(&fake, &hive);
    let s = &engine.socket;
    for (n, (class, answer, calls)) in [
        ("turn", "Two files changed.", None),
        ("owner_task", "The report is in.", Some("checked\n")),
    ]
    .into_iter()
    .enumerate()
    {
        let inbox = if n == 0 {
            open_inbox(s)
        } else {
            hold_inbox(s, OWNER)
        };
        let id = format!("hive:h_0000000{n}:done");
        let turn = inject_prompt(s, &id, 1, &result_of(class)).turn.unwrap();
        assert_eq!(read_inbox(inbox).turn.as_ref(), Some(&turn));
        assert_eq!(said(s, &turn), answer);
        assert_eq!(
            fs::read_to_string(dir.path("calls.txt")).ok().as_deref(),
            calls,
            "{class}"
        );
        assert!(report_delivery(s, OWNER, &turn, "sent").ok);
    }
    // The refusal reaches the model, and the request still offers every tool.
    let refused = &request(&turns(&fake)[1]);
    let results: Vec<String> = refused
        .messages
        .iter()
        .flat_map(|m| &m.content)
        .filter(|b| b.r#type == BlockType::ToolResult)
        .map(|b| serde_json::to_string(b).unwrap())
        .collect();
    assert_eq!(results.len(), 1);
    assert!(
        results[0].contains("denied by policy turn-result"),
        "{results:?}"
    );
    assert_eq!(refused.tools, request(&turns(&fake)[3]).tools);
}
