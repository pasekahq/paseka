//! The core's goals in the secretary's owner turn (ADR-0189, amendment of 2026-12-19), on the
//! layer the owner's channel reads: `paseka-engine serve` with a fake plugin host keeping
//! synthetic goals on `plugins.socket`. A top-level owner turn gets the live goals as the
//! `<goals-live>` block of its context, never a done or rejected one and never journaled, and the
//! tools `aim_close`, `aim_update` and `aim_step` send the host's `aim_*` ops; a refusal of the
//! host reaches the model as a tool error.

#![allow(missing_docs, clippy::unwrap_used)]

mod c6_wire;
mod fake_gateway;
mod fake_host;

use std::fs;
use std::path::Path;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use c6_wire::{Engine, OWNER, ended, start, submit};
use fake_gateway::{
    FakeGateway, Scratch, call, last_user_texts, request, text_step, tool_step, turns,
};
use fake_host::{FakeHost, Goals, History, Revisions};
use paseka_contracts::generated::c4g::{BlockType, Role, TurnRequest};
use serde_json::{Value, json};

/// A synthetic goal `id` in `state`.
fn goal(id: i64, state: &str) -> Value {
    json!({"id": id, "gist": format!("synthetic goal {id} is reached"),
           "done_when": "the synthetic office confirms it", "links": [], "state": state,
           "revision": 1, "created_at": 1, "journal": []})
}

/// The goals of every state: 1 open with a step and a due day, 2 draft, 3 looks done, 4 done and
/// 5 rejected.
fn seeded() -> Vec<Value> {
    let mut open = goal(1, "open");
    open["next_step"] = json!({"text": "call the synthetic bank", "owner": "owner"});
    open["due"] = json!("2030-03-18");
    vec![
        open,
        goal(2, "draft"),
        goal(3, "looks_done"),
        goal(4, "done"),
        goal(5, "rejected"),
    ]
}

/// A host keeping `goals` as the store does: no goal is `not_found`, an edit to the value the
/// goal has is refused as the store refuses it, and every other op is the fake store's.
fn host(dir: &Path, goals: Vec<Value>) -> (FakeHost, Goals) {
    let goals: Goals = Arc::new(Mutex::new(goals));
    let history: History = Arc::new(Mutex::new(Revisions {
        kept: Vec::new(),
        now: 1,
    }));
    let kept = Arc::clone(&goals);
    let host = FakeHost::start(
        dir,
        Duration::ZERO,
        Box::new(move |asked, _| {
            if asked["op"] == "goals_context" {
                return Some(json!({"ok": true, "result": {"none": "no_gaps"}}));
            }
            if let Some(id) = asked["aim"].as_i64() {
                let known = kept.lock().unwrap().iter().find(|g| g["id"] == id).cloned();
                let Some(current) = known else {
                    return Some(json!({"ok": false, "refusal": {"code": "not_found",
                        "message": format!("no goal {id}")}}));
                };
                if let Some(edit) = asked["edit"].as_object() {
                    let (field, value) = edit.iter().next().unwrap();
                    if current[field.as_str()] == *value {
                        return Some(json!({"ok": false, "refusal": {"code": "invalid",
                            "message": format!("{field} is already that")}}));
                    }
                }
            }
            fake_host::answer(&kept, &history, asked)
        }),
    );
    (host, goals)
}

/// `serve` against `fake` in `dir` with `engine.main_channel = "telegram"` and the host's
/// socket as `plugins.socket`.
fn serve(fake: &FakeGateway, dir: &Scratch, host: &FakeHost) -> Engine {
    let config = c6_wire::config(&dir.0, fake.socket(), &dir.path("c6.sock"));
    let text = format!(
        "{}main_channel = \"telegram\"\n\n[plugins]\nsocket = \"{}\"\n",
        fs::read_to_string(&config).unwrap(),
        host.socket.display()
    );
    fs::write(&config, text).unwrap();
    start(&dir.0, &config)
}

/// The owner's `prompt` on `channel`, run to its end.
fn owner_turn(engine: &Engine, prompt: &str, channel: &str) {
    let submitted = submit(
        &engine.socket,
        &json!({"session": OWNER, "prompt": prompt, "channel": channel}),
    );
    assert!(submitted.accepted);
    ended(&engine.socket, OWNER, &submitted.turn.unwrap());
}

/// The `n`-th model request.
fn sent(fake: &FakeGateway, n: usize) -> TurnRequest {
    request(&turns(fake)[n])
}

/// The names of the tools the `n`-th request offered.
fn tool_names(fake: &FakeGateway, n: usize) -> Vec<String> {
    sent(fake, n)
        .tools
        .iter()
        .flatten()
        .map(|t| t.name.clone())
        .collect()
}

/// The content and error flag of the result of call `id` in the `n`-th request.
fn result(fake: &FakeGateway, n: usize, id: &str) -> (String, bool) {
    let request = sent(fake, n);
    let block = request
        .messages
        .iter()
        .flat_map(|m| &m.content)
        .find(|b| b.r#type == BlockType::ToolResult && b.id.as_deref() == Some(id))
        .unwrap_or_else(|| panic!("no result of {id}"));
    (
        block.content.clone().unwrap(),
        block.is_error.unwrap_or(false),
    )
}

/// The host's requests of `op`, in order.
fn asked(host: &FakeHost, op: &str) -> Vec<Value> {
    host.requests()
        .into_iter()
        .filter(|r| r["op"] == op)
        .collect()
}

/// Whether `source` is the source of a journal entry of the owner's turn,
/// `chat:owner_turn:<session>/<turn>`.
fn turn_source(source: &Value) -> bool {
    let Some(id) = source
        .as_str()
        .and_then(|s| s.strip_prefix("chat:owner_turn:"))
    else {
        return false;
    };
    let Some((session, turn)) = id.split_once('/') else {
        return false;
    };
    session.parse::<u64>().is_ok() && turn.parse::<u64>().is_ok()
}

#[test]
fn an_owner_turn_lists_the_live_goals_never_a_done_one_and_never_journals_them() {
    let fake = FakeGateway::start(vec![text_step("Hi."), text_step("Fine.")]);
    let dir = Scratch::new();
    let (host, _) = host(&dir.0, seeded());
    let engine = serve(&fake, &dir, &host);

    owner_turn(&engine, "Hello.", "telegram");
    let texts = last_user_texts(&fake, 0);
    let [input, context] = &texts[..] else {
        panic!("{texts:?}")
    };
    assert_eq!(input, "Hello.");
    assert!(context.starts_with("<goals-live>\n"), "{context}");
    assert!(
        context.ends_with(
            "\n\n- goal 1 [open]: synthetic goal 1 is reached | next step (the owner): call the \
             synthetic bank | due 2030-03-18\n\
             - goal 3 [looks_done]: synthetic goal 3 is reached\n\
             - goal 2 [draft]: synthetic goal 2 is reached\n</goals-live>"
        ),
        "{context}"
    );
    assert!(
        context.contains("never present a done goal as active"),
        "{context}"
    );
    for closed in ["goal 4", "goal 5"] {
        assert!(!context.contains(closed), "{closed}: {context}");
    }
    let names = tool_names(&fake, 0);
    for tool in ["aim_close", "aim_update", "aim_step"] {
        assert!(names.contains(&tool.to_owned()), "{tool}: {names:?}");
    }
    let states: Vec<Value> = asked(&host, "aims_list")
        .iter()
        .map(|r| r["state"].clone())
        .collect();
    assert_eq!(states, [json!("open"), json!("draft"), json!("looks_done")]);

    owner_turn(&engine, "Thanks.", "telegram");
    let blocks: Vec<String> = sent(&fake, 1)
        .messages
        .iter()
        .filter(|m| m.role == Role::User)
        .flat_map(|m| &m.content)
        .filter_map(|b| b.text.clone())
        .filter(|t| t.contains("<goals-live>"))
        .collect();
    assert_eq!(
        blocks.len(),
        1,
        "only the turn's own block, none from the journal: {blocks:?}"
    );
}

#[test]
fn only_a_top_level_owner_turn_reads_the_goals_and_gets_the_tools() {
    let fake = FakeGateway::start(vec![text_step("From the web.")]);
    let dir = Scratch::new();
    let (host, _) = host(&dir.0, seeded());
    let engine = serve(&fake, &dir, &host);

    owner_turn(&engine, "Hello.", "web");
    assert!(
        asked(&host, "aims_list").is_empty(),
        "{:?}",
        host.requests()
    );
    assert_eq!(last_user_texts(&fake, 0), ["Hello."]);
    let names = tool_names(&fake, 0);
    assert!(!names.iter().any(|n| n.starts_with("aim_")), "{names:?}");
}

#[test]
fn aim_close_done_writes_the_state_and_the_closing_entry_and_the_goal_leaves_the_block() {
    let fake = FakeGateway::start(vec![
        tool_step(vec![call(
            "c1",
            "aim_close",
            json!({"goal": 1, "state": "done", "text": "The synthetic account is open."}),
        )]),
        text_step("Closed."),
        tool_step(vec![call(
            "c2",
            "aim_close",
            json!({"goal": 2, "state": "rejected", "text": "Not needed any more."}),
        )]),
        text_step("Dropped."),
        text_step("Sure."),
    ]);
    let dir = Scratch::new();
    let (host, goals) = host(&dir.0, seeded());
    let engine = serve(&fake, &dir, &host);

    owner_turn(&engine, "The synthetic account is open now.", "telegram");
    let (content, is_error) = result(&fake, 1, "c1");
    assert!(!is_error, "{content}");
    assert!(content.contains("\"success\": true"), "{content}");
    let states = asked(&host, "aim_state");
    assert_eq!(
        states,
        [
            json!({"op": "aim_state", "aim": 1, "state": "done", "cause": {
                "actor": "owner",
                "reason": "the owner said in chat: The synthetic account is open."
            }})
        ]
    );
    let appends = asked(&host, "aim_append");
    let [append] = &appends[..] else {
        panic!("{appends:?}")
    };
    assert_eq!(append["aim"], 1);
    assert_eq!(append["entry"]["text"], "The synthetic account is open.");
    assert!(turn_source(&append["entry"]["source"]), "{append}");

    owner_turn(&engine, "Forget the gym.", "telegram");
    assert_eq!(asked(&host, "aim_state")[1]["state"], "rejected");
    assert_eq!(
        asked(&host, "aim_append").len(),
        1,
        "a rejected goal gets no closing entry"
    );

    owner_turn(&engine, "Anything else?", "telegram");
    let texts = last_user_texts(&fake, 4);
    let block = texts.last().unwrap();
    assert!(
        block.ends_with("\n\n- goal 3 [looks_done]: synthetic goal 3 is reached\n</goals-live>"),
        "the closed goals are gone: {block}"
    );
    let kept = goals.lock().unwrap();
    assert_eq!(kept[0]["state"], "done");
    assert_eq!(kept[1]["state"], "rejected");
}

#[test]
fn aim_update_sends_one_edit_per_field_and_skips_a_value_the_goal_has() {
    let fake = FakeGateway::start(vec![
        tool_step(vec![call(
            "c1",
            "aim_update",
            json!({"goal": 1, "next_step": {"text": "bring the synthetic passport",
                   "owner": "owner"}, "due": "2030-03-18"}),
        )]),
        text_step("Updated."),
        tool_step(vec![call(
            "c2",
            "aim_update",
            json!({"goal": 1, "next_step": null, "due": null, "done_when": "the card arrives"}),
        )]),
        text_step("Updated again."),
    ]);
    let dir = Scratch::new();
    let (host, goals) = host(&dir.0, seeded());
    let engine = serve(&fake, &dir, &host);

    owner_turn(&engine, "Bring the passport, same day.", "telegram");
    let (content, is_error) = result(&fake, 1, "c1");
    assert!(!is_error, "{content}");
    assert!(
        content.contains("\"changed\": [\"next_step\"]"),
        "{content}"
    );
    assert!(content.contains("\"unchanged\": [\"due\"]"), "{content}");
    let cause = json!({"actor": "owner",
                       "reason": "the owner said in chat: Bring the passport, same day."});
    assert_eq!(
        asked(&host, "aim_edit"),
        [
            json!({"op": "aim_edit", "aim": 1, "cause": cause, "edit": {"next_step":
                {"text": "bring the synthetic passport", "owner": "owner"}}}),
            json!({"op": "aim_edit", "aim": 1, "cause": cause, "edit": {"due": "2030-03-18"}}),
        ]
    );

    owner_turn(
        &engine,
        "No step and no date now; it closes when the card arrives.",
        "telegram",
    );
    let edits: Vec<Value> = asked(&host, "aim_edit")
        .into_iter()
        .skip(2)
        .map(|r| r["edit"].clone())
        .collect();
    assert_eq!(
        edits,
        [
            json!({"next_step": null}),
            json!({"due": null}),
            json!({"done_when": "the card arrives"}),
        ]
    );
    let kept = goals.lock().unwrap();
    assert_eq!(kept[0]["next_step"], Value::Null);
    assert_eq!(kept[0]["done_when"], "the card arrives");
    assert_eq!(kept[0]["state"], "open", "an update never closes a goal");
}

#[test]
fn aim_step_appends_an_entry_and_a_refusal_is_a_tool_error() {
    let fake = FakeGateway::start(vec![
        tool_step(vec![call(
            "c1",
            "aim_step",
            json!({"goal": 1, "text": "Called the synthetic bank."}),
        )]),
        text_step("Noted."),
        tool_step(vec![
            call("c2", "aim_step", json!({"goal": 99, "text": "Something."})),
            call(
                "c3",
                "aim_close",
                json!({"goal": 99, "state": "done", "text": "Done."}),
            ),
            call("c4", "aim_update", json!({"goal": 1, "due": "18.03.2030"})),
            call(
                "c5",
                "aim_close",
                json!({"goal": 1, "state": "open", "text": "Back."}),
            ),
        ]),
        text_step("That goal does not exist."),
    ]);
    let dir = Scratch::new();
    let (host, goals) = host(&dir.0, seeded());
    let engine = serve(&fake, &dir, &host);

    owner_turn(&engine, "I called the bank.", "telegram");
    let appends = asked(&host, "aim_append");
    let [append] = &appends[..] else {
        panic!("{appends:?}")
    };
    assert_eq!(append["aim"], 1);
    assert_eq!(append["entry"]["text"], "Called the synthetic bank.");
    assert!(turn_source(&append["entry"]["source"]), "{append}");
    assert_eq!(asked(&host, "aim_state"), [] as [serde_json::Value; 0]);
    assert_eq!(goals.lock().unwrap()[0]["state"], "open");

    owner_turn(&engine, "Close goal 99.", "telegram");
    for id in ["c2", "c3"] {
        let (content, is_error) = result(&fake, 3, id);
        assert!(is_error, "{id}: {content}");
        assert!(
            content.contains("goal 99 not changed: the plugin host refused: not_found: no goal 99"),
            "{id}: {content}"
        );
    }
    let (content, is_error) = result(&fake, 3, "c4");
    assert!(
        is_error && content.contains("due must be a day YYYY-MM-DD"),
        "{content}"
    );
    let (content, is_error) = result(&fake, 3, "c5");
    assert!(
        is_error && content.contains("state must be done or rejected"),
        "{content}"
    );
    let written = asked(&host, "aim_append")
        .iter()
        .filter(|r| r["aim"] == 1)
        .count();
    assert_eq!(written, 1, "nothing more was written");
    assert_eq!(asked(&host, "aim_edit"), [] as [serde_json::Value; 0]);
}
