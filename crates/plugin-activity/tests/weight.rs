//! Weigh-ins in the activity program (ADR-0165): by hand from the chat and the web form, a
//! duplicate within the hour refused, a connector's `data.weight` filed once by its
//! `source_ref`, the same weigh-in by hand and from a connector (or two connectors) one weigh-in
//! naming every source with the primary's value, the owner's correction kept against a later sync,
//! a deletion that a redelivery does not undo, and the view's last value, day series and floor.
//! Weight is not a kind. Fictional data.

#![allow(missing_docs, clippy::unwrap_used, clippy::too_many_lines)]

use std::cell::RefCell;
use std::path::{Path, PathBuf};

use paseka_contracts::generated::c12::{
    Context, ContextLang, Event, Op, RefusalCode, Request, RequestFace, RequestType, Response,
};
use paseka_plugin_activity::{handle, time};
use serde_json::{Map, Value, json};

struct Store {
    dir: PathBuf,
    settings: RefCell<Map<String, Value>>,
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
fn now() -> u64 {
    u64::try_from(time::days_from_civil(2026, 1, 15) * 86_400 + 9 * 3600).unwrap()
}

/// A `weight` record of `source` at UTC `at` (`YYYY-MM-DDTHH:MM:SS`).
fn weigh(source: &str, id: u64, at: &str, grams: u64, kind: Option<&str>) -> Value {
    let mut r = json!({
        "source_ref": format!("{source}:weight:{id}"), "at": format!("{at}+00:00"),
        "at_local": at[..16].replace('T', " "), "day": &at[..10], "weight_g": grams,
    });
    if let Some(k) = kind {
        r["source_type"] = json!(k);
    }
    r
}

impl Store {
    fn new(tag: &str) -> Self {
        let dir = std::env::temp_dir().join(format!(
            "paseka-activity-weight-{tag}-{}",
            std::process::id()
        ));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let store = Self {
            dir,
            settings: RefCell::default(),
        };
        let r = handle(&store.request(Op::Migrate, None, json!({}), None));
        assert!(r.ok, "migrate: {:?}", r.refusal);
        store
    }

    fn request(&self, op: Op, tool: Option<&str>, args: Value, event: Option<Event>) -> Request {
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
                now: now(),
                tz: "Etc/UTC".to_owned(),
                utc_offset: 0,
                day_start: "02:00".to_owned(),
                lang: ContextLang::Ru,
            },
            package: package().display().to_string(),
            store: self.dir.display().to_string(),
            settings: self.settings.borrow().clone(),
            dated: None,
            face: if event.is_some() {
                RequestFace::Host
            } else {
                RequestFace::Agent
            },
            event,
            on_behalf_of: None,
            may_call: true,
            broker: None,
            secrets: None,
            subscribed: None,
        }
    }

    fn call(&self, tool: &str, args: Value) -> Response {
        handle(&self.request(Op::Call, Some(tool), args, None))
    }

    fn ok(&self, tool: &str, args: Value) -> Value {
        let r = self.call(tool, args);
        assert!(r.ok, "{tool}: {:?}", r.refusal);
        r.result.unwrap()
    }

    fn refused(&self, tool: &str, args: Value) -> RefusalCode {
        let r = self.call(tool, args);
        assert!(!r.ok, "{tool} should be refused: {:?}", r.result);
        r.refusal.unwrap().code
    }

    fn deliver(&self, event_id: &str, emitter: &str, records: &[Value]) -> Response {
        let event = Event {
            id: event_id.to_owned(),
            name: "data.weight".to_owned(),
            emitter: emitter.to_owned(),
            day: None,
            at: now(),
            payload: json!({"records": records}).as_object().cloned().unwrap(),
        };
        handle(&self.request(Op::Call, Some("activity_data"), json!({}), Some(event)))
    }

    fn delivered(&self, event_id: &str, emitter: &str, records: &[Value]) -> Value {
        let r = self.deliver(event_id, emitter, records);
        assert!(r.ok, "activity_data: {:?}", r.refusal);
        r.result.unwrap()
    }

    fn weight(&self) -> Value {
        self.ok("activity_weight", json!({}))
    }

    fn count(&self, sql: &str) -> i64 {
        rusqlite::Connection::open(self.dir.join("store.sqlite"))
            .unwrap()
            .query_row(sql, [], |r| r.get(0))
            .unwrap()
    }
}

#[test]
fn a_weigh_in_by_hand_is_logged_once_and_shown_with_its_source() {
    let s = Store::new("hand");
    let logged = s.ok(
        "activity_weight_log",
        json!({"weight_kg": "78,4", "words": "вешу 78,4"}),
    );
    let w = &logged["logged"];
    assert_eq!(
        (
            &w["weight_kg"],
            &w["text"],
            &w["detail"],
            &w["local_at"],
            &w["day"]
        ),
        (
            &json!(78.4),
            &json!("78,4 кг"),
            &json!("вручную"),
            &json!("2026-01-15 09:00"),
            &json!("2026-01-15")
        )
    );
    assert_eq!(logged["joined"], json!(false));
    assert_eq!(w["sources"][0]["words"], json!("вешу 78,4"));
    // The same weight by hand within the hour is a duplicate; force makes a second weigh-in.
    assert_eq!(
        s.refused(
            "activity_weight_log",
            json!({"weight_kg": 78.4, "at": "08:20"})
        ),
        RefusalCode::Duplicate
    );
    s.ok(
        "activity_weight_log",
        json!({"weight_kg": 78.4, "at": "08:20", "force": true}),
    );
    // Weight is not a kind: no kind, no entry, no value of the day.
    assert_eq!(s.count("SELECT count(*) FROM kind"), 0);
    assert_eq!(s.count("SELECT count(*) FROM entry"), 0);
    let view = s.weight();
    assert_eq!(view["last"]["value"], json!(78.4));
    assert_eq!(view["last"]["unit"], json!("kg"));
    assert_eq!(view["last"]["target"], Value::Null);
    assert!(
        view["last"]["note"]
            .as_str()
            .unwrap()
            .starts_with("15.01 09:00 · вручную"),
        "{}",
        view["last"]["note"]
    );
    let days = view["days"].as_array().unwrap();
    assert_eq!(days.len(), 90);
    assert_eq!(days[89], json!({"day": "2026-01-15", "weight_kg": 78.4}));
    // A day without a weigh-in is unknown, never 0.
    assert_eq!(days[88], json!({"day": "2026-01-14", "weight_kg": null}));
    assert_eq!(view["floor"], json!(77));
    assert_eq!(view["records"].as_array().unwrap().len(), 2);
    // Not a body weight: refused, nothing stored.
    assert_eq!(
        s.refused("activity_weight_log", json!({"weight_kg": "7800"})),
        RefusalCode::Invalid
    );
    assert_eq!(
        s.refused(
            "activity_weight_log",
            json!({"weight_kg": "78", "at": "2026-01-15 12:00"})
        ),
        RefusalCode::Invalid
    );
    assert_eq!(s.count("SELECT count(*) FROM weigh_in"), 2);
}

#[test]
fn the_web_form_logs_a_day_and_time_and_an_empty_time_is_now_or_noon() {
    let s = Store::new("form");
    let at = |args: Value| {
        let w = s.ok("activity_weight_log", args)["logged"].clone();
        (w["local_at"].clone(), w["day"].clone())
    };
    assert_eq!(
        at(json!({"weight_kg": 79.2, "day": "2026-01-10", "time": "07:30", "origin": "web"})),
        (json!("2026-01-10 07:30"), json!("2026-01-10"))
    );
    // A time before the day's start (02:00) is the next calendar date of that logical day.
    assert_eq!(
        at(json!({"weight_kg": 79.0, "day": "2026-01-10", "time": "01:30", "origin": "web"})),
        (json!("2026-01-11 01:30"), json!("2026-01-10"))
    );
    assert_eq!(
        at(json!({"weight_kg": 78.8, "day": "2026-01-12", "origin": "web"})),
        (json!("2026-01-12 12:00"), json!("2026-01-12"))
    );
    assert_eq!(
        at(json!({"weight_kg": 78.6, "day": "2026-01-15", "origin": "web"})),
        (json!("2026-01-15 09:00"), json!("2026-01-15"))
    );
    let view = s.ok("activity_weight", json!({"to": "2026-01-12", "days": 7}));
    assert_eq!(view["last"]["value"], json!(78.8));
    // The day's weight is its last weigh-in.
    let days = view["days"].as_array().unwrap();
    assert_eq!(days[3], json!({"day": "2026-01-09", "weight_kg": null}));
    assert_eq!(days[4], json!({"day": "2026-01-10", "weight_kg": 79}));
    assert_eq!(view["floor"], json!(77));
    assert_eq!(
        s.refused("activity_weight", json!({"days": 3})),
        RefusalCode::Invalid
    );
}

#[test]
fn a_connectors_weigh_in_and_the_same_by_hand_are_one_naming_both() {
    let s = Store::new("join");
    let morning = weigh(
        "garmin",
        7_001,
        "2026-01-15T07:52:00",
        78_450,
        Some("index_scale"),
    );
    let got = s.delivered("e1", "garmin", std::slice::from_ref(&morning));
    assert_eq!(got["imported"], json!(1));
    // The same event again, and the same record in a later event, add nothing.
    assert_eq!(
        s.delivered("e1", "garmin", std::slice::from_ref(&morning))["repeated"],
        json!(true)
    );
    let again = s.delivered("e2", "garmin", std::slice::from_ref(&morning));
    assert_eq!(
        (&again["imported"], &again["linked"], &again["updated"]),
        (&json!(0), &json!(0), &json!(0))
    );
    // The owner types what the scale said, later: one weigh-in, the scale's grams, both sources.
    let logged = s.ok(
        "activity_weight_log",
        json!({"weight_kg": "78.4", "at": "08:30", "words": "утром 78,4"}),
    );
    assert_eq!(logged["joined"], json!(true));
    assert_eq!(logged["logged"]["weight_kg"], json!(78.45));
    assert_eq!(logged["logged"]["detail"], json!("Garmin, весы + вручную"));
    assert_eq!(s.count("SELECT count(*) FROM weigh_in"), 1);
    // The evening's weigh-in of the same scale is another one, never joined.
    let evening = weigh(
        "garmin",
        7_002,
        "2026-01-15T08:59:00",
        78_600,
        Some("index_scale"),
    );
    assert_eq!(
        s.delivered("e3", "garmin", &[evening])["imported"],
        json!(1)
    );
    assert_eq!(s.count("SELECT count(*) FROM weigh_in"), 2);
    // A second connector's record of the morning joins it; garmin, the first, stays primary.
    let other = weigh("scale", 31, "2026-01-15T07:55:00", 78_500, None);
    assert_eq!(s.delivered("e4", "scale", &[other])["linked"], json!(1));
    let view = s.weight();
    let first = &view["records"][0];
    assert_eq!(first["weight_kg"], json!(78.45));
    assert_eq!(first["detail"], json!("Garmin, весы + вручную + Scale"));
    assert_eq!(first["sources"].as_array().unwrap().len(), 3);
    // The owner makes the other connector primary: the weigh-in shows its record.
    s.settings
        .borrow_mut()
        .insert("primary_source".to_owned(), json!("scale"));
    let view = s.weight();
    assert_eq!(view["records"][0]["weight_kg"], json!(78.5));
    assert_eq!(view["records"][0]["local_at"], json!("2026-01-15 07:55"));
    // A record this program cannot take is skipped and named; the rest of its event is filed.
    let mut bad = weigh("garmin", 7_003, "2026-01-15T06:00:00", 78_000, None);
    bad["at"] = json!("2026-01-15T06:00:00");
    let light = weigh("garmin", 7_004, "2026-01-14T06:00:00", 800, None);
    let good = weigh("garmin", 7_005, "2026-01-13T06:00:00", 79_000, None);
    let got = s.delivered("e5", "garmin", &[bad, light, good]);
    assert_eq!(got["imported"], json!(1));
    let skipped: Vec<Value> = got["skipped"]
        .as_array()
        .unwrap()
        .iter()
        .map(|k| k["source_ref"].clone())
        .collect();
    assert_eq!(
        skipped,
        [json!("garmin:weight:7003"), json!("garmin:weight:7004")]
    );
    assert_eq!(s.count("SELECT count(*) FROM weigh_in"), 3);
}

#[test]
fn a_correction_holds_against_a_later_sync_and_a_deletion_stays() {
    let s = Store::new("correct");
    let morning = weigh(
        "garmin",
        7_001,
        "2026-01-14T07:52:00",
        78_450,
        Some("index_scale"),
    );
    s.delivered("e1", "garmin", std::slice::from_ref(&morning));
    let id = s.weight()["last_weigh_in"]["id"].clone();
    assert_eq!(
        s.refused("activity_weight_correct", json!({"id": id, "reason": " "})),
        RefusalCode::Invalid
    );
    let fixed = s.ok(
        "activity_weight_correct",
        json!({"id": id, "weight_kg": "78", "reason": "весы врут на 450 г"}),
    );
    assert_eq!(fixed["weigh_in"]["weight_kg"], json!(78));
    assert_eq!(fixed["weigh_in"]["fixed"], json!(true));
    // A bare time is a time of the weigh-in's own day, not of today.
    let moved = s.ok(
        "activity_weight_correct",
        json!({"id": id, "at": "07:30", "reason": "взвешивался раньше"}),
    );
    assert_eq!(
        (&moved["weigh_in"]["local_at"], &moved["weigh_in"]["day"]),
        (&json!("2026-01-14 07:30"), &json!("2026-01-14"))
    );
    assert_eq!(moved["weigh_in"]["weight_kg"], json!(78));
    // Garmin sends the weigh-in again, changed: its source follows, the owner's value stays.
    let mut changed = morning.clone();
    changed["weight_g"] = json!(78_460);
    assert_eq!(s.delivered("e2", "garmin", &[changed])["updated"], json!(1));
    let view = s.weight();
    assert_eq!(view["last"]["value"], json!(78));
    assert_eq!(view["records"][0]["sources"][0]["weight_kg"], json!(78.46));
    assert_eq!(s.count("SELECT count(*) FROM weigh_in_revision"), 2);
    // Deleted, it stays deleted when the record comes again.
    let deleted = s.ok(
        "activity_weight_correct",
        json!({"id": id, "delete": true, "reason": "не моё взвешивание"}),
    );
    assert_eq!(deleted["deleted"], id);
    s.delivered("e3", "garmin", &[morning]);
    let view = s.weight();
    assert_eq!(view["last"]["value"], Value::Null);
    assert_eq!(view["records"], json!([]));
    assert_eq!(s.count("SELECT count(*) FROM weigh_in"), 1);
    assert_eq!(
        s.refused(
            "activity_weight_correct",
            json!({"id": id, "weight_kg": 70, "reason": "x"})
        ),
        RefusalCode::NotFound
    );
}
