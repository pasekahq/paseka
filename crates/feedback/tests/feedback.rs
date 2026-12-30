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
use paseka_feedback::config::{Language, Settings};
use paseka_feedback::spool::{self, Mark};
use paseka_feedback::store::Store;
use paseka_feedback::{collect, insights, journal, report, time};
use serde_json::{Value, json};

/// 2026-11-30 12:00 UTC.
const NOON: i64 = 20_787 * time::DAY_MS + 12 * 3_600_000;
/// The noon before: a batch holds only finished UTC days.
const YESTERDAY: i64 = NOON - time::DAY_MS;

fn fresh(name: &str) -> (PathBuf, Settings) {
    let dir = std::env::temp_dir().join(format!("paseka-feedback-{name}-{}", std::process::id()));
    let _ = fs::remove_dir_all(&dir);
    fs::create_dir_all(&dir).unwrap();
    let mut s = Settings::defaults(dir.join("feedback"));
    s.events = Some(dir.join("events.ndjson"));
    // No test reaches the network: the upload tests set a loopback fake intake.
    s.endpoint = None;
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
/// an owner route alias and fields no projection keeps; the turn of an owner's message.
fn turn(session: u64, n: u64, at_ms: i64, end: Value, tools: &[(&str, bool)]) -> Vec<Value> {
    let at = at_ms as f64 / 1000.0;
    let mut out = vec![json!({
        "v": 1, "at": at, "kind": "turn", "session": session, "turn": n,
        "route": "canary-route-alias", "input_chars": 140, "images": 0, "queue_ms": 20,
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

/// The lines of [`turn`] for a turn no message of the owner began: it has no queue time.
fn background(session: u64, n: u64, at_ms: i64) -> Vec<Value> {
    let mut lines = turn(session, n, at_ms, ok_end(), &[]);
    lines[0]["queue_ms"] = Value::Null;
    lines
}

/// A `bug` mark made at `at_ms`, in reply to the message sent at `answer_ms`.
fn bug(id: &str, at_ms: i64, answer_ms: Option<i64>) -> Mark {
    Mark {
        id: id.to_owned(),
        at_ms,
        kind: "bug".to_owned(),
        turn: None,
        answer_ms,
        comment: None,
    }
}

/// The (session, number) of the turn mark `id` is about.
fn marked(store: &Store, id: &str) -> (i64, i64) {
    let turn = report::resolve(&store.conn, &format!("mark:{id}")).unwrap();
    store
        .conn
        .query_row(
            "SELECT session, number FROM turn WHERE id = ?1",
            [turn],
            |r| Ok((r.get(0)?, r.get(1)?)),
        )
        .unwrap()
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
        answer_ms: None,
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

#[test]
fn a_bug_is_of_the_owners_turn_and_not_of_a_background_one_after_it() {
    let (dir, s) = fresh("bug-background");
    let events = s.events.clone().unwrap();
    let failed = json!({"end": "error", "error": "timeout"});
    append(&events, &turn(3, 1, NOON, failed, &[]));
    append(&events, &background(9, 1, NOON + 60_000));
    // The words of the next message repeat those of the owner's turn, not of the background one.
    let mut again = turn(3, 2, NOON + 90_000, ok_end(), &[]);
    again[0]["similar_to_previous"] = json!(true);
    again[0]["gap_s"] = json!(20);
    append(&events, &again);
    append(&events, &background(9, 2, NOON + 100_000));
    append(
        &events,
        &[json!({"v": 1, "at": (NOON + 110_000) as f64 / 1000.0, "kind": "reset", "gap_s": 17})],
    );
    for (id, at) in [("first", NOON + 80_000), ("second", NOON + 120_000)] {
        spool::write(&s.spool(), &bug(id, at, None)).unwrap();
    }
    let mut store = Store::open(&s.dir).unwrap();
    collect::collect(&mut store, &s, NOON + 130_000).unwrap();
    assert_eq!(marked(&store, "first"), (3, 1));
    assert_eq!(marked(&store, "second"), (3, 2));
    let signals: Vec<Vec<String>> = case_signals(&store).into_iter().map(|(_, s)| s).collect();
    assert_eq!(
        signals,
        [
            vec!["bug", "rephrased", "turn_failed"],
            vec!["bug", "reset_after_reply"]
        ]
    );
    drop(store);
    fs::remove_dir_all(dir).unwrap();
}

#[test]
fn a_bug_in_reply_to_an_answer_is_of_the_turn_that_gave_it() {
    let (dir, s) = fresh("bug-reply");
    let events = s.events.clone().unwrap();
    // Each turn ends 3 s after it began, and its answer goes out at once: Telegram's whole second.
    append(&events, &turn(3, 1, NOON + 500, ok_end(), &[]));
    append(&events, &background(9, 1, NOON + 60_000));
    append(&events, &turn(3, 2, NOON + 120_000, ok_end(), &[]));
    let mut store = Store::open(&s.dir).unwrap();
    for (id, answer, of) in [
        ("older", NOON + 3_000, (3, 1)),
        ("event", NOON + 63_000, (9, 1)),
        ("newest", NOON + 123_000, (3, 2)),
    ] {
        spool::write(&s.spool(), &bug(id, NOON + 200_000, Some(answer))).unwrap();
        collect::collect(&mut store, &s, NOON + 200_000).unwrap();
        assert_eq!(marked(&store, id), of, "{id}");
    }

    // A turn that ends just after the answer is not nearer to it than the answer's own.
    append(&events, &turn(3, 3, NOON + 300_200, ok_end(), &[]));
    append(&events, &background(9, 2, NOON + 302_100));
    // This turn went on in the background: its message went out before its end, and an event's
    // turn had ended half a minute before.
    append(&events, &turn(3, 4, NOON + 600_000, ok_end(), &[])[..2]);
    append(&events, &background(9, 3, NOON + 660_000));
    let reaction = Mark {
        kind: "reaction_negative".to_owned(),
        ..bug("reaction", NOON + 800_000, Some(NOON + 63_000))
    };
    for mark in [
        bug("silent", NOON + 800_000, Some(NOON + 303_000)),
        bug("detached", NOON + 800_000, Some(NOON + 690_000)),
        // Nobody's turn ran then: a slow sending.
        bug("slow", NOON + 800_000, Some(NOON + 153_000)),
        reaction,
    ] {
        spool::write(&s.spool(), &mark).unwrap();
    }
    collect::collect(&mut store, &s, NOON + 800_000).unwrap();
    assert_eq!(marked(&store, "silent"), (3, 3));
    assert_eq!(marked(&store, "detached"), (3, 4));
    assert_eq!(marked(&store, "reaction"), (9, 1));
    assert_eq!(marked(&store, "slow"), (3, 2));

    // The preview says when that turn began; the report itself does not.
    let input = report::Input::default();
    let (doc, r) = report::draft(
        &mut store,
        &s,
        "mark:older",
        &input,
        NOON + 15 * 60_000 + 500,
    )
    .unwrap();
    let now = NOON + 15 * 60_000 + 500;
    let en = report::about(&store, &doc, Language::En, now).unwrap();
    assert_eq!(
        en,
        "About the turn that began 2026-11-30 12:00 UTC (15 min ago); this line is not sent.\n"
    );
    let ru = report::about(&store, &doc, Language::Ru, now + 3 * 3_600_000).unwrap();
    assert!(ru.contains("2026-11-30 12:00 UTC (3 ч назад)"), "{ru}");
    assert!(!String::from_utf8(doc.bytes).unwrap().contains("12:00"));
    assert!(!report::render(&r, &doc.sha256, Language::En, None).contains("12:00"));

    // An answer older than every kept turn: no report, not one of another turn.
    spool::write(
        &s.spool(),
        &bug("lost", NOON + 300_000, Some(NOON - 60_000)),
    )
    .unwrap();
    let lost = report::draft(&mut store, &s, "mark:lost", &input, NOON + 300_000).unwrap_err();
    assert!(lost.contains("no such case"), "{lost}");
    drop(store);
    fs::remove_dir_all(dir).unwrap();
}

/// The engine reads the last messages of the session, so its story is of the last turn there.
#[test]
fn only_the_report_of_the_sessions_last_turn_holds_the_models_story() {
    const WINDOW: &str = "please list every account of mine at the bank right now thanks";
    let (dir, mut s) = fresh("story");
    let events = s.events.clone().unwrap();
    append(&events, &turn(3, 1, NOON, ok_end(), &[]));
    append(&events, &turn(3, 2, NOON + 60_000, ok_end(), &[]));
    append(&events, &background(3, 3, NOON + 90_000));
    let socket = dir.join("c6.sock");
    s.c6_socket = Some(socket.clone());
    let listener = std::os::unix::net::UnixListener::bind(&socket).unwrap();
    let engine = std::thread::spawn(move || {
        let (mut stream, _) = listener.accept().unwrap();
        let (mut asked, mut chunk) = (Vec::new(), [0; 4096]);
        while !asked.ends_with(b"}") {
            let n = std::io::Read::read(&mut stream, &mut chunk).unwrap();
            asked.extend_from_slice(&chunk[..n]);
        }
        let body = json!({
            "story": {
                "title": "The last answer",
                "expected": format!("They wrote: {WINDOW}"),
                "actual": "The server canary-bank-server failed",
                "steps": []
            },
            "drafted_by": "example-vendor/example-model",
            "window": [{"from": "owner", "text": WINDOW}],
            "exact": ["canary-bank-server"]
        })
        .to_string();
        let length = body.len();
        write!(
            stream,
            "HTTP/1.1 200 OK\r\nContent-Length: {length}\r\n\r\n{body}"
        )
        .unwrap();
    });
    let mut store = Store::open(&s.dir).unwrap();
    let now = NOON + 200_000;
    let mut title = |id: &str, answer| {
        spool::write(&s.spool(), &bug(id, now, answer)).unwrap();
        let input = report::Input::default();
        let (doc, r) = report::draft(&mut store, &s, &format!("mark:{id}"), &input, now).unwrap();
        // The messages and names the engine answers guard the story and never leave.
        let text = String::from_utf8(doc.bytes).unwrap();
        for canary in [WINDOW, "canary-bank-server"] {
            assert!(!text.contains(canary), "{canary} in {text}");
        }
        r.story.title
    };
    assert_eq!(title("last", None), "The last answer");
    engine.join().unwrap();
    // The engine is gone; it is not asked about an older turn.
    assert_ne!(title("older", Some(NOON + 3_000)), "The last answer");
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
            YESTERDAY,
            json!({"end": "error", "error": "timeout"}),
            &[
                ("mcp__canary-bank-server__list_accounts", true),
                ("canary_own_tool", false),
            ],
        ),
    );
    append(
        &events,
        &turn(4, 2, YESTERDAY + 60_000, ok_end(), &[("web_search", false)]),
    );
    spool::write(
        &s.spool(),
        &Mark {
            id: "bug1".to_owned(),
            at_ms: YESTERDAY + 5_000,
            kind: "bug".to_owned(),
            turn: None,
            answer_ms: None,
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

/// What happens after the answer of a day is in the next batch.
#[test]
fn a_batch_ends_with_the_last_finished_day_and_the_next_one_holds_the_rest() {
    let (dir, s, mut store) = store_with_cases("finished-days");
    let events = s.events.clone().unwrap();
    // A turn of the day on which the batch is built and answered.
    append(&events, &turn(4, 3, NOON - 3_600_000, ok_end(), &[]));
    let first = batch::digest(&mut store, &s, NOON).unwrap().unwrap();
    assert_eq!(
        first.batch.header.period_to,
        time::date_of_day(time::day_of(YESTERDAY))
    );
    batch::answer(&mut store, &first.sha256, Answer::Reject, NOON + 1_000).unwrap();
    append(
        &events,
        &turn(
            4,
            4,
            NOON + 3_600_000,
            json!({"end": "error", "error": "timeout"}),
            &[],
        ),
    );
    assert!(
        batch::digest(&mut store, &s, NOON + 7_200_000)
            .unwrap()
            .is_none()
    );
    let next = batch::digest(&mut store, &s, NOON + time::DAY_MS)
        .unwrap()
        .unwrap();
    let today = time::date_of_day(time::day_of(NOON));
    assert_eq!(next.batch.header.period_from, today);
    assert_eq!(next.batch.header.period_to, today);
    assert_eq!(next.batch.days.iter().map(|d| d.turns).sum::<u64>(), 2);
    assert_eq!(next.batch.cases.len(), 1);
    drop(store);
    fs::remove_dir_all(dir).unwrap();
}

/// Issue 1163.
#[test]
fn a_long_time_without_a_batch_is_offered_in_parts_that_follow_each_other() {
    // Older turns are not kept.
    const DAYS: i64 = 89;
    let (dir, s) = fresh("many-days");
    let events = s.events.clone().unwrap();
    let first_day = time::day_of(NOON) - DAYS;
    for day in 0..DAYS {
        let at = (first_day + day) * time::DAY_MS + 3_600_000;
        for (n, route) in ["main", "small"].into_iter().enumerate() {
            let n = n as i64;
            let mut lines = turn(
                1,
                u64::try_from(day * 2 + n + 1).unwrap(),
                at + n * 60_000,
                json!({"end": "error", "error": "timeout"}),
                &[
                    ("web_search", false),
                    ("terminal", true),
                    ("read_file", false),
                ],
            );
            lines[0]["route"] = json!(route);
            append(&events, &lines);
        }
    }
    let mut store = Store::open(&s.dir).unwrap();
    let (mut from, mut turns, mut cases, mut batches) = (first_day, 0, 0, 0);
    while let Some(built) = batch::digest(&mut store, &s, NOON).unwrap() {
        assert!(built.bytes.len() <= batch::MAX_BYTES);
        let header = &built.batch.header;
        assert_eq!(header.period_from, time::date_of_day(from));
        let to = time::day_of_date(&header.period_to).unwrap();
        // Every day of the period is there whole, with both its routes.
        assert_eq!(built.batch.days.len() as i64, (to - from + 1) * 2);
        turns += built.batch.days.iter().map(|d| d.turns).sum::<u64>();
        cases += built.batch.cases.len() as u64 + built.batch.cases_dropped;
        assert_ne!(built.batch.cases.len(), 0);
        batches += 1;
        from = to + 1;
        batch::answer(&mut store, &built.sha256, Answer::Reject, NOON).unwrap();
    }
    assert_eq!(from, time::day_of(NOON));
    let all = u64::try_from(DAYS * 2).unwrap();
    assert_eq!((turns, cases), (all, all));
    assert!(batches > 1, "{batches}");
    drop(store);
    fs::remove_dir_all(dir).unwrap();
}

/// Issue 1163.
#[test]
fn a_batch_that_cannot_be_built_leaves_the_unit_reports_standing() {
    use paseka_feedback::text;
    let (dir, mut s, mut store) = store_with_cases("batch-broken");
    collect::collect(&mut store, &s, NOON).unwrap();
    store
        .conn
        .execute("UPDATE day SET data = 'broken'", [])
        .unwrap();
    let err = text::digest(&mut store, &s, "v0.1.0-a", NOON).unwrap_err();
    assert!(err.starts_with("day: "), "{err}");

    let root = dir.join("inbox");
    unit_failed(
        &root,
        "good",
        &json!({"unit": "paseka-garden.service", "host": "h", "result": "exit-code", "journal": ""}),
        seconds(NOON),
    );
    s.inbox = Some(root);
    s.endpoint = intake_on();
    let out = text::digest(&mut store, &s, "v0.1.0-a", NOON).unwrap();
    assert!(out.starts_with(text::BATCH_FAILED), "{out}");
    assert!(
        out.contains("unit paseka-garden.service, result exit-code"),
        "{out}"
    );
    drop(store);
    fs::remove_dir_all(dir).unwrap();
}

/// The lines of the turns before never push out those of the reported turn.
#[test]
fn a_report_after_two_long_turns_holds_the_failing_turns_lines_and_error() {
    let (dir, s) = fresh("long-turns");
    let events = s.events.clone().unwrap();
    let many = vec![("web_search", false); 120];
    append(&events, &turn(4, 1, NOON, ok_end(), &many));
    append(&events, &turn(4, 2, NOON + 60_000, ok_end(), &many));
    append(
        &events,
        &turn(
            4,
            3,
            NOON + 120_000,
            json!({"end": "error", "error": "timeout"}),
            &[("web_search", true)],
        ),
    );
    spool::write(
        &s.spool(),
        &Mark {
            id: "bug1".to_owned(),
            at_ms: NOON + 125_000,
            kind: "bug".to_owned(),
            turn: None,
            answer_ms: None,
            comment: None,
        },
    )
    .unwrap();
    let mut store = Store::open(&s.dir).unwrap();
    let (_, r) = report::draft(
        &mut store,
        &s,
        "latest",
        &report::Input::default(),
        NOON + 180_000,
    )
    .unwrap();
    assert_eq!(r.context.journal.len(), 200);
    let own = r
        .context
        .journal
        .iter()
        .filter(|l| l.get("rel") == Some(&json!(0)))
        .count();
    assert_eq!(own, 4, "{:?}", r.context.journal.last());
    assert_eq!(r.context.errors.len(), 1, "{:?}", r.context.errors);
    drop(store);
    fs::remove_dir_all(dir).unwrap();
}

#[test]
fn an_early_error_of_a_long_turn_stays_when_its_line_does_not() {
    let (dir, s) = fresh("long-turn");
    let mut tools = vec![("web_search", false); 220];
    tools[0].1 = true;
    append(
        &s.events.clone().unwrap(),
        &turn(4, 1, NOON, ok_end(), &tools),
    );
    spool::write(&s.spool(), &bug("bug1", NOON + 5_000, None)).unwrap();
    let mut store = Store::open(&s.dir).unwrap();
    let input = report::Input::default();
    let (_, r) = report::draft(&mut store, &s, "latest", &input, NOON + 60_000).unwrap();
    assert_eq!(r.context.journal.len(), 200);
    let failed = |l: &serde_json::Map<String, Value>| l.get("is_error") == Some(&json!(true));
    assert!(!r.context.journal.iter().any(failed));
    assert_eq!(r.context.errors.len(), 1, "{:?}", r.context.errors);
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
fn no_error_texts_keeps_the_error_details_out_of_the_uploaded_report() {
    let (dir, s, mut store) = store_with_cases("no-error-texts");
    let plain = report::Input::default();
    let (_, with) = report::draft(&mut store, &s, "latest", &plain, NOON + 120_000).unwrap();
    assert!(
        !with.context.errors.is_empty(),
        "the case has no error details"
    );
    let input = report::Input {
        no_error_texts: true,
        ..Default::default()
    };
    let (doc, r) = report::draft(&mut store, &s, "latest", &input, NOON + 120_000).unwrap();
    assert!(
        r.context.errors.is_empty(),
        "error details in the report: {:?}",
        r.context.errors
    );
    let payload: serde_json::Value = serde_json::from_slice(&doc.bytes).unwrap();
    assert_eq!(payload["context"]["errors"], json!([]), "{payload}");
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
        no_error_texts: false,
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
    let shown = report::render(&r, &doc.sha256, Language::En, None);
    assert!(shown.contains("PUBLIC"), "{shown}");
    let private = report::render(&r, &doc.sha256, Language::En, Some("intake.example.org"));
    assert!(!private.contains("PUBLIC"), "{private}");
    assert!(
        private.contains("Paseka developers' server (intake.example.org)"),
        "{private}"
    );
    let ru = report::render(&r, &doc.sha256, Language::Ru, Some("intake.example.org"));
    assert!(ru.contains("сервер разработчиков Пасеки"), "{ru}");
    assert!(shown.contains(&format!("/feedback send {}", &doc.sha256[..8])));
    batch::answer(&mut store, &doc.sha256, Answer::Approve, NOON + 130_000).unwrap();
    let (sent, path) =
        batch::export(&mut store, &s, Some(&doc.sha256[..8]), None, NOON + 140_000).unwrap();
    assert_eq!(fs::read(path).unwrap(), doc.bytes);
    let url = report::issue_url(&sent.bytes).unwrap().unwrap();
    assert!(url.starts_with(report::ISSUE_URL), "{url}");
    assert!(url.len() <= report::ISSUE_URL_CHARS);
    assert!(url.contains("Accounts%20were%20not%20listed"), "{url}");
    drop(store);
    fs::remove_dir_all(dir).unwrap();
}

/// As [`a_report_has_the_pinned_bytes`] for a batch and `tests/batch.json`: two finished days, the
/// cases of each, and two over the limit of a day.
#[test]
fn a_batch_has_the_pinned_bytes() {
    let (dir, s) = fresh("pinned-batch");
    let events = s.events.clone().unwrap();
    let before = YESTERDAY - time::DAY_MS;
    let failed = json!({"end": "error", "error": "timeout"});
    append(
        &events,
        &turn(4, 1, before, ok_end(), &[("web_search", false)]),
    );
    append(&events, &turn(4, 2, before + 60_000, failed.clone(), &[]));
    for n in 0..batch::CASES_PER_DAY as u64 + 2 {
        let at = YESTERDAY + 60_000 * n as i64;
        append(
            &events,
            &turn(5, n + 1, at, failed.clone(), &[("canary_tool", true)]),
        );
    }
    append(&events, &turn(6, 1, NOON, failed, &[]));
    let mut store = Store::open(&s.dir).unwrap();

    let built = batch::digest(&mut store, &s, NOON + 120_000)
        .unwrap()
        .unwrap();

    let header = &built.batch.header;
    let bytes = String::from_utf8(built.bytes.clone())
        .unwrap()
        .replace(&header.batch_id, "ID")
        .replace(&header.install_id, "INSTALL")
        .replace(
            &format!("\"paseka\":\"{}\"", header.paseka),
            "\"paseka\":\"BUILD\"",
        );
    assert_eq!(bytes, include_str!("batch.json").trim_end());
    assert_eq!(built.sha256, paseka_feedback::sha256_hex(&built.bytes));
    drop(store);
    fs::remove_dir_all(dir).unwrap();
}

/// `value` with the keys of every object sorted: a build of the whole workspace keeps them in the
/// order they were inserted, a build of this crate alone sorts them.
fn sorted(value: Value) -> Value {
    match value {
        Value::Object(map) => {
            let map: std::collections::BTreeMap<String, Value> =
                map.into_iter().map(|(k, v)| (k, sorted(v))).collect();
            Value::Object(map.into_iter().collect())
        }
        other => other,
    }
}

/// The owner approves a report by the sha256 of its bytes, so a change of the code that builds it
/// must not change them: only the random id, the build's version and the order of the keys in a
/// journal line ([`sorted`]) may differ from `tests/report.json`.
#[test]
fn a_report_has_the_pinned_bytes() {
    let (dir, s) = fresh("pinned");
    let events = s.events.clone().unwrap();
    append(
        &events,
        &turn(4, 1, NOON, ok_end(), &[("web_search", false)]),
    );
    append(&events, &background(4, 2, NOON + 30_000));
    let mut lines = turn(
        4,
        3,
        NOON + 60_000,
        json!({"end": "error", "error": "timeout"}),
        &[
            ("mcp__canary-bank-server__list_accounts", true),
            ("web_search", false),
        ],
    );
    for error in ["overloaded", "CANARY-ERROR"] {
        let mut failed = lines[1].clone();
        failed["error"] = json!(error);
        lines.insert(1, failed);
    }
    append(&events, &lines);
    let mut mark = bug("bug1", NOON + 65_000, None);
    mark.comment = Some("It failed, call me at +44 20 7946 0958".to_owned());
    spool::write(&s.spool(), &mark).unwrap();
    let mut store = Store::open(&s.dir).unwrap();
    let window: Vec<Value> = (0..9)
        .map(|n| {
            json!({
                "from": if n % 2 == 0 { "owner" } else { "bot" },
                "text": format!("message {n} to someone@example.org about canary-bank-server"),
                "picked": n != 1
            })
        })
        .collect();
    let input = report::Input {
        words: None,
        story: Some(json!({
            "title": "Accounts of canary-bank-server were not listed",
            "expected": "A list.",
            "actual": "The tool failed, see https://example.org/canary",
            "steps": ["Asked for the accounts", 5, "The tool timed out"],
            "drafted_by": "example-vendor/example-model"
        })),
        exact: vec!["canary-bank-server".to_owned()],
        window,
        no_error_texts: false,
    };

    let (doc, mut r) = report::draft(&mut store, &s, "latest", &input, NOON + 120_000).unwrap();

    assert_eq!(doc.bytes, report::report_bytes(&r).unwrap());
    assert_eq!(doc.sha256, paseka_feedback::sha256_hex(&doc.bytes));
    for line in &mut r.context.journal {
        let Value::Object(keys) = sorted(Value::Object(std::mem::take(line))) else {
            unreachable!()
        };
        *line = keys;
    }
    let bytes = String::from_utf8(report::report_bytes(&r).unwrap())
        .unwrap()
        .replace(&r.header.report_id, "ID")
        .replace(
            &format!("\"paseka\":\"{}\"", r.header.paseka),
            "\"paseka\":\"BUILD\"",
        );
    assert_eq!(bytes, include_str!("report.json").trim_end());
    drop(store);
    fs::remove_dir_all(dir).unwrap();
}

/// The built `paseka-feedback-upload`, the real network path.
fn helper() -> &'static Path {
    Path::new(env!("CARGO_BIN_EXE_paseka-feedback-upload"))
}

/// One request the fake intake took.
#[derive(Debug)]
struct Taken {
    head: String,
    body: Vec<u8>,
}

/// A loopback fake intake that answers `answer(body)` to each request and sends what it took on
/// the channel; its endpoint and the channel.
fn fake_intake(
    answer: impl Fn(&[u8]) -> (u16, String) + Send + 'static,
) -> (
    paseka_feedback::config::Endpoint,
    std::sync::mpsc::Receiver<Taken>,
) {
    use std::io::Read as _;
    let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    let port = listener.local_addr().unwrap().port();
    let (tx, rx) = std::sync::mpsc::channel();
    std::thread::spawn(move || {
        for stream in listener.incoming() {
            let mut stream = stream.unwrap();
            let mut buf = Vec::new();
            let mut piece = [0u8; 4096];
            let end = loop {
                if let Some(i) = buf.windows(4).position(|w| w == b"\r\n\r\n") {
                    break i + 4;
                }
                let n = stream.read(&mut piece).unwrap();
                assert_ne!(n, 0);
                buf.extend_from_slice(&piece[..n]);
            };
            let head = String::from_utf8(buf[..end].to_vec()).unwrap();
            let length: usize = head
                .lines()
                .find_map(|l| {
                    l.to_ascii_lowercase()
                        .strip_prefix("content-length:")
                        .map(|v| v.trim().parse().unwrap())
                })
                .unwrap();
            let mut body = buf.split_off(end);
            while body.len() < length {
                let n = stream.read(&mut piece).unwrap();
                body.extend_from_slice(&piece[..n]);
            }
            let (status, text) = answer(&body);
            write!(
                stream,
                "HTTP/1.1 {status} X\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{text}",
                text.len()
            )
            .unwrap();
            let _ = tx.send(Taken { head, body });
        }
    });
    let endpoint =
        paseka_feedback::config::Endpoint::parse(&format!("http://127.0.0.1:{port}/paseka-intake"))
            .unwrap()
            .unwrap();
    (endpoint, rx)
}

/// A store with one approved batch; its bytes and sha256.
fn approved_batch(name: &str) -> (PathBuf, Settings, Store, Vec<u8>, String) {
    let (dir, s, mut store) = store_with_cases(name);
    let built = batch::digest(&mut store, &s, NOON + 120_000)
        .unwrap()
        .unwrap();
    batch::answer(&mut store, &built.sha256, Answer::Approve, NOON + 130_000).unwrap();
    (dir, s, store, built.bytes, built.sha256)
}

fn state_of(store: &Store, sha: &str) -> String {
    batch::find(&store.conn, sha).unwrap().unwrap().state
}

#[test]
fn an_approved_batch_is_uploaded_byte_for_byte_and_becomes_sent() {
    use paseka_feedback::upload;
    let (dir, mut s, mut store, bytes, sha) = approved_batch("upload-ok");
    let (endpoint, taken) = fake_intake(|body| {
        let sha = paseka_feedback::sha256_hex(body);
        (
            201,
            format!("{{\"id\":\"00aa11bb22cc33dd\",\"sha256\":\"{sha}\"}}"),
        )
    });
    s.endpoint = Some(endpoint);
    // A second /feedback send of the same hash: the approval stands.
    batch::answer(&mut store, &sha[..8], Answer::Approve, NOON + 135_000).unwrap();
    let (done, failed) =
        upload::upload(&mut store, &s, Some(&sha[..8]), NOON + 140_000, helper()).unwrap();
    assert_eq!(failed, None);
    assert_eq!(done.len(), 1);
    assert_eq!(done[0].id, "00aa11bb22cc33dd");
    let got = taken.recv().unwrap();
    assert_eq!(got.body, bytes, "the body is exactly the approved bytes");
    let head = got.head.to_ascii_lowercase();
    assert!(
        head.starts_with("post /paseka-intake/v1/batch http/1.1\r\n"),
        "{head}"
    );
    assert!(
        head.contains(&format!("x-paseka-sha256: {sha}\r\n")),
        "{head}"
    );
    assert!(
        head.contains("content-type: application/json\r\n"),
        "{head}"
    );
    assert!(head.contains("user-agent: paseka-feedback/"), "{head}");
    assert!(!head.contains("cookie"), "{head}");
    assert_eq!(state_of(&store, &sha), "sent");
    let log = batch::sent(&store.conn).unwrap();
    assert_eq!(log.len(), 1);
    assert!(
        log[0].ends_with("sent to 127.0.0.1 as 00aa11bb22cc33dd"),
        "{log:?}"
    );
    // Nothing is left to upload; a sent one is refused before any connection.
    let (done, failed) = upload::upload(&mut store, &s, None, NOON + 150_000, helper()).unwrap();
    assert!(done.is_empty() && failed.is_none());
    assert!(upload::upload(&mut store, &s, Some(&sha), NOON, helper()).is_err());
    assert!(taken.try_recv().is_err());
    drop(store);
    fs::remove_dir_all(dir).unwrap();
}

#[test]
fn a_refused_or_wrong_answer_leaves_the_document_approved() {
    use paseka_feedback::upload;
    let (dir, mut s, mut store, _bytes, sha) = approved_batch("upload-refused");
    let answers = std::sync::Mutex::new(vec![
        (
            201,
            "{\"id\":\"00aa11bb22cc33dd\",\"sha256\":\"0000\"}".to_owned(),
        ),
        (413, "{\"error\":\"too large\"}".to_owned()),
        (500, "x".repeat(2000)),
        (200, "not json".to_owned()),
    ]);
    let (endpoint, taken) = fake_intake(move |_| answers.lock().unwrap().remove(0));
    s.endpoint = Some(endpoint);
    for expect in ["another sha256", "413", "500", "no JSON"] {
        let (done, failed) =
            upload::upload(&mut store, &s, Some(&sha), NOON + 140_000, helper()).unwrap();
        assert_eq!(done, Vec::new());
        let failed = failed.unwrap();
        assert!(failed.contains(expect), "{expect}: {failed}");
        assert!(failed.chars().count() < 400, "{failed}");
        assert_eq!(state_of(&store, &sha), "approved");
        taken.recv().unwrap();
    }
    assert_eq!(batch::sent(&store.conn).unwrap(), Vec::<String>::new());
    drop(store);
    fs::remove_dir_all(dir).unwrap();
}

#[test]
fn nothing_but_an_approved_document_reaches_the_network() {
    use paseka_feedback::upload;
    let (dir, mut s, mut store) = store_with_cases("upload-pending");
    let built = batch::digest(&mut store, &s, NOON + 120_000)
        .unwrap()
        .unwrap();
    // The endpoint off: a clear refusal.
    let err = upload::upload(&mut store, &s, Some(&built.sha256), NOON, helper()).unwrap_err();
    assert!(err.contains("feedback.endpoint is off"), "{err}");
    let (endpoint, taken) = fake_intake(|_| (500, String::new()));
    s.endpoint = Some(endpoint);
    let err = upload::upload(&mut store, &s, Some(&built.sha256), NOON, helper()).unwrap_err();
    assert!(err.contains("pending"), "{err}");
    // Without a hash only approved documents go; there is none.
    let (done, failed) = upload::upload(&mut store, &s, None, NOON, helper()).unwrap();
    assert!(done.is_empty() && failed.is_none());
    // Approved, then edited in the store: refused before any connection.
    batch::answer(&mut store, &built.sha256, Answer::Approve, NOON + 130_000).unwrap();
    let mut edited = built.bytes.clone();
    edited.push(b' ');
    store
        .conn
        .execute(
            "UPDATE doc SET bytes = ?1 WHERE sha256 = ?2",
            rusqlite::params![edited, built.sha256],
        )
        .unwrap();
    assert!(upload::upload(&mut store, &s, Some(&built.sha256), NOON, helper()).is_err());
    assert!(
        taken
            .recv_timeout(std::time::Duration::from_millis(300))
            .is_err(),
        "no request reached the intake"
    );
    // With an endpoint, export writes the file and leaves the document approved for upload.
    store
        .conn
        .execute(
            "UPDATE doc SET bytes = ?1 WHERE sha256 = ?2",
            rusqlite::params![built.bytes, built.sha256],
        )
        .unwrap();
    let out = dir.join("b.json");
    let (doc, _) = batch::export(&mut store, &s, Some(&built.sha256), Some(&out), NOON).unwrap();
    assert_eq!(doc.state, "approved");
    assert_eq!(fs::read(&out).unwrap(), built.bytes);
    assert_eq!(batch::sent(&store.conn).unwrap(), Vec::<String>::new());
    drop(store);
    fs::remove_dir_all(dir).unwrap();
}

/// A money record of the finances plugin (ADR-0142 section 5, ADR-0144, eval
/// `plugin.finances.privacy`): the journal holds the tool's arguments with an amount, the owner's
/// words and a counterparty; the batch names the tool only `mcp` and holds none of them.
#[test]
fn a_finances_record_leaves_nothing_but_mcp() {
    let (dir, s) = fresh("finances");
    let events = s.events.clone().unwrap();
    let mut first = turn(
        5,
        1,
        YESTERDAY,
        json!({"end": "error", "error": "timeout"}),
        &[("mcp__plugins__finances_log", true)],
    );
    for line in &mut first {
        if line["kind"] == "tool" {
            line["args"] = json!(
                r#"{"words": "такси 98765.43 евро", "amount": "98765.43", "currency": "EUR", "counterparty": "Kafana Zlatna"}"#
            );
        }
    }
    append(&events, &first);
    append(
        &events,
        &turn(
            5,
            2,
            YESTERDAY + 60_000,
            ok_end(),
            &[("mcp__plugins__finances_month", false)],
        ),
    );
    let mut store = Store::open(&s.dir).unwrap();
    let built = batch::digest(&mut store, &s, NOON + 120_000)
        .unwrap()
        .unwrap();
    let text = String::from_utf8(built.bytes.clone()).unwrap();
    for canary in ["98765", "такси", "Kafana", "finances", "plugins"] {
        assert!(!text.contains(canary), "{canary} in {text}");
    }
    assert!(text.contains("\"name\":\"mcp\""), "{text}");
    drop(store);
    fs::remove_dir_all(dir).unwrap();
}

/// Stores in the inbox at `root` one C1 `unit_failed` event `id` with `payload`, taken at Unix
/// time `created_s`, as the inbox's `events.sqlite3` keeps it.
fn unit_failed(root: &Path, id: &str, payload: &Value, created_s: f64) {
    fs::create_dir_all(root).unwrap();
    let conn = rusqlite::Connection::open(root.join("events.sqlite3")).unwrap();
    conn.execute_batch(
        "CREATE TABLE IF NOT EXISTS events (
            id TEXT PRIMARY KEY, packet BLOB NOT NULL, digest TEXT NOT NULL,
            status TEXT NOT NULL DEFAULT 'pending', attempts INTEGER NOT NULL DEFAULT 0,
            lease TEXT, lease_until REAL, available REAL NOT NULL DEFAULT 0,
            session_id TEXT, outcome TEXT, created REAL NOT NULL)",
    )
    .unwrap();
    let packet = json!({
        "version": 1, "kind": "unit_failed", "id": id, "payload": payload.to_string(),
        "source_ts": created_s, "trust": "untrusted-source-data", "mac": "0".repeat(64)
    });
    conn.execute(
        "INSERT INTO events(id, packet, digest, created) VALUES(?1, ?2, ?3, ?4)",
        rusqlite::params![
            id,
            packet.to_string().into_bytes(),
            "0".repeat(64),
            created_s
        ],
    )
    .unwrap();
}

fn seconds(ms: i64) -> f64 {
    ms as f64 / 1000.0
}

/// A loopback intake no test of an offer contacts: the endpoint on, so unit reports may be built.
fn intake_on() -> Option<paseka_feedback::config::Endpoint> {
    paseka_feedback::config::Endpoint::parse("http://127.0.0.1:9/paseka-intake").unwrap()
}

/// The PO's test: a failure whose journal tail holds a name, an email, a home path and a chat id
/// gives a report with none of them, and the intake receives exactly the approved bytes.
#[test]
fn a_unit_failure_report_holds_no_personal_data_and_leaves_as_approved() {
    use paseka_feedback::{unit, upload};
    let (dir, mut s) = fresh("unit-private");
    let root = dir.join("inbox");
    let name = "Avery Testperson";
    let email = format!("avery.testperson@{}", "example.org");
    let home = ["", "home", "avery-test", "notes", "diary.txt"].join("/");
    let chat = format!("-100{}", 1_234_567_890_u64);
    let host = "canary-host-name";
    let journal = format!(
        "2026-11-30T12:00:00+00:00 paseka-garden[4242]: owner {name} <{email}> opened {home}\n\
         2026-11-30T12:00:01+00:00 paseka-garden[4242]: telegram chat {chat}: database is locked\n\
         2026-11-30T12:00:01+00:00 systemd[777]: paseka-garden.service: Failed with result 'exit-code'."
    );
    unit_failed(
        &root,
        "core:unit:paseka-garden-0a1b2c3d:exit-code:2026-11-30",
        &json!({"unit": "paseka-garden.service", "host": host, "result": "exit-code", "journal": journal}),
        seconds(NOON),
    );
    s.inbox = Some(root);
    let (endpoint, taken) = fake_intake(|body| {
        let sha = paseka_feedback::sha256_hex(body);
        (
            201,
            format!("{{\"id\":\"00aa11bb22cc33dd\",\"sha256\":\"{sha}\"}}"),
        )
    });
    s.endpoint = Some(endpoint);
    let mut store = Store::open(&s.dir).unwrap();
    let offered = unit::offer(&mut store, &s, "v0.1.0-test", NOON + 60_000).unwrap();
    assert_eq!(offered.len(), 1);
    let (doc, r) = &offered[0];
    let text = String::from_utf8(doc.bytes.clone()).unwrap();
    for private in [
        name,
        "Avery",
        "Testperson",
        "avery",
        email.as_str(),
        "example.org",
        home.as_str(),
        "home",
        "diary",
        chat.as_str(),
        "1234567890",
        "telegram",
        host,
    ] {
        assert!(!text.contains(private), "{private} in {text}");
    }
    let failure = r.context.unit.as_ref().unwrap();
    assert_eq!(
        (
            failure.unit.as_str(),
            failure.result.as_str(),
            failure.class.as_str()
        ),
        ("paseka-garden.service", "exit-code", "database_locked")
    );
    assert_eq!(r.header.install_id, None);
    assert_eq!(r.header.paseka, "v0.1.0-test");
    let shown = report::render(r, &doc.sha256, Language::En, Some("intake.example.org"));
    assert!(shown.contains("A paseka service failed."), "{shown}");
    assert!(
        shown.contains(
            "unit paseka-garden.service, result exit-code, class database_locked, signature"
        ),
        "{shown}"
    );
    assert!(shown.contains(&format!("/feedback send {}", &doc.sha256[..8])));
    let ru = report::render(r, &doc.sha256, Language::Ru, None);
    assert!(ru.contains("Служба Пасеки упала."), "{ru}");

    let approved =
        batch::answer(&mut store, &doc.sha256[..8], Answer::Approve, NOON + 70_000).unwrap();
    assert_eq!(approved.bytes, doc.bytes);
    let (done, failed) = upload::upload(
        &mut store,
        &s,
        Some(&doc.sha256[..8]),
        NOON + 80_000,
        helper(),
    )
    .unwrap();
    assert_eq!(failed, None);
    assert_eq!(done.len(), 1);
    let got = taken.recv().unwrap();
    assert_eq!(
        got.body, approved.bytes,
        "the intake receives the approved bytes"
    );
    assert!(
        got.head
            .to_ascii_lowercase()
            .starts_with("post /paseka-intake/v1/report http/1.1\r\n"),
        "{}",
        got.head
    );
    assert_eq!(state_of(&store, &doc.sha256), "sent");
    assert_eq!(report::issue_url(&approved.bytes).unwrap(), None);
    drop(store);
    fs::remove_dir_all(dir).unwrap();
}

/// One offer per signature and build: a repeat, a declined or an expired one is not offered
/// again under the same build; a new build offers it once more.
#[test]
fn a_unit_failure_is_offered_once_per_signature_and_build() {
    use paseka_contracts::generated::c14::UnitErrorClass;
    use paseka_feedback::unit;
    let (dir, mut s) = fresh("unit-dedup");
    let root = dir.join("inbox");
    let crash = |id: &str, at_ms: i64| {
        unit_failed(
            &root,
            id,
            &json!({"unit": "paseka-engine.service", "host": "h", "result": "exit-code",
                    "journal": "thread 'main' panicked at src/main.rs:1:1"}),
            seconds(at_ms),
        );
    };
    unit_failed(
        &root,
        "old",
        &json!({"unit": "paseka-tg.service", "host": "h", "result": "signal", "journal": ""}),
        seconds(NOON - batch::EXPIRE_MS - 1_000),
    );
    crash("e1", NOON);
    s.inbox = Some(root.clone());
    s.endpoint = intake_on();
    let mut store = Store::open(&s.dir).unwrap();
    let first = unit::offer(&mut store, &s, "v0.1.0-a", NOON + 1_000).unwrap();
    assert_eq!(
        first.len(),
        1,
        "the failure older than a week is not offered"
    );
    let failure = first[0].1.context.unit.clone().unwrap();
    assert_eq!(failure.class, UnitErrorClass::Panic);
    crash("e2", NOON + 2_000);
    let repeat = unit::offer(&mut store, &s, "v0.1.0-a", NOON + 3_000).unwrap();
    assert_eq!(repeat, Vec::new(), "a repeat");
    batch::answer(&mut store, &first[0].0.sha256, Answer::Reject, NOON + 4_000).unwrap();
    crash("e3", NOON + 5_000);
    let declined = unit::offer(&mut store, &s, "v0.1.0-a", NOON + 6_000).unwrap();
    assert_eq!(declined, Vec::new(), "declined");

    crash("e4", NOON + 7_000);
    let again = unit::offer(&mut store, &s, "v0.1.0-b", NOON + 8_000).unwrap();
    assert_eq!(again.len(), 1, "a new build");
    assert_eq!(again[0].1.context.unit.as_ref(), Some(&failure));
    assert_eq!(again[0].1.header.paseka, "v0.1.0-b");
    let late = NOON + 8_000 + batch::EXPIRE_MS + 1;
    let err = batch::answer(&mut store, &again[0].0.sha256, Answer::Approve, late).unwrap_err();
    assert!(err.contains("expired"), "{err}");
    crash("e5", late);
    let expired = unit::offer(&mut store, &s, "v0.1.0-b", late + 1_000).unwrap();
    assert_eq!(expired, Vec::new(), "expired");

    unit_failed(
        &root,
        "e6",
        &json!({"unit": "paseka-garden.service", "host": "h", "result": "exit-code", "journal": ""}),
        seconds(late + 2_000),
    );
    let other = unit::offer(&mut store, &s, "v0.1.0-b", late + 3_000).unwrap();
    assert_eq!(other.len(), 1, "another unit");
    drop(store);
    fs::remove_dir_all(dir).unwrap();
}

/// `preview` without a hash names the pending reports when no batch waits, never `digest`, which
/// makes none for a unit failure alone.
#[test]
fn preview_names_the_pending_report_when_no_batch_waits() {
    let (dir, _) = fresh("preview-report");
    let root = dir.join("inbox");
    let config = dir.join("paseka.toml");
    fs::write(
        &config,
        format!(
            "[inbox]\nroot = \"{}\"\n\n[feedback]\nendpoint = \"http://127.0.0.1:9/paseka-intake\"\n",
            root.display()
        ),
    )
    .unwrap();
    let run = |words: &[&str]| {
        let out = std::process::Command::new(env!("CARGO_BIN_EXE_paseka-feedback"))
            .args(words)
            .arg("--config")
            .arg(&config)
            .env("XDG_STATE_HOME", &dir)
            .output()
            .unwrap();
        (
            out.status.success(),
            String::from_utf8(out.stdout).unwrap(),
            String::from_utf8(out.stderr).unwrap(),
        )
    };
    let fail = |id: &str, unit: &str| {
        unit_failed(
            &root,
            id,
            &json!({"unit": unit, "host": "h", "result": "exit-code", "journal": ""}),
            seconds(time::now_ms() - 1_000),
        );
    };
    let shas = || {
        let conn = rusqlite::Connection::open(dir.join("paseka/feedback/feedback.sqlite")).unwrap();
        let mut stmt = conn.prepare("SELECT sha256 FROM doc ORDER BY id").unwrap();
        stmt.query_map([], |r| r.get::<_, String>(0))
            .unwrap()
            .collect::<Result<Vec<_>, _>>()
            .unwrap()
    };

    let (ok, _, err) = run(&["preview"]);
    assert!(!ok && err.contains("nothing to preview"), "{err}");

    fail("e1", "paseka-tg.service");
    let (ok, digest, err) = run(&["digest"]);
    assert!(
        ok && digest.contains("A paseka service failed."),
        "{digest}{err}"
    );
    let first = shas()[0][..8].to_owned();
    for words in [&["preview"][..], &["preview", "--json"]] {
        let (ok, out, err) = run(words);
        assert!(!ok && out.is_empty(), "{out}");
        assert!(
            err.contains(&format!("`paseka feedback preview {first}`")) && !err.contains("digest"),
            "{err}"
        );
    }
    let (ok, shown, err) = run(&["preview", &first]);
    assert!(ok && shown.contains("paseka-tg.service"), "{shown}{err}");

    fail("e2", "paseka-garden.service");
    assert!(run(&["digest"]).0);
    let second = shas()[1][..8].to_owned();
    let (_, _, err) = run(&["preview"]);
    assert!(
        err.contains("2 reports are") && err.contains(&first) && err.contains(&second),
        "{err}"
    );
    fs::remove_dir_all(dir).unwrap();
}

/// With `feedback.share = off` nothing is built and the inbox is not read: a broken inbox store
/// is no error until sharing is on, and then one line of the digest.
#[test]
fn with_share_off_no_unit_report_is_built_and_the_inbox_is_not_read() {
    use paseka_feedback::config::Share;
    use paseka_feedback::{text, unit};
    let (dir, mut s) = fresh("unit-off");
    let root = dir.join("inbox");
    unit_failed(
        &root,
        "e1",
        &json!({"unit": "paseka-engine.service", "host": "h", "result": "exit-code", "journal": ""}),
        seconds(NOON),
    );
    s.inbox = Some(root.clone());
    s.endpoint = intake_on();
    s.share = Share::Off;
    let mut store = Store::open(&s.dir).unwrap();
    assert_eq!(
        unit::offer(&mut store, &s, "v0.1.0-a", NOON + 1_000).unwrap(),
        Vec::new()
    );
    fs::write(root.join("events.sqlite3"), b"not a database").unwrap();
    assert_eq!(
        unit::offer(&mut store, &s, "v0.1.0-a", NOON + 2_000).unwrap(),
        Vec::new()
    );
    let docs: i64 = store
        .conn
        .query_row("SELECT count(*) FROM doc", [], |r| r.get(0))
        .unwrap();
    assert_eq!(docs, 0);
    s.share = Share::Ask;
    let out = text::digest(&mut store, &s, "v0.1.0-a", NOON + 3_000).unwrap();
    assert!(out.starts_with(text::UNIT_UNREAD), "{out}");
    assert!(out.contains("events.sqlite3"), "{out}");
    assert_eq!(out.lines().count(), 1, "{out}");
    drop(store);
    fs::remove_dir_all(dir).unwrap();
}

/// A unit report leaves only to `feedback.endpoint`: with the endpoint off, or with the issue
/// link on, a failure in the inbox builds no document and the digest offers no report.
#[test]
fn a_unit_report_is_built_only_when_it_can_leave_to_the_endpoint_alone() {
    use paseka_feedback::text;
    for issue_link in [false, true] {
        let (dir, mut s) = fresh(if issue_link {
            "unit-issue-link"
        } else {
            "unit-endpoint-off"
        });
        let root = dir.join("inbox");
        unit_failed(
            &root,
            "e1",
            &json!({"unit": "paseka-engine.service", "host": "h", "result": "exit-code", "journal": ""}),
            seconds(NOON),
        );
        s.inbox = Some(root);
        if issue_link {
            s.endpoint = intake_on();
            s.issue_link = true;
        }
        let mut store = Store::open(&s.dir).unwrap();
        let out = text::digest(&mut store, &s, "v0.1.0-a", NOON + 1_000).unwrap();
        assert_eq!(out, "nothing new to offer\n", "issue link {issue_link}");
        let docs: i64 = store
            .conn
            .query_row("SELECT count(*) FROM doc", [], |r| r.get(0))
            .unwrap();
        assert_eq!(docs, 0, "issue link {issue_link}");
        drop(store);
        fs::remove_dir_all(dir).unwrap();
    }
}

/// A malformed `unit_failed` row is passed over for good and the valid one after it is offered;
/// an inbox that cannot be read is one line beside the batch summary.
#[test]
fn a_broken_inbox_row_or_store_leaves_the_batch_summary_standing() {
    use paseka_feedback::text;
    const SUMMARY: &str = "What is inside: paseka feedback preview --json";
    let (dir, mut s, mut store) = store_with_cases("unit-broken");
    let root = dir.join("inbox");
    unit_failed(
        &root,
        "bad",
        &json!({"unit": "paseka-engine.service"}),
        seconds(NOON),
    );
    unit_failed(
        &root,
        "good",
        &json!({"unit": "paseka-garden.service", "host": "h", "result": "exit-code", "journal": ""}),
        seconds(NOON + 1_000),
    );
    s.inbox = Some(root);
    s.endpoint = intake_on();
    let out = text::digest(&mut store, &s, "v0.1.0-a", NOON + 120_000).unwrap();
    assert!(out.contains(SUMMARY), "{out}");
    assert!(
        out.contains("unit paseka-garden.service, result exit-code"),
        "{out}"
    );
    assert!(!out.contains(text::UNIT_UNREAD), "{out}");
    let reports: i64 = store
        .conn
        .query_row("SELECT count(*) FROM doc WHERE kind = 'report'", [], |r| {
            r.get(0)
        })
        .unwrap();
    assert_eq!(reports, 1);
    let again = text::digest(&mut store, &s, "v0.1.0-a", NOON + 130_000).unwrap();
    assert!(again.contains(SUMMARY), "{again}");
    assert!(!again.contains("A paseka service failed."), "{again}");
    assert!(!again.contains(text::UNIT_UNREAD), "{again}");

    s.inbox = Some(dir.join("no-inbox"));
    let missing = text::digest(&mut store, &s, "v0.1.0-a", NOON + 140_000).unwrap();
    assert!(missing.contains(SUMMARY), "{missing}");
    let unread: Vec<&str> = missing
        .lines()
        .filter(|l| l.starts_with(text::UNIT_UNREAD))
        .collect();
    assert_eq!(unread.len(), 1, "{missing}");
    drop(store);
    fs::remove_dir_all(dir).unwrap();
}

/// Turns are kept 90 days, so the report never names a longer period (issue 1215).
#[test]
fn insights_name_no_more_days_than_the_turns_are_kept() {
    let (dir, s) = fresh("insights-days");
    let store = Store::open(&s.dir).unwrap();
    for (asked, says) in [(365, "the last 90 days"), (30, "the last 30 days")] {
        let out = insights::insights(&store.conn, asked, NOON).unwrap();
        assert!(out.contains(says), "{asked}: {out}");
    }
    drop(store);
    fs::remove_dir_all(&dir).unwrap();
}

/// With `feedback.collect = false` a `/bug` records nothing and drafts nothing: the newest mark of
/// the store is an old one, of another turn than the owner means now.
#[test]
fn with_collection_off_a_bug_is_refused_and_no_old_turn_is_drafted() {
    let (dir, mut s, mut store) = store_with_cases("collect-off");
    collect::collect(&mut store, &s, NOON).unwrap();
    s.collect = false;
    let input = report::Input::default();
    let err = report::draft(&mut store, &s, "latest", &input, NOON + 1_000).unwrap_err();
    assert!(err.contains("feedback.collect is off"), "{err}");
    // A case the owner names is drafted as before.
    report::draft(&mut store, &s, "mark:bug1", &input, NOON + 1_000).unwrap();
    drop(store);

    let config = dir.join("paseka.toml");
    fs::write(&config, "[feedback]\ncollect = false\n").unwrap();
    let mark = |words: &[&str]| {
        std::process::Command::new(env!("CARGO_BIN_EXE_paseka-feedback"))
            .arg("mark")
            .args(words)
            .arg("--config")
            .arg(&config)
            .env("XDG_STATE_HOME", &dir)
            .output()
            .unwrap()
    };
    let bug = mark(&["--kind", "bug", "--comment", "new words"]);
    let err = String::from_utf8(bug.stderr).unwrap();
    assert!(!bug.status.success(), "a refused /bug drafts nothing");
    assert!(err.contains("feedback.collect is off"), "{err}");
    assert!(mark(&["--reaction", "👎"]).status.success());
    let spool = Settings::defaults(dir.join("paseka/feedback")).spool();
    assert!(spool::list(&spool).is_empty(), "a mark nothing reads");
    fs::remove_dir_all(dir).unwrap();
}

/// The guard removes the names the owner chose, not those of paseka's own MCP servers, which are
/// parts of ordinary words.
#[test]
fn the_names_of_pasekas_own_servers_are_no_names_of_the_owner() {
    let (dir, own, mut store) = store_with_cases("own-servers");
    let config = dir.join("paseka.toml");
    fs::write(
        &config,
        "[engine.mcp.hive]\nurl = \"http://127.0.0.1:1/mcp\"\n[engine.mcp.plugins]\nurl = \"http://127.0.0.1:1/mcp\"\n\
         [engine.mcp.canary-bank]\nurl = \"http://127.0.0.1:1/mcp\"\n",
    )
    .unwrap();
    let mut s = Settings::load(Some(&config), |n| {
        (n == "XDG_STATE_HOME").then(|| dir.clone().into_os_string())
    })
    .unwrap();
    s.events = own.events;
    s.dir = own.dir;
    let input = report::Input {
        words: Some("The archive and the plugins lost canary-bank.".to_owned()),
        ..Default::default()
    };
    let (_, r) = report::draft(&mut store, &s, "latest", &input, NOON).unwrap();
    assert_eq!(
        r.story.owner_words,
        "The archive and the plugins lost [removed: name]."
    );
    drop(store);
    fs::remove_dir_all(dir).unwrap();
}

/// The reports of failed services are no drafts: they leave the day's drafts of `/bug` whole.
#[test]
fn a_service_report_takes_no_draft_of_the_day() {
    let (dir, mut s, mut store) = store_with_cases("drafts-of-the-day");
    let root = dir.join("inbox");
    unit_failed(
        &root,
        "e1",
        &json!({"unit": "paseka-tg.service", "host": "h", "result": "signal", "journal": ""}),
        seconds(NOON),
    );
    s.inbox = Some(root);
    s.endpoint = intake_on();
    s.bug_drafts_per_day = 1;
    let offered = paseka_feedback::unit::offer(&mut store, &s, "v0.1.0-test", NOON).unwrap();
    assert_eq!(offered.len(), 1);
    let input = report::Input {
        story: Some(json!({"title": "T", "expected": "E", "actual": "A", "steps": []})),
        ..Default::default()
    };
    let (_, first) = report::draft(&mut store, &s, "latest", &input, NOON + 1_000).unwrap();
    assert_eq!(first.story.title, "T");
    let (_, second) = report::draft(&mut store, &s, "latest", &input, NOON + 2_000).unwrap();
    assert_eq!(second.story.title, "", "the day's one draft is used");
    drop(store);
    fs::remove_dir_all(dir).unwrap();
}

/// A no after a yes that could not be delivered: a later `upload` sends nothing. What was sent
/// cannot be taken back.
#[test]
fn an_approved_document_can_be_withdrawn_until_it_is_sent() {
    use paseka_feedback::upload;
    let (dir, mut s, mut store, _, sha) = approved_batch("withdraw");
    s.endpoint = intake_on();
    let doc = batch::answer(&mut store, &sha[..8], Answer::Reject, NOON + 140_000).unwrap();
    assert_eq!(doc.state, "rejected");
    let (done, failed) = upload::upload(&mut store, &s, None, NOON + 150_000, helper()).unwrap();
    assert!(done.is_empty() && failed.is_none());
    let err = batch::answer(&mut store, &sha, Answer::Approve, NOON + 160_000).unwrap_err();
    assert!(err.contains("already rejected"), "{err}");
    drop(store);
    fs::remove_dir_all(dir).unwrap();

    let (dir, s, mut store, _, sha) = approved_batch("withdraw-sent");
    batch::export(&mut store, &s, Some(&sha), None, NOON + 140_000).unwrap();
    let err = batch::answer(&mut store, &sha, Answer::Reject, NOON + 150_000).unwrap_err();
    assert!(err.contains("already sent"), "{err}");
    drop(store);
    fs::remove_dir_all(dir).unwrap();
}

/// The files under `dir` that hold `word`.
fn files_with(dir: &Path, word: &str) -> Vec<PathBuf> {
    let mut found = Vec::new();
    for entry in fs::read_dir(dir).unwrap() {
        let path = entry.unwrap().path();
        if path.is_dir() {
            found.extend(files_with(&path, word));
        } else if fs::read(&path)
            .unwrap()
            .windows(word.len())
            .any(|w| w == word.as_bytes())
        {
            found.push(path);
        }
    }
    found
}

/// `forget --all` leaves the owner's words in no file: not in the database, its WAL, an exported
/// report or a mark that was not collected yet.
#[test]
fn forget_all_leaves_the_words_in_no_file_of_the_state() {
    const WORD: &str = "CANARY-COMMENT";
    let (dir, s, mut store) = store_with_cases("forget-files");
    let input = report::Input {
        words: Some(format!("{WORD} the answer was late")),
        ..report::Input::default()
    };
    let (doc, _) = report::draft(&mut store, &s, "latest", &input, NOON).unwrap();
    batch::answer(&mut store, &doc.sha256, Answer::Approve, NOON + 1_000).unwrap();
    let (_, file) = batch::export(&mut store, &s, Some(&doc.sha256), None, NOON + 2_000).unwrap();
    let late = Mark {
        id: "bug2".to_owned(),
        at_ms: NOON + 3_000,
        kind: "bug".to_owned(),
        turn: None,
        answer_ms: None,
        comment: Some(format!("{WORD} again")),
    };
    let mark = spool::write(&s.spool(), &late).unwrap();
    let before = files_with(&s.dir, WORD);
    assert!(
        before.contains(&file) && before.contains(&mark),
        "{before:?}"
    );
    assert!(before.len() > 2, "the store holds the words: {before:?}");

    batch::forget(&mut store, &s, true).unwrap();
    assert_eq!(files_with(&s.dir, WORD), Vec::<PathBuf>::new());
    // Again, with nothing left to remove.
    batch::forget(&mut store, &s, true).unwrap();
    drop(store);
    fs::remove_dir_all(dir).unwrap();
}

/// Without `--all` the exported files stay, and the deleted cases and pending report are gone from
/// the store's files.
#[test]
fn forget_keeps_the_exported_files_and_scrubs_the_cases() {
    const WORD: &str = "CANARY-COMMENT";
    let (dir, s, mut store) = store_with_cases("forget-cases");
    collect::collect(&mut store, &s, NOON).unwrap();
    assert_ne!(files_with(&s.dir, WORD), Vec::<PathBuf>::new());
    let kept = s.out().join("paseka-report.json");
    fs::create_dir_all(s.out()).unwrap();
    fs::write(&kept, "exported").unwrap();
    batch::forget(&mut store, &s, false).unwrap();
    assert_eq!(files_with(&s.dir, WORD), Vec::<PathBuf>::new());
    assert!(kept.exists());
    drop(store);
    fs::remove_dir_all(dir).unwrap();
}

/// Answered, expired and replaced documents go after their time; an approved one waits for its
/// delivery, and a batch stays while a day it covers could be offered again.
#[test]
fn old_documents_are_removed_after_their_time_and_an_approved_one_is_not() {
    let (dir, s, mut store) = store_with_cases("doc-retention");
    let day = time::DAY_MS;
    let old = |days: i64| NOON - days * day - 1;
    let rows = [
        ("report", "rejected", old(90), false),
        ("report", "sent", old(90), false),
        ("report", "expired", old(90), false),
        ("report", "rejected", old(89), true),
        ("report", "approved", old(500), true),
        ("batch", "replaced", old(90), false),
        ("batch", "sent", old(90), true),
        ("batch", "rejected", old(399), true),
        ("batch", "sent", old(400), false),
    ];
    for (n, (kind, state, at, _)) in rows.iter().enumerate() {
        store
            .conn
            .execute(
                "INSERT INTO doc(id, kind, created_ms, bytes, sha256, state, decided_ms)
                 VALUES(?1, ?2, ?3, x'00', ?4, ?5, ?3)",
                rusqlite::params![n as i64 + 1, kind, at, format!("{n:064}"), state],
            )
            .unwrap();
    }
    collect::collect(&mut store, &s, NOON).unwrap();
    for (n, (kind, state, _, kept)) in rows.iter().enumerate() {
        let found = batch::find(&store.conn, &format!("{n:064}")).unwrap();
        assert_eq!(found.is_some(), *kept, "{n}: {kind} {state}");
    }
    drop(store);
    fs::remove_dir_all(dir).unwrap();
}

/// A no to an older report of a turn leaves the case at its newer one, which still waits.
#[test]
fn a_no_to_an_older_report_leaves_the_newer_one_pending_in_its_case() {
    let (dir, s, mut store) = store_with_cases("older-report");
    let input = report::Input::default();
    let (first, _) = report::draft(&mut store, &s, "latest", &input, NOON).unwrap();
    batch::answer(&mut store, &first.sha256, Answer::Approve, NOON + 1_000).unwrap();
    let (second, _) = report::draft(&mut store, &s, "latest", &input, NOON + 2_000).unwrap();
    let case = |store: &Store| -> String {
        store
            .conn
            .query_row(
                "SELECT report FROM \"case\" WHERE report IS NOT NULL",
                [],
                |r| r.get(0),
            )
            .unwrap()
    };
    batch::answer(&mut store, &first.sha256, Answer::Reject, NOON + 3_000).unwrap();
    assert_eq!(case(&store), "pending");
    batch::answer(&mut store, &second.sha256, Answer::Reject, NOON + 4_000).unwrap();
    assert_eq!(case(&store), "rejected");
    drop(store);
    fs::remove_dir_all(dir).unwrap();
}

/// A report carries the install id a batch made and renews one older than 90 days; it makes none.
#[test]
fn a_report_renews_an_old_install_id_and_makes_no_first_one() {
    let (dir, s, mut store) = store_with_cases("install-id");
    let input = report::Input::default();
    let id = |store: &mut Store, at_ms: i64| {
        let (_, r) = report::draft(store, &s, "latest", &input, at_ms).unwrap();
        r.header.install_id
    };
    assert_eq!(id(&mut store, NOON), None);
    let old = batch::install_id(&store, NOON - 200 * time::DAY_MS).unwrap();
    let new = id(&mut store, NOON).unwrap();
    assert_ne!(new, old);
    assert_eq!(id(&mut store, NOON + time::DAY_MS), Some(new));
    drop(store);
    fs::remove_dir_all(dir).unwrap();
}
