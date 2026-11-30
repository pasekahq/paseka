//! `paseka-feedback` end to end on a synthetic journal: collect, signals, marks, the batch and its
//! consent, export, bug reports (ADR-0127, ADR-0131).

#![allow(
    clippy::cast_precision_loss,
    clippy::cast_possible_wrap,
    clippy::too_many_lines,
    clippy::unwrap_used,
    clippy::needless_pass_by_value,
    clippy::similar_names,
    reason = "synthetic times in a test"
)]

use std::fs;
use std::io::Write as _;
use std::path::{Path, PathBuf};

use paseka_feedback::batch::{self, Answer};
use paseka_feedback::config::Settings;
use paseka_feedback::spool::{self, Mark};
use paseka_feedback::store::Store;
use paseka_feedback::{collect, journal, report, time};
use serde_json::{Value, json};

/// 2026-11-30 12:00 UTC.
const NOON: i64 = 20_787 * time::DAY_MS + 12 * 3_600_000;

fn fresh(name: &str) -> (PathBuf, Settings) {
    let dir = std::env::temp_dir().join(format!("paseka-feedback-{name}-{}", std::process::id()));
    let _ = fs::remove_dir_all(&dir);
    fs::create_dir_all(&dir).unwrap();
    let mut s = Settings::defaults(dir.join("feedback"));
    s.events = Some(dir.join("events.ndjson"));
    (dir, s)
}

fn append(path: &Path, lines: &[Value]) {
    let mut f = fs::OpenOptions::new()
        .create(true)
        .append(true)
        .open(path)
        .unwrap();
    for l in lines {
        writeln!(f, "{l}").unwrap();
    }
}

/// The journal lines of one turn at `at_ms` (seconds in the journal), with a canary MCP server,
/// an owner route alias and fields no projection keeps.
fn turn(session: u64, n: u64, at_ms: i64, end: Value, tools: &[(&str, bool)]) -> Vec<Value> {
    let at = at_ms as f64 / 1000.0;
    let mut out = vec![json!({
        "v": 1, "at": at, "kind": "turn", "session": session, "turn": n,
        "route": "canary-route-alias", "input_chars": 140, "images": 0,
        "key": "agent:main:telegram:dm:42", "prompt": "CANARY-PROMPT-TEXT"
    })];
    out.push(json!({
        "v": 1, "at": at + 1.0, "kind": "request", "session": session, "turn": n,
        "ms": 900, "usage": {"input": 1000, "output": 50, "cache_read": 0, "cache_write": 0},
        "route": {"vendor": "example-vendor", "model": "example-model", "login_label": "CANARY-LOGIN"}
    }));
    for (name, is_error) in tools {
        out.push(json!({
            "v": 1, "at": at + 2.0, "kind": "tool", "session": session, "turn": n,
            "name": name, "ms": 120, "is_error": is_error, "args": "CANARY-ARGS"
        }));
    }
    let mut end_line = json!({"v": 1, "at": at + 3.0, "kind": "turn_end", "session": session, "turn": n, "steps": 2});
    for (k, v) in end.as_object().unwrap() {
        end_line[k] = v.clone();
    }
    out.push(end_line);
    out
}

fn ok_end() -> Value {
    json!({"end": "stopped", "stop": "end"})
}

fn case_signals(store: &Store) -> Vec<(i64, Vec<String>)> {
    let ids: Vec<i64> = {
        let mut st = store
            .conn
            .prepare("SELECT turn FROM \"case\" ORDER BY turn")
            .unwrap();
        st.query_map([], |r| r.get(0))
            .unwrap()
            .map(Result::unwrap)
            .collect()
    };
    ids.into_iter()
        .map(|id| (id, collect::signals_of(&store.conn, id).unwrap()))
        .collect()
}

#[test]
fn collect_is_idempotent_and_follows_the_rotation() {
    let (dir, s) = fresh("rotation");
    let events = s.events.clone().unwrap();
    append(
        &events,
        &turn(1, 1, NOON, ok_end(), &[("read_file", false)]),
    );
    append(
        &events,
        &turn(
            1,
            2,
            NOON + 60_000,
            json!({"end": "error", "error": "timeout"}),
            &[],
        ),
    );
    let mut store = Store::open(&s.dir).unwrap();
    let first = collect::collect(&mut store, &s, NOON + 120_000).unwrap();
    assert_eq!(first.cases, 1);
    let again = collect::collect(&mut store, &s, NOON + 120_000).unwrap();
    assert_eq!((again.lines, again.cases), (0, 0));
    // The engine rotates: the rest of the old file, then the new one.
    append(
        &events,
        &turn(1, 3, NOON + 180_000, json!({"end": "max_steps"}), &[]),
    );
    fs::rename(&events, journal::rotated(&events)).unwrap();
    append(
        &events,
        &turn(
            1,
            4,
            NOON + 240_000,
            ok_end(),
            &[("terminal", true), ("terminal", false)],
        ),
    );
    let third = collect::collect(&mut store, &s, NOON + 300_000).unwrap();
    assert_eq!(third.cases, 2);
    let cases = case_signals(&store);
    let names: Vec<Vec<String>> = cases.iter().map(|c| c.1.clone()).collect();
    assert_eq!(
        names,
        [
            vec!["turn_failed"],
            vec!["turn_failed"],
            vec!["tools_failed"]
        ]
    );
    let turns: i64 = store
        .conn
        .query_row("SELECT count(*) FROM turn", [], |r| r.get(0))
        .unwrap();
    assert_eq!(turns, 4);
    drop(store);
    fs::remove_dir_all(dir).unwrap();
}

#[test]
fn engine_fields_give_slow_rephrased_stopped_and_reset() {
    let (dir, s) = fresh("fields");
    let events = s.events.clone().unwrap();
    let mut first = turn(
        2,
        1,
        NOON,
        json!({"end": "stopped", "first_visible_ms": 31_000, "total_ms": 40_000}),
        &[],
    );
    first[0]["queue_ms"] = json!(15);
    append(&events, &first);
    let mut second = turn(2, 2, NOON + 60_000, ok_end(), &[]);
    second[0]["similar_to_previous"] = json!(true);
    second[0]["gap_s"] = json!(20);
    append(&events, &second);
    append(
        &events,
        &[
            json!({"v": 1, "at": (NOON + 62_000) as f64 / 1000.0, "kind": "interrupt", "session": 2, "turn": 2}),
        ],
    );
    append(
        &events,
        &[json!({"v": 1, "at": (NOON + 100_000) as f64 / 1000.0, "kind": "reset", "gap_s": 30})],
    );
    let mut store = Store::open(&s.dir).unwrap();
    collect::collect(&mut store, &s, NOON + 200_000).unwrap();
    let cases = case_signals(&store);
    assert_eq!(cases[0].1, ["rephrased", "slow"]);
    assert_eq!(cases[1].1, ["reset_after_reply", "stopped"]);
    drop(store);
    fs::remove_dir_all(dir).unwrap();
}

#[test]
fn a_mark_goes_through_the_spool_into_a_case_and_a_positive_one_cancels() {
    let (dir, s) = fresh("marks");
    let events = s.events.clone().unwrap();
    append(
        &events,
        &turn(
            3,
            1,
            NOON,
            json!({"end": "stopped", "first_visible_ms": 99_000}),
            &[],
        ),
    );
    append(&events, &turn(3, 2, NOON + 60_000, ok_end(), &[]));
    let mark = |id: &str, at: i64, kind: &str, comment: Option<&str>| Mark {
        id: id.to_owned(),
        at_ms: at,
        kind: kind.to_owned(),
        turn: None,
        comment: comment.map(str::to_owned),
    };
    spool::write(
        &s.spool(),
        &mark("m1", NOON + 30_000, "reaction_positive", None),
    )
    .unwrap();
    spool::write(
        &s.spool(),
        &mark("m2", NOON + 90_000, "bug", Some("it forgot my list")),
    )
    .unwrap();
    let mut store = Store::open(&s.dir).unwrap();
    let o = collect::collect(&mut store, &s, NOON + 120_000).unwrap();
    assert_eq!(o.marks, 2);
    assert_eq!(spool::list(&s.spool()).len(), 0);
    let cases = case_signals(&store);
    assert_eq!(cases.len(), 1, "{cases:?}");
    assert_eq!(cases[0].1, ["bug"]);
    let comment: String = store
        .conn
        .query_row("SELECT comment FROM \"case\"", [], |r| r.get(0))
        .unwrap();
    assert_eq!(comment, "it forgot my list");
    drop(store);
    fs::remove_dir_all(dir).unwrap();
}

fn store_with_cases(name: &str) -> (PathBuf, Settings, Store) {
    let (dir, s) = fresh(name);
    let events = s.events.clone().unwrap();
    append(
        &events,
        &turn(
            4,
            1,
            NOON,
            json!({"end": "error", "error": "timeout"}),
            &[
                ("mcp__canary-bank-server__list_accounts", true),
                ("canary_own_tool", false),
            ],
        ),
    );
    append(
        &events,
        &turn(4, 2, NOON + 60_000, ok_end(), &[("web_search", false)]),
    );
    spool::write(
        &s.spool(),
        &Mark {
            id: "bug1".to_owned(),
            at_ms: NOON + 5_000,
            kind: "bug".to_owned(),
            turn: None,
            comment: Some("CANARY-COMMENT call me at +44 20 7946 0958".to_owned()),
        },
    )
    .unwrap();
    let store = Store::open(&s.dir).unwrap();
    (dir, s, store)
}

#[test]
fn the_batch_carries_no_canary_and_its_consent_is_bound_to_the_bytes() {
    let (dir, s, mut store) = store_with_cases("batch");
    let built = batch::digest(&mut store, &s, NOON + 120_000)
        .unwrap()
        .unwrap();
    let text = String::from_utf8(built.bytes.clone()).unwrap();
    for canary in ["CANARY", "canary", "+44", "agent:main", "session", "login"] {
        assert!(!text.contains(canary), "{canary} in {text}");
    }
    assert!(text.contains("\"name\":\"mcp\""), "{text}");
    assert!(text.contains("\"name\":\"other\""), "{text}");
    assert!(text.contains("\"route\":\"custom\""), "{text}");
    let parsed: paseka_contracts::generated::c13::Batch =
        serde_json::from_slice(&built.bytes).unwrap();
    assert_eq!(parsed.cases.len(), 1);
    let shown = batch::find(&store.conn, &built.sha256).unwrap().unwrap();
    batch::rebuilt(&shown).unwrap();
    // Bytes changed after they were shown are refused before anything else.
    let mut edited = shown.clone();
    edited.bytes.push(b' ');
    assert!(
        batch::rebuilt(&edited)
            .unwrap_err()
            .contains("hash that was shown")
    );

    // A newer digest replaces the shown batch: the older hash is refused.
    let newer = batch::digest(&mut store, &s, NOON + 130_000)
        .unwrap()
        .unwrap();
    assert_ne!(newer.sha256, built.sha256);
    let err = batch::answer(
        &mut store,
        &built.sha256[..8],
        Answer::Approve,
        NOON + 140_000,
    )
    .unwrap_err();
    assert!(err.contains("replaced"), "{err}");
    assert!(batch::answer(&mut store, "abc", Answer::Approve, NOON).is_err());
    // A hand-edited pending batch does not pass the projection.
    let tampered = String::from_utf8(newer.bytes.clone())
        .unwrap()
        .replace("\"mcp\"", "\"mcp__x\"");
    store
        .conn
        .execute(
            "UPDATE doc SET bytes = ?1 WHERE sha256 = ?2",
            rusqlite::params![tampered.as_bytes(), newer.sha256],
        )
        .unwrap();
    assert!(batch::answer(&mut store, &newer.sha256, Answer::Approve, NOON + 140_000).is_err());
    store
        .conn
        .execute(
            "UPDATE doc SET bytes = ?1 WHERE sha256 = ?2",
            rusqlite::params![newer.bytes, newer.sha256],
        )
        .unwrap();
    // Approved, then exported byte for byte.
    batch::answer(
        &mut store,
        &newer.sha256[..12],
        Answer::Approve,
        NOON + 150_000,
    )
    .unwrap();
    let out = dir.join("batch.json");
    let (doc, path) = batch::export(&mut store, &s, None, Some(&out), NOON + 160_000).unwrap();
    assert_eq!(path, out);
    assert_eq!(fs::read(&out).unwrap(), newer.bytes);
    assert_eq!(doc.sha256, newer.sha256);
    assert_eq!(batch::sent(&store.conn).unwrap().len(), 1);
    // Its cases are not offered again.
    assert!(
        batch::digest(&mut store, &s, NOON + 170_000)
            .unwrap()
            .is_none()
    );
    drop(store);
    fs::remove_dir_all(dir).unwrap();
}

#[test]
fn a_pending_batch_expires_after_seven_days() {
    let (dir, s, mut store) = store_with_cases("expire");
    let built = batch::digest(&mut store, &s, NOON + 120_000)
        .unwrap()
        .unwrap();
    let late = NOON + 120_000 + batch::EXPIRE_MS + 1;
    let err = batch::answer(&mut store, &built.sha256, Answer::Approve, late).unwrap_err();
    assert!(err.contains("expired"), "{err}");
    drop(store);
    fs::remove_dir_all(dir).unwrap();
}

#[test]
fn a_bug_report_is_guarded_approved_by_its_own_hash_and_links_an_issue() {
    let (dir, s, mut store) = store_with_cases("report");
    let story = dir.join("story.json");
    fs::write(
        &story,
        json!({
            "title": "Accounts were not listed",
            "expected": "A list of accounts from canary-bank-server.",
            "actual": "The tool failed; the key sk-abcdefghijklmnop was shown. Write to someone@example.org",
            "steps": ["Asked for the accounts", "The tool timed out"],
            "drafted_by": "example-vendor/example-model-mini"
        })
        .to_string(),
    )
    .unwrap();
    let input = report::Input {
        words: None,
        story: Some(serde_json::from_slice(&fs::read(&story).unwrap()).unwrap()),
        exact: vec!["canary-bank-server".to_owned()],
        window: vec![
            json!({"from": "owner", "text": "please list every account of mine at the bank right now thanks", "picked": false}),
        ],
    };
    let (doc, r) = report::draft(&mut store, &s, "latest", &input, NOON + 120_000).unwrap();
    let text = String::from_utf8(doc.bytes.clone()).unwrap();
    for canary in [
        "canary-bank-server",
        "sk-abcdefghijklmnop",
        "someone@example.org",
        "7946",
        "CANARY-PROMPT",
        "CANARY-ARGS",
    ] {
        assert!(!text.contains(canary), "{canary} in {text}");
    }
    assert!(
        r.story.owner_words.contains("[removed: phone]"),
        "{:?}",
        r.story.owner_words
    );
    assert_ne!(r.context.journal.len(), 0);
    let shown = report::render(&r, &doc.sha256, paseka_feedback::config::Language::En);
    assert!(shown.contains("PUBLIC"), "{shown}");
    assert!(shown.contains(&format!("/feedback send {}", &doc.sha256[..8])));
    batch::answer(&mut store, &doc.sha256, Answer::Approve, NOON + 130_000).unwrap();
    let (sent, path) =
        batch::export(&mut store, &s, Some(&doc.sha256[..8]), None, NOON + 140_000).unwrap();
    assert_eq!(fs::read(path).unwrap(), doc.bytes);
    let url = report::issue_url(&sent.bytes).unwrap();
    assert!(url.starts_with(report::ISSUE_URL), "{url}");
    assert!(url.len() <= report::ISSUE_URL_CHARS);
    assert!(url.contains("Accounts%20were%20not%20listed"), "{url}");
    drop(store);
    fs::remove_dir_all(dir).unwrap();
}
