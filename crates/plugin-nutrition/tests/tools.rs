//! The nutrition program on a scratch store with the package of this repository: migrate and
//! seed, the seven values always numbers and an empty day zero, duplicates, corrections in place,
//! product versions, the day boundary, dated targets and the closing of a day (ADR-0126 sections
//! 11 and 12, ADR-0133). Fictional data only.

#![allow(missing_docs, clippy::unwrap_used, clippy::too_many_lines)]

use std::path::{Path, PathBuf};

use paseka_contracts::generated::c12::{
    Context, ContextLang, DatedValue, Event, Op, RefusalCode, Request, RequestFace, RequestType,
    Response,
};
use paseka_plugin_nutrition::{handle, time};
use serde_json::{Map, Value, json};

struct Scratch(PathBuf);

impl Scratch {
    fn new(tag: &str) -> Self {
        let dir =
            std::env::temp_dir().join(format!("paseka-nutrition-{tag}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        Self(dir)
    }
}

impl Drop for Scratch {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

fn package() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("../../plugins/nutrition")
}

/// 2026-01-15 09:00 UTC.
fn now() -> u64 {
    u64::try_from(time::days_from_civil(2026, 1, 15) * 86_400 + 9 * 3600).unwrap()
}

struct Store {
    dir: Scratch,
    day_start: String,
    settings: Map<String, Value>,
    dated: Vec<DatedValue>,
}

impl Store {
    fn new(tag: &str) -> Self {
        let store = Self {
            dir: Scratch::new(tag),
            day_start: "02:00".to_owned(),
            settings: Map::new(),
            dated: Vec::new(),
        };
        assert!(store.op(Op::Migrate).ok, "migrate");
        assert!(store.op(Op::Seed).ok, "seed");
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
                day_start: self.day_start.clone(),
                lang: ContextLang::En,
            },
            package: package().display().to_string(),
            store: self.dir.0.display().to_string(),
            settings: self.settings.clone(),
            dated: Some(self.dated.clone()),
            face: RequestFace::Agent,
            event,
            on_behalf_of: None,
            may_call: true,
            broker: None,
            secrets: None,
            subscribed: None,
        }
    }

    fn op(&self, op: Op) -> Response {
        handle(&self.request(op, None, json!({}), None))
    }

    fn call(&self, tool: &str, args: Value) -> Response {
        handle(&self.request(Op::Call, Some(tool), args, None))
    }

    fn ok(&self, tool: &str, args: Value) -> Value {
        let r = self.call(tool, args);
        assert!(r.ok, "{tool}: {:?}", r.refusal);
        r.result.unwrap()
    }

    fn refused(&self, tool: &str, args: Value) -> (RefusalCode, String) {
        let r = self.call(tool, args);
        assert!(!r.ok, "{tool} was accepted: {:?}", r.result);
        let refusal = r.refusal.unwrap();
        (refusal.code, refusal.message)
    }

    fn count(&self, sql: &str) -> i64 {
        let conn = rusqlite::Connection::open(self.dir.0.join("store.sqlite")).unwrap();
        conn.query_row(sql, [], |r| r.get(0)).unwrap()
    }
}

fn value(v: &Value, path: &str) -> Value {
    v.pointer(path).cloned().unwrap_or(Value::Null)
}

#[test]
fn migrate_is_forward_and_idempotent_and_seed_loads_once() {
    let store = Store::new("migrate");
    let again = store.op(Op::Migrate);
    assert_eq!(again.result, Some(json!({"from": 2, "to": 2})));
    let seeded = store.count("SELECT COUNT(*) FROM product");
    assert!(seeded > 20, "{seeded}");
    let second = store.op(Op::Seed);
    assert_eq!(second.result, Some(json!({"products_added": 0})));
    assert_eq!(store.count("SELECT COUNT(*) FROM product"), seeded);
}

#[test]
fn a_catalogue_meal_answers_its_values_and_the_day_totals_equal_the_sum() {
    let store = Store::new("log");
    let found = store.ok("nutrition_find", json!({"query": "гречка"}));
    assert_eq!(value(&found, "/candidates/0/key"), json!("buckwheat-dry"));
    let logged = store.ok(
        "nutrition_log",
        json!({
            "words": "съел 150 г гречки и куриную грудку 120 г",
            "items": [{"product": "гречка", "amount": 150}, {"product": "куриная грудка", "amount": 120}]
        }),
    );
    assert_eq!(
        value(&logged, "/meal/totals/energy_kcal/value"),
        json!(658.5)
    );
    assert_eq!(value(&logged, "/meal/totals/protein_g/value"), json!(46.95));
    assert_eq!(
        value(&logged, "/meal/totals/energy_kcal/estimated"),
        json!(true)
    );
    assert_eq!(value(&logged, "/day/day"), json!("2026-01-15"));
    assert_eq!(
        value(&logged, "/day/totals/energy_kcal/value"),
        json!(658.5)
    );
    assert_eq!(value(&logged, "/day/complete"), json!(true));
    let r = store.call(
        "nutrition_log",
        json!({"words": "a coffee", "items": [{"product": "coffee", "amount": 200}]}),
    );
    assert!(r.ok);
    let events = r.events.unwrap();
    assert_eq!(events[0].name, "nutrition.meal_logged");
    let day = store.ok("nutrition_day", json!({}));
    assert_eq!(value(&day, "/totals/energy_kcal/value"), json!(662.5));
    assert_eq!(value(&day, "/totals/caffeine_mg/value"), json!(80.0));
    assert_eq!(value(&day, "/meals").as_array().map(Vec::len), Some(2));
}

#[test]
fn an_empty_day_is_zero_and_a_free_item_needs_its_seven_numbers() {
    // The owner (2026-12-01): no value is unknown. Every item carries a best guess, so an empty
    // day is 0 and an item with a missing or null value is refused.
    let store = Store::new("unknown");
    let day = store.ok("nutrition_day", json!({}));
    for key in [
        "energy_kcal",
        "protein_g",
        "fat_g",
        "carbs_g",
        "fibre_g",
        "free_sugar_share",
        "sat_fat_share",
    ] {
        assert_eq!(
            value(&day, &format!("/stats/{key}/value")),
            json!(0.0),
            "{key}"
        );
    }
    assert_eq!(value(&day, "/totals/sat_fat_g/value"), json!(0.0));
    let week = store.ok("nutrition_period", json!({"days": 2}));
    assert_eq!(value(&week, "/days/1/totals/energy_kcal"), json!(0.0));
    assert_eq!(
        value(&week, "/averages"),
        json!({}),
        "an empty day is no average"
    );
    let (code, message) = store.refused(
        "nutrition_log",
        json!({"words": "a pie", "items": [{"description": "pie", "values": {"energy_kcal": 300}}]}),
    );
    assert_eq!(code, RefusalCode::Invalid);
    assert!(message.contains("protein_g"), "{message}");
    let (code, message) = store.refused(
        "nutrition_log",
        json!({"words": "a pie", "items": [{"description": "pie", "estimate": true, "values": {
            "energy_kcal": 300, "protein_g": 5, "fat_g": 12, "carbs_g": 40, "sat_fat_g": null,
            "free_sugar_g": 18, "fibre_g": 2}}]}),
    );
    assert_eq!(code, RefusalCode::Invalid);
    assert!(
        message.contains("sat_fat_g") && message.contains("best guess"),
        "{message}"
    );
    let logged = store.ok(
        "nutrition_log",
        json!({"words": "a pie", "items": [{"description": "pie", "estimate": true, "values": {
            "energy_kcal": 300, "protein_g": 5, "fat_g": 12, "carbs_g": 40, "sat_fat_g": 5,
            "free_sugar_g": 18, "fibre_g": 2}}]}),
    );
    assert_eq!(value(&logged, "/day/totals/sat_fat_g/value"), json!(5.0));
    assert_eq!(value(&logged, "/day/complete"), json!(true));
    assert_eq!(
        value(&logged, "/day/stats/sat_fat_share/value"),
        json!(15.0)
    );
    assert_eq!(
        value(&logged, "/meal/items/0/estimates")
            .as_array()
            .map(Vec::len),
        Some(7)
    );
}

#[test]
fn the_same_meal_within_an_hour_is_refused_unless_forced() {
    let store = Store::new("duplicate");
    let meal = json!({"words": "an apple", "items": [{"product": "apple", "unit": "piece"}]});
    store.ok("nutrition_log", meal.clone());
    let (code, _) = store.refused("nutrition_log", meal.clone());
    assert_eq!(code, RefusalCode::Duplicate);
    let mut forced = meal;
    forced["force"] = json!(true);
    store.ok("nutrition_log", forced);
    assert_eq!(store.count("SELECT COUNT(*) FROM meal"), 2);
}

#[test]
fn a_correction_leaves_one_meal_and_one_revision() {
    let store = Store::new("correct");
    let logged = store.ok(
        "nutrition_log",
        json!({"words": "rice", "items": [{"product": "rice", "amount": 70}]}),
    );
    let id = value(&logged, "/meal/meal_id");
    let corrected = store.ok(
        "nutrition_correct",
        json!({"meal_id": id, "reason": "the owner said 100 g", "items": [{"product": "rice", "amount": 100}]}),
    );
    assert_eq!(value(&corrected, "/revision"), json!(1));
    assert_eq!(
        value(&corrected, "/meal/totals/energy_kcal/value"),
        json!(360.0)
    );
    assert_eq!(
        value(&corrected, "/day/totals/energy_kcal/value"),
        json!(360.0)
    );
    assert_eq!(store.count("SELECT COUNT(*) FROM meal"), 1);
    assert_eq!(store.count("SELECT COUNT(*) FROM meal_revision"), 1);
    assert_eq!(store.count("SELECT COUNT(*) FROM meal_item"), 1);
}

#[test]
fn a_new_product_version_leaves_old_meals_untouched() {
    let store = Store::new("version");
    let seven = |energy: f64| {
        json!({"energy_kcal": energy, "protein_g": 10, "fat_g": 20, "carbs_g": 50, "sat_fat_g": 5,
               "free_sugar_g": 25, "fibre_g": 3})
    };
    let first = store.ok(
        "nutrition_product_upsert",
        json!({"name": "Fictional bar", "aliases": ["the bar"], "brand": "Brand A", "portion": 50,
               "per_100": seven(400.0), "source": "label"}),
    );
    assert_eq!(value(&first, "/product/version"), json!(1));
    let old = store.ok(
        "nutrition_log",
        json!({"words": "the bar", "items": [{"product": "the bar"}]}),
    );
    assert_eq!(value(&old, "/meal/totals/energy_kcal/value"), json!(200.0));
    let estimate = store.ok(
        "nutrition_product_upsert",
        json!({"name": "Fictional bar", "per_100": {"energy_kcal": 999}, "source": "estimate"}),
    );
    assert_eq!(value(&estimate, "/new_version"), json!(false));
    assert_eq!(value(&estimate, "/kept_values"), json!(["energy_kcal"]));
    let second = store.ok(
        "nutrition_product_upsert",
        json!({"name": "Fictional bar", "brand": "Brand B", "per_100": seven(500.0), "source": "label"}),
    );
    assert_eq!(value(&second, "/new_version"), json!(true));
    assert_eq!(value(&second, "/product/version"), json!(2));
    let new = store.ok(
        "nutrition_log",
        json!({"words": "the bar again", "force": true, "items": [{"product": "the bar"}]}),
    );
    assert_eq!(value(&new, "/meal/totals/energy_kcal/value"), json!(250.0));
    let day = store.ok("nutrition_day", json!({}));
    assert_eq!(
        value(&day, "/meals/0/totals/energy_kcal/value"),
        json!(200.0)
    );
    assert_eq!(
        value(&day, "/meals/1/totals/energy_kcal/value"),
        json!(250.0)
    );
}

#[test]
fn a_meal_before_the_day_start_belongs_to_the_previous_day() {
    let store = Store::new("daystart");
    let logged = store.ok(
        "nutrition_log",
        json!({"words": "a late snack", "at": "2026-01-15 01:30", "items": [{"product": "banana", "unit": "piece"}]}),
    );
    assert_eq!(value(&logged, "/meal/day"), json!("2026-01-14"));
    assert_eq!(value(&logged, "/meal/local_at"), json!("2026-01-15 01:30"));
    let yesterday = store.ok("nutrition_day", json!({"day": "2026-01-14"}));
    assert_eq!(
        value(&yesterday, "/meals").as_array().map(Vec::len),
        Some(1)
    );
    let today = store.ok("nutrition_day", json!({}));
    assert_eq!(value(&today, "/meals").as_array().map(Vec::len), Some(0));
    let mut midnight = Store::new("midnight");
    midnight.day_start = "00:00".to_owned();
    let logged = midnight.ok(
        "nutrition_log",
        json!({"words": "a late snack", "at": "2026-01-15 01:30", "items": [{"product": "banana", "unit": "piece"}]}),
    );
    assert_eq!(value(&logged, "/meal/day"), json!("2026-01-15"));
}

#[test]
fn a_past_day_is_judged_by_the_targets_it_had() {
    let mut store = Store::new("targets");
    store.dated = vec![
        DatedValue {
            key: "protein_g_min".to_owned(),
            valid_from: "2026-01-01".to_owned(),
            value: "100".to_owned(),
        },
        DatedValue {
            key: "protein_g_min".to_owned(),
            valid_from: "2026-01-15".to_owned(),
            value: "40".to_owned(),
        },
    ];
    store
        .settings
        .insert("protein_g_min".to_owned(), json!("40"));
    let meal = |at: &str| {
        json!({"words": "chicken", "at": at, "force": true,
               "items": [{"product": "chicken breast", "amount": 200}]})
    };
    store.ok("nutrition_log", meal("2026-01-14 12:00"));
    store.ok("nutrition_log", meal("2026-01-15 08:00"));
    let past = store.ok("nutrition_day", json!({"day": "2026-01-14"}));
    assert_eq!(value(&past, "/stats/protein_g/target/min"), json!(100.0));
    assert_eq!(value(&past, "/stats/protein_g/state"), json!("under"));
    let today = store.ok("nutrition_day", json!({}));
    assert_eq!(value(&today, "/stats/protein_g/target/min"), json!(40.0));
    assert_eq!(value(&today, "/stats/protein_g/state"), json!("met"));
    assert_eq!(value(&today, "/stats/fibre_g/target/min"), json!(25.0));
    assert_eq!(value(&today, "/stats/energy_kcal/target"), Value::Null);
}

#[test]
fn the_week_carries_each_days_target_states_as_the_day_judges_them() {
    let mut store = Store::new("period-states");
    store
        .settings
        .insert("carbs_g_range".to_owned(), json!("50-60"));
    let free = |at: &str, carbs: f64| {
        json!({"words": "a pie", "at": at, "force": true, "items": [{"description": "pie", "values": {
            "energy_kcal": 300, "protein_g": 5, "fat_g": 10, "carbs_g": carbs, "sat_fat_g": 1,
            "free_sugar_g": 2, "fibre_g": 3}}]})
    };
    store.ok("nutrition_log", free("2026-01-13 12:00", 55.0));
    store.ok("nutrition_log", free("2026-01-15 08:00", 80.0));
    let week = store.ok("nutrition_period", json!({"days": 3}));
    for (i, day) in ["2026-01-13", "2026-01-14", "2026-01-15"]
        .iter()
        .enumerate()
    {
        let judged = store.ok("nutrition_day", json!({"day": day}));
        let states = value(&week, &format!("/days/{i}/states"));
        if i == 1 {
            // A day without a meal marks nothing.
            assert_eq!(states, json!({}), "{day}");
            continue;
        }
        // Every state the day judges (met, under, over) and nothing else; carbs met, then over.
        for (key, stat) in judged["stats"].as_object().unwrap() {
            let state = stat["state"].as_str().unwrap();
            if matches!(state, "met" | "under" | "over") {
                assert_eq!(states[key], json!(state), "{day} {key}");
            } else {
                assert!(states.get(key).is_none(), "{day} {key}");
            }
        }
    }
    assert_eq!(value(&week, "/days/0/states/carbs_g"), json!("met"));
    assert_eq!(value(&week, "/days/2/states/carbs_g"), json!("over"));
}

#[test]
fn the_week_averages_the_finished_days_against_their_targets() {
    let mut store = Store::new("period-averages");
    store
        .settings
        .insert("carbs_g_range".to_owned(), json!("50-60"));
    let meal = |at: &str, kcal: f64, carbs: f64, sugar: f64| {
        json!({"words": "a pie", "at": at, "force": true, "items": [{"description": "pie", "values": {
            "energy_kcal": kcal, "protein_g": 5, "fat_g": 10, "carbs_g": carbs, "sat_fat_g": 1,
            "free_sugar_g": sugar, "fibre_g": 3}}]})
    };
    store.ok("nutrition_log", meal("2026-01-13 12:00", 300.0, 55.0, 2.0));
    store.ok("nutrition_log", meal("2026-01-14 12:00", 900.0, 80.0, 20.0));
    // Today, the 15th, still running.
    store.ok("nutrition_log", meal("2026-01-15 08:00", 300.0, 10.0, 2.0));
    let week = store.ok(
        "nutrition_period",
        json!({"days": 3, "exclude_today": true}),
    );
    assert_eq!(value(&week, "/totals_without_today"), json!(true));
    assert_eq!(value(&week, "/days/2/totals/carbs_g"), json!(10.0));
    assert_eq!(
        value(&week, "/sums/carbs_g"),
        json!({"sum": 135.0, "complete_days": 2})
    );
    assert_eq!(value(&week, "/averages/carbs_g"), json!(67.5));
    assert_eq!(value(&week, "/averages_days/carbs_g"), json!(2));
    // 67.5 over the range 50-60 of both days.
    assert_eq!(value(&week, "/averages_states/carbs_g"), json!("over"));
    assert_eq!(
        value(&week, "/averages_goals/carbs_g"),
        json!({"min": 50.0, "max": 60.0, "days": 2})
    );
    // A share by day, and the share of the sums (88 of 1200 kcal), not the mean of 2.67 and 8.89.
    assert_eq!(value(&week, "/days/0/totals/free_sugar_share"), json!(2.67));
    assert_eq!(value(&week, "/days/1/totals/free_sugar_share"), json!(8.89));
    assert_eq!(value(&week, "/averages/free_sugar_share"), json!(7.33));
    // Under the default maximum of 10 %.
    assert_eq!(
        value(&week, "/averages_states/free_sugar_share"),
        json!("met")
    );
    // Without `exclude_today` today is averaged as before.
    let whole = store.ok("nutrition_period", json!({"days": 3}));
    assert_eq!(value(&whole, "/totals_without_today"), json!(false));
    assert_eq!(value(&whole, "/averages/carbs_g"), json!(48.33));
    // A past period has no today to leave out.
    let past = store.ok(
        "nutrition_period",
        json!({"to": "2026-01-14", "days": 2, "exclude_today": true}),
    );
    assert_eq!(value(&past, "/totals_without_today"), json!(false));
    assert_eq!(value(&past, "/averages/carbs_g"), json!(67.5));
}

#[test]
fn the_day_has_fat_and_carbs_stats_with_their_targets() {
    let mut store = Store::new("kbzhu");
    store
        .settings
        .insert("carbs_g_range".to_owned(), json!("50-60"));
    store
        .settings
        .insert("fat_g_range".to_owned(), json!("10-30"));
    let free = |words: &str, fat: f64, carbs: f64| {
        json!({"words": words, "force": true, "items": [{"description": words, "values": {
            "energy_kcal": 300, "protein_g": 5, "fat_g": fat, "carbs_g": carbs, "sat_fat_g": 1,
            "free_sugar_g": 2, "fibre_g": 3}}]})
    };
    store.ok("nutrition_log", free("a pie", 12.0, 40.0));
    store.ok("nutrition_log", free("a bun", 8.0, 25.0));
    let day = store.ok("nutrition_day", json!({}));
    assert_eq!(value(&day, "/stats/fat_g/value"), json!(20.0));
    assert_eq!(value(&day, "/stats/fat_g/unit"), json!("g"));
    assert_eq!(value(&day, "/stats/fat_g/target/min"), json!(10.0));
    assert_eq!(value(&day, "/stats/fat_g/target/max"), json!(30.0));
    assert_eq!(value(&day, "/stats/fat_g/state"), json!("met"));
    assert_eq!(value(&day, "/stats/carbs_g/value"), json!(65.0));
    assert_eq!(value(&day, "/stats/carbs_g/unit"), json!("g"));
    assert_eq!(value(&day, "/stats/carbs_g/target/min"), json!(50.0));
    assert_eq!(value(&day, "/stats/carbs_g/target/max"), json!(60.0));
    assert_eq!(value(&day, "/stats/carbs_g/state"), json!("over"));
    assert_eq!(value(&day, "/targets/carbs_g/max"), json!(60.0));
    store.settings.remove("carbs_g_range");
    let day = store.ok("nutrition_day", json!({}));
    assert_eq!(value(&day, "/stats/carbs_g/value"), json!(65.0));
    assert_eq!(value(&day, "/stats/carbs_g/target"), Value::Null);
    assert_eq!(value(&day, "/stats/carbs_g/state"), json!("unknown"));
}

#[test]
fn closing_a_day_twice_with_one_event_leaves_one_summary() {
    let store = Store::new("close");
    store.ok(
        "nutrition_log",
        json!({"words": "oats", "at": "2026-01-14 08:00", "items": [{"product": "oats"}]}),
    );
    let event = Event {
        id: "41".to_owned(),
        name: "core.day_closed".to_owned(),
        emitter: "core".to_owned(),
        day: Some("2026-01-14".to_owned()),
        at: now(),
        payload: Map::new(),
    };
    let close = || {
        handle(&store.request(
            Op::Call,
            Some("nutrition_close_day"),
            json!({}),
            Some(event.clone()),
        ))
    };
    let first = close();
    assert!(first.ok, "{:?}", first.refusal);
    let first = first.result.unwrap();
    assert_eq!(value(&first, "/totals/energy_kcal/value"), json!(189.5));
    let second = close().result.unwrap();
    assert_eq!(value(&second, "/repeated"), json!(true));
    assert_eq!(store.count("SELECT COUNT(*) FROM day_summary"), 1);
    assert_eq!(store.count("SELECT COUNT(*) FROM event_seen"), 1);
    let late = store.call(
        "nutrition_log",
        json!({"words": "late", "at": "2026-01-14 20:00", "items": [{"product": "apple", "unit": "piece"}]}),
    );
    let names: Vec<String> = late.events.unwrap().into_iter().map(|e| e.name).collect();
    assert_eq!(names, ["nutrition.meal_logged", "nutrition.day_changed"]);
}

#[test]
fn dishes_waiting_questions_and_periods() {
    let store = Store::new("dish");
    let dish = store.ok(
        "nutrition_dish",
        json!({"name": "Lentil soup", "cooked_g": 2000, "ingredients": [
            {"product": "lentils", "amount": 300}, {"product": "potato", "amount": 400},
            {"product": "olive oil", "amount": 20}]}),
    );
    let id = value(&dish, "/dish_id");
    assert_eq!(value(&dish, "/totals/energy_kcal"), json!(1540.8));
    let bowl = store.ok(
        "nutrition_log",
        json!({"words": "a bowl of soup", "items": [{"dish_id": id, "amount": 500}]}),
    );
    // A quarter of (1056 + 308 + 176.8) kcal.
    assert_eq!(value(&bowl, "/meal/totals/energy_kcal/value"), json!(385.2));
    let asked = store.ok(
        "nutrition_waiting",
        json!({"ask": {"question": "One slice or two?", "options": ["one", "two"]}}),
    );
    let qid = value(&asked, "/asked");
    let answered = store.ok(
        "nutrition_waiting",
        json!({"answer": {"id": qid, "option": "two"}}),
    );
    assert_eq!(value(&answered, "/open"), json!([]));
    let (code, _) = store.refused(
        "nutrition_waiting",
        json!({"answer": {"id": qid, "option": "one"}}),
    );
    assert_eq!(code, RefusalCode::Conflict);
    let period = store.ok("nutrition_period", json!({"days": 3}));
    assert_eq!(value(&period, "/days").as_array().map(Vec::len), Some(3));
    assert_eq!(value(&period, "/averages/energy_kcal"), json!(385.2));
    let lookup = store.ok(
        "nutrition_lookup_barcode",
        json!({"barcode": "2001234567890"}),
    );
    assert_eq!(
        value(&lookup, "/message"),
        json!("not found locally; online lookup unavailable")
    );
}

#[test]
fn an_amount_not_given_opens_a_question_whose_first_answer_corrects_the_meal() {
    let store = Store::new("asked");
    // One apple, no weight: the program logs one piece (180 g) and asks how many it was.
    let logged = store.ok(
        "nutrition_log",
        json!({"words": "an apple", "items": [{"product": "apple", "unit": "piece"}]}),
    );
    assert_eq!(
        value(&logged, "/meal/totals/energy_kcal/value"),
        json!(93.6)
    );
    let asked = value(&logged, "/asked");
    assert_eq!(asked.as_array().map(Vec::len), Some(1), "{asked}");
    assert_eq!(
        value(&logged, "/asked/0/options"),
        json!([
            "half a piece (90 g)",
            "one piece (180 g)",
            "two pieces (360 g)"
        ])
    );
    let qid = value(&logged, "/asked/0/id");
    let meal = value(&logged, "/meal/meal_id");
    // The question is open for the web and the chat alike.
    let open = store.ok("nutrition_waiting", json!({}));
    assert_eq!(value(&open, "/open/0/id"), qid);
    assert_eq!(value(&open, "/open/0/meal_id"), meal);
    // The first answer wins and corrects the meal in place, as a revision.
    let answer = store.call(
        "nutrition_waiting",
        json!({"answer": {"id": qid, "option": "two pieces (360 g)"}}),
    );
    assert!(answer.ok, "{:?}", answer.refusal);
    let names: Vec<String> = answer.events.unwrap().into_iter().map(|e| e.name).collect();
    assert_eq!(names, ["nutrition.meal_corrected"]);
    let answered = answer.result.unwrap();
    assert_eq!(value(&answered, "/answered/applied"), json!(true));
    assert_eq!(
        value(&answered, "/answered/meal/totals/energy_kcal/value"),
        json!(187.2)
    );
    assert_eq!(value(&answered, "/open"), json!([]));
    assert_eq!(store.count("SELECT COUNT(*) FROM meal"), 1);
    assert_eq!(store.count("SELECT COUNT(*) FROM meal_revision"), 1);
    let (code, _) = store.refused(
        "nutrition_waiting",
        json!({"answer": {"id": qid, "option": "one piece (180 g)"}}),
    );
    assert_eq!(code, RefusalCode::Conflict);
    let day = store.ok("nutrition_day", json!({}));
    assert_eq!(value(&day, "/totals/energy_kcal/value"), json!(187.2));

    // A usual portion answered with free text in grams.
    let rice = store.ok(
        "nutrition_log",
        json!({"words": "rice", "items": [{"product": "rice"}]}),
    );
    assert_eq!(value(&rice, "/meal/totals/energy_kcal/value"), json!(252.0));
    let qid = value(&rice, "/asked/0/id");
    let answered = store.ok(
        "nutrition_waiting",
        json!({"answer": {"id": qid, "text": "150 г"}}),
    );
    assert_eq!(value(&answered, "/answered/applied"), json!(true));
    assert_eq!(
        value(&answered, "/answered/meal/totals/energy_kcal/value"),
        json!(540.0)
    );

    // A text without grams is kept as the answer and changes nothing.
    let buckwheat = store.ok(
        "nutrition_log",
        json!({"words": "buckwheat", "items": [{"product": "buckwheat"}]}),
    );
    let qid = value(&buckwheat, "/asked/0/id");
    let answered = store.ok(
        "nutrition_waiting",
        json!({"answer": {"id": qid, "text": "a big plate"}}),
    );
    assert_eq!(value(&answered, "/answered/applied"), json!(false));
    assert_eq!(value(&answered, "/answered/answer"), json!("a big plate"));

    // A meal corrected before the answer keeps the correction: the answer applies nothing.
    let more = store.ok(
        "nutrition_log",
        json!({"words": "more rice", "at": "08:00", "items": [{"product": "rice", "unit": "portion"}]}),
    );
    let qid = value(&more, "/asked/0/id");
    let id = value(&more, "/meal/meal_id");
    store.ok(
        "nutrition_correct",
        json!({"meal_id": id, "reason": "the owner said 100 g", "items": [{"product": "rice", "amount": 100}]}),
    );
    let answered = store.ok(
        "nutrition_waiting",
        json!({"answer": {"id": qid, "option": "two portions (140 g)"}}),
    );
    assert_eq!(value(&answered, "/answered/applied"), json!(false));

    // Amounts the owner gave open no question.
    let weighed = store.ok(
        "nutrition_log",
        json!({"words": "rice 80 g", "at": "07:00", "items": [{"product": "rice", "amount": 80}]}),
    );
    assert!(weighed.get("asked").is_none(), "{weighed}");
}

#[test]
fn nutrition_goals_are_the_targets_of_the_day_as_a_goal_state() {
    // ADR-0143 section 1: the targets of nutrition_day with the same numbers, rounded for
    // display; energy a range, protein and fibre minimums, the shares maximums.
    let mut store = Store::new("goals");
    store
        .settings
        .insert("energy_kcal_range".to_owned(), json!("1800-2200"));
    store
        .settings
        .insert("protein_g_min".to_owned(), json!("120"));
    let empty = store.ok("nutrition_goals", json!({}));
    let state: paseka_contracts::generated::c12::GoalState =
        serde_json::from_value(empty.clone()).unwrap();
    assert_eq!(state.day, "2026-01-15");
    let ids: Vec<&str> = state.items.iter().map(|i| i.id.as_str()).collect();
    assert_eq!(
        ids,
        [
            "energy_kcal",
            "protein_g",
            "fibre_g",
            "free_sugar_share",
            "sat_fat_share"
        ],
        "fat and carbs have no target here"
    );
    store.ok(
        "nutrition_log",
        json!({"words": "a pie", "items": [{"description": "pie", "estimate": true, "values": {
            "energy_kcal": 300.4, "protein_g": 5.3, "fat_g": 12, "carbs_g": 40, "sat_fat_g": 5,
            "free_sugar_g": 18, "fibre_g": 2}}]}),
    );
    let day = store.ok("nutrition_day", json!({}));
    let goals = store.ok("nutrition_goals", json!({"day": "2026-01-15"}));
    let item = |id: &str| {
        goals["items"]
            .as_array()
            .unwrap()
            .iter()
            .find(|i| i["id"] == json!(id))
            .cloned()
            .unwrap()
    };
    assert_eq!(
        item("energy_kcal"),
        json!({"id": "energy_kcal", "label": "energy", "period": "day", "unit": "kcal",
               "value": 300.0, "min": 1800.0, "max": 2200.0, "state": "under", "remaining": 1500.0})
    );
    assert_eq!(item("protein_g")["value"], json!(5.0));
    assert_eq!(item("protein_g")["remaining"], json!(115.0));
    assert_eq!(item("fibre_g")["remaining"], json!(23.0));
    // Over a maximum: no minimum, so nothing remains; the state is the program's.
    let sugar = item("free_sugar_share");
    assert_eq!(sugar["state"], json!("over"));
    assert_eq!(sugar["max"], json!(10.0));
    assert_eq!(sugar.get("remaining"), None);
    assert_eq!(
        sugar["value"].as_f64(),
        day["stats"]["free_sugar_share"]["value"]
            .as_f64()
            .map(|v| (v * 10.0).round() / 10.0)
    );
    for key in [
        "energy_kcal",
        "protein_g",
        "fibre_g",
        "free_sugar_share",
        "sat_fat_share",
    ] {
        assert_eq!(item(key)["state"], day["stats"][key]["state"], "{key}");
    }
    assert_eq!(
        store.refused("nutrition_goals", json!({"day": "15.01"})).0,
        RefusalCode::Invalid
    );
}
