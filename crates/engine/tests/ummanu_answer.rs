//! What the assistant may pass on to ummanu as the owner's answer (ADR-0204 section 5), on whole
//! turns of `paseka-engine serve` over a fake ummanu server: whole lines the owner wrote after the
//! question was handed to them, with the message they are in.

#![allow(missing_docs, clippy::unwrap_used)]

mod c6_wire;
mod fake_gateway;
mod fake_mcp;
mod fake_ummanu;

use std::sync::atomic::{AtomicU64, Ordering};

use c6_wire::{Engine, ended, owner_message, sent, serve, start, submit};
use fake_gateway::{
    Answer, FakeGateway, Scratch, call, last_result, text_step, tool_step, unframed,
};
use fake_ummanu::{
    Board, FakeUmmanu, TOKEN, assert_says, handed, question, save_token, sprint, tables,
};
use paseka_engine::ummanu::session_key;
use serde_json::{Value, json};

/// Unix seconds of [`fake_ummanu::HANDED_AT`].
const HANDED_AT: i64 = 1_893_556_800;
/// Tool calls scripted so far, the last one's id.
static CALLS: AtomicU64 = AtomicU64::new(0);

/// An open sprint with two decisions handed to the owner, `shop-1` by `handed-1` and `shop-2` by
/// `handed-2`.
fn board() -> Board {
    let decision = |reference| question(reference, "decision", Some("sprint:4"));
    Board {
        sprints: vec![sprint(4, "open")],
        questions: vec![
            handed(decision("shop-1"), "handed-1"),
            handed(decision("shop-2"), "handed-2"),
        ],
        ..Board::default()
    }
}

/// The step that passes `quotation` on as the answer to the handover `handed-<card>` of
/// `shop-<card>`.
fn relay(card: u64, quotation: &str) -> Answer {
    act(
        "record_owner_answer",
        &json!({"ref": format!("shop-{card}"), "handover_event": format!("handed-{card}"),
                "quotation": quotation}),
    )
}

/// The step that calls `action` with `arguments`.
fn act(action: &str, arguments: &Value) -> Answer {
    let input = json!({"action": action, "arguments": arguments});
    let id = format!("c{}", CALLS.fetch_add(1, Ordering::SeqCst) + 1);
    tool_step(vec![call(&id, "ummanu", input)])
}

/// A running `serve` and the ummanu server its turns act on.
struct Chat {
    ummanu: FakeUmmanu,
    gateway: FakeGateway,
    dir: Scratch,
    engine: Engine,
}

impl Chat {
    /// `serve` over `board`, its model answering with `script`.
    fn start(board: Board, script: Vec<Answer>) -> Self {
        let ummanu = FakeUmmanu::start(board);
        let gateway = FakeGateway::start(script);
        let dir = Scratch::new();
        save_token(&dir, TOKEN);
        let engine = serve(&gateway, &dir, &tables(&dir, &ummanu.server.url()));
        Self {
            ummanu,
            gateway,
            dir,
            engine,
        }
    }

    /// Runs the turn of the owner's message `id`, sent `after` seconds after the handover, whose
    /// own words are `words`.
    fn owner_says(&self, (id, after): (u64, i64), words: &str) {
        self.turn(&message((id, after), words, Some(words)));
    }

    /// Runs the turn `body` submits to its end.
    fn turn(&self, body: &Value) {
        let socket = &self.engine.socket;
        let turn = submit(socket, body).turn.unwrap();
        ended(socket, body["session"].as_str().unwrap(), &turn);
    }

    /// The writes the board recorded, each without the `request_id` the engine made.
    fn written(&self) -> Vec<Value> {
        let board = self.ummanu.board.lock().unwrap();
        let written = board.written.iter().map(|write| {
            let mut arguments = write.arguments.clone();
            let id = arguments.as_object_mut().unwrap().remove("request_id");
            assert!(id.is_some_and(|id| id.is_string()));
            arguments
        });
        written.collect()
    }

    /// The tool result the `n`-th model request carries last.
    fn result(&self, n: usize) -> String {
        last_result(&sent(&self.gateway, n))
    }

    /// The error body the `n`-th model request carries last.
    fn refusal(&self, n: usize) -> Value {
        let body: Value = serde_json::from_str(&self.result(n)).unwrap();
        assert!(body["error"].is_string(), "{body}");
        body
    }
}

/// The [`owner_message`] `id`, sent `after` seconds after the handover.
fn message((id, after): (u64, i64), prompt: &str, own_words: Option<&str>) -> Value {
    owner_message((id, HANDED_AT + after), prompt, own_words)
}

/// The write that answers `shop-<card>` with `quotation` of the message `named`.
fn answer(card: u64, quotation: &str, named: &str) -> Value {
    json!({"ref": format!("shop-{card}"), "handover_event": format!("handed-{card}"),
           "quotation": quotation, "message_ref": named})
}

/// The error body of passing `quotation` on for `shop-1` in the turn `body` submits, after which
/// the board is unchanged.
fn refused(body: &Value, quotation: &str) -> Value {
    let chat = Chat::start(board(), vec![relay(1, quotation), text_step("Done.")]);
    chat.turn(body);
    assert_eq!(chat.written(), [] as [Value; 0]);
    chat.refusal(1)
}

#[test]
fn an_answer_lands_on_its_card_with_the_owners_words_their_message_and_its_time() {
    let asked = Board {
        sprints: vec![sprint(4, "open")],
        questions: vec![question("shop-1", "decision", Some("sprint:4"))],
        ..Board::default()
    };
    let hand_over = json!({"ref": "shop-1", "reason": "It costs money."});
    let words = "Yes, buy it.\nBut only  \nthe small one.\nAnd good night!";
    let quotation = "But only\n the small one.\n";
    let relayed = json!({"ref": "shop-1", "handover_event": "event-1", "quotation": quotation});
    let chat = Chat::start(
        asked,
        vec![
            act("hand_to_owner", &hand_over),
            text_step("May I buy it?"),
            act("record_owner_answer", &relayed),
            text_step("Passed on."),
        ],
    );
    chat.owner_says((10, -60), "How is the sprint?");
    chat.owner_says((11, 60), words);

    let recorded: Value = serde_json::from_str(unframed("ummanu", &chat.result(3))).unwrap();
    assert_eq!(recorded["action"], "record_owner_answer");
    let card = chat.ummanu.board.lock().unwrap().questions[0].clone();
    assert_eq!(card["waits_for"], "client");
    assert_eq!(card["owner_answer"]["text"], quotation);
    assert_eq!(
        card["owner_answer"]["message_ref"],
        "owner, message 11, 2030-01-02T04:01:00Z"
    );
}

#[test]
fn with_two_questions_open_each_answer_lands_on_its_own_card_also_a_turn_later() {
    let chat = Chat::start(
        board(),
        vec![
            text_step("Which one do you mean?"),
            relay(1, "yes"),
            text_step("And the second?"),
            relay(2, "no, it is too dear"),
            text_step("Passed on."),
        ],
    );
    chat.owner_says((11, 60), "yes");
    chat.owner_says((12, 120), "the first one");
    chat.owner_says((13, 180), "no, it is too dear");

    assert_eq!(
        chat.written(),
        [
            answer(1, "yes", "owner, message 11, 2030-01-02T04:01:00Z"),
            answer(
                2,
                "no, it is too dear",
                "owner, message 13, 2030-01-02T04:03:00Z"
            ),
        ]
    );
}

#[test]
fn the_latest_message_that_holds_the_quotation_is_named() {
    let chat = Chat::start(
        board(),
        vec![
            text_step("Which one?"),
            text_step("Which one?"),
            relay(1, "yes"),
            text_step("Passed on."),
        ],
    );
    chat.owner_says((11, 60), "yes");
    chat.owner_says((12, 120), "I said\nyes");
    chat.owner_says((13, 180), "the first one");

    let named = "owner, message 12, 2030-01-02T04:02:00Z";
    assert_eq!(chat.written(), [answer(1, "yes", named)]);
}

#[test]
fn an_answer_repeated_in_its_turn_is_one_write() {
    let chat = Chat::start(
        board(),
        vec![relay(1, "yes"), relay(1, "yes"), text_step("Passed on.")],
    );
    chat.owner_says((11, 60), "yes");

    let answered = "record_owner_answer";
    assert!(chat.ummanu.server.wait_for_call(answered, 2));
    assert_eq!(chat.written().len(), 1);
    let repeated = chat.result(2);
    assert!(!repeated.contains("conflict"), "{repeated}");
}

#[test]
fn words_the_owner_only_quoted_or_forwarded_are_no_answer() {
    let quoting = message(
        (11, 60),
        "[Replying to: \"yes\"]\n\nwhat does it cost?",
        Some("what does it cost?"),
    );
    let body = refused(&quoting, "yes");
    assert_eq!(body["owner_wrote"], json!(["what does it cost?"]));

    let forwarded = message((11, 60), "[Forwarded]\nyes", None);
    let body = refused(&forwarded, "yes");
    assert_says(body["error"].as_str().unwrap(), &["Ask the owner again"]);
}

#[test]
fn a_part_of_a_line_is_no_answer_and_the_error_shows_the_whole_one() {
    let words = "yes, but not this year\nno hurry";
    let body = refused(&message((11, 60), words, Some(words)), "yes");
    assert_eq!(body["owner_wrote"], json!([words]));
    assert_says(
        body["error"].as_str().unwrap(),
        &["one or more whole lines"],
    );
}

#[test]
fn a_message_no_later_than_the_handover_is_no_answer() {
    for after in [-60, 0] {
        let body = refused(&message((11, after), "yes", Some("yes")), "yes");
        assert_eq!(body.get("owner_wrote"), None, "{body}");
        assert_says(body["error"].as_str().unwrap(), &["Ask the owner again"]);
    }
}

#[test]
fn lines_of_two_messages_are_no_answer_and_the_newest_is_shown_first() {
    let chat = Chat::start(
        board(),
        vec![
            text_step("Go on."),
            relay(1, "yes\nthe small one"),
            text_step("Done."),
        ],
    );
    chat.owner_says((11, 60), "yes");
    chat.owner_says((12, 120), "the small one");

    assert_eq!(chat.written(), [] as [Value; 0]);
    let shown = json!(["the small one", "yes"]);
    assert_eq!(chat.refusal(2)["owner_wrote"], shown);
}

#[test]
fn an_answer_to_another_handover_is_refused() {
    let other = json!({"ref": "shop-1", "handover_event": "handed-2", "quotation": "yes"});
    let chat = Chat::start(
        board(),
        vec![act("record_owner_answer", &other), text_step("Done.")],
    );
    chat.owner_says((11, 60), "yes");

    assert_eq!(chat.written(), [] as [Value; 0]);
    let refusal = chat.refusal(1);
    assert_says(
        refusal["error"].as_str().unwrap(),
        &["not the card's current handover"],
    );
}

#[test]
fn a_turn_of_a_sprints_session_passes_no_answer_on() {
    let chat = Chat::start(
        board(),
        vec![text_step("Which one?"), relay(1, "yes"), text_step("Done.")],
    );
    chat.owner_says((11, 60), "yes");
    chat.turn(
        &json!({"session": session_key(Some("sprint:4")), "prompt": "yes",
                      "message_id": 12, "received_at": (HANDED_AT + 120) * 1_000,
                      "own_words": "yes"}),
    );

    let refusal = chat.refusal(2);
    assert_says(
        refusal["error"].as_str().unwrap(),
        &["record_owner_answer is refused in this turn"],
    );
    assert_eq!(chat.ummanu.server.connections(), 0);
}

#[test]
fn the_model_never_names_the_message_itself() {
    let named = answer(1, "yes", "owner, message 11");
    let chat = Chat::start(
        board(),
        vec![act("record_owner_answer", &named), text_step("Done.")],
    );
    chat.owner_says((11, 60), "yes");

    let refusal = chat.refusal(1);
    assert_says(
        refusal["error"].as_str().unwrap(),
        &["the engine sets message_ref"],
    );
    assert_eq!(chat.ummanu.server.connections(), 0);
}

#[test]
fn after_a_restart_the_owner_has_to_be_asked_again() {
    let mut chat = Chat::start(
        board(),
        vec![
            text_step("Which one?"),
            relay(1, "yes"),
            text_step("Please say it again."),
        ],
    );
    chat.owner_says((11, 60), "yes");
    chat.engine = {
        drop(chat.engine);
        start(&chat.dir.0, &chat.dir.path("paseka.toml"))
    };
    chat.turn(&message((12, 120), "[Forwarded]\nthe first one", None));

    assert_eq!(chat.written(), [] as [Value; 0]);
    let refusal = chat.refusal(2);
    assert_says(
        refusal["error"].as_str().unwrap(),
        &["after a restart", "Ask the owner again"],
    );
}

#[test]
fn a_ninth_message_pushes_the_first_one_out() {
    let mut script: Vec<Answer> = (1..8).map(|_| text_step("Go on.")).collect();
    script.extend([relay(1, "word 1"), text_step("Passed on.")]);
    script.extend([relay(2, "word 1"), text_step("Say it again.")]);
    let chat = Chat::start(board(), script);
    for id in 1..=9 {
        chat.owner_says((id, 60), &format!("word {id}"));
    }

    let named = "owner, message 1, 2030-01-02T04:01:00Z";
    assert_eq!(chat.written(), [answer(1, "word 1", named)]);
    let kept: Vec<String> = (2..=9).rev().map(|id| format!("word {id}")).collect();
    assert_eq!(chat.refusal(10)["owner_wrote"], json!(kept));
}

#[test]
fn past_64_kib_the_oldest_message_goes_and_an_error_shows_2000_characters() {
    // 40,000 bytes each.
    let long = |word: &str| format!("{}\n{word}", "\u{e9}".repeat(19_990));
    let chat = Chat::start(
        board(),
        vec![text_step("Go on."), relay(1, "yes"), text_step("Done.")],
    );
    chat.turn(&message((11, 60), "A long one.", Some(&long("yes"))));
    chat.turn(&message((12, 120), "Another.", Some(&long("no"))));

    assert_eq!(chat.written(), [] as [Value; 0]);
    let shown = json!(["\u{e9}".repeat(2_000)]);
    assert_eq!(chat.refusal(2)["owner_wrote"], shown);
}
