//! The assistant's tool `ummanu` (ADR-0204): on whole turns of `paseka-engine serve`, that it is
//! offered only with an address and connects only when it is called; over a fake ummanu server,
//! which turn may use which action, the `request_id` of a write, the bounds of a call and what the
//! model reads of an answer, an error and a refused connection. What passes as the owner's answer
//! is in `tests/ummanu_answer.rs`.

#![allow(missing_docs, clippy::unwrap_used)]

mod c6_wire;
mod fake_gateway;
mod fake_mcp;
mod fake_ummanu;

use std::thread;
use std::time::{Duration, Instant};

use c6_wire::{OWNER, ended, owner_turn, sent, serve, submit, tool_names};
use fake_gateway::{
    FakeGateway, Scratch, call, error, json_of, last_result, run, run_under, text_step, tool_step,
    unframed,
};
use fake_mcp::{FakeMcp, Reply, Spec};
use fake_ummanu::{
    Board, FakeUmmanu, TOKEN, assert_says, config, handed, product, question, save_token, sprint,
    tables,
};
use paseka_contracts::generated::c6::TurnOutcome;
use paseka_engine::config::Config;
use paseka_engine::journal::Turn;
use paseka_engine::mcp::{Connection, Endpoint};
use paseka_engine::own_words::{Message, OwnWords};
use paseka_engine::policy::Origin;
use paseka_engine::tools::{Interrupt, Output, Registry, Ummanu};
use paseka_engine::ummanu::{Settings, session_key};
use serde_json::{Value, json};

/// The first turn of session 7.
const TURN: Turn = Turn {
    session: 7,
    number: 1,
};

/// A product, an open sprint, and in it a decision and an operation that wait for the client and
/// a decision that waits for the owner.
fn board() -> Board {
    Board {
        products: vec![product("shop", 2)],
        sprints: vec![sprint(4, "open")],
        questions: vec![
            question("shop-1", "decision", Some("sprint:4")),
            question("shop-2", "operation", Some("sprint:4")),
            handed(question("shop-3", "decision", Some("sprint:4")), "handed-3"),
        ],
        ..Board::default()
    }
}

/// The registry of `turn` of `origin` in the session `key` with only the tool, over the server at
/// `url` with the stash of `dir`; the owner wrote "Yes." in the session after `shop-3` was handed
/// over.
fn registry(dir: &Scratch, url: &str, turn: Turn, (key, origin): (&str, Origin)) -> Registry {
    let env = |_: &str| None;
    let config = Config::read(Some(&config(dir, url)), &env).unwrap();
    let settings = Settings::read(&config, &env).unwrap().unwrap();
    let own_words = OwnWords::default();
    own_words.keep(Message {
        session: key.to_owned(),
        id: 11,
        at: 1_900_000_000,
        words: "Yes.".to_owned(),
    });
    let quotable = own_words.quotable(key);
    let mut registry = Registry::new();
    registry
        .register(Box::new(Ummanu::new(settings, turn, origin, quotable)))
        .unwrap();
    registry
}

/// The tool in the first turn of the owner's own message, over the server at `url` with the right
/// token.
fn owners(dir: &Scratch, url: &str) -> Registry {
    save_token(dir, TOKEN);
    registry(dir, url, TURN, (OWNER, Origin::TopLevelOwner))
}

/// The input that asks for `action` with `arguments`.
fn asked(action: &str, arguments: &Value) -> Value {
    json!({"action": action, "arguments": arguments})
}

/// The output of `action` with `arguments` from `registry`.
fn act(registry: &Registry, action: &str, arguments: &Value) -> Output {
    run(registry, "ummanu", asked(action, arguments))
}

#[test]
fn every_turn_is_offered_the_tool_with_an_address_and_only_then() {
    let mut offered = Vec::new();
    for with_address in [false, true] {
        let gateway = FakeGateway::start(vec![text_step("Hello."), text_step("Hello.")]);
        let dir = Scratch::new();
        let extra = if with_address {
            tables(&dir, "http://127.0.0.1:9/mcp")
        } else {
            String::new()
        };
        let engine = serve(&gateway, &dir, &extra);
        owner_turn(&engine, "Hello.", "telegram");
        owner_turn(&engine, "Hello.", "web");
        offered.push([sent(&gateway, 0), sent(&gateway, 1)]);
    }

    for (without, with) in offered[0].iter().zip(&offered[1]) {
        assert!(!tool_names(without).contains(&"ummanu".to_owned()));
        let (ours, others): (Vec<_>, Vec<_>) = with
            .tools
            .iter()
            .flatten()
            .cloned()
            .partition(|tool| tool.name == "ummanu");
        assert_eq!(Some(&others), without.tools.as_ref());
        let [tool] = &ours[..] else {
            panic!("{ours:?}")
        };
        let properties = &tool.input_schema["properties"];
        assert_eq!(properties["arguments"]["type"], "object");
        let actions = properties["action"]["enum"].as_array().unwrap();
        assert_eq!(actions.len(), CASES.len());
        for case in &CASES {
            assert!(actions.contains(&json!(case.action)), "{}", case.action);
            assert_says(&tool.description, &[&format!("\n- {}(", case.action)]);
        }
    }
}

#[test]
fn a_turn_that_does_not_call_the_tool_makes_no_connection() {
    let silent = FakeMcp::start(Spec {
        deaf_from: Some(0),
        ..Spec::new(Vec::new())
    });
    let dead = FakeMcp::start(Spec::new(Vec::new()));
    let dead_url = dead.url();
    drop(dead);

    for url in [silent.url(), dead_url] {
        let gateway = FakeGateway::start(vec![text_step("Hello.")]);
        let dir = Scratch::new();
        save_token(&dir, TOKEN);
        let engine = serve(&gateway, &dir, &tables(&dir, &url));
        let report = owner_turn(&engine, "Hello.", "telegram");
        assert_eq!(report.outcome, Some(TurnOutcome::Completed), "{report:?}");
        assert!(tool_names(&sent(&gateway, 0)).contains(&"ummanu".to_owned()));
    }
    assert_eq!(silent.connections(), 0);
}

#[test]
fn a_turn_of_serve_acts_by_its_own_session_and_channel() {
    let ummanu = FakeUmmanu::start(board());
    let comment = asked("comment", &json!({"ref": "sprint:4", "text": "Go on."}));
    let mut script = Vec::new();
    for id in ["c1", "c2", "c3"] {
        script.push(tool_step(vec![call(id, "ummanu", comment.clone())]));
        script.push(text_step("Done."));
    }
    let gateway = FakeGateway::start(script);
    let dir = Scratch::new();
    save_token(&dir, TOKEN);
    let engine = serve(&gateway, &dir, &tables(&dir, &ummanu.server.url()));

    owner_turn(&engine, "Comment on the sprint.", "telegram");
    let key = session_key(Some("sprint:4"));
    let body = json!({"session": key, "prompt": "Answer the question."});
    let submitted = submit(&engine.socket, &body);
    ended(&engine.socket, &key, &submitted.turn.unwrap());
    assert_eq!(ummanu.board.lock().unwrap().written.len(), 2);
    let connections = ummanu.server.connections();
    owner_turn(&engine, "Comment on the sprint.", "web");

    for n in [1, 3] {
        let request = sent(&gateway, n);
        let answer: Value =
            serde_json::from_str(unframed("ummanu", &last_result(&request))).unwrap();
        assert_eq!(answer["action"], "comment");
    }
    let refused = sent(&gateway, 5);
    assert_says(&last_result(&refused), &["comment is refused in this turn"]);
    assert_eq!(ummanu.server.connections(), connections);
}

/// One action with arguments the fake's board takes, and the turns that may use it.
struct Case {
    action: &'static str,
    arguments: &'static str,
    /// Whether a turn of a sprint session may use it.
    sprint: bool,
    /// Whether any other turn may use it; a top-level owner turn may use every action.
    other: bool,
}

/// A row of the table of [`CASES`].
const fn case(
    action: &'static str,
    arguments: &'static str,
    (sprint, other): (bool, bool),
) -> Case {
    Case {
        action,
        arguments,
        sprint,
        other,
    }
}

/// The owner's answer to the card that waits for them.
const ANSWER: &str = r#"{"ref": "shop-3", "handover_event": "handed-3", "quotation": "Yes."}"#;

const CASES: [Case; 12] = [
    case("open_questions", "{}", (true, true)),
    case("read_card", r#"{"ref": "shop-1"}"#, (true, true)),
    case("read_sprint", r#"{"ref": "sprint:4"}"#, (true, true)),
    case("list_sprints", r#"{"status": "all"}"#, (true, true)),
    case("list_products", r#"{"limit": 1}"#, (true, true)),
    case(
        "answer_decision",
        r#"{"ref": "shop-1", "decision": "The first.", "how_to_verify": "Pay once."}"#,
        (true, false),
    ),
    case(
        "complete_operation",
        r#"{"ref": "shop-2", "what_was_done": "Made it.", "how_to_verify": "Look."}"#,
        (true, false),
    ),
    case(
        "hand_to_owner",
        r#"{"ref": "shop-1", "reason": "It costs money."}"#,
        (true, false),
    ),
    case(
        "comment",
        r#"{"ref": "shop-1", "text": "Go on."}"#,
        (true, false),
    ),
    case(
        "file_issue",
        r#"{"product": "product:shop", "kind": "bug", "priority": "P1", "title": "It breaks",
            "description": "Every time."}"#,
        (true, false),
    ),
    case(
        "open_sprint",
        r#"{"goal": "Pay by card.", "definition_of_done": ["A test payment succeeds."],
            "product": "product:shop", "issues": ["issue:1"], "projects": ["shop"]}"#,
        (false, false),
    ),
    case("record_owner_answer", ANSWER, (false, false)),
];

#[test]
fn the_kind_of_the_turn_decides_the_actions_and_a_refused_one_connects_nowhere() {
    let (sprint_key, cards_key) = (session_key(Some("sprint:4")), session_key(None));
    for case in &CASES {
        let kinds = [
            (OWNER, Origin::TopLevelOwner, true),
            (sprint_key.as_str(), Origin::Other, case.sprint),
            (cards_key.as_str(), Origin::Other, case.sprint),
            (OWNER, Origin::Other, case.other),
        ];
        for (key, origin, allowed) in kinds {
            let ummanu = FakeUmmanu::start(board());
            let dir = Scratch::new();
            save_token(&dir, TOKEN);
            let registry = registry(&dir, &ummanu.server.url(), TURN, (key, origin));
            let arguments = serde_json::from_str(case.arguments).unwrap();
            let output = act(&registry, case.action, &arguments);

            let cell = format!("{} in {key} of {origin:?}: {output:?}", case.action);
            assert_eq!(!output.is_error, allowed, "{cell}");
            assert_eq!(ummanu.server.connections() > 0, allowed, "{cell}");
            if !allowed {
                let may = if case.sprint {
                    "or a turn of a sprint's session may use it"
                } else {
                    "only a turn on the owner's own message on the main channel may use it"
                };
                assert_says(
                    &error(&output),
                    &[case.action, "the owner's own message", may],
                );
            }
        }
    }
}

#[test]
fn a_repeated_write_of_a_turn_is_one_write_and_any_other_call_another() {
    let ummanu = FakeUmmanu::start(board());
    let dir = Scratch::new();
    save_token(&dir, TOKEN);
    let owner = (OWNER, Origin::TopLevelOwner);
    let write = |(session, number), action, arguments: &Value| {
        let turn = Turn { session, number };
        let registry = registry(&dir, &ummanu.server.url(), turn, owner);
        let output = act(&registry, action, arguments);
        assert!(!output.is_error, "{}", output.content);
        json_of("ummanu", &output)
    };
    let first = json!({"ref": "shop-1", "text": "Go on."});
    let second = json!({"ref": "shop-1", "text": "Stop."});

    let answer = write((7, 1), "comment", &first);
    assert_eq!(write((7, 1), "comment", &first), answer);
    assert_eq!(ummanu.board.lock().unwrap().written.len(), 1);

    write((7, 1), "comment", &second);
    write((7, 2), "comment", &first);
    write((8, 1), "comment", &first);
    assert_eq!(ummanu.board.lock().unwrap().written.len(), 4);

    // `serde_json` keeps the order of keys only in a build of the whole workspace. The fake does
    // not look into the items of `definition_of_done`, so they can hold the nested objects.
    let ordered = json!({"goal": "Pay by card.", "product": "product:shop", "issues": ["issue:1"],
                        "projects": ["shop"],
                        "definition_of_done": [{"text": "It pays.", "proof": {"by": 1, "at": 2}}]});
    let reordered = json!({"definition_of_done": [{"proof": {"at": 2, "by": 1}, "text": "It pays."}],
                           "projects": ["shop"], "issues": ["issue:1"], "product": "product:shop",
                           "goal": "Pay by card."});
    let answer = write((7, 1), "open_sprint", &ordered);
    assert_eq!(write((7, 1), "open_sprint", &reordered), answer);
    assert_eq!(ummanu.board.lock().unwrap().written.len(), 5);

    let connections = ummanu.server.connections();
    let own = json!({"ref": "shop-1", "text": "Go on.", "request_id": "mine"});
    let refused = error(&act(&owners(&dir, &ummanu.server.url()), "comment", &own));
    assert_says(&refused, &["the engine sets request_id"]);
    assert_eq!(ummanu.server.connections(), connections);
}

#[test]
fn a_tool_error_carries_the_code_and_message_and_only_a_passing_one_asks_for_a_repeat() {
    let mut waiting = board();
    waiting.questions[0]["waits_for"] = "owner".into();
    let ummanu = FakeUmmanu::start(waiting);
    let dir = Scratch::new();
    let registry = owners(&dir, &ummanu.server.url());
    let answer = json!({"ref": "shop-1", "decision": "Yes.", "how_to_verify": "Look."});
    let repeat = "Repeat the same call in this turn";

    let refused = act(&registry, "answer_decision", &answer);
    assert!(refused.is_error);
    assert_says(
        unframed("ummanu", &refused.content),
        &["forbidden: the card waits for the owner"],
    );
    assert!(!refused.content.contains(repeat), "{}", refused.content);

    for code in ["backend_unavailable", "internal_error"] {
        let failure = (code.to_owned(), "the board cannot be read".to_owned());
        ummanu.board.lock().unwrap().failure = Some(failure);
        let failed = act(&registry, "answer_decision", &answer);
        assert!(failed.is_error);
        let (framed, advice) = failed.content.rsplit_once('\n').unwrap();
        assert_says(
            unframed("ummanu", framed),
            &[&format!("{code}: the board cannot be read")],
        );
        assert_says(advice, &[repeat]);
    }
}

/// [`unanswered_at`] the action itself.
fn unanswered(action: &str, arguments: &Value, stop: bool) -> (String, Duration) {
    unanswered_at(action, (action, arguments), stop)
}

/// The error of `action` with `arguments` on a server that never answers the tool `silent_tool`
/// and gives `read_card` the card that waits for the owner, interrupted once the server has the
/// call of `silent_tool` when `stop` is set, and how long the call took.
fn unanswered_at(
    silent_tool: &str,
    (action, arguments): (&str, &Value),
    stop: bool,
) -> (String, Duration) {
    let card = json!({"structuredContent": board().questions[2]});
    let spec = Spec::new(Vec::new())
        .reply(silent_tool, Reply::Hang)
        .reply("read_card", Reply::Json(card));
    let silent = FakeMcp::start(spec);
    let dir = Scratch::new();
    let registry = owners(&dir, &silent.url());
    let interrupt = Interrupt::new();
    let input = asked(action, arguments);
    let begun = Instant::now();
    let output = thread::scope(|scope| {
        let call = scope.spawn(|| run_under(&registry, "ummanu", input, &interrupt));
        if stop {
            assert!(silent.wait_for_call(silent_tool, 1));
            interrupt.interrupt();
        }
        call.join().unwrap()
    });
    (error(&output), begun.elapsed())
}

#[test]
fn an_interrupt_ends_a_call_at_once_and_leaves_only_a_write_unknown() {
    let comment = json!({"ref": "shop-1", "text": "Go on."});
    let (write, took) = unanswered("comment", &comment, true);
    assert!(took < Duration::from_secs(8), "{took:?}");
    assert_says(
        &write,
        &[
            "stopped before ummanu answered",
            "The outcome is unknown",
            "Repeat the same call in this turn",
            "read_card or read_sprint",
        ],
    );

    let answer = serde_json::from_str(ANSWER).unwrap();
    let (relayed, _) = unanswered("record_owner_answer", &answer, true);
    assert_says(&relayed, &["The outcome is unknown", "look with read_card"]);
    let (looking, _) = unanswered_at("read_card", ("record_owner_answer", &answer), true);
    assert_says(
        &looking,
        &["stopped before ummanu answered", "Nothing was changed"],
    );

    let (read, _) = unanswered("open_questions", &json!({}), true);
    assert_says(&read, &["stopped before ummanu answered"]);
    assert!(!read.contains("unknown"), "{read}");
}

#[test]
fn a_late_write_ends_at_its_deadline_with_an_unknown_outcome() {
    let issue = json!({"product": "product:shop", "kind": "bug", "priority": "P1",
                       "title": "It breaks", "description": "Every time."});
    let (late, took) = unanswered("file_issue", &issue, false);

    // Past the deadline the closing of the session has no time of its own.
    assert!(took < Duration::from_secs(20), "{took:?}");
    assert_says(
        &late,
        &["within 15 s", "The outcome is unknown", "list_products"],
    );
}

#[test]
fn closing_a_connection_ends_at_its_deadline() {
    // The handshake takes two connections and the call one: the closing is never answered.
    let server = FakeMcp::start(Spec {
        deaf_from: Some(3),
        ..Spec::new(Vec::new()).reply("ping", Reply::Json(json!({"structuredContent": {}})))
    });
    let endpoint = Endpoint::parse(&server.url()).unwrap();
    let within = Duration::from_secs(3);
    let begun = Instant::now();
    let connection = Connection::open("fake", &endpoint, TOKEN, within, &Interrupt::new()).unwrap();
    assert_eq!(connection.call("ping", &json!({})), Ok(json!({})));
    drop(connection);

    let took = begun.elapsed();
    assert!(took < Duration::from_secs(8), "{took:?}");
    assert_eq!(server.connections(), 4);
}

#[test]
fn a_refused_connection_is_explained_and_changed_nothing() {
    let ummanu = FakeUmmanu::start(board());
    let url = ummanu.server.url();
    let comment = json!({"ref": "shop-1", "text": "Go on."});
    let owner = (OWNER, Origin::TopLevelOwner);

    let dir = Scratch::new();
    let without = error(&act(
        &registry(&dir, &url, TURN, owner),
        "comment",
        &comment,
    ));
    assert_says(&without, &["the stash has no UMMANU_TOKEN", "/secret"]);
    assert_eq!(ummanu.server.connections(), 0);

    save_token(&dir, "synthetic-revoked-token");
    let revoked = error(&act(
        &registry(&dir, &url, TURN, owner),
        "comment",
        &comment,
    ));
    assert_says(
        &revoked,
        &[
            "refused the token in UMMANU_TOKEN (401)",
            "Nothing was changed",
        ],
    );
    assert!(!revoked.contains("synthetic-revoked-token"), "{revoked}");

    drop(ummanu);
    let dead = error(&act(&owners(&dir, &url), "comment", &comment));
    assert_says(&dead, &["nothing answers at", &url, "Nothing was changed"]);
}

#[test]
fn an_answer_is_framed_as_data_and_given_as_it_is() {
    let mut leaking = board();
    leaking.questions[0]["title"] = format!("Is {TOKEN} right?").into();
    let ummanu = FakeUmmanu::start(leaking);
    let dir = Scratch::new();
    let output = act(
        &owners(&dir, &ummanu.server.url()),
        "open_questions",
        &json!({}),
    );

    assert!(!output.is_error, "{}", output.content);
    let answer = json_of("ummanu", &output);
    assert_eq!(
        answer["questions"][0]["title"],
        format!("Is {TOKEN} right?")
    );
    assert_eq!(answer["questions"][1]["ref"], "shop-2");
}
