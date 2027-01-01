//! What `paseka-ummanu run` does with the questions of ummanu's board that wait for the owner
//! (ADR-0204 sections 2 and 6): the event each handover gives `paseka-inbox`, how often, and what
//! this part and that of the turns do when the other one fails. Also that a turn of a sprint's
//! session asks the garden nothing.

#![allow(missing_docs, clippy::unwrap_used)]

mod c6_wire;
mod fake_gateway;
mod fake_hive;
mod fake_mcp;
mod fake_ummanu;
mod ummanu_world;

use std::fs;
use std::os::unix::fs::symlink;
use std::process::Command;
use std::time::{Duration, Instant};

use c6_wire::owner_turn;
use fake_gateway::{FakeGateway, dead, json_bytes, pid_file};
use fake_ummanu::{assert_passed, assert_says, handed, question, run_to_end};
use paseka_engine::ummanu::session_key;
use paseka_engine::{ummanu_owner, ummanu_run};
use serde_json::{Value, json};
use ummanu_world::{World, assert_fields_of_the_contract, decision, finished, replies, world};

/// The decision `shop-1`, handed to the owner by the event `handed-1`.
fn owners() -> Value {
    handed(decision(), "handed-1")
}

/// [`owners`] handed over anew by the event `handed-2`.
fn anew() -> Value {
    let mut card = handed(decision(), "handed-2");
    card["waiting_since"] = "2030-01-02T05:00:00Z".into();
    card
}

/// The decision `shop-2` of the sprint `sprint:4`, which waits for the assistant.
fn clients() -> Value {
    question("shop-2", "decision", Some("sprint:4"))
}

/// The cards of the events `world` gave the inbox so far.
fn cards(world: &World) -> Vec<Value> {
    let (_, events) = world.events();
    events
        .iter()
        .map(|e| e["payload"]["card"].clone())
        .collect()
}

#[test]
fn a_question_for_the_owner_gives_the_inbox_the_event_of_the_contract() {
    let sprintless = handed(question("lone-1", "operation", None), "handed-2");
    let world = world(vec![owners(), sprintless], Vec::new());

    let line = world.passed();

    let (arguments, events) = world.events();
    let config = world.config.to_str().unwrap();
    assert_eq!(arguments, vec![["sprint-event", "--config", config]; 2]);
    let (title, reason) = ("Which provider?", "It is the owner's to decide.");
    let mut payload = json!({"source": "ummanu", "card": "shop-1", "card_kind": "decision",
                             "title": title, "sprint": "sprint:4", "handover_event": "handed-1",
                             "reason": reason});
    assert_eq!(
        events[0],
        json!({"kind": "sprint_question", "payload": payload})
    );
    assert_fields_of_the_contract(&events[0]);

    payload["card"] = "lone-1".into();
    payload["card_kind"] = "operation".into();
    payload["handover_event"] = "handed-2".into();
    payload.as_object_mut().unwrap().remove("sprint");
    assert_eq!(events[1]["payload"], payload);

    assert_says(&line, &["questions for the owner 2, handed over 2"]);
    assert!(!line.contains(title) && !line.contains(reason), "{line}");
}

#[test]
fn a_run_without_a_config_flag_gives_the_inbox_none() {
    let world = world(vec![owners()], Vec::new());

    assert_passed(run_to_end(
        Command::new(&world.program)
            .env_clear()
            .env("PASEKA_CONFIG", &world.config),
    ));

    assert_eq!(world.events().0, [["sprint-event"]]);
}

#[test]
fn a_handover_is_handed_over_once_and_a_new_one_again() {
    let world = world(vec![owners()], Vec::new());
    world.passed();

    assert_says(&world.passed(), &["for the owner 1, handed over 0"]);
    assert_eq!((cards(&world).len(), world.cards_read()), (1, 1));

    world.ummanu.board.lock().unwrap().questions = vec![anew()];
    world.passed();
    world.passed();
    let (_, events) = world.events();
    assert_eq!((events.len(), world.cards_read()), (2, 2));
    assert_eq!(events[1]["payload"]["handover_event"], "handed-2");

    world.ummanu.board.lock().unwrap().questions.clear();
    world.passed();
    let state = fs::read(world.dir.path(ummanu_owner::FILE)).unwrap();
    let state: Value = serde_json::from_slice(&state).unwrap();
    assert_eq!(state["questions"], json!([]));
    world.ummanu.board.lock().unwrap().questions = vec![anew()];
    world.passed();
    assert_eq!(cards(&world).len(), 3);
}

#[test]
fn an_event_the_inbox_did_not_take_comes_again_and_the_turns_start_all_the_same() {
    let world = world(vec![owners(), clients()], replies(1));
    let engine = world.engine();
    world.script_inbox("echo 'no inbox at its socket' >&2; exit 1");

    let line = world.passed();

    assert_says(
        &line,
        &[
            "turns started 1",
            "handed over 0",
            "sprint-event for shop-1",
            "no inbox at its socket",
            "The next run looks again",
        ],
    );
    finished(&engine, &session_key(Some("sprint:4")));
    world.script_inbox("exit 0");
    assert_says(&world.passed(), &["handed over 1"]);
    world.passed();
    let (_, events) = world.events();
    assert_eq!(events.len(), 2);
    assert_eq!(events[0], events[1]);
}

#[test]
fn a_handover_without_an_event_id_is_named_and_one_that_is_over_or_answered_is_left_out() {
    let mut unnamed = owners();
    unnamed["handover"]["event_id"] = Value::Null;
    let mut over = handed(question("shop-3", "decision", None), "handed-3");
    over["handover"] = Value::Null;
    let mut answered = handed(question("shop-5", "decision", None), "handed-5");
    answered["owner_answer"] = json!({"text": "The first.", "at": "2030-01-03T00:00:00Z",
                                      "relayed_by": null, "message_ref": null});
    let last = handed(question("shop-4", "decision", None), "handed-4");
    let world = world(vec![unnamed, over, answered, last], Vec::new());

    let line = world.passed();

    assert_eq!(cards(&world), ["shop-4"]);
    assert_says(
        &line,
        &["for the owner 4, handed over 1", "event id shop-1"],
    );
    for left_out in ["shop-3", "shop-5"] {
        assert!(!line.contains(left_out), "{line}");
    }
}

#[test]
fn a_card_without_a_handover_member_is_off_the_contract_and_holds_no_other_back() {
    let mut malformed = owners();
    malformed.as_object_mut().unwrap().remove("handover");
    let last = handed(question("shop-4", "decision", None), "handed-4");
    let world = world(vec![malformed, last], Vec::new());

    let line = world.failed(1);

    assert_says(&line, &["handed over 1", "is not ummanu's server"]);
    assert_eq!(cards(&world), ["shop-4"]);
}

#[test]
fn an_engine_that_is_away_and_a_failed_part_hold_no_question_for_the_owner_back() {
    let world = world(vec![owners(), clients()], Vec::new());
    let socket = world.dir.path("c6.sock");
    assert_says(
        &world.passed(),
        &[
            "turns started 0",
            "handed over 1",
            "engine socket",
            socket.to_str().unwrap(),
        ],
    );

    world.ummanu.board.lock().unwrap().questions[0] = anew();
    fs::write(world.dir.path(ummanu_run::FILE), "{").unwrap();
    let line = world.failed(1);
    assert_says(&line, &["handed over 1", ummanu_run::FILE, "not JSON"]);
    assert_eq!(cards(&world).len(), 2);
}

#[test]
fn a_refused_event_a_missing_inbox_and_a_broken_state_file_fail_the_run_after_its_turns() {
    let world = world(vec![owners(), clients()], replies(1));
    let engine = world.engine();
    world.script_inbox("echo 'inbox.root is unset' >&2; exit 2");

    let line = world.failed(1);

    assert_says(&line, &["turns started 1", "shop-1", "inbox.root is unset"]);
    finished(&engine, &session_key(Some("sprint:4")));

    fs::remove_file(world.inbox()).unwrap();
    let program = world.inbox().display().to_string();
    assert_says(&world.failed(1), &["cannot run", &program]);

    fs::write(world.dir.path(ummanu_owner::FILE), "{").unwrap();
    assert_says(&world.failed(1), &[ummanu_owner::FILE, "not JSON"]);
}

#[test]
fn an_inbox_that_never_ends_is_killed_and_the_turns_start() {
    let world = world(vec![owners(), clients()], replies(1));
    let engine = world.engine();
    let pid = world.dir.path("pid");
    world.script_inbox(&format!("echo $$ > '{}'; exec sleep 600", pid.display()));

    let begun = Instant::now();
    let line = world.passed();

    assert!(begun.elapsed() < Duration::from_secs(60), "{line}");
    assert!(dead(&pid_file(&pid)));
    assert_says(
        &line,
        &["turns started 1", "handed over 0", "shop-1", "was killed"],
    );
    finished(&engine, &session_key(Some("sprint:4")));
}

#[test]
fn a_turn_of_a_sprints_session_asks_the_garden_nothing_and_an_owners_turn_does() {
    let world = world(vec![decision()], replies(2));
    let garden = FakeGateway::start(Vec::new());
    let found = json!({"facts": []}).to_string();
    garden.respond(
        "POST /v1/search",
        Box::new(move |_| json_bytes(200, found.as_bytes())),
    );
    symlink(garden.socket(), world.dir.path("garden.sock")).unwrap();
    let engine = world.engine();
    let searches = || garden.requests().len();

    assert_eq!(world.run_and_wait(&engine, &[Some("sprint:4")]), 1);
    assert_eq!(searches(), 0);

    owner_turn(&engine, "When is Anna's birthday?", "telegram");
    assert_eq!(searches(), 1);
}
