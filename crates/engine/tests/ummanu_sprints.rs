//! What `paseka-ummanu run` does with the sprints of ummanu's board (ADR-0204 sections 2 and 6):
//! the event the end and the stall of a sprint give `paseka-inbox`, how often, when it stays
//! silent, and what a failure of this part or of another one leaves undone.

#![allow(missing_docs, clippy::unwrap_used)]

mod c6_wire;
mod fake_gateway;
mod fake_hive;
mod fake_mcp;
mod fake_ummanu;
mod ummanu_world;

use std::fs;
use std::path::Path;
use std::time::{Duration, Instant};

use fake_gateway::Scratch;
use fake_mcp::{FakeMcp, Reply, Spec};
use fake_ummanu::{TOKEN, assert_says, handed, question, save_token, sprint};
use paseka_engine::ummanu_sprints::FILE;
use paseka_engine::zone::rfc3339;
use paseka_engine::{ummanu_owner, ummanu_run};
use serde_json::{Value, json};
use ummanu_world::{
    BIN, World, assert_fields_of_the_contract, configured, decision, passed, world,
};

/// The seconds without a change that make a stall.
const STALL: i64 = 6 * 3_600;

/// The events of sprints `world` gave the inbox so far.
fn told(world: &World) -> Vec<Value> {
    let (_, mut events) = world.events();
    events.retain(|event| event["kind"] == "sprint_state");
    events
}

/// The entries of the state file of the sprints.
fn kept(world: &World) -> Value {
    let state = fs::read(world.dir.path(FILE)).unwrap();
    let mut state: Value = serde_json::from_slice(&state).unwrap();
    state["sprints"].take()
}

/// The kept time of the first sprint as an event spells it.
fn since(world: &World) -> String {
    rfc3339(kept(world)[0]["since"].as_i64().unwrap())
}

/// Lets `seconds` pass for the sprints.
fn pass(world: &World, seconds: i64) {
    world.age_file(FILE, ("sprints", "since"), seconds);
}

/// The payload of an event of `sprint:4` in `status`.
fn payload(status: &str) -> Value {
    json!({"source": "ummanu", "sprint": "sprint:4", "status": status,
           "goal": "A customer can pay by card.", "met": 1, "total": 2})
}

#[test]
fn a_sprint_that_ends_gives_one_event_which_comes_again_unchanged_until_the_inbox_takes_it() {
    for status in ["closed", "stopped"] {
        let world = world(Vec::new(), Vec::new());
        assert_says(&world.passed(), &["sprints followed 1, events given 0"]);
        world.change_sprint("status", status.into());
        world.script_inbox("echo 'no inbox at its socket' >&2; exit 1");

        let line = world.passed();

        assert_says(
            &line,
            &[
                "sprints followed 1, events given 0",
                "sprint-event for sprint:4",
                "no inbox at its socket",
                "The next run looks again",
            ],
        );
        let mut wanted = payload(status);
        if status == "stopped" {
            wanted["since"] = since(&world).into();
        }
        assert_eq!(told(&world)[0]["payload"], wanted);

        pass(&world, 600);
        if status == "stopped" {
            wanted["since"] = since(&world).into();
        }
        world.script_inbox("exit 0");
        let line = world.passed();
        assert_says(&line, &["sprints followed 1, events given 1"]);
        assert!(!line.contains("pay by card"), "{line}");
        assert_eq!(told(&world)[1]["payload"], wanted);

        assert_eq!(kept(&world), json!([]));
        assert_says(&world.passed(), &["sprints followed 0, events given 0"]);
        assert_eq!(told(&world).len(), 2);
    }
}

#[test]
fn a_first_run_on_a_board_with_ended_sprints_is_silent() {
    let world = world(Vec::new(), Vec::new());
    world.ummanu.board.lock().unwrap().sprints = vec![sprint(3, "closed"), sprint(2, "stopped")];

    for _ in 0..2 {
        assert_says(&world.passed(), &["sprints followed 0, events given 0"]);
    }

    assert_eq!(told(&world), [] as [Value; 0]);
}

#[test]
fn a_followed_sprint_the_board_does_not_know_is_forgotten() {
    let world = world(Vec::new(), Vec::new());
    world.passed();
    world.ummanu.board.lock().unwrap().sprints.clear();

    assert_says(&world.passed(), &["events given 0"]);

    assert_eq!(kept(&world), json!([]));
    assert_eq!(told(&world), [] as [Value; 0]);
}

#[test]
fn a_followed_sprint_the_listing_leaves_out_ends_only_when_its_own_status_says_so() {
    let world = world(Vec::new(), Vec::new());
    world.passed();
    let mut sprints: Vec<Value> = (4..205).rev().map(|n| sprint(n, "open")).collect();
    world.ummanu.board.lock().unwrap().sprints = sprints.clone();

    assert_says(&world.passed(), &["sprints followed 201, events given 0"]);

    sprints[200] = sprint(4, "closed");
    world.ummanu.board.lock().unwrap().sprints = sprints;
    assert_says(&world.passed(), &["sprints followed 201, events given 1"]);
    assert_eq!(told(&world)[0]["payload"], payload("closed"));
}

#[test]
fn a_sprint_without_a_change_for_six_hours_gives_one_event_of_the_contract() {
    let others = question("blog-1", "decision", Some("sprint:5"));
    let world = world(vec![decision(), others], Vec::new());
    world.passed();
    pass(&world, STALL - 60);
    world.passed();
    assert_eq!(told(&world), [] as [Value; 0]);

    pass(&world, 60);
    assert_says(&world.passed(), &["sprints followed 1, events given 1"]);

    let mut wanted = payload("stalled");
    wanted["since"] = since(&world).into();
    wanted["reason"] = "Nothing in the sprint changed for 6 hours. Questions of it that wait for \
                        the assistant: 1."
        .into();
    let events = told(&world);
    assert_eq!(events[0]["payload"], wanted);
    assert_fields_of_the_contract(&events[0]);

    pass(&world, STALL);
    assert_says(&world.passed(), &["events given 0"]);
    assert_eq!(told(&world).len(), 1);
    let state = fs::read_to_string(world.dir.path(FILE)).unwrap();
    for text in ["pay by card", "payment succeeds", "card was declined"] {
        assert!(!state.contains(text), "{state}");
    }
}

#[test]
fn every_change_in_a_sprint_starts_the_six_hours_anew_and_the_next_stall_is_told_again() {
    let world = world(Vec::new(), Vec::new());
    world.passed();
    pass(&world, STALL);
    world.passed();
    assert_eq!(told(&world).len(), 1);

    let card = |state: &str| json!({"ref": "shop-8", "state": state});
    let comment = json!({"created_at": "2030-01-02T06:00:00Z", "body": "Go on.", "cut": false});
    let changes = [
        ("cards", json!([card("review")])),
        ("cards", json!([card("done")])),
        ("resume", json!({"next_safe_step": "Cut the next card."})),
        ("comments", json!({"items": [comment], "left_out": 0})),
        (
            "definition_of_done",
            json!({"text": "Cards work.", "items": []}),
        ),
        ("current_cards", json!([])),
    ];
    for (stalls, (name, value)) in (2..).zip(changes) {
        pass(&world, STALL);
        world.change_sprint(name, value);
        assert_says(&world.passed(), &["events given 0"]);
        pass(&world, STALL);
        assert_says(&world.passed(), &["events given 1"]);
        assert_eq!(told(&world).len(), stalls, "{name}");
    }
}

#[test]
fn a_stall_is_not_told_while_the_owner_is_asked_and_its_hours_count_on() {
    let world = world(vec![handed(decision(), "handed-1")], Vec::new());
    world.passed();
    pass(&world, STALL);
    assert_says(&world.passed(), &["events given 0"]);
    assert_eq!(told(&world), [] as [Value; 0]);

    world.change("waits_for", "client".into());
    world.change("owner_answer_recorded", true.into());
    assert_says(&world.passed(), &["events given 1"]);
    assert_eq!(told(&world)[0]["payload"]["status"], "stalled");
}

#[test]
fn a_definition_of_done_in_free_text_counts_no_items_and_a_stop_by_the_budget_says_so() {
    let world = world(Vec::new(), Vec::new());
    world.change_sprint("progress", Value::Null);
    world.change_sprint(
        "definition_of_done",
        json!({"text": "Cards work.", "items": []}),
    );
    world.passed();
    world.change_sprint("status", "stopped".into());
    world.change_sprint("budget", json!({"total": 9, "hard_reached": true}));

    world.passed();

    let payload = told(&world)[0]["payload"].clone();
    assert_eq!((&payload["met"], &payload["total"]), (&json!(0), &json!(0)));
    assert_eq!(
        payload["reason"],
        "The sprint used up its limit of restarts."
    );
}

#[test]
fn a_failed_part_of_the_run_holds_no_other_back() {
    let world = world(vec![handed(decision(), "handed-1")], Vec::new());
    fs::write(world.dir.path(FILE), "{").unwrap();
    assert_says(&world.failed(1), &["handed over 1", FILE, "not JSON"]);

    fs::remove_file(world.dir.path(FILE)).unwrap();
    world.passed();
    world.change_sprint("status", "closed".into());
    for file in [ummanu_owner::FILE, ummanu_run::FILE] {
        fs::write(world.dir.path(file), "{").unwrap();
    }
    assert_says(
        &world.failed(1),
        &["events given 1", ummanu_owner::FILE, ummanu_run::FILE],
    );
    assert_eq!(told(&world).len(), 1);
}

#[test]
fn a_sprint_off_the_contract_fails_the_run_stays_followed_and_holds_no_other_back() {
    let world = world(Vec::new(), Vec::new());
    world.ummanu.board.lock().unwrap().sprints = vec![sprint(4, "open"), sprint(3, "open")];
    world.passed();
    world.change_sprint("cards", Value::Null);
    world.ummanu.board.lock().unwrap().sprints[1]["status"] = "closed".into();

    let line = world.failed(1);

    assert_says(&line, &["events given 1", "is not ummanu's server"]);
    assert_eq!(told(&world)[0]["payload"]["sprint"], "sprint:3");
    assert_eq!(kept(&world)[0]["ref"], "sprint:4");
}

#[test]
fn a_sprint_nobody_answers_for_ends_the_part_in_time_and_waits_for_the_next_run() {
    let answer = |document: Value| Reply::Json(json!({"structuredContent": document}));
    let listed = json!({"sprints": [{"ref": "sprint:4"}], "left_out": 0});
    let silent = FakeMcp::start(
        Spec::new(Vec::new())
            .reply("open_questions", answer(json!({"questions": []})))
            .reply("list_sprints", answer(listed))
            .reply("read_sprint", Reply::Hang),
    );
    let dir = Scratch::new();
    save_token(&dir, TOKEN);
    let away = dir.path("away.sock");
    let config = configured(&dir, &away, &away, &silent.url());

    let begun = Instant::now();
    let line = passed(Path::new(BIN), &config);

    assert!(begun.elapsed() < Duration::from_secs(60), "{line}");
    assert_says(
        &line,
        &[
            "sprints followed 1, events given 0",
            "no answer from",
            "The next run looks again",
        ],
    );
    let state = fs::read_to_string(dir.path(FILE)).unwrap();
    assert!(state.contains("sprint:4"), "{state}");
}
