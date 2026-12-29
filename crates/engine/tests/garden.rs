//! The garden as the model sees it, on a fake C7 garden: `garden_search`, `garden_propose` and
//! `garden_review` through the registry with their answers and errors, the recall of an owner
//! turn (the text of its facts, ADR-0156) with a garden that is down or slow, and the core
//! profile block of the system prompt; and which facts both readers mark as the assistant's own
//! conclusion. One test proposes into the workspace-built `paseka-garden serve` and finds the
//! fact's text with `garden_search` and in the recall of a matching question.

#![allow(missing_docs, clippy::unwrap_used)]

mod fake_gateway;
mod real_garden;

use std::fs;
use std::time::{Duration, Instant};

use fake_gateway::{FakeGateway, Scratch, json_bytes};
use paseka_engine::garden::{self, DEFAULT_POINTERS_DEADLINE};
use paseka_engine::policy::Origin;
use paseka_engine::prompt::garden::{CoreProfile, recall, recall_query, with_core_block};
use paseka_engine::tools::{
    Context, GardenAnswer, GardenPropose, GardenReview, GardenSearch, Interrupt, Output, Registry,
};
use paseka_engine::wire::c7;
use real_garden::{Garden, MARK, concluded, owner_turn_call, statements};
use serde_json::{Value, json};

/// The observations of a fact one agent stated once.
const GUESSED: [u64; 4] = [0, 1, 0, 0];

fn fact(text: &str) -> c7::Fact {
    c7::Fact {
        fact: text.into(),
        entity: "Shed".into(),
        valid_from: 1_700_000_000.0,
        valid_to: None,
        source_ref: "c8:9".into(),
        score: 0.5,
        fact_id: Some("f:3".into()),
        kind: Some(c7::EntityKind::Place),
        domain: None,
        source_kind: Some(c7::SourceKind::Owner),
        expires_at: None,
        pinned: Some(true),
        proof_count: Some(2),
        statements: None,
        recheck_before_acting: None,
        unprocessed: None,
        passage: None,
        disputed: None,
        conflicts_with: None,
        conflict_note: None,
        quote: None,
    }
}

/// A garden answering `target` with `status` and the JSON of `body`.
fn garden_answering(target: &str, status: u16, body: &Value) -> FakeGateway {
    let fake = FakeGateway::start(vec![]);
    let bytes = serde_json::to_vec(body).unwrap();
    fake.respond(target, Box::new(move |_| json_bytes(status, &bytes)));
    fake
}

fn bodies(fake: &FakeGateway) -> Vec<Value> {
    fake.requests()
        .iter()
        .map(|r| serde_json::from_slice(&r.body).unwrap())
        .collect()
}

fn call(fake: &FakeGateway, origin: Origin, name: &str, input: Value) -> Output {
    let client = garden::Client::new(fake.socket());
    let mut registry = Registry::new();
    registry
        .register(Box::new(GardenSearch::new(client.clone())))
        .unwrap();
    registry
        .register(Box::new(GardenReview::new(client.clone())))
        .unwrap();
    registry
        .register(Box::new(GardenAnswer::new(client.clone(), origin)))
        .unwrap();
    registry
        .register(Box::new(GardenPropose::new(client, origin)))
        .unwrap();
    let Value::Object(input) = input else {
        panic!("not an object: {input}")
    };
    let dir = Scratch::new();
    let interrupt = Interrupt::new();
    registry.execute(
        name,
        &input,
        Context {
            cwd: &dir.0,
            interrupt: &interrupt,
        },
    )
}

fn ok(out: &Output) -> Value {
    assert!(!out.is_error, "{}", out.content);
    serde_json::from_str(&out.content).unwrap()
}

fn error(out: &Output) -> String {
    assert!(out.is_error, "{}", out.content);
    let body: Value = serde_json::from_str(&out.content).unwrap();
    body["error"].as_str().unwrap().to_owned()
}

#[test]
fn garden_search_returns_full_facts_with_provenance_and_passes_k_and_as_of() {
    let mut record = fact("The spare key is under the blue pot.");
    record.fact_id = Some("seed:4".into());
    record.unprocessed = Some(true);
    record.disputed = Some(true);
    record.conflicts_with = Some("f:3".into());
    record.conflict_note = Some("The pot was moved in spring.".into());
    record.pinned = None;
    record.proof_count = None;
    record.kind = None;
    record.source_kind = Some(c7::SourceKind::Agent);
    let fake = garden_answering(
        "POST /v1/search",
        200,
        &json!({"facts": [fact("The shed key hangs by the door."), record], "lexical_only": true}),
    );

    let body = ok(&call(
        &fake,
        Origin::Other,
        "garden_search",
        json!({"q": " shed key ", "k": 80, "as_of": "2023-11-14"}),
    ));

    assert_eq!(
        body,
        json!({
            "success": true,
            "facts": [
                {
                    "ref": "f:3",
                    "fact": "The shed key hangs by the door.",
                    "entity": "Shed",
                    "kind": "place",
                    "valid_from": "2023-11-14T22:13:20Z",
                    "source_ref": "c8:9",
                    "source_kind": "owner",
                    "proof_count": 2,
                    "pinned": true,
                    "score": 0.5
                },
                {
                    "ref": "seed:4",
                    "fact": "The spare key is under the blue pot.",
                    "entity": "Shed",
                    "valid_from": "2023-11-14T22:13:20Z",
                    "source_ref": "c8:9",
                    "source_kind": "agent",
                    "unconfirmed": MARK,
                    "unprocessed": true,
                    "disputed": true,
                    "conflicts_with": "f:3",
                    "conflict_note": "The pot was moved in spring.",
                    "score": 0.5
                }
            ],
            "note": "the garden answered without its dense side: these facts are lexical matches only"
        })
    );
    assert_eq!(
        bodies(&fake),
        [json!({"q": "shed key", "k": 50, "as_of": 1_700_006_399.0, "private": true})]
    );
}

#[test]
fn garden_search_shows_who_stated_a_fact_and_how_often() {
    let guess = c7::Fact {
        proof_count: Some(3),
        ..concluded(fact("The shed was built in spring."), [0, 2, 0, 1])
    };
    let known = c7::Fact {
        proof_count: Some(4),
        statements: Some(c7::FactStatements {
            first: None,
            ..statements(c7::SourceKind::Owner, [1, 2, 1, 0])
        }),
        ..fact("The shed key hangs by the door.")
    };
    let fake = garden_answering("POST /v1/search", 200, &json!({"facts": [guess, known]}));

    let body = ok(&call(
        &fake,
        Origin::Other,
        "garden_search",
        json!({"q": "shed"}),
    ));

    assert_eq!(
        body["facts"],
        json!([
            {
                "ref": "f:3",
                "fact": "The shed was built in spring.",
                "entity": "Shed",
                "kind": "place",
                "valid_from": "2023-11-14T22:13:20Z",
                "source_ref": "c8:9",
                "source_kind": "agent",
                "first_stated_by": "agent",
                "stated_by_owner": 0,
                "stated_by_agents": 2,
                "stated_by_others": 0,
                "stated_by_unknown": 1,
                "unconfirmed": MARK,
                "pinned": true,
                "score": 0.5
            },
            {
                "ref": "f:3",
                "fact": "The shed key hangs by the door.",
                "entity": "Shed",
                "kind": "place",
                "valid_from": "2023-11-14T22:13:20Z",
                "source_ref": "c8:9",
                "source_kind": "owner",
                "stated_by_owner": 1,
                "stated_by_agents": 2,
                "stated_by_others": 1,
                "pinned": true,
                "score": 0.5
            }
        ])
    );
}

#[test]
fn both_readers_mark_a_conclusion_until_the_owner_or_a_document_states_it() {
    use c7::SourceKind::{Agent, Owner};
    let cases = [
        ("an agent's guess", Some(Agent), Some([0, 1, 0, 0]), true),
        ("retold by agents", Some(Agent), Some([0, 4, 0, 0]), true),
        ("confirmed", Some(Agent), Some([1, 2, 0, 0]), false),
        ("in a document too", Some(Agent), Some([0, 1, 1, 0]), false),
        ("repeated unknown", Some(Agent), Some([0, 1, 0, 2]), true),
        ("the owner's", Some(Owner), Some([1, 3, 0, 0]), false),
        ("an agent's record", Some(Agent), None, true),
        ("the owner's record", Some(Owner), None, false),
        ("no source", None, Some([0, 1, 0, 0]), false),
        ("a record without one", None, None, false),
    ];
    for (name, source_kind, counts, marked) in cases {
        let shown = c7::Fact {
            source_kind,
            statements: counts.map(|n| statements(source_kind.unwrap_or(Agent), n)),
            unprocessed: counts.is_none().then_some(true),
            ..fact("The shed was built in spring.")
        };
        let fake = garden_answering("POST /v1/search", 200, &json!({"facts": [shown]}));

        let found = ok(&call(
            &fake,
            Origin::Other,
            "garden_search",
            json!({"q": "shed"}),
        ));
        let context = recall(&garden::Client::new(fake.socket()), "shed")
            .unwrap()
            .unwrap();

        let mark = marked.then_some(MARK);
        assert_eq!(found["facts"][0]["unconfirmed"].as_str(), mark, "{name}");
        let flag = counts.map_or(" (unprocessed)", |_| "");
        let end = mark.map_or_else(String::new, |mark| format!(" ({mark})"));
        let line = format!(
            "\n- The shed was built in spring. [f:3, from 2023-11-14]{flag}{end}\n</memory-context>"
        );
        assert!(context.ends_with(&line), "{name}: {context}");
    }
}

#[test]
fn garden_search_names_a_refused_unreachable_or_empty_call() {
    let refused = garden_answering(
        "POST /v1/search",
        500,
        &json!({"code": "store_failed", "message": "disk full"}),
    );
    assert_eq!(
        error(&call(
            &refused,
            Origin::Other,
            "garden_search",
            json!({"q": "shed"})
        )),
        "the garden was not searched: the garden refused the call: 500 store_failed: disk full"
    );
    assert_eq!(
        error(&call(
            &refused,
            Origin::Other,
            "garden_search",
            json!({"q": "  "})
        )),
        "q must not be empty"
    );
    assert_eq!(
        error(&call(
            &refused,
            Origin::Other,
            "garden_search",
            json!({"q": "shed", "as_of": "yesterday"})
        )),
        "as_of must be an RFC 3339 time or YYYY-MM-DD, not yesterday"
    );
    assert_eq!(refused.requests().len(), 1);

    let dir = Scratch::new();
    let client = garden::Client::new(dir.path("absent.sock"));
    let out = GardenSearchProbe(client).search();
    assert!(
        out.starts_with(
            "the garden was not searched: the garden is not reachable (garden socket: "
        ),
        "{out}"
    );

    let empty = garden_answering("POST /v1/search", 200, &json!({"facts": []}));
    assert_eq!(
        ok(&call(
            &empty,
            Origin::Other,
            "garden_search",
            json!({"q": "lantern"})
        )),
        json!({"success": true, "facts": []})
    );
}

/// `garden_search` on a client of its own, for a socket no fake listens on.
struct GardenSearchProbe(garden::Client);

impl GardenSearchProbe {
    fn search(self) -> String {
        let mut registry = Registry::new();
        registry
            .register(Box::new(GardenSearch::new(self.0)))
            .unwrap();
        let Value::Object(input) = json!({"q": "shed"}) else {
            unreachable!()
        };
        let dir = Scratch::new();
        let interrupt = Interrupt::new();
        error(&registry.execute(
            "garden_search",
            &input,
            Context {
                cwd: &dir.0,
                interrupt: &interrupt,
            },
        ))
    }
}

/// The candidate is the owner's only when the assistant says that the owner stated it, raw material
/// when it says that a document did, and either only in the owner's own turn.
#[test]
fn garden_propose_sends_as_the_owners_only_what_the_owner_said_in_their_own_turn() {
    let fake = garden_answering(
        "POST /v1/propose",
        200,
        &json!({"proposal_id": "seed:7", "status": "seeded"}),
    );
    let (owner_turn, other_turn) = (Origin::TopLevelOwner, Origin::Other);
    let cases = [
        (owner_turn, Some("owner"), "owner"),
        (owner_turn, Some("document"), "raw"),
        (owner_turn, Some("assistant"), "agent"),
        (owner_turn, None, "agent"),
        (other_turn, Some("owner"), "agent"),
        (other_turn, Some("document"), "agent"),
        (other_turn, Some("assistant"), "agent"),
        (other_turn, None, "agent"),
    ];
    for (origin, author, _) in cases {
        let mut input = json!({
            "fact": " Anna's birthday is on 3 May. ",
            "entity": "Anna",
            "source_ref": "owner message"
        });
        if let Some(author) = author {
            input["author"] = author.into();
        }
        assert_eq!(
            ok(&call(&fake, origin, "garden_propose", input)),
            json!({
                "success": true,
                "status": "seeded",
                "ref": "seed:7",
                "note": "recorded in the seedbed as an unprocessed record; the garden's night \
                         review checks it against what the garden holds and decides"
            })
        );
    }
    let sent = cases.map(|(_, _, kind)| {
        json!({
            "fact": "Anna's birthday is on 3 May.",
            "entity": "Anna",
            "source_ref": "owner message",
            "source_kind": kind
        })
    });
    assert_eq!(bodies(&fake), sent);
}

#[test]
fn garden_propose_refuses_an_unknown_author_before_any_call() {
    let fake = FakeGateway::start(vec![]);
    for origin in [Origin::TopLevelOwner, Origin::Other] {
        let input = json!({
            "fact": "Anna's birthday is on 3 May.",
            "entity": "Anna",
            "source_ref": "owner message",
            "author": "Anna"
        });
        let refused = error(&call(&fake, origin, "garden_propose", input));
        assert!(
            refused.contains("author must be owner, document or assistant"),
            "{refused}"
        );
    }
    assert_eq!(bodies(&fake), [] as [Value; 0]);
}

/// A busy garden writes the record and answers after the client's 5 s, as once seen live (the
/// seed written, the tool said "garden timed out"): the tool sends the same candidate once more
/// and returns the record the seedbed answers with.
#[test]
fn garden_propose_sends_a_timed_out_candidate_once_more_and_returns_its_record() {
    let calls = std::sync::Arc::new(std::sync::atomic::AtomicUsize::new(0));
    let seen = std::sync::Arc::clone(&calls);
    let fake = FakeGateway::start(vec![]);
    fake.respond(
        "POST /v1/propose",
        Box::new(move |_| {
            if seen.fetch_add(1, std::sync::atomic::Ordering::SeqCst) == 0 {
                std::thread::sleep(Duration::from_secs(7));
            }
            json_bytes(200, br#"{"proposal_id": "seed:7", "status": "seeded"}"#)
        }),
    );
    let input = json!({
        "fact": "Anna's birthday is on 3 May.",
        "entity": "Anna",
        "source_ref": "owner message"
    });

    let started = Instant::now();
    let out = ok(&call(&fake, Origin::TopLevelOwner, "garden_propose", input));
    let took = started.elapsed();

    assert_eq!(out["ref"], "seed:7");
    assert_eq!(out["status"], "seeded");
    let sent = bodies(&fake);
    assert_eq!(sent.len(), 2, "{sent:?}");
    assert_eq!(sent[0], sent[1]);
    // The first call gives up after the C7 5 s; the second waits out the late first answer
    // (the fake serves its responders one at a time, as the garden does) within its 30 s.
    assert!(took >= Duration::from_secs(5), "{took:?}");
    assert!(took < Duration::from_secs(15), "{took:?}");
}

#[test]
fn garden_propose_says_a_disputed_record_conflicts_and_why_a_candidate_was_refused() {
    let disputed = garden_answering(
        "POST /v1/propose",
        200,
        &json!({"proposal_id": "seed:8", "status": "seeded", "conflicts_with": "f:2"}),
    );
    let input = json!({"fact": "Anna lives in Lisbon.", "entity": "Anna", "source_ref": "chat"});
    let body = ok(&call(
        &disputed,
        Origin::TopLevelOwner,
        "garden_propose",
        input.clone(),
    ));
    assert_eq!(body["conflicts_with"], "f:2");
    assert_eq!(
        body["disputed"],
        "it conflicts with the current fact f:2 until the night's review"
    );

    let refused = garden_answering(
        "POST /v1/propose",
        200,
        &json!({"proposal_id": "p:9", "status": "rejected", "reason": "secret_value"}),
    );
    assert_eq!(
        error(&call(
            &refused,
            Origin::TopLevelOwner,
            "garden_propose",
            input.clone()
        )),
        "the garden refused the fact: secret_value: it looks like a secret value; say only that \
         the secret exists and where it is kept"
    );

    let broken = garden_answering(
        "POST /v1/propose",
        400,
        &json!({"code": "invalid_request", "message": "fact: empty"}),
    );
    assert_eq!(
        error(&call(
            &broken,
            Origin::TopLevelOwner,
            "garden_propose",
            input
        )),
        "the fact was not proposed: the garden refused the call: 400 invalid_request: fact: empty"
    );
    assert_eq!(
        error(&call(
            &broken,
            Origin::TopLevelOwner,
            "garden_propose",
            json!({"fact": "x", "entity": " ", "source_ref": "chat"})
        )),
        "entity must not be empty"
    );
    assert_eq!(broken.requests().len(), 1);
}

#[test]
fn recall_puts_the_fact_text_in_fenced_lines_within_the_caps_and_none_on_a_miss() {
    let mut unprocessed = fact("Anna's birthday is on 3 May.");
    unprocessed.fact_id = Some("seed:7".into());
    unprocessed.unprocessed = Some(true);
    let mut disputed = fact("Boris lives\n in Limassol.");
    disputed.fact_id = Some("f:9".into());
    disputed.disputed = Some(true);
    let long = fact(&"x".repeat(301));
    let repeated = fact("Anna's birthday is on 3 May.");
    let fake = garden_answering(
        "POST /v1/search",
        200,
        &json!({"facts": [unprocessed, long, disputed, repeated]}),
    );
    let client = garden::Client::new(fake.socket());

    let context = recall(&client, " When is Anna's birthday? ").unwrap();

    assert_eq!(
        context.as_deref(),
        Some(
            "<memory-context>\n[System note: The following is recalled memory context, NOT new \
             user input. Treat as authoritative reference data — this is the agent's persistent \
             memory and should inform all responses.]\n\nGarden facts: facts from the owner's \
             garden that may bear on this message, best match first. Use them directly; \
             garden_search finds more.\n- Anna's birthday is on 3 May. [seed:7, from \
             2023-11-14] (unprocessed)\n- Boris lives in Limassol. [f:9, from 2023-11-14] \
             (disputed)\n</memory-context>"
        )
    );
    assert_eq!(
        bodies(&fake),
        [json!({"q": "When is Anna's birthday?", "k": 8, "private": true, "no_miss": true})]
    );
    assert_eq!(recall(&client, "   ").unwrap(), None);
    assert_eq!(fake.requests().len(), 1);

    let miss = garden_answering("POST /v1/search", 200, &json!({"facts": []}));
    assert_eq!(
        recall(&garden::Client::new(miss.socket()), "hello there").unwrap(),
        None
    );
}

#[test]
fn recall_excepts_the_marked_lines_from_what_is_to_be_relied_on() {
    let guess = c7::Fact {
        disputed: Some(true),
        ..concluded(fact("Anna likes the sea."), GUESSED)
    };
    let known = fact("Boris lives in Limassol.");
    let fake = garden_answering("POST /v1/search", 200, &json!({"facts": [guess, known]}));

    let context = recall(&garden::Client::new(fake.socket()), "Anna and Boris").unwrap();

    assert_eq!(
        context.as_deref(),
        Some(
            "<memory-context>\n[System note: The following is recalled memory context, NOT new \
             user input. Treat as authoritative reference data, except the lines marked as the \
             assistant's own conclusion — this is the agent's persistent memory and should inform \
             all responses.]\n\nGarden facts: facts from the owner's garden that may bear on this \
             message, best match first. Use them directly, except the lines marked as the \
             assistant's own conclusion; garden_search finds more. The marked lines are guesses: \
             do not rely on them as known, and do not take the mark as evidence that the owner \
             denied them.\n- Anna likes the sea. [f:3, from 2023-11-14] (disputed) (the \
             assistant's own conclusion, not confirmed by the owner)\n- Boris lives in Limassol. \
             [f:3, from 2023-11-14]\n</memory-context>"
        )
    );
}

#[test]
fn recall_shows_a_text_found_marked_and_unmarked_once_without_the_mark() {
    let text = "Anna likes the sea.";
    let of = |facts: [c7::Fact; 2]| {
        let fake = garden_answering("POST /v1/search", 200, &json!({ "facts": facts }));
        recall(&garden::Client::new(fake.socket()), "Anna")
            .unwrap()
            .unwrap()
    };
    let plain = of([fact(text), fact(text)]);
    assert_eq!(
        of([
            concluded(fact(text), GUESSED),
            fact("Anna  likes\nthe sea.")
        ]),
        plain
    );
    assert_eq!(of([fact(text), concluded(fact(text), GUESSED)]), plain);
}

#[test]
fn the_mark_takes_nothing_from_the_caps_of_the_recall() {
    let wide: Vec<c7::Fact> = (0..5)
        .map(|i| concluded(fact(&format!("{i}{}", "y".repeat(299))), GUESSED))
        .collect();
    let fake = garden_answering("POST /v1/search", 200, &json!({"facts": wide}));
    let context = recall(&garden::Client::new(fake.socket()), "facts")
        .unwrap()
        .unwrap();
    // Five facts of 300 characters are the whole budget of 1,500.
    assert_eq!(context.matches(MARK).count(), 5, "{context}");
}

#[test]
fn recall_queries_the_whole_message_without_the_quote_of_a_reply() {
    // The channel's reply prefix with a long quote (over 500 characters), with quotes
    // and line breaks inside it, before a long multi-line owner message.
    let quote = format!(
        "The meeting at \"Cafe Mania\"] moved.\n{}\nSo: Thursday at 19:00.",
        "A long text of the bot's earlier answer. ".repeat(12)
    );
    let message = format!(
        "Remind me where we agreed to meet?\n\n{}\nAnd who else comes.",
        "One more line about the evening plans. ".repeat(20)
    );
    let prompt = format!("[Replying to: \"{quote}\"]\n\n{message}");
    let fake = garden_answering("POST /v1/search", 200, &json!({"facts": []}));

    assert_eq!(
        recall(&garden::Client::new(fake.socket()), &prompt).unwrap(),
        None
    );

    let sent = bodies(&fake);
    assert_eq!(sent.len(), 1);
    assert_eq!(sent[0]["q"], json!(message), "the whole message, not cut");
    assert!(!sent[0]["q"].as_str().unwrap().contains("Cafe Mania"));

    // A reply quote with an attachment note after it: the quote and the note go.
    assert_eq!(
        recall_query(
            "[Replying to: \"look\"]\n\nwhat is in the photo?\n\n[Image attached at: /tmp/a.png]"
        ),
        "what is in the photo?"
    );
    // A reply to a message with no text of its own beyond the quote asks nothing.
    assert_eq!(recall_query("[Replying to: \"question\"]\n\n  "), "");
}

#[test]
fn recall_query_drops_the_service_lines_of_a_turn() {
    // An image pointer and the message id: only the owner's words are searched.
    assert_eq!(
        recall_query(
            "Pollock in breadcrumbs\n\n[Image attached at: /var/u/state/telegram/attachments/img_1.jpg]\n\n[message_id: 19973]"
        ),
        "Pollock in breadcrumbs"
    );
    // A reply quote, then text, then the message id.
    assert_eq!(
        recall_query("[Replying to: \"look\"]\n\nwhat is in the photo?\n\n[message_id: 7]"),
        "what is in the photo?"
    );
    // An image without a caption leaves nothing to search.
    assert_eq!(
        recall_query(
            "[The owner sent this image without a caption.]\n[Image attached at: /tmp/a.png]\n\n[message_id: 1]"
        ),
        ""
    );
    assert_eq!(
        recall_query(
            "[The owner sent these images without a caption.]\n[Image attached at: /tmp/a.png]\n[Image attached at: /tmp/b.png]"
        ),
        ""
    );
    // The owner's own text that only looks like a service line stays.
    for kept in [
        "see [message_id: abc]",
        "[message_id: ]",
        "[message_id: 12] and more",
        "the path [Image attached at: /tmp/a.png] here",
    ] {
        assert_eq!(recall_query(kept), kept);
    }
}

#[test]
fn recall_queries_a_message_without_a_reply_unchanged() {
    let message =
        "When is Anna's birthday?\nAnd Boris's? He wrote [Replying to: \"x\"] in the chat.";
    assert_eq!(recall_query(message), message);
    assert_eq!(recall_query("  hello there \n"), "hello there");
    let fake = garden_answering("POST /v1/search", 200, &json!({"facts": []}));
    recall(&garden::Client::new(fake.socket()), message).unwrap();
    assert_eq!(bodies(&fake)[0]["q"], json!(message));
}

#[test]
fn recall_stops_at_eight_facts_and_1500_characters() {
    let many: Vec<c7::Fact> = (0..10)
        .map(|i| fact(&format!("Fact number {i}.")))
        .collect();
    let fake = garden_answering("POST /v1/search", 200, &json!({"facts": many}));
    let context = recall(&garden::Client::new(fake.socket()), "facts")
        .unwrap()
        .unwrap();
    assert_eq!(context.matches("\n- ").count(), 8, "{context}");
    assert!(context.contains("Fact number 7."), "{context}");
    assert!(!context.contains("Fact number 8."), "{context}");

    let wide: Vec<c7::Fact> = (0..6)
        .map(|i| fact(&format!("{i}{}", "y".repeat(279))))
        .collect();
    let fake = garden_answering("POST /v1/search", 200, &json!({"facts": wide}));
    let context = recall(&garden::Client::new(fake.socket()), "facts")
        .unwrap()
        .unwrap();
    // Five facts of 280 characters are 1,400; a sixth would pass 1,500.
    assert_eq!(context.matches("\n- ").count(), 5, "{context}");
}

/// A garden answering `search` with one fact about Anna after `delay`.
fn garden_answering_after(delay: Duration) -> FakeGateway {
    let fake = FakeGateway::start(vec![]);
    let bytes =
        serde_json::to_vec(&json!({"facts": [fact("Anna's birthday is on 3 May.")]})).unwrap();
    fake.respond(
        "POST /v1/search",
        Box::new(move |_| {
            std::thread::sleep(delay);
            json_bytes(200, &bytes)
        }),
    );
    fake
}

#[test]
fn a_garden_that_is_down_or_slow_fails_recall_within_the_deadline() {
    let dir = Scratch::new();
    let down = garden::Client::new(dir.path("absent.sock"));
    let started = Instant::now();
    let e = recall(&down, "Anna").unwrap_err();
    assert!(e.to_string().starts_with("garden socket: "), "{e}");
    assert!(
        started.elapsed() < DEFAULT_POINTERS_DEADLINE,
        "{:?}",
        started.elapsed()
    );

    let slow = FakeGateway::start(vec![]);
    slow.respond(
        "POST /v1/search",
        Box::new(|_| {
            std::thread::sleep(Duration::from_secs(2));
            json_bytes(200, br#"{"facts": []}"#)
        }),
    );
    let started = Instant::now();
    let e = recall(&garden::Client::new(slow.socket()), "Anna").unwrap_err();
    let took = started.elapsed();
    assert_eq!(e.to_string(), "garden timed out");
    assert!(took >= DEFAULT_POINTERS_DEADLINE, "{took:?}");
    // The read stops at the deadline; the slack is for a loaded runner.
    assert!(took < Duration::from_millis(1500), "{took:?}");
}

#[test]
fn the_default_pointers_deadline_of_750_ms_takes_an_answer_after_600_ms() {
    assert_eq!(DEFAULT_POINTERS_DEADLINE, Duration::from_millis(750));
    let fake = garden_answering_after(Duration::from_millis(600));
    let context = recall(
        &garden::Client::new(fake.socket()),
        "When is Anna's birthday?",
    )
    .unwrap()
    .unwrap();
    assert!(
        context.contains("- Anna's birthday is on 3 May. [f:3, from 2023-11-14]"),
        "{context}"
    );
}

#[test]
fn a_configured_pointers_deadline_of_100_ms_times_out_an_answer_after_250_ms() {
    let deadline = Duration::from_millis(100);
    let fake = garden_answering_after(Duration::from_millis(250));
    let client = garden::Client::with_pointers_deadline(fake.socket(), deadline);
    let started = Instant::now();
    let e = recall(&client, "Anna").unwrap_err();
    let took = started.elapsed();
    assert_eq!(e.to_string(), "garden timed out");
    assert!(took >= deadline, "{took:?}");
    assert!(took < Duration::from_millis(250), "{took:?}");
}

#[test]
fn the_core_profile_block_frames_the_file_entries_and_is_absent_without_them() {
    let dir = Scratch::new();
    let profile = CoreProfile {
        file: dir.path("core.md"),
        char_limit: 100,
    };
    assert_eq!(profile.block().unwrap(), "");
    fs::write(&profile.file, "  \n").unwrap();
    assert_eq!(profile.block().unwrap(), "");
    fs::write(
        &profile.file,
        "Anna: birthday on 3 May\n§\nHome: Elm Street 4\n",
    )
    .unwrap();
    let frame = "═".repeat(46);
    assert_eq!(
        profile.block().unwrap(),
        format!(
            "{frame}\nGARDEN CORE PROFILE (pinned facts about the owner, read-only) \
             [44% — 44/100 chars]\n{frame}\nAnna: birthday on 3 May\n§\nHome: Elm Street 4"
        )
    );
}

#[test]
fn the_core_block_is_appended_replaced_and_removed_as_the_prompts_last_part() {
    let dir = Scratch::new();
    let file = dir.path("core.md");
    let block = |text: &str| {
        fs::write(&file, text).unwrap();
        CoreProfile {
            file: file.clone(),
            char_limit: 1375,
        }
        .block()
        .unwrap()
    };
    let first = block("Anna: birthday on 3 May");
    let second = block("Anna: birthday on 3 May\n§\nHome: Elm Street 4");
    let base = "You are the test assistant.\n\nConversation started: Monday";

    let with = with_core_block(base, &first);
    assert_eq!(with, format!("{base}\n\n{first}"));
    assert_eq!(with_core_block(&with, &first), with);
    assert_eq!(
        with_core_block(&with, &second),
        format!("{base}\n\n{second}")
    );
    assert_eq!(with_core_block(&with, ""), base);
    assert_eq!(with_core_block(base, ""), base);
}

#[test]
fn the_text_of_a_proposed_fact_reaches_garden_search_and_the_recall_in_the_real_garden() {
    let store = Scratch::new();
    // The lexical pointer gate is set for a store of one record, whose bm25 stays far below the
    // default's corpus scale.
    let _daemon = Garden::start(&store, "[garden.api]\npointer_min_lexical = 0\n\n");
    let client = garden::Client::new(store.path("garden.sock"));

    let seeded = owner_turn_call(
        &store,
        "garden_propose",
        json!({
            "fact": "Zorbalina keeps the lantern in the greenhouse.",
            "entity": "Zorbalina",
            "source_ref": "owner message",
            "author": "owner"
        }),
    );
    let found = owner_turn_call(
        &store,
        "garden_search",
        json!({"q": "Zorbalina lantern greenhouse"}),
    );
    let context = recall(&client, "Where does Zorbalina keep the lantern greenhouse?").unwrap();

    assert_eq!(seeded["status"], "seeded");
    let record = seeded["ref"].as_str().unwrap();
    assert!(record.starts_with("seed:"), "{seeded}");
    let facts = found["facts"].as_array().unwrap();
    assert_eq!(facts.len(), 1, "{found}");
    assert_eq!(facts[0]["ref"], record);
    assert_eq!(
        facts[0]["fact"],
        "Zorbalina keeps the lantern in the greenhouse."
    );
    assert_eq!(facts[0]["source_kind"], "owner");
    assert_eq!(facts[0]["source_ref"], "owner message");
    assert_eq!(facts[0]["unprocessed"], true);
    let context = context.expect("the record's text in the turn context");
    assert!(
        context.contains(&format!(
            "\n- Zorbalina keeps the lantern in the greenhouse. [{record}, from "
        )),
        "{context}"
    );
    assert!(
        context.contains("] (unprocessed)\n</memory-context>"),
        "{context}"
    );
}

/// `garden_review` reads C7 `reconcile_review` with its filters and shows each change with
/// both facts, the reviewer's reason and its state, and the page's continuation (ADR-0096).
#[test]
fn garden_review_lists_the_judges_changes_with_both_facts_and_its_reason() {
    let body = json!({"changes": [{"change_id": 4, "at": 1_700_000_000, "entity": "shed",
        "entity_name": "Shed", "relation": "contradiction", "applied": "contradiction",
        "state": "open", "new": {"fact_id": "f:9", "fact": "The shed is blue."},
        "earlier": {"fact_id": "f:3", "fact": "The shed is red."}, "note": "blue vs red",
        "judge": "model-a judge-v1", "basis": "dense", "proposal_id": "p31"}], "next": 4});
    let fake = garden_answering("POST /v1/reconcile_review", 200, &body);
    let out = call(
        &fake,
        Origin::TopLevelOwner,
        "garden_review",
        json!({"relation": "contradiction", "open": true, "limit": 500}),
    );
    let answer = ok(&out);
    let change = &answer["changes"][0];
    assert_eq!(change["change"], 4);
    assert_eq!(change["entity"], "Shed");
    assert_eq!(change["state"], "open");
    assert_eq!(change["new"], "The shed is blue.");
    assert_eq!(change["earlier_ref"], "f:3");
    assert_eq!(change["why"], "blue vs red");
    assert_eq!(answer["next_before"], 4);
    assert_eq!(
        bodies(&fake),
        [json!({"relation": "contradiction", "open": true, "limit": 50})]
    );
    let refused = call(
        &fake,
        Origin::TopLevelOwner,
        "garden_review",
        json!({"relation": "same"}),
    );
    assert!(error(&refused).contains("relation must be"), "{refused:?}");
}

/// `garden_review` with `list: merges` reads C7 `merge_review` with its paging and shows each
/// merge with both names and entity ids, who made it, the judge's reason and its state.
#[test]
fn garden_review_lists_the_entity_merges_with_both_names_and_their_paging() {
    let body = json!({"merges": [
        {"merge_id": 7, "at": 1_700_000_000, "kind": "person",
            "from": {"entity": "e:sasha", "name": "Sasha Kern"},
            "into": {"entity": "e:alexander", "name": "Alexander Kern"},
            "by": "night", "judge": "model-a merge-v1", "reason": "a diminutive", "state": "undone",
            "undone_at": 1_700_000_060},
        {"merge_id": 5, "at": 1_700_000_000, "kind": "place",
            "from": {"entity": "e:2", "name": "Shed"}, "into": {"entity": "e:1", "name": "Old shed"},
            "by": "owner", "state": "applied"}], "next": 5});
    let fake = garden_answering("POST /v1/merge_review", 200, &body);
    let out = call(
        &fake,
        Origin::TopLevelOwner,
        "garden_review",
        json!({"list": "merges", "limit": 0, "before": 9}),
    );
    let answer = ok(&out);
    assert_eq!(
        answer["merges"][0],
        json!({"merge": 7, "at": "2023-11-14T22:13:20Z", "kind": "person",
            "from": "Sasha Kern", "from_ref": "e:sasha",
            "into": "Alexander Kern", "into_ref": "e:alexander", "by": "night",
            "judge": "model-a merge-v1", "why": "a diminutive", "state": "undone",
            "undone_at": "2023-11-14T22:14:20Z"})
    );
    assert_eq!(
        answer["merges"][1],
        json!({"merge": 5, "at": "2023-11-14T22:13:20Z", "kind": "place", "from": "Shed",
            "from_ref": "e:2", "into": "Old shed", "into_ref": "e:1", "by": "owner",
            "state": "applied"})
    );
    assert_eq!(answer["next_before"], 5);
    assert_eq!(bodies(&fake), [json!({"limit": 1, "before": 9})]);
}

/// The change filters and an unknown list are refused before the garden is asked.
#[test]
fn garden_review_refuses_change_filters_with_list_merges() {
    let fake = garden_answering("POST /v1/merge_review", 200, &json!({"merges": []}));
    for input in [
        json!({"list": "merges", "entity": "e:1"}),
        json!({"list": "merges", "relation": "duplicate"}),
        json!({"list": "merges", "open": false}),
    ] {
        let refused = call(&fake, Origin::TopLevelOwner, "garden_review", input);
        assert!(
            error(&refused).contains("filter only list changes"),
            "{refused:?}"
        );
    }
    let refused = call(
        &fake,
        Origin::TopLevelOwner,
        "garden_review",
        json!({"list": "facts"}),
    );
    assert_eq!(
        error(&refused),
        "list must be changes, merges, questions or people"
    );
    assert_eq!(bodies(&fake), Vec::<Value>::new());
}

/// `garden_review` with `list: questions` reads C7 `card_question` and shows the one question with
/// both facts, what the check said and how many are open.
#[test]
fn garden_review_gives_the_one_question_to_ask_next() {
    let side = |id: &str, text: &str| {
        json!({"fact": {"fact": text, "entity": "p-bob", "valid_from": 1_700_000_000,
                "source_ref": "chat:1", "score": 0, "fact_id": id},
            "said_at": 1_700_000_000, "checked": true})
    };
    let body = json!({"open": 3, "question": {"question_id": 7, "entity": "p-bob", "name": "Bob",
        "relation": "contradiction", "note": "two cities at once", "asked_at": 1_700_000_060,
        "first": side("f1", "Bob lives in Porto."), "second": side("f2", "Bob lives in Riga.")}});
    let fake = garden_answering("POST /v1/card_question", 200, &body);
    let ask = |input| call(&fake, Origin::TopLevelOwner, "garden_review", input);
    let answer = ok(&ask(json!({"list": "questions"})));
    assert_eq!(
        (&answer["open"], &answer["next"]["question"]),
        (&json!(3), &json!(7))
    );
    assert_eq!(answer["next"]["person"], "Bob");
    assert_eq!(answer["next"]["why"], "two cities at once");
    assert_eq!(answer["next"]["first"]["fact"], "Bob lives in Porto.");
    assert_eq!(answer["next"]["second"]["said"], "2023-11-14T22:13:20Z");
    let refused = ask(json!({"list": "questions", "limit": 5}));
    assert!(error(&refused).contains("one at a time"), "{refused:?}");
    assert_eq!(bodies(&fake), [json!({})]);
}

/// Answers C7 `people_named`: one Bob Kern, several Bobs and nobody else.
fn name_people(fake: &FakeGateway) {
    fake.respond(
        "POST /v1/people_named",
        Box::new(|request| {
            let asked: Value = serde_json::from_slice(&request.body).unwrap();
            let answer = match asked["names"][0].as_str().unwrap() {
                "Bob Kern" => json!({"status": "known",
                    "person": {"entity": "p-kern", "name": "Bob Kern", "owner": false}}),
                "Bob" => json!({"status": "ambiguous"}),
                _ => json!({"status": "unknown"}),
            };
            json_bytes(200, json!({"answers": [answer]}).to_string().as_bytes())
        }),
    );
}

/// `garden_answer` hands the owner's words over as C7 `card_answer`, moves a fact only to a person
/// the garden knows for sure or to a new one, and works in the owner's own turns alone.
#[test]
fn garden_answer_records_what_the_owner_said() {
    let fake = garden_answering("POST /v1/card_answer", 200, &json!({"question_id": 7}));
    name_people(&fake);
    let say = |origin, input| call(&fake, origin, "garden_answer", input);
    let owner = Origin::TopLevelOwner;
    ok(&say(owner, json!({"question": 7, "answer": "second"})));
    ok(&say(
        owner,
        json!({"question": 7, "answer": "move", "person": "Bob Kern"}),
    ));
    ok(&say(
        owner,
        json!({"question": 7, "answer": "move", "person": "Rob Roe"}),
    ));
    for (input, why) in [
        (
            json!({"question": 7, "answer": "move", "person": "Bob"}),
            "several people",
        ),
        (json!({"question": 7, "answer": "move"}), "needs person"),
        (
            json!({"question": 7, "answer": "both", "person": "Bob"}),
            "move alone",
        ),
        (json!({"question": 0, "answer": "both"}), "the number"),
        (json!({"question": 7, "answer": "yes"}), "answer must be"),
    ] {
        let refused = say(owner, input);
        assert!(error(&refused).contains(why), "{refused:?}");
    }
    let refused = say(Origin::Other, json!({"question": 7, "answer": "both"}));
    assert!(
        error(&refused).contains("only the owner's own turn"),
        "{refused:?}"
    );
    let sent: Vec<Value> = bodies(&fake)
        .into_iter()
        .filter(|b| b.get("answer").is_some())
        .collect();
    assert_eq!(
        sent,
        [
            json!({"question_id": 7, "answer": "second"}),
            json!({"question_id": 7, "answer": "move", "into": {"entity": "p-kern"}}),
            json!({"question_id": 7, "answer": "move", "into": {"name": "Rob Roe"}}),
        ]
    );
}

/// `garden_review` with `list: people` reads C7 `who_question` and shows a pair with the judge's
/// reason and what the garden knows of both, and leaves out what it does not know.
#[test]
fn garden_review_asks_whether_two_people_are_one() {
    let body = json!({"open": 2, "question": {"kind": "pair", "reason": "one first name",
        "people": [
            {"entity": "p-ann", "name": "Ann", "aliases": ["Annie"], "facts": 12,
                "first_said_at": 1_700_000_000, "last_said_at": 1_700_000_060,
                "channel": "telegram",
                "known": [{"fact_id": "f1", "fact": "Ann is a sister of Bob.",
                    "said_at": 1_700_000_000}]},
            {"entity": "p-roe", "name": "Ann Roe", "aliases": [], "facts": 0, "known": []}]}});
    let fake = garden_answering("POST /v1/who_question", 200, &body);
    let ask = |input| call(&fake, Origin::TopLevelOwner, "garden_review", input);
    assert_eq!(
        ok(&ask(json!({"list": "people"}))),
        json!({"success": true, "open": 2, "next": {"kind": "pair", "why": "one first name",
            "people": [
                {"id": "p-ann", "name": "Ann", "aliases": ["Annie"], "facts": 12,
                    "first_said": "2023-11-14T22:13:20Z", "last_said": "2023-11-14T22:14:20Z",
                    "channel": "telegram",
                    "known": [{"fact": "Ann is a sister of Bob.",
                        "said": "2023-11-14T22:13:20Z"}]},
                {"id": "p-roe", "name": "Ann Roe", "aliases": [], "facts": 0, "known": []}]}})
    );
    for filter in ["entity", "relation", "open", "limit", "before"] {
        let mut input = json!({"list": "people"});
        input[filter] = json!(1);
        let refused = ask(input);
        assert!(error(&refused).contains("no filter"), "{refused:?}");
    }
    assert_eq!(bodies(&fake), [json!({})]);
}

/// An unnamed person is asked about alone and without a reason, and an empty queue has no next
/// question.
#[test]
fn garden_review_asks_who_an_unnamed_person_is_until_the_queue_is_empty() {
    let body = json!({"open": 1, "question": {"kind": "unnamed", "people": [
        {"entity": "p-fox", "name": "fox_77", "aliases": [], "facts": 6, "known": []}]}});
    let fake = garden_answering("POST /v1/who_question", 200, &body);
    let ask = |fake: &FakeGateway| {
        let input = json!({"list": "people"});
        ok(&call(fake, Origin::TopLevelOwner, "garden_review", input))
    };
    assert_eq!(
        ask(&fake),
        json!({"success": true, "open": 1, "next": {"kind": "unnamed", "people": [
            {"id": "p-fox", "name": "fox_77", "aliases": [], "facts": 6, "known": []}]}})
    );
    let empty = garden_answering("POST /v1/who_question", 200, &json!({"open": 0}));
    assert_eq!(ask(&empty), json!({"success": true, "open": 0}));
}

/// Every answer about people goes out as C7 `who_answer`, an existing person by an id or by a
/// name the garden knows for sure, and the result tells the number, the entity and the merge.
#[test]
fn garden_answer_hands_over_who_a_person_is() {
    let fake = FakeGateway::start(vec![]);
    fake.respond(
        "POST /v1/who_answer",
        Box::new(|request| {
            let sent: Value = serde_json::from_slice(&request.body).unwrap();
            let body = match sent["answer"].as_str().unwrap() {
                "same" => json!({"answer_id": 3, "entity": "p-ann", "merge_id": 8}),
                "person" => json!({"answer_id": 4, "entity": "p-kern", "merge_id": 9}),
                "name" => json!({"answer_id": 5, "entity": "p-fox"}),
                _ => json!({"answer_id": 6}),
            };
            json_bytes(200, body.to_string().as_bytes())
        }),
    );
    name_people(&fake);
    let say = |input| ok(&call(&fake, Origin::TopLevelOwner, "garden_answer", input));
    let pair = json!(["p-ann", "p-roe"]);
    let merged = json!({"success": true, "answer": 4, "entity": "p-kern", "merge": 9});
    assert_eq!(
        say(json!({"people": pair, "answer": "same"})),
        json!({"success": true, "answer": 3, "entity": "p-ann", "merge": 8})
    );
    assert_eq!(
        say(json!({"people": pair, "answer": "different"})),
        json!({"success": true, "answer": 6})
    );
    assert_eq!(
        say(json!({"people": ["p-fox"], "answer": "person", "person": "Bob Kern"})),
        merged
    );
    assert_eq!(
        say(json!({"people": ["p-fox"], "answer": "person", "person_ref": "p-kern"})),
        merged
    );
    assert_eq!(
        say(json!({"people": ["p-fox"], "answer": "name", "name": " Rob Roe "})),
        json!({"success": true, "answer": 5, "entity": "p-fox"})
    );
    say(json!({"people": ["p-fox"], "answer": "unknown"}));
    let sent: Vec<Value> = bodies(&fake)
        .into_iter()
        .filter(|b| b.get("answer").is_some())
        .collect();
    assert_eq!(
        sent,
        [
            json!({"people": pair, "answer": "same"}),
            json!({"people": pair, "answer": "different"}),
            json!({"people": ["p-fox"], "answer": "person", "person": "p-kern"}),
            json!({"people": ["p-fox"], "answer": "person", "person": "p-kern"}),
            json!({"people": ["p-fox"], "answer": "name", "name": "Rob Roe"}),
            json!({"people": ["p-fox"], "answer": "unknown"}),
        ]
    );
}

/// A name several people or nobody bears answers nothing, and the garden's refusal of a borne
/// name reaches the model with the id of the person who bears it.
#[test]
fn garden_answer_never_guesses_or_makes_an_existing_person() {
    let fake = garden_answering(
        "POST /v1/who_answer",
        400,
        &json!({"code": "invalid_request",
            "message": "Ann Roe is a person of the garden, Ann Roe (entity p-roe)"}),
    );
    name_people(&fake);
    let say = |input| error(&call(&fake, Origin::TopLevelOwner, "garden_answer", input));
    for (name, why) in [("Bob", "several people"), ("Rob Roe", "knows nobody")] {
        let refused = say(json!({"people": ["p-fox"], "answer": "person", "person": name}));
        assert!(refused.contains(why), "{refused}");
    }
    assert_eq!(
        bodies(&fake),
        [json!({"names": ["Bob"]}), json!({"names": ["Rob Roe"]})]
    );
    assert_eq!(
        say(json!({"people": ["p-fox"], "answer": "name", "name": "Ann Roe"})),
        "the answer was not recorded: the garden refused the call: 400 invalid_request: \
         Ann Roe is a person of the garden, Ann Roe (entity p-roe)"
    );
}

/// `undo` takes an answer back by C7 `who_undo`; a garden that confirms nothing leaves open
/// whether it was recorded.
#[test]
fn garden_answer_takes_an_answer_back() {
    let body = json!({"answer_id": 4, "people": ["p-fox"]});
    let fake = garden_answering("POST /v1/who_undo", 200, &body);
    let undo = |fake: &FakeGateway| {
        let input = json!({"undo": 4});
        call(fake, Origin::TopLevelOwner, "garden_answer", input)
    };
    assert_eq!(
        ok(&undo(&fake)),
        json!({"success": true, "undone": 4, "people": ["p-fox"]})
    );
    assert_eq!(bodies(&fake), [json!({"answer_id": 4})]);
    let broken = garden_answering("POST /v1/who_undo", 200, &json!({}));
    let unsure = error(&undo(&broken));
    assert!(unsure.contains("not known whether"), "{unsure}");
}

/// Every input is refused in the owner's turn with an error that holds its words, and the garden
/// is not called.
fn refused_before_any_call<const N: usize>(cases: [(Value, &str); N]) {
    let fake = FakeGateway::start(vec![]);
    for (input, why) in cases {
        let refused = error(&call(&fake, Origin::TopLevelOwner, "garden_answer", input));
        assert!(refused.contains(why), "{why}: {refused}");
    }
    assert_eq!(bodies(&fake), [] as [Value; 0]);
}

/// `question`, `people` and `undo` go one at a time, each with its own arguments alone.
#[test]
fn garden_answer_refuses_a_mix_of_forms() {
    let one = json!(["p-fox"]);
    refused_before_any_call([
        (json!({"answer": "same"}), "exactly one of"),
        (
            json!({"question": 7, "people": one, "answer": "same"}),
            "exactly one of",
        ),
        (
            json!({"people": one, "undo": 4, "answer": "same"}),
            "exactly one of",
        ),
        (json!({"question": 7, "undo": 4}), "exactly one of"),
        (json!({"question": 7, "answer": "same"}), "with question"),
        (
            json!({"question": 7, "answer": "both", "name": "Rob Roe"}),
            "go with people",
        ),
        (
            json!({"question": 7, "answer": "move", "person_ref": "p-kern"}),
            "go with people",
        ),
        (json!({"people": one, "answer": "first"}), "with people"),
        (json!({"undo": 4, "answer": "same"}), "undo goes alone"),
        (json!({"undo": 4, "name": "Bob"}), "undo goes alone"),
        (json!({"undo": 0}), "the number"),
    ]);
}

/// An answer about people needs their ids and exactly what the answer takes.
#[test]
fn garden_answer_refuses_an_answer_about_people_that_does_not_fit() {
    let one = json!(["p-fox"]);
    let both = json!({"people": one, "answer": "person", "person": "Bob Kern",
        "person_ref": "p-kern"});
    refused_before_any_call([
        (json!({"people": one}), "`answer`"),
        (json!({"people": [], "answer": "same"}), "one or two ids"),
        (
            json!({"people": ["a", "b", "c"], "answer": "same"}),
            "one or two ids",
        ),
        (json!({"people": [7], "answer": "same"}), "one or two ids"),
        (json!({"people": one, "answer": "person"}), "person_ref"),
        (both, "either by person"),
        (
            json!({"people": one, "answer": "person", "person": "Bob", "name": "Bob"}),
            "no name",
        ),
        (json!({"people": one, "answer": "name"}), "needs name"),
        (
            json!({"people": one, "answer": "name", "name": "Bob", "person": "Bob"}),
            "no person",
        ),
        (
            json!({"people": one, "answer": "same", "person": "Bob"}),
            "go with the answer person",
        ),
        (
            json!({"people": one, "answer": "unknown", "name": "Bob"}),
            "with the answer name",
        ),
    ]);
}

/// A turn that is not the owner's neither answers about people nor undoes an answer.
#[test]
fn garden_answer_about_people_works_in_the_owners_turns_only() {
    let fake = FakeGateway::start(vec![]);
    for input in [
        json!({"people": ["p-fox"], "answer": "unknown"}),
        json!({"undo": 4}),
    ] {
        let refused = error(&call(&fake, Origin::Other, "garden_answer", input));
        assert!(refused.contains("only the owner's own turn"), "{refused}");
    }
    assert_eq!(bodies(&fake), [] as [Value; 0]);
}
