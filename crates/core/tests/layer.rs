//! The core data layer at its public API: the store's file, filing batches of synthetic records
//! of `weight`, `sleep`, `meal` and user types, the merge rule of each, revisions, the owner's
//! correction and deletion, paged reads and the one-time replay marks. Fictional data only.

#![allow(missing_docs, clippy::unwrap_used)]

mod common;

use common::Scratch;
use paseka_core::plugins::layer::{
    Batch, Cause, Change, Correction, Error, HAND, Layer, MAX_LIMIT, Query, Record, SCHEMA_VERSION,
    Schema, Select, Time, Type, UserType,
};
use serde_json::{Map, Value, json};

const NOW: i64 = 1_900_000_000;
const DAY_START_MIN: u32 = 4 * 60;

struct Store {
    _dir: Scratch,
    path: std::path::PathBuf,
    layer: Layer,
}

fn store() -> Store {
    let dir = Scratch::new();
    let path = dir.0.join("data.sqlite");
    let layer = Layer::open(&path, DAY_START_MIN).unwrap();
    Store {
        _dir: dir,
        path,
        layer,
    }
}

impl Store {
    fn file(
        &mut self,
        ty: Type,
        writer: &str,
        records: &[Value],
        primary: Option<&str>,
    ) -> Vec<i64> {
        self.layer
            .file(&Batch {
                ty,
                writer,
                records,
                primary,
                now: NOW,
            })
            .unwrap()
            .changed
    }

    fn all(&self, ty: Type, deleted: bool) -> Vec<Record> {
        self.layer
            .query(&Query {
                ty,
                select: Select::Days {
                    from: "2000-01-01",
                    to: "2099-12-31",
                },
                deleted,
                after: None,
                limit: MAX_LIMIT,
            })
            .unwrap()
            .records
    }

    fn one(&self, ty: Type, id: i64) -> Record {
        let page = self
            .layer
            .query(&Query {
                ty,
                select: Select::Ids(&[id]),
                deleted: true,
                after: None,
                limit: 1,
            })
            .unwrap();
        page.records.into_iter().next().unwrap()
    }

    fn causes(&self, id: i64) -> Vec<Cause> {
        self.layer
            .revisions(id)
            .unwrap()
            .into_iter()
            .map(|r| r.cause)
            .collect()
    }
}

fn weight(source_ref: &str, at: &str, grams: i64) -> Value {
    json!({
        "source_ref": source_ref,
        "at": format!("{at}:00+03:00"),
        "at_local": at.replace('T', " "),
        "day": &at[..10],
        "weight_g": grams,
    })
}

fn sleep(source_ref: &str, kind: &str, start: &str, end: &str) -> Value {
    json!({
        "source_ref": source_ref,
        "kind": kind,
        "start": format!("{start}:00+03:00"),
        "start_local": start.replace('T', " "),
        "end": format!("{end}:00+03:00"),
        "end_local": end.replace('T', " "),
        "day": &end[..10],
    })
}

fn measured(mut record: Value) -> Value {
    record["asleep_s"] = json!(24_000);
    record["deep_s"] = json!(5_400);
    record["light_s"] = json!(13_200);
    record["rem_s"] = json!(5_400);
    record["awake_s"] = json!(1_500);
    record["score"] = json!(81);
    record["source_type"] = json!("watch");
    record
}

fn meal(source_ref: &str, at: &str, kcal: f64) -> Value {
    json!({
        "source_ref": source_ref,
        "at": format!("{at}:00+03:00"),
        "at_local": at.replace('T', " "),
        "day": &at[..10],
        "energy_kcal": kcal,
        "protein_g": 20.5,
        "fat_g": 10.0,
        "carbs_g": 55.0,
        "estimate": false,
    })
}

fn deleted(source_ref: &str) -> Value {
    json!({"source_ref": source_ref, "deleted": true})
}

fn refs(r: &Record) -> Vec<(&str, &str, bool)> {
    r.sources
        .iter()
        .map(|s| (s.source.as_str(), s.source_ref.as_str(), s.removed))
        .collect()
}

fn grams(r: &Record) -> i64 {
    r.value["weight_g"].as_i64().unwrap()
}

fn locals(r: &Record) -> (String, String) {
    match &r.time {
        Time::Interval { start, end } => (start.local.clone(), end.local.clone()),
        Time::Instant(at) => (at.local.clone(), String::new()),
        Time::Day(day) => (day.clone(), String::new()),
    }
}

#[test]
fn the_store_is_created_with_its_tables_and_schema_version() {
    let s = store();
    let conn = rusqlite::Connection::open(&s.path).unwrap();
    let version: i64 = conn
        .query_row("PRAGMA user_version", [], |r| r.get(0))
        .unwrap();
    assert_eq!(version, SCHEMA_VERSION);
    let mode: String = conn
        .query_row("PRAGMA journal_mode", [], |r| r.get(0))
        .unwrap();
    assert_eq!(mode, "delete");
    let tables: Vec<String> = conn
        .prepare("SELECT name FROM sqlite_master WHERE type = 'table' ORDER BY name")
        .unwrap()
        .query_map([], |r| r.get(0))
        .unwrap()
        .collect::<Result<_, _>>()
        .unwrap();
    assert_eq!(tables, ["mark", "record", "revision", "source"]);
    drop(conn);
    let Store {
        _dir, path, layer, ..
    } = s;
    drop(layer);
    Layer::open(&path, DAY_START_MIN).unwrap();
}

/// A file older than v0.1.0-alpha.9's (or of a later release) is refused with its path and what
/// to do, and left as it was: it is never upgraded (ADR-0175).
#[test]
fn a_file_of_another_schema_version_is_refused_and_left_alone() {
    for version in [1, SCHEMA_VERSION + 1] {
        let dir = Scratch::new();
        let path = dir.0.join("data.sqlite");
        let conn = rusqlite::Connection::open(&path).unwrap();
        conn.execute_batch(&format!(
            "CREATE TABLE mark (package TEXT NOT NULL); PRAGMA user_version = {version};"
        ))
        .unwrap();
        drop(conn);
        let refused = Layer::open(&path, DAY_START_MIN).unwrap_err();
        let Error::Store(text) = &refused else {
            panic!("{refused:?}");
        };
        let head = format!("{}: schema version {version}, ", path.display());
        assert!(text.starts_with(&head), "{text}");
        assert!(text.contains("remove it"), "{text}");
        let conn = rusqlite::Connection::open(&path).unwrap();
        let kept: i64 = conn
            .query_row("PRAGMA user_version", [], |r| r.get(0))
            .unwrap();
        assert_eq!(kept, version);
    }
}

/// The schema of the file at `path`: its version and every object as SQLite keeps it, without
/// comments, white space beside brackets and commas, or double quotes.
fn schema_of(path: &std::path::Path) -> Vec<String> {
    let conn = rusqlite::Connection::open(path).unwrap();
    let version: i64 = conn
        .query_row("PRAGMA user_version", [], |r| r.get(0))
        .unwrap();
    let mut out = vec![format!("user_version {version}")];
    let mut stmt = conn
        .prepare("SELECT type, name, tbl_name, sql FROM sqlite_master ORDER BY type, name")
        .unwrap();
    let rows = stmt
        .query_map([], |r| {
            Ok((
                r.get::<_, String>(0)?,
                r.get::<_, String>(1)?,
                r.get::<_, String>(2)?,
                r.get::<_, Option<String>>(3)?,
            ))
        })
        .unwrap();
    for row in rows {
        let (ty, name, table, sql) = row.unwrap();
        let mut sql = sql
            .unwrap_or_default()
            .lines()
            .map(|line| line.split("--").next().unwrap_or_default())
            .collect::<Vec<_>>()
            .join(" ")
            .split_whitespace()
            .collect::<Vec<_>>()
            .join(" ")
            .replace('"', "");
        for mark in ["(", ")", ","] {
            sql = sql
                .replace(&format!(" {mark}"), mark)
                .replace(&format!("{mark} "), mark);
        }
        out.push(format!("{ty} {name} on {table}: {sql}"));
    }
    out
}

/// A file v0.1.0-alpha.9 created (its migrations as released, `tests/fixtures/layer-alpha9.sql`)
/// has this host's schema and version, opens as it is, and keeps its records and marks: a mark
/// of kind `import` is no replay, and a revision of cause `imported` still reads (ADR-0175).
#[test]
fn a_file_of_alpha_9_opens_as_it_is() {
    let dir = Scratch::new();
    let path = dir.0.join("data.sqlite");
    let sql = std::fs::read_to_string(
        std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/layer-alpha9.sql"),
    )
    .unwrap();
    rusqlite::Connection::open(&path)
        .unwrap()
        .execute_batch(&sql)
        .unwrap();
    let fresh = store();
    assert_eq!(schema_of(&path), schema_of(&fresh.path));
    rusqlite::Connection::open(&path)
        .unwrap()
        .execute_batch(
            "INSERT INTO mark (package, type, kind, at) VALUES ('activity', 'weight', 'import', 1),
                                                          ('kitchen', 'meal', 'replay', 1);",
        )
        .unwrap();
    let mut layer = Layer::open(&path, DAY_START_MIN).unwrap();
    assert!(layer.marked("kitchen", Type::Meal).unwrap());
    assert!(!layer.marked("activity", Type::Weight).unwrap());
    layer.mark("activity", Type::Weight, NOW).unwrap();
    assert!(layer.marked("activity", Type::Weight).unwrap());
    let id = layer
        .file(&Batch {
            ty: Type::Weight,
            writer: "activity",
            records: &[weight("activity:hand:1", "2026-03-02T07:10", 78_400)],
            primary: None,
            now: NOW,
        })
        .unwrap()
        .changed[0];
    drop(layer);
    rusqlite::Connection::open(&path)
        .unwrap()
        .execute(
            "INSERT INTO revision (record_id, revision, at, cause, previous)
             VALUES (?1, 0, 1, 'imported', '{}')",
            [id],
        )
        .unwrap();
    let layer = Layer::open(&path, DAY_START_MIN).unwrap();
    let causes: Vec<Cause> = layer
        .revisions(id)
        .unwrap()
        .into_iter()
        .map(|r| r.cause)
        .collect();
    assert!(causes.contains(&Cause::Imported), "{causes:?}");
}

#[test]
fn a_path_keeps_the_record_as_delivered_and_the_record_its_shown_value() {
    let mut s = store();
    let mut hand = weight("activity:hand:1", "2026-03-02T07:10", 78_400);
    hand["words"] = json!("78.4 this morning");
    s.file(Type::Weight, "activity", std::slice::from_ref(&hand), None);
    let r = &s.all(Type::Weight, false)[0];
    assert_eq!(r.sources[0].delivered, hand);
    assert_eq!(r.sources[0].source, HAND);
    assert_eq!(r.sources[0].writer, "activity");
    assert_eq!(r.sources[0].last_seen, NOW);
    assert_eq!(Value::Object(r.value.clone()), json!({"weight_g": 78_400}));
    assert_eq!(r.revision, 1);
    assert!(!r.corrected && !r.deleted);
}

#[test]
fn a_hand_weight_and_a_weigh_in_of_the_hour_are_one_showing_the_connector() {
    let mut s = store();
    s.file(
        Type::Weight,
        "activity",
        &[weight("activity:hand:1", "2026-03-02T07:10", 78_400)],
        None,
    );
    s.file(
        Type::Weight,
        "garmin",
        &[weight("garmin:weight:1", "2026-03-02T08:10", 78_100)],
        None,
    );
    let all = s.all(Type::Weight, false);
    assert_eq!(all.len(), 1);
    let r = &all[0];
    assert_eq!(grams(r), 78_100);
    assert_eq!(locals(r).0, "2026-03-02 08:10");
    assert_eq!(
        refs(r),
        [
            (HAND, "activity:hand:1", false),
            ("garmin", "garmin:weight:1", false)
        ]
    );
    assert_eq!(s.causes(r.id), [Cause::SourceAdded]);
    let previous = &s.layer.revisions(r.id).unwrap()[0];
    assert_eq!(previous.source_ref.as_deref(), Some("garmin:weight:1"));
    assert_eq!(previous.previous["value"]["weight_g"], 78_400);
}

#[test]
fn weights_too_far_apart_in_time_or_grams_stay_two() {
    for (at, g) in [("2026-03-02T10:11", 78_400), ("2026-03-02T08:10", 79_000)] {
        let mut s = store();
        s.file(
            Type::Weight,
            "activity",
            &[weight("activity:hand:1", "2026-03-02T07:10", 78_400)],
            None,
        );
        s.file(
            Type::Weight,
            "garmin",
            &[weight("garmin:weight:1", at, g)],
            None,
        );
        assert_eq!(s.all(Type::Weight, false).len(), 2, "{at} {g}");
    }
}

#[test]
fn two_weigh_ins_of_one_connector_never_join() {
    let mut s = store();
    s.file(
        Type::Weight,
        "garmin",
        &[
            weight("garmin:weight:1", "2026-03-02T07:10", 78_400),
            weight("garmin:weight:2", "2026-03-02T07:12", 78_400),
        ],
        None,
    );
    assert_eq!(s.all(Type::Weight, false).len(), 2);
}

#[test]
fn the_primary_source_wins_and_changing_it_recomputes() {
    let mut s = store();
    s.file(
        Type::Weight,
        "scale",
        &[weight("scale:weight:1", "2026-03-02T07:10", 78_300)],
        None,
    );
    s.file(
        Type::Weight,
        "garmin",
        &[weight("garmin:weight:1", "2026-03-02T07:12", 78_500)],
        Some("garmin"),
    );
    let r = &s.all(Type::Weight, false)[0];
    assert_eq!(grams(r), 78_500);
    let changed = s
        .layer
        .primary_changed(Type::Weight, Some("scale"), NOW)
        .unwrap();
    assert_eq!(changed, [r.id]);
    let r = s.one(Type::Weight, r.id);
    assert_eq!(grams(&r), 78_300);
    assert_eq!(s.causes(r.id), [Cause::SourceAdded, Cause::PrimaryChanged]);
}

#[test]
fn without_the_setting_the_first_connector_is_primary() {
    let mut s = store();
    s.file(
        Type::Weight,
        "scale",
        &[weight("scale:weight:1", "2026-03-02T07:10", 78_300)],
        None,
    );
    s.file(
        Type::Weight,
        "garmin",
        &[weight("garmin:weight:1", "2026-03-02T07:12", 78_500)],
        None,
    );
    let r = &s.all(Type::Weight, false)[0];
    assert_eq!(grams(r), 78_300);
    assert_eq!(r.sources.len(), 2);
    assert_eq!(s.causes(r.id), Vec::<Cause>::new());
}

#[test]
fn the_day_of_an_instant_is_its_logical_day() {
    let mut s = store();
    s.file(
        Type::Weight,
        "garmin",
        &[weight("garmin:weight:1", "2026-03-02T03:30", 78_300)],
        None,
    );
    assert_eq!(s.all(Type::Weight, false)[0].day, "2026-03-01");
}

#[test]
fn a_hand_night_and_a_connector_night_are_one_with_the_hand_interval_and_device_measures() {
    let mut s = store();
    let device = measured(sleep(
        "garmin:sleep:2026-03-02",
        "night",
        "2026-03-02T01:47",
        "2026-03-02T08:52",
    ));
    s.file(Type::Sleep, "garmin", &[device], None);
    let mut hand = sleep(
        "activity:hand:7",
        "night",
        "2026-03-02T01:30",
        "2026-03-02T09:00",
    );
    hand["score"] = json!(10);
    s.file(Type::Sleep, "activity", &[hand], None);
    let all = s.all(Type::Sleep, false);
    assert_eq!(all.len(), 1);
    let r = &all[0];
    assert_eq!(
        locals(r),
        ("2026-03-02 01:30".to_owned(), "2026-03-02 09:00".to_owned())
    );
    assert_eq!(
        Value::Object(r.value.clone()),
        json!({"kind": "night", "asleep_s": 24_000, "deep_s": 5_400, "light_s": 13_200,
               "rem_s": 5_400, "awake_s": 1_500, "score": 81, "source_type": "watch"})
    );
    assert_eq!(
        refs(r),
        [
            ("garmin", "garmin:sleep:2026-03-02", false),
            (HAND, "activity:hand:7", false)
        ]
    );
    assert_eq!(r.day, "2026-03-02");
    assert_eq!(s.causes(r.id), [Cause::SourceAdded]);
}

#[test]
fn a_nap_is_its_own_record_and_never_joins_a_night() {
    let mut s = store();
    s.file(
        Type::Sleep,
        "garmin",
        &[sleep(
            "garmin:sleep:2026-03-02",
            "night",
            "2026-03-01T23:00",
            "2026-03-02T15:00",
        )],
        None,
    );
    s.file(
        Type::Sleep,
        "activity",
        &[
            sleep(
                "activity:hand:1",
                "nap",
                "2026-03-02T14:00",
                "2026-03-02T14:40",
            ),
            sleep(
                "activity:hand:2",
                "nap",
                "2026-03-03T14:00",
                "2026-03-03T14:40",
            ),
        ],
        None,
    );
    let all = s.all(Type::Sleep, false);
    assert_eq!(all.len(), 3);
    assert!(all.iter().all(|r| r.sources.len() == 1));
}

#[test]
fn an_overlap_below_half_the_shorter_interval_makes_two_records() {
    let mut s = store();
    s.file(
        Type::Sleep,
        "garmin",
        &[sleep(
            "garmin:sleep:2026-03-02",
            "night",
            "2026-03-02T00:00",
            "2026-03-02T04:00",
        )],
        None,
    );
    s.file(
        Type::Sleep,
        "activity",
        &[sleep(
            "activity:hand:1",
            "night",
            "2026-03-02T02:01",
            "2026-03-02T06:01",
        )],
        None,
    );
    assert_eq!(s.all(Type::Sleep, false).len(), 2);
}

#[test]
fn a_sleep_belongs_to_the_date_its_end_is_in() {
    let mut s = store();
    s.file(
        Type::Sleep,
        "activity",
        &[sleep(
            "activity:hand:1",
            "night",
            "2026-03-01T23:30",
            "2026-03-02T02:30",
        )],
        None,
    );
    assert_eq!(s.all(Type::Sleep, false)[0].day, "2026-03-02");
}

#[test]
fn a_redelivery_is_idempotent_and_other_values_are_source_changed() {
    let mut s = store();
    let first = weight("garmin:weight:1", "2026-03-02T07:10", 78_300);
    let id = s.file(Type::Weight, "garmin", std::slice::from_ref(&first), None)[0];
    assert_eq!(
        s.file(Type::Weight, "garmin", &[first], None),
        Vec::<i64>::new()
    );
    assert_eq!(s.one(Type::Weight, id).revision, 1);
    let again = weight("garmin:weight:1", "2026-03-02T07:10", 78_200);
    assert_eq!(
        s.file(Type::Weight, "garmin", std::slice::from_ref(&again), None),
        [id]
    );
    let r = s.one(Type::Weight, id);
    assert_eq!(grams(&r), 78_200);
    assert_eq!(r.sources[0].delivered, again);
    assert_eq!(s.causes(id), [Cause::SourceChanged]);
    assert_eq!(s.all(Type::Weight, true).len(), 1);
}

#[test]
fn a_removed_path_deletes_a_lone_record_and_its_redelivery_revives_it() {
    let mut s = store();
    let night = measured(sleep(
        "garmin:sleep:2026-03-02",
        "night",
        "2026-03-02T01:47",
        "2026-03-02T08:52",
    ));
    let id = s.file(Type::Sleep, "garmin", std::slice::from_ref(&night), None)[0];
    s.file(
        Type::Sleep,
        "garmin",
        &[deleted("garmin:sleep:2026-03-02")],
        None,
    );
    assert_eq!(s.all(Type::Sleep, false).len(), 0);
    let r = s.one(Type::Sleep, id);
    assert!(r.deleted);
    assert_eq!(refs(&r), [("garmin", "garmin:sleep:2026-03-02", true)]);
    s.file(Type::Sleep, "garmin", &[night], None);
    let r = s.one(Type::Sleep, id);
    assert!(!r.deleted && !r.sources[0].removed);
    assert_eq!(s.causes(id), [Cause::SourceRemoved, Cause::SourceChanged]);
}

#[test]
fn a_removed_path_of_a_joined_record_recomputes_from_the_rest() {
    let mut s = store();
    s.file(
        Type::Sleep,
        "garmin",
        &[measured(sleep(
            "garmin:sleep:2026-03-02",
            "night",
            "2026-03-02T01:47",
            "2026-03-02T08:52",
        ))],
        None,
    );
    let id = s.file(
        Type::Sleep,
        "activity",
        &[sleep(
            "activity:hand:7",
            "night",
            "2026-03-02T01:30",
            "2026-03-02T09:00",
        )],
        None,
    )[0];
    s.file(
        Type::Sleep,
        "garmin",
        &[deleted("garmin:sleep:2026-03-02")],
        None,
    );
    let r = s.one(Type::Sleep, id);
    assert!(!r.deleted);
    assert_eq!(Value::Object(r.value.clone()), json!({"kind": "night"}));
    assert_eq!(s.causes(id), [Cause::SourceAdded, Cause::SourceRemoved]);
}

#[test]
fn meals_never_merge_and_follow_their_writer() {
    let mut s = store();
    s.file(
        Type::Meal,
        "nutrition",
        &[
            meal("nutrition:meal:1", "2026-03-02T13:00", 640.0),
            meal("nutrition:meal:2", "2026-03-02T13:00", 640.0),
        ],
        None,
    );
    let all = s.all(Type::Meal, false);
    assert_eq!(all.len(), 2);
    let id = all[0].id;
    s.file(
        Type::Meal,
        "nutrition",
        &[meal("nutrition:meal:1", "2026-03-02T13:00", 700.5)],
        None,
    );
    assert_eq!(s.one(Type::Meal, id).value["energy_kcal"], 700.5);
    s.file(
        Type::Meal,
        "nutrition",
        &[deleted("nutrition:meal:1")],
        None,
    );
    assert!(s.one(Type::Meal, id).deleted);
    assert_eq!(s.causes(id), [Cause::SourceChanged, Cause::SourceRemoved]);
    assert_eq!(s.all(Type::Meal, false).len(), 1);
}

#[test]
fn a_malformed_record_refuses_the_whole_batch() {
    let mut s = store();
    let mut bad = weight("garmin:weight:2", "2026-03-02T08:10", 78_100);
    bad["weight_g"] = json!(0);
    let records = [weight("garmin:weight:1", "2026-03-02T07:10", 78_400), bad];
    let batch = Batch {
        ty: Type::Weight,
        writer: "garmin",
        records: &records,
        primary: None,
        now: NOW,
    };
    let Err(Error::Invalid(why)) = s.layer.file(&batch) else {
        panic!("a weight of 0 g was filed");
    };
    assert!(why.contains("weight_g"), "{why}");
    let foreign = [weight("scale:weight:1", "2026-03-02T07:10", 78_400)];
    assert!(matches!(
        s.layer.file(&Batch {
            records: &foreign,
            ..batch
        }),
        Err(Error::Invalid(_))
    ));
    assert_eq!(s.all(Type::Weight, true).len(), 0);
}

fn fields(v: &Value) -> Map<String, Value> {
    v.as_object().unwrap().clone()
}

#[test]
fn the_owners_correction_holds_over_later_deliveries() {
    let mut s = store();
    let id = s.file(
        Type::Weight,
        "garmin",
        &[weight("garmin:weight:1", "2026-03-02T07:10", 78_300)],
        None,
    )[0];
    let set = fields(&json!({"weight_g": 77_900}));
    let correction = Correction {
        ty: Type::Weight,
        id,
        revision: Some(1),
        change: Change::Set(&set),
        reason: "the scale was on the carpet",
        now: NOW,
    };
    let r = s.layer.correct(&correction).unwrap();
    assert!(r.corrected);
    assert_eq!((grams(&r), r.revision), (77_900, 2));
    assert!(matches!(s.layer.correct(&correction), Err(Error::Stale(_))));
    s.file(
        Type::Weight,
        "garmin",
        &[weight("garmin:weight:1", "2026-03-02T07:10", 78_250)],
        None,
    );
    let r = s.one(Type::Weight, id);
    assert_eq!(grams(&r), 77_900);
    assert_eq!(r.sources[0].delivered["weight_g"], 78_250);
    let revisions = s.layer.revisions(id).unwrap();
    assert_eq!(revisions.len(), 1);
    assert_eq!(revisions[0].cause, Cause::OwnerCorrected);
    assert_eq!(
        revisions[0].reason.as_deref(),
        Some("the scale was on the carpet")
    );
    assert_eq!(revisions[0].previous["value"]["weight_g"], 78_300);
}

#[test]
fn a_corrected_night_keeps_the_owners_interval_and_follows_device_measures() {
    let mut s = store();
    let night = |score: i64| {
        let mut r = measured(sleep(
            "garmin:sleep:2026-03-02",
            "night",
            "2026-03-02T01:47",
            "2026-03-02T08:52",
        ));
        r["score"] = json!(score);
        r
    };
    let id = s.file(Type::Sleep, "garmin", &[night(81)], None)[0];
    let set = fields(&json!({"end": "2026-03-02T09:30:00+03:00", "end_local": "2026-03-02 09:30"}));
    s.layer
        .correct(&Correction {
            ty: Type::Sleep,
            id,
            revision: None,
            change: Change::Set(&set),
            reason: "woke at half past nine",
            now: NOW,
        })
        .unwrap();
    s.file(Type::Sleep, "garmin", &[night(77)], None);
    let r = s.one(Type::Sleep, id);
    assert_eq!(locals(&r).1, "2026-03-02 09:30");
    assert_eq!(r.value["score"], 77);
    assert_eq!(s.causes(id), [Cause::OwnerCorrected, Cause::SourceChanged]);
}

#[test]
fn the_owners_deletion_keeps_the_paths_and_is_never_revived() {
    let mut s = store();
    let record = weight("garmin:weight:1", "2026-03-02T07:10", 78_300);
    let id = s.file(Type::Weight, "garmin", std::slice::from_ref(&record), None)[0];
    s.layer
        .correct(&Correction {
            ty: Type::Weight,
            id,
            revision: Some(1),
            change: Change::Delete,
            reason: "not mine",
            now: NOW,
        })
        .unwrap();
    s.file(Type::Weight, "garmin", &[deleted("garmin:weight:1")], None);
    s.file(Type::Weight, "garmin", &[record], None);
    s.file(
        Type::Weight,
        "garmin",
        &[weight("garmin:weight:1", "2026-03-02T07:10", 78_100)],
        None,
    );
    assert_eq!(s.all(Type::Weight, false).len(), 0);
    let r = s.one(Type::Weight, id);
    assert!(r.deleted);
    assert_eq!(refs(&r), [("garmin", "garmin:weight:1", false)]);
    assert_eq!(s.causes(id), [Cause::OwnerDeleted]);
    let set = fields(&json!({"weight_g": 77_000}));
    assert!(matches!(
        s.layer.correct(&Correction {
            ty: Type::Weight,
            id,
            revision: None,
            change: Change::Set(&set),
            reason: "again",
            now: NOW,
        }),
        Err(Error::NotFound(_))
    ));
}

#[test]
fn a_correction_needs_a_reason_and_a_meal_is_corrected_by_its_writer() {
    let mut s = store();
    let id = s.file(
        Type::Meal,
        "nutrition",
        &[meal("nutrition:meal:1", "2026-03-02T13:00", 640.0)],
        None,
    )[0];
    let set = fields(&json!({"energy_kcal": 500}));
    for (ty, reason) in [(Type::Meal, "smaller"), (Type::Weight, " ")] {
        assert!(matches!(
            s.layer.correct(&Correction {
                ty,
                id,
                revision: None,
                change: Change::Set(&set),
                reason,
                now: NOW,
            }),
            Err(Error::Invalid(_))
        ));
    }
}

#[test]
fn reads_are_paged_by_id_and_filtered_by_day() {
    let mut s = store();
    let records: Vec<Value> = (1..=5)
        .map(|d| {
            weight(
                &format!("garmin:weight:{d}"),
                &format!("2026-03-0{d}T07:10"),
                78_000,
            )
        })
        .collect();
    s.file(Type::Weight, "garmin", &records, None);
    let query = |after, limit| Query {
        ty: Type::Weight,
        select: Select::Days {
            from: "2026-03-02",
            to: "2026-03-05",
        },
        deleted: false,
        after,
        limit,
    };
    let first = s.layer.query(&query(None, 3)).unwrap();
    assert_eq!(
        first
            .records
            .iter()
            .map(|r| r.day.as_str())
            .collect::<Vec<_>>(),
        ["2026-03-02", "2026-03-03", "2026-03-04"]
    );
    let rest = s.layer.query(&query(first.next, 3)).unwrap();
    assert_eq!(rest.records.len(), 1);
    assert_eq!(rest.next, None);
    assert!(matches!(
        s.layer.query(&query(None, MAX_LIMIT + 1)),
        Err(Error::Invalid(_))
    ));
}

#[test]
fn a_replay_mark_is_kept_once_per_package_and_type() {
    let mut s = store();
    assert!(!s.layer.marked("kitchen", Type::Meal).unwrap());
    s.layer.mark("kitchen", Type::Meal, NOW).unwrap();
    s.layer.mark("kitchen", Type::Meal, NOW + 1).unwrap();
    assert!(s.layer.marked("kitchen", Type::Meal).unwrap());
    assert!(!s.layer.marked("pantry", Type::Meal).unwrap());
    assert!(!s.layer.marked("kitchen", Type::Weight).unwrap());
}

/// A user type of `form` with a decimal `mmol_l` from 0.5 to 40.
fn user_type(name: &str, form: &str) -> UserType {
    let schema = format!(
        r#"{{"time": "{form}", "fields": {{
            "mmol_l": {{"type": "decimal", "required": true, "unit": "mmol/L", "min": 0.5,
                        "max": 40}}}}}}"#
    );
    UserType {
        name: name.to_owned(),
        schema: Schema::parse(&schema).unwrap(),
    }
}

fn glucose(source_ref: &str, at: &str, mmol_l: f64) -> Value {
    json!({
        "source_ref": source_ref,
        "at": format!("{at}:00+03:00"),
        "at_local": at.replace('T', " "),
        "day": &at[..10],
        "value": {"mmol_l": mmol_l},
    })
}

#[test]
fn a_user_type_is_never_merged_each_source_ref_its_own_record() {
    let mut s = store();
    let glucose_type = user_type("x.ivan.glucose", "instant");
    let ty = Type::User(&glucose_type);
    let records = [
        glucose("meter:glucose:1", "2026-03-02T08:05", 5.4),
        glucose("meter:glucose:2", "2026-03-02T08:05", 5.4),
    ];
    assert_eq!(s.file(ty, "meter", &records, None).len(), 2);
    let all = s.all(ty, false);
    assert_eq!(all.len(), 2);
    for (r, source_ref) in all.iter().zip(["meter:glucose:1", "meter:glucose:2"]) {
        assert_eq!(r.ty, "x.ivan.glucose");
        assert_eq!(refs(r), [("meter", source_ref, false)]);
        assert_eq!(Value::Object(r.value.clone()), json!({"mmol_l": 5.4}));
        assert_eq!(
            (r.day.as_str(), locals(r).0.as_str()),
            ("2026-03-02", "2026-03-02 08:05")
        );
    }
    assert_eq!(s.all(Type::Meal, false).len(), 0);
    s.file(ty, "meter", &[deleted("meter:glucose:2")], None);
    assert_eq!(s.all(ty, false).len(), 1);
    assert_eq!(s.all(ty, true).len(), 2);
}

#[test]
fn a_user_type_of_the_form_day_is_filed_by_its_day() {
    let mut s = store();
    let fasting_type = user_type("x.ivan.fasting", "day");
    let ty = Type::User(&fasting_type);
    let record =
        json!({"source_ref": "diary:fasting:1", "day": "2026-03-02", "value": {"mmol_l": 6}});
    let id = s.file(ty, "diary", std::slice::from_ref(&record), None)[0];
    let r = s.one(ty, id);
    assert_eq!(r.time, Time::Day("2026-03-02".to_owned()));
    assert_eq!(r.day, "2026-03-02");
    let again =
        json!({"source_ref": "diary:fasting:1", "day": "2026-03-03", "value": {"mmol_l": 7}});
    s.file(ty, "diary", &[again], None);
    let r = s.one(ty, id);
    assert_eq!((r.day.as_str(), r.revision), ("2026-03-03", 2));
    assert_eq!(s.causes(id), [Cause::SourceChanged]);
}

#[test]
fn a_user_type_record_outside_its_schema_refuses_its_batch() {
    let mut s = store();
    let glucose_type = user_type("x.ivan.glucose", "instant");
    let ty = Type::User(&glucose_type);
    let mut text = glucose("meter:glucose:2", "2026-03-02T08:05", 5.4);
    text["value"]["mmol_l"] = json!("5.4");
    let mut extra = glucose("meter:glucose:3", "2026-03-02T08:05", 5.4);
    extra["value"]["mg_dl"] = json!(97);
    for (bad, why) in [
        (
            glucose("meter:glucose:1", "2026-03-02T08:05", 0.4),
            "meter:glucose:1: mmol_l is outside its min and max",
        ),
        (text, "meter:glucose:2: mmol_l is not a number"),
        (extra, "meter:glucose:3: mg_dl is not a field of the type"),
    ] {
        let good = glucose("meter:glucose:9", "2026-03-02T09:00", 5.0);
        let refused = s
            .layer
            .file(&Batch {
                ty,
                writer: "meter",
                records: &[good, bad],
                primary: None,
                now: NOW,
            })
            .unwrap_err();
        assert_eq!(refused, Error::Invalid(why.to_owned()));
    }
    assert_eq!(s.all(ty, true).len(), 0);
}

#[test]
fn the_owners_correction_of_a_user_type_stays_within_its_schema() {
    let mut s = store();
    let glucose_type = user_type("x.ivan.glucose", "instant");
    let ty = Type::User(&glucose_type);
    let id = s.file(
        ty,
        "meter",
        &[glucose("meter:glucose:1", "2026-03-02T08:05", 5.4)],
        None,
    )[0];
    let correct = |s: &mut Store, set: &Value| {
        let set = fields(set);
        s.layer.correct(&Correction {
            ty,
            id,
            revision: None,
            change: Change::Set(&set),
            reason: "the strip was old",
            now: NOW,
        })
    };
    let too_high = correct(&mut s, &json!({"value": {"mmol_l": 41}}));
    assert_eq!(
        too_high,
        Err(Error::Invalid(
            "mmol_l is outside its min and max".to_owned()
        ))
    );
    let r = correct(&mut s, &json!({"value": {"mmol_l": 5.1}})).unwrap();
    assert!(r.corrected);
    assert_eq!(
        (Value::Object(r.value.clone()), r.revision),
        (json!({"mmol_l": 5.1}), 2)
    );
    s.file(
        ty,
        "meter",
        &[glucose("meter:glucose:1", "2026-03-02T08:05", 5.6)],
        None,
    );
    assert_eq!(s.one(ty, id).value["mmol_l"], json!(5.1));
    assert_eq!(s.causes(id), [Cause::OwnerCorrected]);
}
