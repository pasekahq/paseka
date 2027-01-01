//! A synthetic ummanu server for product owners on `tests/fake_mcp/`: it takes one bearer token,
//! keeps no session and answers its tools as event streams, with the shapes and the refusals of
//! ummanu's `docs/operations/external-po.md`, from the [`Board`] a test sets and its writes
//! change; and the run of a built program against it. A test crate uses it with
//! `mod fake_gateway; mod fake_mcp; mod fake_ummanu;`.

#![allow(dead_code, reason = "each test crate uses its own part of the fake")]

use std::fs;
use std::path::PathBuf;
use std::process::Command;
use std::sync::{Arc, Mutex};

use paseka_stash::{Secret, Store};
use serde_json::{Value, json};

use crate::fake_gateway::Scratch;
use crate::fake_mcp::{FakeMcp, Reply, Spec};

/// The token the fake takes.
pub(crate) const TOKEN: &str = "synthetic-po-token-5f1c9e";
/// When [`handed`] and `hand_to_owner` hand a card to the owner.
pub(crate) const HANDED_AT: &str = "2030-01-02T04:00:00Z";
/// The items a listing holds when the call names no `limit`.
const DEFAULT_LIMIT: usize = 50;

/// The most characters of a `request_id`.
const MAX_REQUEST_ID: usize = 200;

/// Why a tool refused a call: the code and the message.
type Refused = (&'static str, String);

/// How a tool makes its document from the board and the call's arguments.
#[derive(Clone, Copy)]
enum Tool {
    /// Always answers.
    Listing(fn(&Board, &Value) -> Value),
    /// Answers for the item its `ref` names.
    Lookup(fn(&Board, &Value) -> Result<Value, Refused>),
    /// Takes exactly these arguments besides `request_id`, changes the board and gives the `ref`
    /// of its answer.
    Write(
        &'static [&'static str],
        fn(&mut Board, &Value) -> Result<String, Refused>,
    ),
}

/// Every tool of the fake.
const TOOLS: [(&str, Tool); 12] = [
    ("open_questions", Tool::Listing(open_questions)),
    ("read_card", Tool::Lookup(read_card)),
    ("read_sprint", Tool::Lookup(read_sprint)),
    ("list_sprints", Tool::Listing(list_sprints)),
    ("list_products", Tool::Listing(list_products)),
    (
        "answer_decision",
        Tool::Write(&["ref", "decision", "how_to_verify"], answer_decision),
    ),
    (
        "complete_operation",
        Tool::Write(
            &["ref", "what_was_done", "how_to_verify"],
            complete_operation,
        ),
    ),
    (
        "hand_to_owner",
        Tool::Write(&["ref", "reason"], hand_to_owner),
    ),
    (
        "record_owner_answer",
        Tool::Write(
            &["ref", "handover_event", "quotation", "message_ref"],
            record_owner_answer,
        ),
    ),
    ("comment", Tool::Write(&["ref", "text"], comment)),
    (
        "file_issue",
        Tool::Write(
            &["product", "kind", "priority", "title", "description"],
            file_issue,
        ),
    ),
    (
        "open_sprint",
        Tool::Write(
            &[
                "goal",
                "definition_of_done",
                "product",
                "issues",
                "projects",
            ],
            open_sprint,
        ),
    ),
];

/// One write the board recorded.
#[derive(Debug, Clone)]
pub(crate) struct Written {
    /// The tool that made it.
    pub(crate) tool: String,
    /// Its arguments, `request_id` among them.
    pub(crate) arguments: Value,
    /// What it answered.
    pub(crate) answer: Value,
}

/// What the fake's tools answer from.
#[derive(Debug, Default)]
pub(crate) struct Board {
    /// The active products, each with all its open `issues`; [`product`] makes one.
    pub(crate) products: Vec<Value>,
    /// Every sprint, newest first; [`sprint`] makes one.
    pub(crate) sprints: Vec<Value>,
    /// The items of `open_questions`, the longest wait first; [`question`] makes one.
    pub(crate) questions: Vec<Value>,
    /// The references of the settled cards.
    pub(crate) settled: Vec<String>,
    /// Every write recorded so far; a repeat of one adds nothing.
    pub(crate) written: Vec<Written>,
    /// Whether `po.executor` is not `external`, which refuses every write.
    pub(crate) builtin_po: bool,
    /// The `code` and `message` every call fails with, when set.
    pub(crate) failure: Option<(String, String)>,
}

/// The product `product:<name>` with one project and `issues` open issues.
pub(crate) fn product(name: &str, issues: usize) -> Value {
    let issues: Vec<Value> = (1..=issues)
        .map(|n| {
            json!({"ref": format!("issue:{n}"), "title": format!("Issue {n} of {name}"),
                   "kind": "feature", "priority": "P2"})
        })
        .collect();
    json!({"ref": format!("product:{name}"), "title": name, "projects": [name], "issues": issues})
}

/// The sprint `sprint:<number>` in `status` with one card at work, as `read_sprint` shows it and
/// with its `opened_at`.
pub(crate) fn sprint(number: u64, status: &str) -> Value {
    json!({"ref": format!("sprint:{number}"), "goal": "A customer can pay by card.",
           "status": status, "opened_at": "2030-01-02T03:04:05Z",
           "definition_of_done": {"text": null, "items": [
               {"id": "pay", "text": "A test payment succeeds.", "state": "met",
                "evidence": "shop-7"},
               {"id": "declined", "text": "A declined card shows its reason.", "state": "open",
                "evidence": null}]},
           "progress": {"met": 1, "total": 2, "share": 0.5},
           "budget": {"total": 0, "signal_reached": false, "hard_reached": false},
           "allowed_productions": [], "owner_decisions": [], "current_cards": ["shop-8"],
           "resume": null,
           "cards": [{"ref": "shop-8", "title": "Show why a card was declined", "kind": "code",
                      "state": "in_progress", "archived": false, "dod_item": "declined"}],
           "comments": {"items": [], "left_out": 0}})
}

/// The card `reference` of `kind` in the sprint `sprint`, which waits for the client and touches no
/// production.
pub(crate) fn question(reference: &str, kind: &str, sprint: Option<&str>) -> Value {
    json!({"ref": reference, "kind": kind, "title": "Which provider?", "sprint": sprint,
           "touches_production": "none", "waiting_since": "2030-01-02T03:04:05Z",
           "waits_for": "client", "owner_answer_recorded": false,
           "handover": null, "owner_answer": null})
}

/// The [`question`] `card`, which waits for the owner since [`HANDED_AT`] by the handover `event`.
pub(crate) fn handed(mut card: Value, event: &str) -> Value {
    card["waits_for"] = "owner".into();
    card["owner_answer_recorded"] = false.into();
    card["owner_answer"] = Value::Null;
    card["handover"] = json!({"since": HANDED_AT, "reason": "It is the owner's to decide.",
                              "by": "paseka", "event_id": event});
    card
}

/// The running fake.
pub(crate) struct FakeUmmanu {
    /// The MCP server under it.
    pub(crate) server: FakeMcp,
    /// What it answers from; a change shows at the next call.
    pub(crate) board: Arc<Mutex<Board>>,
}

impl FakeUmmanu {
    /// A fake answering from `board`.
    pub(crate) fn start(board: Board) -> Self {
        let board = Arc::new(Mutex::new(board));
        let listed = TOOLS.map(|(name, _)| json!({"name": name}));
        let mut spec = Spec {
            capabilities: json!({"tools": {}}),
            bearer: Some(TOKEN.to_owned()),
            stateless: true,
            streams: true,
            ..Spec::new(listed.to_vec())
        };
        for (name, tool) in TOOLS {
            let board = Arc::clone(&board);
            let made = move |arguments: &Value| {
                let mut board = board.lock().expect("board");
                if let Some((code, message)) = &board.failure {
                    return failed(code, message);
                }
                let answer = match tool {
                    Tool::Listing(answer) => Ok(answer(&board, arguments)),
                    Tool::Lookup(answer) => answer(&board, arguments),
                    Tool::Write(wanted, change) => {
                        write(&mut board, (name, wanted), change, arguments)
                    }
                };
                match answer {
                    Ok(document) => tool_result(&document, false),
                    Err((code, message)) => failed(code, &message),
                }
            };
            spec = spec.reply(name, Reply::Made(Arc::new(made)));
        }
        Self {
            server: FakeMcp::start(spec),
            board,
        }
    }
}

/// The config tables of ummanu at `url` and of a stash in `dir`, empty until [`save_token`].
pub(crate) fn tables(dir: &Scratch, url: &str) -> String {
    format!(
        "[ummanu]\nurl = \"{url}\"\n[stash]\ndir = \"{}\"\n",
        dir.path("stash").display()
    )
}

/// A `paseka.toml` in `dir` with only the [`tables`] of `url`.
pub(crate) fn config(dir: &Scratch, url: &str) -> PathBuf {
    let path = dir.path("paseka.toml");
    fs::write(&path, tables(dir, url)).expect("write the config");
    path
}

/// Saves `token` in the stash of [`config`] as `/secret` does.
pub(crate) fn save_token(dir: &Scratch, token: &str) {
    let secret = Secret {
        name: "UMMANU_TOKEN".to_owned(),
        comment: String::new(),
        value: token.to_owned(),
    };
    Store::new(dir.path("stash"))
        .put(&secret, 1)
        .expect("put the token");
}

/// Asserts that `line` holds every one of `parts`.
#[track_caller]
pub(crate) fn assert_says(line: &str, parts: &[&str]) {
    for part in parts {
        assert!(line.contains(part), "no {part:?} in {line:?}");
    }
}

/// The exit status, stdout and stderr of a program that ended.
pub(crate) type Exited = (i32, String, String);

/// Runs `command` to its end; neither output may hold [`TOKEN`].
#[track_caller]
pub(crate) fn run_to_end(command: &mut Command) -> Exited {
    let out = command.output().expect("run the command");
    let stdout = String::from_utf8(out.stdout).expect("stdout");
    let stderr = String::from_utf8(out.stderr).expect("stderr");
    assert!(!format!("{stdout}{stderr}").contains(TOKEN));
    (out.status.code().expect("an exit status"), stdout, stderr)
}

/// The one line on stderr of a program that has to exit `wanted` with an empty stdout.
#[track_caller]
pub(crate) fn assert_refused((code, stdout, stderr): Exited, wanted: i32) -> String {
    assert_eq!((code, stdout.as_str()), (wanted, ""), "{stderr}");
    assert_eq!(stderr.lines().count(), 1, "{stderr}");
    stderr
}

/// The stdout of a program that has to exit 0 with an empty stderr.
#[track_caller]
pub(crate) fn assert_passed((code, stdout, stderr): Exited) -> String {
    assert_eq!((code, stderr.as_str()), (0, ""), "{stdout}");
    stdout
}

/// The tool error `code` with `message`.
fn failed(code: &str, message: &str) -> Value {
    tool_result(&json!({"code": code, "message": message}), true)
}

/// The result of a tool call that answers `document`.
fn tool_result(document: &Value, is_error: bool) -> Value {
    json!({
        "content": [{"type": "text", "text": document.to_string()}],
        "structuredContent": document,
        "isError": is_error,
    })
}

fn open_questions(board: &Board, _: &Value) -> Value {
    let mut questions = board.questions.clone();
    for card in questions.iter_mut().filter_map(Value::as_object_mut) {
        card.remove("handover");
        card.remove("owner_answer");
    }
    json!({"questions": questions})
}

fn list_sprints(board: &Board, arguments: &Value) -> Value {
    let status = arguments["status"].as_str().unwrap_or("open");
    let listed: Vec<Value> = board
        .sprints
        .iter()
        .filter(|sprint| status == "all" || sprint["status"] == status)
        .map(|sprint| {
            json!({"ref": sprint["ref"], "goal": sprint["goal"], "status": sprint["status"],
                   "opened_at": sprint["opened_at"], "progress": sprint["progress"]})
        })
        .collect();
    let (sprints, left_out) = cut(&listed, arguments);
    json!({"sprints": sprints, "left_out": left_out})
}

fn list_products(board: &Board, arguments: &Value) -> Value {
    let products: Vec<Value> = board
        .products
        .iter()
        .map(|product| {
            let issues = product["issues"].as_array().expect("issues");
            let (issues, left_out) = cut(issues, arguments);
            let mut product = product.clone();
            product["issues"] = issues.into();
            product["issues_left_out"] = left_out.into();
            product
        })
        .collect();
    json!({"products": products})
}

/// The first `limit` of `arguments` of `items`, and how many it leaves out.
fn cut(items: &[Value], arguments: &Value) -> (Vec<Value>, usize) {
    let limit = arguments["limit"].as_u64().map_or(DEFAULT_LIMIT, |limit| {
        usize::try_from(limit).expect("limit")
    });
    let kept = items.len().min(limit);
    (items[..kept].to_vec(), items.len() - kept)
}

/// The value of the string argument `name`, empty when it is no string.
fn text<'a>(arguments: &'a Value, name: &str) -> &'a str {
    arguments[name].as_str().unwrap_or_default()
}

/// The item of `items` with the reference `wanted`.
fn found<'a>(items: &'a [Value], wanted: &str) -> Result<&'a Value, Refused> {
    items
        .iter()
        .find(|item| item["ref"] == wanted)
        .ok_or_else(|| ("not_found", format!("no {wanted}")))
}

fn read_card(board: &Board, arguments: &Value) -> Result<Value, Refused> {
    let wanted = text(arguments, "ref");
    if board.settled.iter().any(|settled| settled == wanted) {
        return Ok(json!({"ref": wanted, "state": "done", "handover": null, "owner_answer": null}));
    }
    let mut card = found(&board.questions, wanted)?.clone();
    card["state"] = "in_progress".into();
    Ok(card)
}

fn read_sprint(board: &Board, arguments: &Value) -> Result<Value, Refused> {
    let mut sprint = found(&board.sprints, text(arguments, "ref"))?.clone();
    sprint
        .as_object_mut()
        .expect("a sprint")
        .remove("opened_at");
    Ok(sprint)
}

/// The answer of the write `tool`, which takes the arguments `wanted`, after `change` made it: the
/// first answer again for a repeat of its `request_id`.
fn write(
    board: &mut Board,
    (tool, wanted): (&str, &[&str]),
    change: fn(&mut Board, &Value) -> Result<String, Refused>,
    arguments: &Value,
) -> Result<Value, Refused> {
    if board.builtin_po {
        return Err(("forbidden", "po.executor is not external".to_owned()));
    }
    check_arguments(wanted, arguments)?;
    let id = &arguments["request_id"];
    let earlier = board
        .written
        .iter()
        .find(|w| w.arguments["request_id"] == *id);
    if let Some(earlier) = earlier {
        return if earlier.tool == tool && earlier.arguments == *arguments {
            Ok(earlier.answer.clone())
        } else {
            let message = "request_id already recorded another write";
            Err(("conflict", message.to_owned()))
        };
    }
    let event = next_event(board);
    let reference = change(board, arguments)?;
    let answer = json!({"ref": reference, "action": tool, "event_id": event});
    board.written.push(Written {
        tool: tool.to_owned(),
        arguments: arguments.clone(),
        answer: answer.clone(),
    });
    Ok(answer)
}

/// The event id of the next write `board` records.
fn next_event(board: &Board) -> String {
    format!("event-{}", board.written.len() + 1)
}

/// Refuses `arguments` that are not exactly `wanted` and a `request_id`, or that hold an empty one.
fn check_arguments(wanted: &[&str], arguments: &Value) -> Result<(), Refused> {
    let given = arguments.as_object().expect("arguments");
    for name in wanted.iter().chain(&["request_id"]) {
        let filled = match given.get(*name) {
            Some(Value::String(text)) => !text.is_empty(),
            Some(Value::Array(items)) => !items.is_empty(),
            _ => false,
        };
        if !filled {
            return Err(("validation", format!("{name} is missing or empty")));
        }
    }
    if let Some(name) = given
        .keys()
        .find(|name| *name != "request_id" && !wanted.contains(&name.as_str()))
    {
        return Err(("validation", format!("unknown argument {name}")));
    }
    if text(arguments, "request_id").chars().count() > MAX_REQUEST_ID {
        return Err(("validation", "request_id is too long".to_owned()));
    }
    Ok(())
}

/// The place among the questions of the card `ref` names.
fn waiting(board: &Board, arguments: &Value) -> Result<usize, Refused> {
    let wanted = text(arguments, "ref");
    if board.settled.iter().any(|settled| settled == wanted) {
        return Err(("conflict", format!("{wanted} is already settled")));
    }
    board
        .questions
        .iter()
        .position(|card| card["ref"] == wanted)
        .ok_or_else(|| ("not_found", format!("no {wanted}")))
}

/// Moves the card of `kind` that `ref` names to the settled ones.
fn settle(board: &mut Board, arguments: &Value, kind: &str) -> Result<String, Refused> {
    let at = waiting(board, arguments)?;
    let card = &board.questions[at];
    if card["kind"] != kind {
        return Err(("validation", format!("the card is no {kind}")));
    }
    if card["waits_for"] == "owner" {
        return Err(("forbidden", "the card waits for the owner".to_owned()));
    }
    if kind == "operation" && !production_allowed(board, card) {
        let message = "the sprint does not allow this production";
        return Err(("forbidden", message.to_owned()));
    }
    board.questions.remove(at);
    let reference = text(arguments, "ref").to_owned();
    board.settled.push(reference.clone());
    Ok(reference)
}

/// Whether the operation `card` may be completed on the production it names.
fn production_allowed(board: &Board, card: &Value) -> bool {
    let production = &card["touches_production"];
    let allowed = found(&board.sprints, text(card, "sprint"))
        .ok()
        .and_then(|sprint| sprint["allowed_productions"].as_array());
    *production == "none"
        || card["owner_answer_recorded"] == true
        || (production.is_string() && allowed.is_some_and(|allowed| allowed.contains(production)))
}

fn answer_decision(board: &mut Board, arguments: &Value) -> Result<String, Refused> {
    settle(board, arguments, "decision")
}

fn complete_operation(board: &mut Board, arguments: &Value) -> Result<String, Refused> {
    settle(board, arguments, "operation")
}

fn hand_to_owner(board: &mut Board, arguments: &Value) -> Result<String, Refused> {
    let at = waiting(board, arguments)?;
    let event = next_event(board);
    let card = &mut board.questions[at];
    if card["waits_for"] == "owner" {
        return Err((
            "conflict",
            "the card already waits for the owner".to_owned(),
        ));
    }
    *card = handed(card.take(), &event);
    Ok(text(arguments, "ref").to_owned())
}

fn record_owner_answer(board: &mut Board, arguments: &Value) -> Result<String, Refused> {
    let at = waiting(board, arguments)?;
    let card = &mut board.questions[at];
    if card["waits_for"] != "owner" || card["handover"]["event_id"] != arguments["handover_event"] {
        let message = "handover_event is not the current unanswered handover";
        return Err(("conflict", message.to_owned()));
    }
    if text(arguments, "message_ref").lines().count() != 1 {
        let message = "a message reference is one non-empty line";
        return Err(("validation", message.to_owned()));
    }
    card["waits_for"] = "client".into();
    card["owner_answer_recorded"] = true.into();
    card["owner_answer"] = json!({"text": arguments["quotation"], "at": "2030-01-03T00:00:00Z",
                                  "relayed_by": "paseka",
                                  "message_ref": arguments["message_ref"]});
    Ok(text(arguments, "ref").to_owned())
}

fn comment(board: &mut Board, arguments: &Value) -> Result<String, Refused> {
    let wanted = text(arguments, "ref");
    if !board.settled.iter().any(|settled| settled == wanted) {
        found(&board.questions, wanted).or_else(|_| found(&board.sprints, wanted))?;
    }
    Ok(wanted.to_owned())
}

fn file_issue(board: &mut Board, arguments: &Value) -> Result<String, Refused> {
    let (kind, priority) = (text(arguments, "kind"), text(arguments, "priority"));
    if !["bug", "feature", "question", "improvement"].contains(&kind)
        || !["P0", "P1", "P2", "P3"].contains(&priority)
    {
        return Err(("validation", "no such kind or priority".to_owned()));
    }
    found(&board.products, text(arguments, "product"))?;
    let reference = format!("issue:{}", 100 + board.written.len());
    let issue = json!({"ref": reference, "title": arguments["title"], "kind": kind,
                       "priority": priority});
    for product in &mut board.products {
        if product["ref"] == arguments["product"] {
            let issues = product["issues"].as_array_mut().expect("issues");
            issues.push(issue.clone());
        }
    }
    Ok(reference)
}

fn open_sprint(board: &mut Board, arguments: &Value) -> Result<String, Refused> {
    let product = found(&board.products, text(arguments, "product"))?;
    let listed = |name: &str| arguments[name].as_array().cloned().unwrap_or_default();
    let issues = product["issues"].as_array().expect("issues");
    if let Some(issue) = listed("issues")
        .iter()
        .find(|issue| !issues.iter().any(|open| open["ref"] == **issue))
    {
        return Err(("validation", format!("{issue} is no open issue of it")));
    }
    let registered = product["projects"].as_array().expect("projects");
    for project in listed("projects") {
        if !registered.contains(&project) {
            return Err(("validation", format!("{project} is not registered")));
        }
        let held = |sprint: &Value| {
            let projects = sprint["projects"].as_array();
            sprint["status"] == "open" && projects.is_some_and(|held| held.contains(&project))
        };
        if board.sprints.iter().any(held) {
            let message = format!("another open sprint holds {project}");
            return Err(("conflict", message));
        }
    }
    let number = 100 + board.written.len() as u64;
    let mut opened = sprint(number, "open");
    opened["goal"] = arguments["goal"].clone();
    opened["projects"] = arguments["projects"].clone();
    board.sprints.insert(0, opened);
    Ok(format!("sprint:{number}"))
}
