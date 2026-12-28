//! Weigh-ins in the activity program (ADR-0165, ADR-0167 section 10), through its tool seam: the
//! program binary reads the request and the host's scripted `CallResult` lines on stdin and
//! writes its `Call` lines and its response on stdout. By hand, the duplicate within the hour is
//! asked of `data_query` and the entry goes out as one `data.weight` record with a new hand id;
//! a correction or a deletion is a `data_correct`; the view reads the layer page by page, the
//! day's weight its last record by time; a run that may not call refuses. Weight is not a kind.
//! Fictional data.

#![allow(missing_docs, clippy::unwrap_used, clippy::too_many_lines)]

use std::io::{BufRead, BufReader, Write};
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};

use paseka_contracts::generated::c12::{
    Context, ContextLang, Op, RefusalCode, Request, RequestFace, RequestType, Response,
};
use paseka_plugin_activity::time;
use serde_json::{Map, Value, json};

struct Store {
    dir: PathBuf,
    settings: Map<String, Value>,
}

impl Drop for Store {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.dir);
    }
}

fn package() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("../../plugins/activity")
}

/// 2026-01-15 (a Thursday) 09:00 UTC.
fn now() -> i64 {
    time::days_from_civil(2026, 1, 15) * 86_400 + 9 * 3600
}

/// What one run of the program wrote: its `Call` lines and its response.
struct Run {
    calls: Vec<Value>,
    response: Response,
}

impl Run {
    fn ok(&self) -> &Value {
        assert!(self.response.ok, "{:?}", self.response.refusal);
        self.response.result.as_ref().unwrap()
    }

    fn refused(&self) -> RefusalCode {
        assert!(!self.response.ok, "{:?}", self.response.result);
        self.response.refusal.as_ref().unwrap().code
    }

    fn records_sent(&self) -> Vec<Value> {
        self.response
            .events
            .iter()
            .flatten()
            .filter(|e| e.name == "data.weight")
            .flat_map(|e| e.payload["records"].as_array().unwrap().clone())
            .collect()
    }
}

/// Takes the `source_ref` out of the hand record `sent`: `activity:hand:` and a random id.
fn take_hand_ref(sent: &mut Value) -> String {
    let taken = sent.as_object_mut().unwrap().remove("source_ref").unwrap();
    let source_ref = taken.as_str().unwrap().to_owned();
    let id = source_ref.strip_prefix("activity:hand:").unwrap();
    assert!(
        id.len() == 32 && id.bytes().all(|b| b.is_ascii_hexdigit()),
        "{source_ref}"
    );
    source_ref
}

/// The host's answer to a call of `tool`: its result.
fn answer(tool: &str, result: &Value) -> Value {
    json!({"type": "result", "tool": tool, "ok": true, "result": result})
}

/// The host's refusal of a call of `tool`.
fn refusal(tool: &str, code: &str, message: &str) -> Value {
    json!({"type": "result", "tool": tool, "ok": false,
           "refusal": {"code": code, "message": message}})
}

/// A `data_query` page of `records`, with `next` when given.
fn page(records: &[Value], next: Option<u64>) -> Value {
    let mut p = json!({"records": records});
    if let Some(n) = next {
        p["next"] = json!(n);
    }
    answer("data_query", &p)
}

/// A path of a layer record: `source` (a connector or `hand`) at UTC `at` (`YYYY-MM-DDTHH:MM`).
fn path(source: &str, n: u32, at: &str, grams: i64) -> Value {
    let (writer, what) = if source == "hand" {
        ("activity", "hand")
    } else {
        (source, "weight")
    };
    let mut delivered = json!({
        "source_ref": format!("{writer}:{what}:{n}"), "at": format!("{at}:00+00:00"),
        "at_local": at.replace('T', " "), "day": &at[..10], "weight_g": grams,
    });
    if source == "hand" {
        delivered["source_type"] = json!("chat");
    } else {
        delivered["source_type"] = json!("index_scale");
    }
    json!({"source": source, "writer": writer, "source_ref": delivered["source_ref"],
           "delivered": delivered, "last_seen": now(), "removed": false})
}

/// A live layer record `id` showing `grams` at UTC `at` with `paths`.
fn record(id: u64, at: &str, grams: i64, paths: &[Value]) -> Value {
    json!({
        "id": id, "type": "weight", "revision": 1, "at": format!("{at}:00+00:00"),
        "at_local": at.replace('T', " "), "day": &at[..10], "value": {"weight_g": grams},
        "corrected": false, "deleted": false, "sources": paths,
    })
}

impl Store {
    /// A store migrated by the package of this repository.
    fn new(tag: &str) -> Self {
        let store = Self::bare(tag);
        store.migrate(&package());
        store
    }

    fn bare(tag: &str) -> Self {
        let dir = std::env::temp_dir().join(format!(
            "paseka-activity-weight-{tag}-{}",
            std::process::id()
        ));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        Self {
            dir,
            settings: Map::new(),
        }
    }

    fn migrate(&self, package: &Path) {
        let mut request = self.request(Op::Migrate, None, json!({}), true);
        request.package = package.display().to_string();
        let run = run(&request, &[]);
        assert!(run.response.ok, "migrate: {:?}", run.response.refusal);
    }

    fn sql(&self) -> rusqlite::Connection {
        rusqlite::Connection::open(self.dir.join("store.sqlite")).unwrap()
    }

    fn count(&self, sql: &str) -> i64 {
        self.sql().query_row(sql, [], |r| r.get(0)).unwrap()
    }

    fn request(&self, op: Op, tool: Option<&str>, args: Value, may_call: bool) -> Request {
        Request {
            r#type: RequestType::Request,
            id: "test".to_owned(),
            op,
            tool: tool.map(str::to_owned),
            args: match args {
                Value::Object(map) => Some(map),
                _ => None,
            },
            context: Context {
                day: "2026-01-15".to_owned(),
                now: u64::try_from(now()).unwrap(),
                tz: "Etc/UTC".to_owned(),
                utc_offset: 0,
                day_start: "02:00".to_owned(),
                lang: ContextLang::Ru,
            },
            package: package().display().to_string(),
            store: self.dir.display().to_string(),
            settings: self.settings.clone(),
            dated: None,
            face: RequestFace::Agent,
            event: None,
            on_behalf_of: None,
            may_call,
            broker: None,
            secrets: None,
            subscribed: None,
        }
    }

    fn call(&self, tool: &str, args: Value, answers: &[Value]) -> Run {
        run(&self.request(Op::Call, Some(tool), args, true), answers)
    }
}

/// Runs the program on `request` with the host's `answers`, one line each, after it.
fn run(request: &Request, answers: &[Value]) -> Run {
    let mut child = Command::new(env!("CARGO_BIN_EXE_paseka-plugin-activity"))
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .spawn()
        .unwrap();
    {
        let mut stdin = child.stdin.take().unwrap();
        writeln!(stdin, "{}", serde_json::to_string(request).unwrap()).unwrap();
        for a in answers {
            writeln!(stdin, "{a}").unwrap();
        }
    }
    let mut calls = Vec::new();
    let mut response = None;
    for line in BufReader::new(child.stdout.take().unwrap()).lines() {
        let line: Value = serde_json::from_str(&line.unwrap()).unwrap();
        match line["type"].as_str() {
            Some("call") => calls.push(line),
            Some("response") => response = Some(serde_json::from_value(line).unwrap()),
            other => panic!("an unexpected line of type {other:?}"),
        }
    }
    assert!(child.wait().unwrap().success());
    Run {
        calls,
        response: response.unwrap(),
    }
}

/// The `args` of each `Call` of `tool` among `calls`.
fn args_of(calls: &[Value], tool: &str) -> Vec<Value> {
    calls
        .iter()
        .filter(|c| c["tool"] == json!(tool))
        .map(|c| c["args"].clone())
        .collect()
}

#[test]
fn a_weigh_in_by_hand_asks_for_a_duplicate_and_sends_one_record() {
    let s = Store::new("hand");
    let run = s.call(
        "activity_weight_log",
        json!({"weight_kg": "78,4", "words": "вешу 78,4"}),
        &[page(&[], None)],
    );
    assert_eq!(
        args_of(&run.calls, "data_query"),
        [json!({"type": "weight", "from": "2026-01-14", "to": "2026-01-16", "limit": 500})]
    );
    let w = &run.ok()["logged"];
    assert_eq!(
        (&w["id"], &w["weight_kg"], &w["text"], &w["detail"]),
        (
            &Value::Null,
            &json!(78.4),
            &json!("78,4 кг"),
            &json!("вручную")
        )
    );
    assert_eq!(
        (&w["local_at"], &w["day"], &w["fixed"]),
        (
            &json!("2026-01-15 09:00"),
            &json!("2026-01-15"),
            &json!(false)
        )
    );
    assert_eq!(
        w["sources"],
        json!([{"source": "hand", "label": "вручную", "origin": "chat", "weight_kg": 78.4,
                "local_at": "2026-01-15 09:00", "words": "вешу 78,4"}])
    );
    assert_eq!(run.ok().get("joined"), None);
    let mut sent = run.records_sent();
    let first = take_hand_ref(&mut sent[0]);
    assert_eq!(
        sent,
        [json!({
            "at": "2026-01-15T09:00:00+00:00",
            "at_local": "2026-01-15 09:00", "day": "2026-01-15", "weight_g": 78_400,
            "source_type": "chat", "words": "вешу 78,4"
        })]
    );
    // The same weight by hand within the hour, as the layer shows it, is a duplicate.
    let filed = record(
        7,
        "2026-01-15T09:00",
        78_450,
        &[
            path("garmin", 3, "2026-01-15T08:58", 78_450),
            path("hand", 1, "2026-01-15T09:00", 78_400),
        ],
    );
    let twin = s.call(
        "activity_weight_log",
        json!({"weight_kg": 78.4, "at": "08:20"}),
        &[page(&[filed], None)],
    );
    assert_eq!(twin.refused(), RefusalCode::Duplicate);
    assert!(
        twin.response
            .refusal
            .as_ref()
            .unwrap()
            .message
            .contains("weigh-in 7")
    );
    assert_eq!(twin.records_sent(), Vec::<Value>::new());
    // The scale's own grams are no hand entry: another weight by hand is logged.
    let other = s.call(
        "activity_weight_log",
        json!({"weight_kg": 78.45, "at": "08:30"}),
        &[page(
            &[record(
                7,
                "2026-01-15T09:00",
                78_450,
                &[path("garmin", 3, "2026-01-15T08:58", 78_450)],
            )],
            None,
        )],
    );
    let second = take_hand_ref(&mut other.records_sent()[0]);
    // force logs it without asking; every entry has its own id.
    let forced = s.call(
        "activity_weight_log",
        json!({"weight_kg": 78.4, "at": "08:20", "force": true, "origin": "web"}),
        &[],
    );
    assert_eq!(forced.calls, Vec::<Value>::new());
    let mut sent = forced.records_sent();
    let third = take_hand_ref(&mut sent[0]);
    assert!(first != second && first != third && second != third);
    assert_eq!(sent[0]["source_type"], json!("web"));
    assert_eq!(forced.ok()["logged"]["sources"][0]["origin"], json!("web"));
    // Not a body weight, or in the future: refused, nothing sent.
    for args in [
        json!({"weight_kg": "7800"}),
        json!({"weight_kg": "78", "at": "2026-01-15 12:00"}),
    ] {
        let run = s.call("activity_weight_log", args, &[]);
        assert_eq!(run.refused(), RefusalCode::Invalid);
        assert_eq!(run.calls, Vec::<Value>::new());
    }
    // A refusal of the host is the tool's.
    let refused = s.call(
        "activity_weight_log",
        json!({"weight_kg": 79}),
        &[refusal("data_query", "unavailable", "the host is busy")],
    );
    assert_eq!(refused.refused(), RefusalCode::Unavailable);
    // Weight is not a kind.
    assert_eq!(s.count("SELECT count(*) FROM kind"), 0);
    assert_eq!(s.count("SELECT count(*) FROM entry"), 0);
}

#[test]
fn a_run_that_may_not_call_refuses_the_weight_tools() {
    let s = Store::new("relayed");
    for (tool, args) in [
        ("activity_weight", json!({})),
        ("activity_weight_log", json!({"weight_kg": 78})),
        (
            "activity_weight_correct",
            json!({"id": 4, "weight_kg": 78, "reason": "x"}),
        ),
    ] {
        let run = run(&s.request(Op::Call, Some(tool), args, false), &[]);
        assert_eq!(run.refused(), RefusalCode::NotAllowed, "{tool}");
        assert_eq!(run.calls, Vec::<Value>::new());
    }
}

#[test]
fn the_web_form_logs_a_day_and_time_and_an_empty_time_is_now_or_noon() {
    let s = Store::new("form");
    let at = |args: Value| {
        let run = s.call("activity_weight_log", args, &[page(&[], None)]);
        let w = run.ok()["logged"].clone();
        let sent = run.records_sent()[0].clone();
        assert_eq!(sent["at_local"], w["local_at"]);
        (w["local_at"].clone(), w["day"].clone(), sent["at"].clone())
    };
    assert_eq!(
        at(json!({"weight_kg": 79.2, "day": "2026-01-10", "time": "07:30", "origin": "web"})),
        (
            json!("2026-01-10 07:30"),
            json!("2026-01-10"),
            json!("2026-01-10T07:30:00+00:00")
        )
    );
    // A time before the day's start (02:00) is the next calendar date of that logical day.
    assert_eq!(
        at(json!({"weight_kg": 79.0, "day": "2026-01-10", "time": "01:30", "origin": "web"})),
        (
            json!("2026-01-11 01:30"),
            json!("2026-01-10"),
            json!("2026-01-11T01:30:00+00:00")
        )
    );
    assert_eq!(
        at(json!({"weight_kg": 78.8, "day": "2026-01-12", "origin": "web"})).0,
        json!("2026-01-12 12:00")
    );
    assert_eq!(
        at(json!({"weight_kg": 78.6, "day": "2026-01-15", "origin": "web"})).0,
        json!("2026-01-15 09:00")
    );
}

#[test]
fn the_view_reads_the_layer_page_by_page_and_shows_the_days_last_weigh_in() {
    let s = Store::new("view");
    let december = record(
        1,
        "2025-12-10T07:40",
        80_000,
        &[path("garmin", 1, "2025-12-10T07:40", 80_000)],
    );
    let mut evening = record(
        3,
        "2026-01-14T20:00",
        78_900,
        &[path("hand", 4, "2026-01-14T20:00", 78_900)],
    );
    evening["sources"][0]["delivered"]["words"] = json!("вечером 78,9");
    let mut gone = path("garmin", 9, "2026-01-14T07:50", 78_470);
    gone["removed"] = json!(true);
    let morning = record(
        5,
        "2026-01-14T07:52",
        78_450,
        &[
            path("garmin", 2, "2026-01-14T07:52", 78_450),
            path("hand", 3, "2026-01-14T08:30", 78_400),
            gone,
        ],
    );
    let mut fixed = record(
        6,
        "2026-01-15T07:30",
        78_200,
        &[path("garmin", 5, "2026-01-15T07:31", 78_650)],
    );
    fixed["corrected"] = json!(true);
    fixed["revision"] = json!(3);
    let run = s.call(
        "activity_weight",
        json!({}),
        &[
            page(&[december.clone(), evening.clone()], Some(3)),
            page(&[morning.clone(), fixed.clone()], None),
        ],
    );
    assert_eq!(
        args_of(&run.calls, "data_query"),
        [
            json!({"type": "weight", "from": "2025-10-18", "to": "2026-01-15", "limit": 500}),
            json!({"type": "weight", "from": "2025-10-18", "to": "2026-01-15", "limit": 500,
                   "after": 3}),
        ]
    );
    let view = run.ok();
    let days = view["days"].as_array().unwrap();
    assert_eq!(days.len(), 90);
    // The day's weight is its last record by time; a day without one is unknown, never 0.
    assert_eq!(days[88], json!({"day": "2026-01-14", "weight_kg": 78.9}));
    assert_eq!(days[87], json!({"day": "2026-01-13", "weight_kg": null}));
    assert_eq!(days[89], json!({"day": "2026-01-15", "weight_kg": 78.2}));
    assert_eq!(view["floor"], json!(77));
    assert_eq!(view["count"], json!(4));
    let ids: Vec<&Value> = view["records"]
        .as_array()
        .unwrap()
        .iter()
        .map(|r| &r["id"])
        .collect();
    assert_eq!(ids, [&json!(1), &json!(5), &json!(3), &json!(6)]);
    let joined = &view["records"][1];
    assert_eq!(joined["detail"], json!("Garmin, весы + вручную"));
    assert_eq!(
        joined["sources"],
        json!([
            {"source": "garmin", "label": "Garmin, весы", "origin": "source:garmin",
             "weight_kg": 78.45, "local_at": "2026-01-14 07:52"},
            {"source": "hand", "label": "вручную", "origin": "chat", "weight_kg": 78.4,
             "local_at": "2026-01-14 08:30"}
        ])
    );
    assert_eq!(
        view["records"][2]["sources"][0]["words"],
        json!("вечером 78,9")
    );
    let last = &view["last_weigh_in"];
    assert_eq!(
        (
            &last["id"],
            &last["fixed"],
            &last["revision"],
            &last["weight_kg"]
        ),
        (&json!(6), &json!(true), &json!(3), &json!(78.2))
    );
    assert_eq!(last["detail"], json!("Garmin, весы · исправлено"));
    assert_eq!(last["change_30d_kg"], json!(-1.8));
    assert_eq!(view["last"]["value"], json!(78.2));
    assert_eq!(
        view["last"]["note"],
        json!("15 янв. 07:30 · Garmin, весы · исправлено · −1,8 кг за 30 дней")
    );

    // A week: the change looks back before the period, read once from the history.
    let run = s.call(
        "activity_weight",
        json!({"days": 7}),
        &[
            page(&[evening, morning, fixed], None),
            page(&[december], None),
        ],
    );
    assert_eq!(
        args_of(&run.calls, "data_query"),
        [
            json!({"type": "weight", "from": "2026-01-09", "to": "2026-01-15", "limit": 500}),
            json!({"type": "weight", "from": "1970-01-01", "to": "2026-01-08", "limit": 500}),
        ]
    );
    assert_eq!(run.ok()["last_weigh_in"]["change_30d_kg"], json!(-1.8));
    assert_eq!(
        s.call("activity_weight", json!({"days": 3}), &[]).refused(),
        RefusalCode::Invalid
    );
    // No weigh-in at all.
    let none = s.call(
        "activity_weight",
        json!({"days": 7}),
        &[page(&[], None), page(&[], None)],
    );
    assert_eq!(none.ok()["last_weigh_in"], Value::Null);
    assert_eq!(none.ok()["last"]["value"], Value::Null);
}

#[test]
fn a_correction_and_a_deletion_go_to_data_correct() {
    let s = Store::new("correct");
    let shown = record(
        41,
        "2026-01-14T07:52",
        78_450,
        &[path("garmin", 2, "2026-01-14T07:52", 78_450)],
    );
    let mut fixed = shown.clone();
    fixed["value"]["weight_g"] = json!(78_000);
    fixed["corrected"] = json!(true);
    fixed["revision"] = json!(2);
    let run = s.call(
        "activity_weight_correct",
        json!({"id": 41, "weight_kg": "78", "reason": "весы врут на 450 г"}),
        &[answer("data_correct", &fixed)],
    );
    assert_eq!(
        args_of(&run.calls, "data_correct"),
        [json!({"type": "weight", "id": 41, "weight_g": 78_000, "reason": "весы врут на 450 г"})]
    );
    let w = &run.ok()["weigh_in"];
    assert_eq!(
        (&w["id"], &w["weight_kg"], &w["fixed"], &w["revision"]),
        (&json!(41), &json!(78), &json!(true), &json!(2))
    );
    // A bare time is a time of the weigh-in's own day, not of today.
    let mut moved = fixed.clone();
    moved["at"] = json!("2026-01-14T07:30:00+00:00");
    moved["at_local"] = json!("2026-01-14 07:30");
    let run = s.call(
        "activity_weight_correct",
        json!({"id": "41", "at": "07:30", "reason": "взвешивался раньше"}),
        &[
            page(std::slice::from_ref(&fixed), None),
            answer("data_correct", &moved),
        ],
    );
    assert_eq!(
        args_of(&run.calls, "data_query"),
        [json!({"type": "weight", "ids": [41], "limit": 1})]
    );
    assert_eq!(
        args_of(&run.calls, "data_correct"),
        [
            json!({"type": "weight", "id": 41, "reason": "взвешивался раньше",
                "at": "2026-01-14T07:30:00+00:00", "at_local": "2026-01-14 07:30"})
        ]
    );
    assert_eq!(run.ok()["weigh_in"]["local_at"], json!("2026-01-14 07:30"));
    // One before the day's start is in the night after the same day.
    let run = s.call(
        "activity_weight_correct",
        json!({"id": 41, "at": "01:00", "reason": "взвешивался ночью"}),
        &[
            page(std::slice::from_ref(&fixed), None),
            answer("data_correct", &moved),
        ],
    );
    assert_eq!(
        args_of(&run.calls, "data_correct")[0]["at_local"],
        json!("2026-01-15 01:00")
    );
    // A deletion.
    let mut deleted = moved;
    deleted["deleted"] = json!(true);
    let run = s.call(
        "activity_weight_correct",
        json!({"id": 41, "delete": true, "reason": "не моё взвешивание"}),
        &[answer("data_correct", &deleted)],
    );
    assert_eq!(
        args_of(&run.calls, "data_correct"),
        [json!({"type": "weight", "id": 41, "delete": true, "reason": "не моё взвешивание"})]
    );
    assert_eq!(run.ok(), &json!({"deleted": 41}));
    // No reason, nothing to change: refused without a call; the host's refusals pass through.
    for args in [
        json!({"id": 41, "weight_kg": 78, "reason": " "}),
        json!({"id": 41, "reason": "x"}),
        json!({"id": "x", "weight_kg": 78, "reason": "x"}),
    ] {
        let run = s.call("activity_weight_correct", args, &[]);
        assert_eq!(run.refused(), RefusalCode::Invalid);
        assert_eq!(run.calls, Vec::<Value>::new());
    }
    for (code, expected) in [
        ("not_found", RefusalCode::NotFound),
        ("conflict", RefusalCode::Conflict),
    ] {
        let run = s.call(
            "activity_weight_correct",
            json!({"id": 41, "weight_kg": 70, "reason": "x"}),
            &[refusal("data_correct", code, "data_correct: refused")],
        );
        assert_eq!(run.refused(), expected);
    }
    let unknown = s.call(
        "activity_weight_correct",
        json!({"id": 99, "at": "07:00", "reason": "x"}),
        &[page(&[], None)],
    );
    assert_eq!(unknown.refused(), RefusalCode::NotFound);
}
