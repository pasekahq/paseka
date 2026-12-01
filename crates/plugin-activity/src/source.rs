//! Sources (ADR-0141 section 4, ADR-0147 phase 2): a device plugin's records become the owner's
//! entries. On `garmin.day_synced` the host calls `activity_source_sync`; the program reads the
//! day through garmin's read tools (`garmin_day`, `garmin_activities_day`) and:
//!
//! - writes each record as an entry with `origin = source:garmin` and the device's id as
//!   `source_ref`; a re-sync updates that entry in place (a revision only when the amount
//!   changed) and never adds a second one;
//! - files the day's steps and every run into the built-in kinds «Шаги» and «Бег» (ADR-0152),
//!   created the first time a source supplies them, with no question; the run model is the
//!   source's distance, duration and start, whatever the source (Garmin now, Strava later);
//! - asks once per other device type which kind of the owner's it is, or never to record it, and
//!   keeps the answer in `source_map`: later records of the type go in by themselves. The question
//!   says how many records of the type wait and since when. The records of an unanswered type,
//!   and of a type never to record, wait in `source_pending`; an answer, or a change in Settings
//!   → Plugins, files them (and moves the type's entries already filed);
//! - asks once per kind and day when a manual entry and a device's may describe the same thing:
//!   keep both, keep the device's or keep mine. Until the answer the owner's entry counts and the
//!   device's is held (kept, not counted). «Keep mine» remembers the device's ids, so a re-sync
//!   does not bring them back.
//!
//! The device's title of an activity is data: it is stored in `title` and shown, never read as
//! words or as an instruction.

use std::fmt::Write as _;

use rusqlite::{Connection, OptionalExtension, params};
use serde::{Deserialize, Serialize};
use serde_json::{Map, Value, json};

use paseka_contracts::generated::c12::{Event, Refusal, RefusalCode};

use crate::tools::{
    Ctx, Done, Fail, Kind, all_kinds, capital, event, find_kind, internal, invalid, kind_by_id,
    not_found, parse,
};
use crate::{Relay, amount, kind, time};

/// The listener of the sources' `day_synced` events.
pub const SYNC_TOOL: &str = "activity_source_sync";
/// The first source (ADR-0141 section 4).
pub const GARMIN: &str = "garmin";
/// The device type of a day's step count, and the key of the built-in kind «Шаги».
pub const STEPS: &str = "steps";
/// The key of the built-in kind «Бег».
pub const RUNNING: &str = "running";

/// A built-in kind (ADR-0152): the plugin's own, filled by any source that supplies it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Builtin {
    /// Its key in `kind.builtin`.
    pub key: &'static str,
    /// Its name in Russian and in English, given when it is created.
    ru: &'static str,
    en: &'static str,
    /// The unit it is created with.
    pub unit: &'static str,
    /// The owner's words for it (keys): a kind he names so is this one.
    names: &'static [&'static str],
    /// The sources' types it takes, whatever the source: Garmin's and Strava's (lower case,
    /// `[a-z0-9_]`).
    device_types: &'static [&'static str],
    /// Whether the owner may turn it on by hand from Settings (steps); a run comes with its
    /// source or from the owner's words.
    pub manual: bool,
}

/// The built-in kinds: steps and running only; every other kind is the owner's (ADR-0141).
pub const BUILTINS: [Builtin; 2] = [
    Builtin {
        key: STEPS,
        ru: "Шаги",
        en: "Steps",
        unit: "steps",
        names: &["шаги", "steps", "шаг", "step"],
        device_types: &[STEPS],
        manual: true,
    },
    Builtin {
        key: RUNNING,
        ru: "Бег",
        en: "Running",
        unit: "km",
        names: &["бег", "running", "пробежка", "пробежки", "run", "runs"],
        device_types: &[
            // Garmin.
            "running",
            "street_running",
            "trail_running",
            "treadmill_running",
            "indoor_running",
            "track_running",
            "virtual_run",
            "ultra_run",
            "obstacle_run",
            // Strava (`Run`, `TrailRun`, `VirtualRun`), for when it is built.
            "run",
            "trailrun",
            "virtualrun",
        ],
        manual: false,
    },
];

impl Builtin {
    /// Its name in the asked language.
    pub fn name(&self, ru: bool) -> &'static str {
        if ru { self.ru } else { self.en }
    }

    /// Whether a kind of `unit` can hold it: steps only in steps (or times), a run in any unit.
    pub fn fits(&self, unit: &str) -> bool {
        self.key != STEPS || unit == "steps" || unit == "count"
    }
}

/// The built-in kind of `key`.
pub fn builtin(key: &str) -> Option<&'static Builtin> {
    BUILTINS.iter().find(|b| b.key == key)
}

/// The built-in kind that takes a source's `device_type`.
pub fn builtin_of_type(device_type: &str) -> Option<&'static Builtin> {
    BUILTINS
        .iter()
        .find(|b| b.device_types.contains(&device_type))
}

/// The built-in kind the owner's word `name` means.
pub fn builtin_of_name(name: &str) -> Option<&'static Builtin> {
    let key = crate::store::key_of(name);
    BUILTINS
        .iter()
        .find(|b| b.names.contains(&key.as_str()) || crate::store::key_of(b.ru) == key)
}

/// The kind that is the built-in `key`, if it is on.
///
/// # Errors
/// A store error.
pub fn kind_of_builtin(conn: &Connection, key: &str) -> Result<Option<Kind>, Fail> {
    Ok(all_kinds(conn)?
        .into_iter()
        .find(|k| k.builtin.as_deref() == Some(key)))
}

/// The kind of the built-in `b`: the one on already, else an owner's kind of its name whose unit
/// fits (it becomes the built-in), else a new one in the asked language. None when a kind of its
/// name has a unit that cannot hold it: then the type is asked about as any other.
fn ensure_builtin(conn: &Connection, ctx: &Ctx, b: &Builtin) -> Result<Option<Kind>, Fail> {
    if let Some(k) = kind_of_builtin(conn, b.key)? {
        return Ok(Some(k));
    }
    for name in [b.ru, b.en].iter().chain(b.names) {
        if let Some(k) = find_kind(conn, name)? {
            if k.builtin.is_some() || !b.fits(&k.unit) {
                return Ok(None);
            }
            conn.execute(
                "UPDATE kind SET builtin = ?2 WHERE id = ?1",
                params![k.id, b.key],
            )?;
            return kind_by_id(conn, k.id);
        }
    }
    let id = kind::create(conn, ctx, b.name(ctx.ru), Some(b.unit), Some("sum"))?;
    conn.execute(
        "UPDATE kind SET builtin = ?2 WHERE id = ?1",
        params![id, b.key],
    )?;
    kind_by_id(conn, id)
}

/// The figures of a run from a source entry's record: distance, duration, pace, average heart
/// rate and elevation gain (those two when the source sent them), whatever the source.
pub fn run_of(data: &str) -> Option<Value> {
    let r: Record = serde_json::from_str(data).ok()?;
    let mut out = Map::new();
    if let Some(m) = r.distance_m.filter(|m| *m > 0) {
        out.insert("distance_km".to_owned(), amount::number(m));
    }
    if let Some(s) = r.duration_s.filter(|s| *s > 0) {
        out.insert(
            "duration_min".to_owned(),
            amount::number((s * 1000 + 30) / 60),
        );
        if let Some(m) = r.distance_m.filter(|m| *m > 0) {
            // Seconds per km, rounded.
            let pace = (s * 1000 + m / 2) / m;
            out.insert(
                "pace_per_km".to_owned(),
                json!(format!("{}:{:02}", pace / 60, pace % 60)),
            );
        }
    }
    if let Some(hr) = r.avg_hr.filter(|hr| *hr > 0) {
        out.insert("avg_hr".to_owned(), json!(hr));
    }
    if let Some(m) = r.elevation_gain_m.filter(|m| *m > 0) {
        out.insert("elevation_gain_m".to_owned(), json!(m));
    }
    if let Some(start) = r.start_local {
        out.insert("start_local".to_owned(), json!(start));
    }
    (!out.is_empty()).then_some(Value::Object(out))
}

/// A run's duration, pace, heart rate and climb as the ledger shows them:
/// `28 мин, 5:23 /км, пульс 146, набор высоты 12 м`; each part only when the run has it.
pub fn run_detail(run: &Value, ru: bool) -> Option<String> {
    let mut parts = Vec::new();
    if let Some(min) = run.get("duration_min").and_then(Value::as_f64) {
        let min = min.round().to_string();
        parts.push(format!("{min} {}", if ru { "мин" } else { "min" }));
    }
    if let Some(pace) = run.get("pace_per_km").and_then(Value::as_str) {
        parts.push(format!("{pace} /{}", if ru { "км" } else { "km" }));
    }
    if let Some(hr) = run.get("avg_hr").and_then(Value::as_i64) {
        parts.push(format!("{} {hr}", if ru { "пульс" } else { "HR" }));
    }
    if let Some(m) = run.get("elevation_gain_m").and_then(Value::as_i64) {
        parts.push(if ru {
            format!("набор высоты {m} м")
        } else {
            format!("elevation gain {m} m")
        });
    }
    (!parts.is_empty()).then(|| parts.join(", "))
}
/// The longest device title kept, characters.
const TITLE_MAX: usize = 200;

/// A source's name as the owner reads it.
pub fn source_label(source: &str) -> String {
    match source {
        GARMIN => "Garmin".to_owned(),
        "strava" => "Strava".to_owned(),
        other => other.to_owned(),
    }
}

/// The arguments of `activity_source_sync`: the day when no event names one.
#[derive(Debug, Clone, Default, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct SyncArgs {
    #[serde(default)]
    day: Option<String>,
}

/// One record of a source: the day's steps or one activity.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Record {
    /// The source plugin.
    pub source: String,
    /// `steps`, or the device's activity type (`running`).
    pub device_type: String,
    /// The device's id: `garmin:steps:<day>`, `garmin:activity:<id>`.
    pub source_ref: String,
    /// The source's day.
    pub day: String,
    /// Local `YYYY-MM-DD HH:MM` of the start; none for the day's steps.
    pub start_local: Option<String>,
    /// Seconds.
    pub duration_s: Option<i64>,
    /// Metres.
    pub distance_m: Option<i64>,
    /// Steps.
    pub steps: Option<i64>,
    /// The device's title: data.
    pub title: Option<String>,
    /// Average heart rate, beats a minute, when the source measured it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub avg_hr: Option<i64>,
    /// Elevation gain, metres, when the source measured it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub elevation_gain_m: Option<i64>,
}

/// A device type as the owner reads it, and the unit a new kind of it gets.
pub fn type_label(device_type: &str, ru: bool) -> (String, &'static str) {
    let (r, e, unit) = match device_type {
        STEPS => ("шаги", "steps", "steps"),
        "running" | "street_running" | "run" => ("бег", "running", "km"),
        "trail_running" | "trailrun" => ("трейл", "trail running", "km"),
        "treadmill_running" | "indoor_running" => ("бег на дорожке", "treadmill running", "km"),
        "walking" | "casual_walking" | "speed_walking" | "walk" => ("ходьба", "walking", "km"),
        "hiking" | "hike" => ("хайкинг (поход)", "hiking", "km"),
        "cycling" | "road_biking" | "gravel_cycling" => ("велосипед", "cycling", "km"),
        "mountain_biking" => ("горный велосипед", "mountain biking", "km"),
        "indoor_cycling" => ("велотренажёр", "indoor cycling", "min"),
        "lap_swimming" | "open_water_swimming" | "swimming" => ("плавание", "swimming", "m"),
        "strength_training" | "weighttraining" => {
            ("силовая тренировка", "strength training", "min")
        }
        "yoga" => ("йога", "yoga", "min"),
        "pilates" => ("пилатес", "pilates", "min"),
        "cardio" | "indoor_cardio" => ("кардио", "cardio", "min"),
        "breathwork" => ("дыхательная практика", "breathwork", "min"),
        "bouldering" => ("боулдеринг", "bouldering", "min"),
        "mountaineering" => ("альпинизм", "mountaineering", "min"),
        "rock_climbing" | "rockclimbing" => ("скалолазание", "rock climbing", "min"),
        "indoor_climbing" => ("скалодром", "indoor climbing", "min"),
        "meditation" => ("медитация", "meditation", "min"),
        "stretching" => ("растяжка", "stretching", "min"),
        "floor_climbing" | "stair_climbing" => ("подъём по лестнице", "stair climbing", "min"),
        "resort_skiing" | "resort_skiing_snowboarding" | "alpineski" => {
            ("горные лыжи", "skiing", "min")
        }
        "cross_country_skiing" | "nordicski" => ("беговые лыжи", "cross-country skiing", "km"),
        "tennis" => ("теннис", "tennis", "min"),
        "multi_sport" => ("мультиспорт", "multisport", "min"),
        "hiit" => ("HIIT", "HIIT", "min"),
        "elliptical" => ("эллипс", "elliptical", "min"),
        "indoor_rowing" | "rowing" => ("гребля", "rowing", "m"),
        other => {
            let words = other.replace('_', " ");
            return (words, "min");
        }
    };
    ((if ru { r } else { e }).to_owned(), unit)
}

/// One line on what each device type is, Russian and English, by the types that share it.
const TYPE_NOTES: &[(&[&str], &str, &str)] = &[
    (
        &[STEPS],
        "сколько шагов за день насчитали часы",
        "how many steps your watch counted in the day",
    ),
    (
        &["running", "street_running", "run"],
        "бег по улице или по парку",
        "running outdoors, on streets or in a park",
    ),
    (
        &["trail_running", "trailrun"],
        "бег по тропам, лесу и горам, по неровной земле",
        "running on trails, in woods or hills, on rough ground",
    ),
    (
        &["treadmill_running", "indoor_running"],
        "бег в помещении, обычно на беговой дорожке",
        "running indoors, usually on a treadmill",
    ),
    (
        &["walking", "casual_walking", "speed_walking", "walk"],
        "прогулка пешком, которую часы записали как тренировку",
        "a walk your watch recorded as a workout",
    ),
    (
        &["hiking", "hike"],
        "долгая пешая прогулка по тропам или горам, с подъёмами",
        "a long walk on trails or in the hills, with climbs",
    ),
    (
        &["cycling", "road_biking", "gravel_cycling"],
        "езда на велосипеде по дорогам",
        "riding a bike on roads",
    ),
    (
        &["mountain_biking"],
        "езда на велосипеде по горным тропам и бездорожью",
        "riding a bike on mountain trails and off road",
    ),
    (
        &["indoor_cycling"],
        "велотренажёр или сайкл-класс в зале",
        "an exercise bike or a spin class",
    ),
    (
        &["lap_swimming", "open_water_swimming", "swimming"],
        "плавание в бассейне или в открытой воде",
        "swimming in a pool or in open water",
    ),
    (
        &["strength_training", "weighttraining"],
        "упражнения с весом: штанга, гантели, тренажёры или своё тело",
        "exercises with weight: barbell, dumbbells, machines or your own body",
    ),
    (
        &["yoga"],
        "йога: позы, растяжка и спокойное дыхание",
        "yoga: poses, stretching and calm breathing",
    ),
    (
        &["pilates"],
        "упражнения на мышцы корпуса, осанку и гибкость, на коврике или тренажёре",
        "exercises for the core, posture and flexibility, on a mat or a machine",
    ),
    (
        &["cardio", "indoor_cardio"],
        "кардио в помещении: нагрузка на сердце и дыхание, например степ, прыжки, круговая",
        "indoor cardio: work for the heart and breath, such as step, jumps or circuits",
    ),
    (
        &["breathwork"],
        "упражнения на медленное ровное дыхание; часы следят за дыханием и пульсом",
        "exercises in slow, even breathing; the watch follows the breath and the pulse",
    ),
    (
        &["bouldering"],
        "лазание по невысоким скалам или стенке без верёвки, над матами",
        "climbing low rocks or a wall without a rope, over crash pads",
    ),
    (
        &["mountaineering"],
        "восхождение в горы, часто со снаряжением: верёвка, кошки, ледоруб",
        "climbing mountains, often with gear: rope, crampons, an ice axe",
    ),
    (
        &["rock_climbing", "rockclimbing"],
        "лазание по скалам с верёвкой и страховкой",
        "climbing rocks with a rope and a belay",
    ),
    (
        &["indoor_climbing"],
        "лазание по стене в зале с верёвкой",
        "climbing an indoor wall with a rope",
    ),
    (
        &["meditation"],
        "медитация: спокойное сосредоточение, без нагрузки",
        "meditation: calm focus, no exertion",
    ),
    (
        &["stretching"],
        "растяжка мышц и суставов",
        "stretching the muscles and joints",
    ),
    (
        &["floor_climbing", "stair_climbing"],
        "подъём пешком по лестнице, этажи",
        "walking up stairs, floors climbed",
    ),
    (
        &["resort_skiing", "resort_skiing_snowboarding", "alpineski"],
        "катание на горных лыжах или сноуборде на склоне",
        "downhill skiing or snowboarding on a slope",
    ),
    (
        &["cross_country_skiing", "nordicski"],
        "бег на лыжах по лыжне",
        "skiing along a cross-country track",
    ),
    (
        &["tennis"],
        "игра в теннис на корте",
        "playing tennis on a court",
    ),
    (
        &["multi_sport"],
        "несколько видов подряд в одной записи, например триатлон",
        "several sports in a row in one record, such as a triathlon",
    ),
    (
        &["hiit"],
        "интервалы: короткие рывки на пределе и отдых между ними",
        "intervals: short all-out bursts with rest between them",
    ),
    (
        &["elliptical"],
        "эллиптический тренажёр: шаг без ударов по ногам",
        "an elliptical trainer: striding with no impact",
    ),
    (
        &["indoor_rowing", "rowing"],
        "гребля на тренажёре или в лодке",
        "rowing on a machine or in a boat",
    ),
];

/// One line on what a device type is, for the owner who does not know the word (a type Paseka
/// does not know has none).
pub fn type_note(device_type: &str, ru: bool) -> Option<&'static str> {
    TYPE_NOTES
        .iter()
        .find(|(types, _, _)| types.contains(&device_type))
        .map(|(_, r, e)| if ru { *r } else { *e })
}

/// A device type kept as `[a-z0-9_]`, at most 64 characters; none when nothing is left.
fn clean_type(text: &str) -> Option<String> {
    let kept: String = text
        .trim()
        .to_lowercase()
        .chars()
        .map(|c| if c == '-' || c == ' ' { '_' } else { c })
        .filter(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || *c == '_')
        .take(64)
        .collect();
    (!kept.is_empty()).then_some(kept)
}

/// A whole number of a JSON value: an integer, or a decimal's integer part rounded half up by
/// its first decimal, read from its text and never through a float.
fn whole(value: Option<&Value>) -> Option<i64> {
    let value = value?;
    if let Some(n) = value.as_i64() {
        return Some(n);
    }
    let text = match value {
        Value::Number(n) => n.to_string(),
        Value::String(s) => s.trim().to_owned(),
        _ => return None,
    };
    if text.contains(['e', 'E']) {
        return None;
    }
    let (int, frac) = text.split_once('.').unwrap_or((text.as_str(), ""));
    let base: i64 = int.parse().ok()?;
    let up = frac.bytes().next().is_some_and(|d| d >= b'5');
    Some(if up {
        if base < 0 { base - 1 } else { base + 1 }
    } else {
        base
    })
}

/// The records of garmin's answers for `day`.
fn garmin_records(day: &str, steps: Option<&Value>, activities: Option<&Value>) -> Vec<Record> {
    let mut out = Vec::new();
    if let Some(answer) = steps
        && let Some(n) = whole(answer.get("steps")).filter(|n| *n > 0)
    {
        out.push(Record {
            source: GARMIN.to_owned(),
            device_type: STEPS.to_owned(),
            source_ref: format!("{GARMIN}:steps:{day}"),
            day: day.to_owned(),
            start_local: None,
            duration_s: None,
            distance_m: whole(answer.get("distance_m")),
            steps: Some(n),
            title: None,
            avg_hr: None,
            elevation_gain_m: None,
        });
    }
    let items = activities
        .and_then(|a| a.get("activities"))
        .and_then(Value::as_array)
        .map(Vec::as_slice)
        .unwrap_or_default();
    for item in items {
        let id = match item.get("id") {
            Some(Value::String(s)) => s.trim().to_owned(),
            Some(Value::Number(n)) => n.to_string(),
            _ => continue,
        };
        if id.is_empty() || id.len() > 64 || !id.bytes().all(|b| b.is_ascii_alphanumeric()) {
            continue;
        }
        let Some(device_type) = item
            .get("type")
            .and_then(Value::as_str)
            .and_then(clean_type)
        else {
            continue;
        };
        let start_local = item
            .get("start_local")
            .and_then(Value::as_str)
            .and_then(|s| s.get(..16))
            .map(|s| s.replace('T', " "));
        let title = item
            .get("name")
            .and_then(Value::as_str)
            .map(|t| t.trim().chars().take(TITLE_MAX).collect::<String>())
            .filter(|t| !t.is_empty());
        out.push(Record {
            source: GARMIN.to_owned(),
            device_type,
            source_ref: format!("{GARMIN}:activity:{id}"),
            day: item
                .get("day")
                .and_then(Value::as_str)
                .filter(|d| time::parse_date(d).is_some())
                .unwrap_or(day)
                .to_owned(),
            start_local,
            duration_s: whole(item.get("duration_s")),
            distance_m: whole(item.get("distance_m")),
            steps: whole(item.get("steps")),
            title,
            avg_hr: whole(item.get("avg_hr")).filter(|hr| *hr > 0),
            elevation_gain_m: whole(item.get("elevation_gain_m")).filter(|m| *m >= 0),
        });
    }
    out
}

/// The amount of `r` in thousandths of `k`'s unit (ADR-0147 section 3, exact): steps from the
/// steps; `km` from the metres (a thousandth of a km is a metre); `m` from the metres; `min` from
/// the seconds, rounded; `count` one workout (the steps for the day's steps); a free unit one
/// workout (nothing for the day's steps). None when the record lacks the figure or it is 0.
pub fn amount_for(k: &Kind, r: &Record) -> Option<i64> {
    let day_steps = r.device_type == STEPS;
    let milli = match k.unit.as_str() {
        "steps" => r.steps.and_then(|s| s.checked_mul(1000)),
        "km" => r.distance_m,
        "m" => r.distance_m.and_then(|d| d.checked_mul(1000)),
        "min" => r
            .duration_s
            .and_then(|s| s.checked_mul(1000))
            .map(|ms| (ms + 30) / 60),
        "count" if day_steps => r.steps.and_then(|s| s.checked_mul(1000)),
        _ if day_steps => None,
        _ => Some(1000),
    };
    milli.filter(|m| *m > 0)
}

/// The moment of `r` under the owner's day rule: its start, or the start of its day for the
/// day's steps.
fn when_of(ctx: &Ctx, r: &Record) -> time::When {
    if let Some(start) = &r.start_local
        && let Ok(when) = time::when(Some(start), ctx.now, ctx.offset, ctx.day_start)
    {
        return when;
    }
    let day = time::parse_date(&r.day).unwrap_or_else(|| ctx.today());
    let at = day * 86_400 + ctx.day_start - ctx.offset;
    let at = at.min(ctx.now);
    time::When {
        at,
        local: time::local_at(at, ctx.offset),
        day: r.day.clone(),
    }
}

/// The words of a device entry: neutral, from the type, never the device's title.
fn words_of(r: &Record, ctx: &Ctx) -> String {
    let (label, _) = type_label(&r.device_type, ctx.ru);
    let source = source_label(&r.source);
    if r.device_type == STEPS {
        format!("{source}: {}", ctx.say("шаги за день", "the day's steps"))
    } else {
        format!("{source}: {label}")
    }
}

/// What the run did.
#[derive(Debug, Clone, Default)]
pub struct Counts {
    imported: i64,
    updated: i64,
    held: i64,
    pending: i64,
    asked: Vec<String>,
    days: Vec<String>,
}

impl Counts {
    fn day(&mut self, day: &str) {
        if !self.days.iter().any(|d| d == day) {
            self.days.push(day.to_owned());
        }
    }
}

/// What the owner answered about a device type.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Mapping {
    /// Not answered yet.
    Unanswered,
    /// «Don't record».
    Ignored,
    /// This kind of the owner's.
    Kind(i64),
}

fn mapped(conn: &Connection, source: &str, device_type: &str) -> Result<Mapping, Fail> {
    let row: Option<(Option<i64>, bool)> = conn
        .query_row(
            "SELECT kind_id, ignored FROM source_map WHERE source = ?1 AND device_type = ?2",
            params![source, device_type],
            |r| Ok((r.get(0)?, r.get(1)?)),
        )
        .optional()?;
    Ok(match row {
        None => Mapping::Unanswered,
        Some((Some(kind), false)) => Mapping::Kind(kind),
        Some(_) => Mapping::Ignored,
    })
}

/// One option of a question about a device type.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
struct Choice {
    label: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    kind_id: Option<i64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    new_name: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    new_unit: Option<String>,
    #[serde(default)]
    ignore: bool,
}

/// What a question about a device type holds.
#[derive(Debug, Clone, Serialize, Deserialize)]
struct TypeDraft {
    source: String,
    device_type: String,
    choices: Vec<Choice>,
}

/// What a question about a manual entry and a device's holds.
#[derive(Debug, Clone, Serialize, Deserialize)]
struct ConflictDraft {
    kind_id: i64,
    day: String,
}

fn open_about(conn: &Connection, about: &str) -> Result<Option<i64>, Fail> {
    Ok(conn
        .query_row(
            "SELECT id FROM waiting WHERE about_ref = ?1 AND answer IS NULL ORDER BY id LIMIT 1",
            params![about],
            |r| r.get(0),
        )
        .optional()?)
}

fn insert_question(
    conn: &Connection,
    ctx: &Ctx,
    kind_of: &str,
    about: &str,
    question: &str,
    options: &[String],
    draft: &str,
) -> Result<String, Fail> {
    let options = serde_json::to_string(options).map_err(|e| internal(format!("encode: {e}")))?;
    conn.execute(
        "INSERT INTO waiting (created_at, kind_of, question, options, draft, about_ref)
         VALUES (?1, ?2, ?3, ?4, ?5, ?6)",
        params![ctx.now, kind_of, question, options, draft, about],
    )?;
    Ok(conn.last_insert_rowid().to_string())
}

/// The text of a question's option that files the type into `name` for good.
fn always(ctx: &Ctx, name: &str) -> String {
    if ctx.ru {
        format!("Записывать в „{name}“ — сейчас и всегда")
    } else {
        format!("Record in “{name}” — now and always")
    }
}

/// The option of never recording the type.
fn never(ctx: &Ctx) -> String {
    ctx.say("Не записывать никогда", "Never record").to_owned()
}

/// A day `YYYY-MM-DD` as the owner reads it: `12.03.2023` in Russian.
fn day_shown(day: &str, ru: bool) -> String {
    match (ru, day.split('-').collect::<Vec<_>>().as_slice()) {
        (true, [y, m, d]) => format!("{d}.{m}.{y}"),
        _ => day.to_owned(),
    }
}

/// The Russian word for `n` of a thing: `one` (1, 21), `few` (2–4, 22–24) or `many`.
fn plural_ru<'a>(n: i64, one: &'a str, few: &'a str, many: &'a str) -> &'a str {
    let (tens, units) = (n % 100, n % 10);
    if (11..=14).contains(&tens) {
        many
    } else if units == 1 {
        one
    } else if (2..=4).contains(&units) {
        few
    } else {
        many
    }
}

/// How many records of a type wait, and the day of the first.
fn waiting_of(
    conn: &Connection,
    source: &str,
    device_type: &str,
) -> Result<(i64, Option<String>), Fail> {
    Ok(conn.query_row(
        "SELECT COUNT(*), MIN(day) FROM source_pending WHERE source = ?1 AND device_type = ?2",
        params![source, device_type],
        |r| Ok((r.get(0)?, r.get(1)?)),
    )?)
}

/// Whether a kind may take records of `device_type`: a built-in kind only its own types; the
/// day's steps only a kind in steps (or times); a workout any kind but one in steps (a kind of the
/// day's steps counts its steps).
fn may_take(k: &Kind, device_type: &str) -> bool {
    if let Some(b) = k.builtin.as_deref().and_then(builtin) {
        b.device_types.contains(&device_type)
    } else if device_type == STEPS {
        k.unit == "steps" || k.unit == "count"
    } else {
        k.unit != "steps"
    }
}

/// The question about `device_type` of `source` as it reads now: the type in the owner's words,
/// how many of its records wait and since when, and options that say the choice is kept for good
/// («Записывать в „Пилатес“ — сейчас и всегда», «Не записывать никогда»).
fn type_question(
    conn: &Connection,
    ctx: &Ctx,
    source: &str,
    device_type: &str,
) -> Result<(String, Vec<String>, String), Fail> {
    let (label, unit) = type_label(device_type, ctx.ru);
    let title = capital(&label);
    let live: Vec<Kind> = all_kinds(conn)?
        .into_iter()
        .filter(|k| !k.archived && may_take(k, device_type))
        .collect();
    let named = find_kind(conn, &title)?.filter(|k| !k.archived && may_take(k, device_type));
    let mut choices: Vec<Choice> = Vec::new();
    match &named {
        Some(k) => choices.push(Choice {
            label: always(ctx, &k.name),
            kind_id: Some(k.id),
            new_name: None,
            new_unit: None,
            ignore: false,
        }),
        None => choices.push(Choice {
            label: always(ctx, &title),
            kind_id: None,
            new_name: Some(title.clone()),
            new_unit: Some(unit.to_owned()),
            ignore: false,
        }),
    }
    for k in live
        .iter()
        .filter(|k| Some(k.id) != named.as_ref().map(|n| n.id))
    {
        choices.push(Choice {
            label: always(ctx, &k.name),
            kind_id: Some(k.id),
            new_name: None,
            new_unit: None,
            ignore: false,
        });
    }
    choices.push(Choice {
        label: never(ctx),
        kind_id: None,
        new_name: None,
        new_unit: None,
        ignore: true,
    });
    let name = source_label(source);
    let (n, first) = waiting_of(conn, source, device_type)?;
    let first = first.map_or_else(String::new, |d| day_shown(&d, ctx.ru));
    let question = if ctx.ru {
        let what = if device_type == STEPS {
            format!("шаги — {n} {}", plural_ru(n, "день", "дня", "дней"))
        } else {
            format!(
                "«{label}» — {n} {}",
                plural_ru(n, "тренировка", "тренировки", "тренировок")
            )
        };
        let since = match n {
            0 => String::new(),
            1 => format!(" от {first}"),
            _ => format!(", первая {first}"),
        };
        let note = type_note(device_type, true)
            .map_or_else(String::new, |line| format!(" {title} — это {line}."));
        format!(
            "С часов {name}: {what}{since}.{note} Куда их записать? Выбор запомнится: следующие записи \
             этого типа пойдут туда сами, без вопроса. Изменить можно в Настройки → Плагины → \
             «Спорт и движение»."
        )
    } else {
        let what = if device_type == STEPS {
            format!("the day's steps, {n} day(s)")
        } else {
            format!("«{label}», {n} workout(s)")
        };
        let since = match n {
            0 => String::new(),
            1 => format!(" on {first}"),
            _ => format!(", the first on {first}"),
        };
        let note = type_note(device_type, false)
            .map_or_else(String::new, |line| format!(" {title}: {line}."));
        format!(
            "From your {name} watch: {what}{since}.{note} Where should they go? The choice is kept: \
             later ones of this type go there by themselves, with no question. Change it in \
             Settings → Plugins → «Sport and movement»."
        )
    };
    let options: Vec<String> = choices.iter().map(|c| c.label.clone()).collect();
    let draft = serde_json::to_string(&TypeDraft {
        source: source.to_owned(),
        device_type: device_type.to_owned(),
        choices,
    })
    .map_err(|e| internal(format!("encode: {e}")))?;
    Ok((question, options, draft))
}

/// Opens the one question about `device_type` of `source` unless it is open already.
fn ask_type(
    conn: &Connection,
    ctx: &Ctx,
    source: &str,
    device_type: &str,
) -> Result<Option<String>, Fail> {
    let about = format!("{source}:{device_type}");
    if open_about(conn, &about)?.is_some() {
        return Ok(None);
    }
    let (question, options, draft) = type_question(conn, ctx, source, device_type)?;
    insert_question(
        conn,
        ctx,
        "source_type",
        &about,
        &question,
        &options,
        &draft,
    )
    .map(Some)
}

/// Closes the open question about `device_type` of `source` with `answer` (the type was filed
/// another way: by a built-in kind or in Settings).
fn close_type_question(
    conn: &Connection,
    ctx: &Ctx,
    source: &str,
    device_type: &str,
    answer: &str,
) -> Result<(), Fail> {
    conn.execute(
        "UPDATE waiting SET answer = ?2, answered_at = ?3 WHERE about_ref = ?1 AND answer IS NULL",
        params![format!("{source}:{device_type}"), answer, ctx.now],
    )?;
    Ok(())
}

/// Rewords every open question about a device type as it reads now (its count, its first day,
/// the owner's kinds), and closes one whose type was filed meanwhile.
///
/// # Errors
/// A store error.
pub fn refresh_type_questions(conn: &Connection, ctx: &Ctx) -> Result<(), Fail> {
    let open: Vec<(i64, String)> = {
        let mut stmt = conn.prepare(
            "SELECT id, IFNULL(draft, '{}') FROM waiting WHERE kind_of = 'source_type' AND answer IS NULL",
        )?;
        let rows = stmt.query_map([], |r| Ok((r.get(0)?, r.get(1)?)))?;
        rows.collect::<Result<_, _>>()?
    };
    for (id, draft) in open {
        let Ok(draft) = serde_json::from_str::<TypeDraft>(&draft) else {
            continue;
        };
        let (source, device_type) = (draft.source.as_str(), draft.device_type.as_str());
        if mapped(conn, source, device_type)? != Mapping::Unanswered {
            close_type_question(
                conn,
                ctx,
                source,
                device_type,
                &filed_words(conn, ctx, source, device_type)?,
            )?;
            continue;
        }
        let (question, options, draft) = type_question(conn, ctx, source, device_type)?;
        let options =
            serde_json::to_string(&options).map_err(|e| internal(format!("encode: {e}")))?;
        conn.execute(
            "UPDATE waiting SET question = ?2, options = ?3, draft = ?4 WHERE id = ?1",
            params![id, question, options, draft],
        )?;
    }
    Ok(())
}

/// Where a type is filed, in the owner's words: the answer recorded on its closed question.
fn filed_words(
    conn: &Connection,
    ctx: &Ctx,
    source: &str,
    device_type: &str,
) -> Result<String, Fail> {
    Ok(match mapped(conn, source, device_type)? {
        Mapping::Kind(id) => match kind_by_id(conn, id)? {
            Some(k) => always(ctx, &k.name),
            None => never(ctx),
        },
        Mapping::Ignored | Mapping::Unanswered => never(ctx),
    })
}

/// The three answers to a manual entry and a device's.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Keep {
    /// Both count.
    Both,
    /// The device's counts; the owner's of that kind and day is deleted.
    Device,
    /// The owner's counts; the device's is deleted and never imported again.
    Mine,
}

fn conflict_options(ctx: &Ctx) -> Vec<String> {
    vec![
        ctx.say("Оставить обе", "Keep both").to_owned(),
        ctx.say("Оставить с часов", "Keep the watch's").to_owned(),
        ctx.say("Оставить мою", "Keep mine").to_owned(),
    ]
}

fn keep_of(reply: &str, options: &[String]) -> Option<Keep> {
    match options.iter().position(|o| o == reply) {
        Some(0) => return Some(Keep::Both),
        Some(1) => return Some(Keep::Device),
        Some(2) => return Some(Keep::Mine),
        _ => {}
    }
    let text = crate::store::key_of(reply);
    if ["обе", "оба", "both", "все"]
        .iter()
        .any(|w| text.contains(w))
    {
        Some(Keep::Both)
    } else if ["мою", "мои", "моя", "mine", "ручн"]
        .iter()
        .any(|w| text.contains(w))
    {
        Some(Keep::Mine)
    } else if ["час", "watch", "device", "garmin", "устрой"]
        .iter()
        .any(|w| text.contains(w))
    {
        Some(Keep::Device)
    } else {
        None
    }
}

/// The answer kept for a manual entry and a device's of `about`: open, answered, or never asked.
enum Asked {
    Never,
    Open,
    Answered(Option<Keep>),
}

fn asked_about(conn: &Connection, about: &str) -> Result<Asked, Fail> {
    let row: Option<(Option<String>, String)> = conn
        .query_row(
            "SELECT answer, options FROM waiting WHERE about_ref = ?1 ORDER BY id DESC LIMIT 1",
            params![about],
            |r| Ok((r.get(0)?, r.get(1)?)),
        )
        .optional()?;
    Ok(match row {
        None => Asked::Never,
        Some((None, _)) => Asked::Open,
        Some((Some(answer), options)) => {
            let options: Vec<String> = serde_json::from_str(&options).unwrap_or_default();
            Asked::Answered(keep_of(&answer, &options))
        }
    })
}

fn conflict_ref(kind: i64, day: &str) -> String {
    format!("conflict:{kind}:{day}")
}

/// Opens the question of a manual entry and a device's of `k` on `day`.
fn ask_conflict(conn: &Connection, ctx: &Ctx, k: &Kind, day: &str) -> Result<String, Fail> {
    let device: i64 = conn.query_row(
        "SELECT IFNULL(SUM(amount_milli), 0) FROM entry WHERE deleted = 0 AND kind_id = ?1
           AND day = ?2 AND origin LIKE 'source:%'",
        params![k.id, day],
        |r| r.get(0),
    )?;
    let mine: i64 = conn.query_row(
        "SELECT IFNULL(SUM(amount_milli), 0) FROM entry WHERE deleted = 0 AND kind_id = ?1
           AND day = ?2 AND origin IN ('chat', 'web')",
        params![k.id, day],
        |r| r.get(0),
    )?;
    let unit = crate::tools::unit_label(&k.unit, ctx.ru);
    let question = if ctx.ru {
        format!(
            "{day}, «{}»: ваша запись ({} {unit}) и запись с часов ({} {unit}) — может быть, это одно и то же. Что оставить?",
            k.name,
            amount::shown(mine, true),
            amount::shown(device, true),
        )
    } else {
        format!(
            "{day}, «{}»: your entry ({} {unit}) and the watch's ({} {unit}) may be the same thing. Which to keep?",
            k.name,
            amount::shown(mine, false),
            amount::shown(device, false),
        )
    };
    let draft = serde_json::to_string(&ConflictDraft {
        kind_id: k.id,
        day: day.to_owned(),
    })
    .map_err(|e| internal(format!("encode: {e}")))?;
    insert_question(
        conn,
        ctx,
        "source_conflict",
        &conflict_ref(k.id, day),
        &question,
        &conflict_options(ctx),
        &draft,
    )
}

fn has_manual(conn: &Connection, kind: i64, day: &str) -> Result<bool, Fail> {
    let n: i64 = conn.query_row(
        "SELECT COUNT(*) FROM entry WHERE deleted = 0 AND kind_id = ?1 AND day = ?2
           AND origin IN ('chat', 'web')",
        params![kind, day],
        |r| r.get(0),
    )?;
    Ok(n > 0)
}

fn skipped(conn: &Connection, source_ref: &str) -> Result<bool, Fail> {
    Ok(conn
        .query_row(
            "SELECT 1 FROM source_skip WHERE source_ref = ?1",
            params![source_ref],
            |_| Ok(()),
        )
        .optional()?
        .is_some())
}

fn revise(conn: &Connection, ctx: &Ctx, id: i64, reason: &str) -> Result<(), Fail> {
    let previous: (i64, i64, i64, String, String, i64) = conn.query_row(
        "SELECT kind_id, amount_milli, at, local_at, day, revision FROM entry WHERE id = ?1",
        params![id],
        |r| {
            Ok((
                r.get(0)?,
                r.get(1)?,
                r.get(2)?,
                r.get(3)?,
                r.get(4)?,
                r.get(5)?,
            ))
        },
    )?;
    let (kind_id, milli, at, local_at, day, revision) = previous;
    conn.execute(
        "INSERT INTO entry_revision (entry_id, revision, at, reason, previous)
         VALUES (?1, ?2, ?3, ?4, ?5)",
        params![
            id,
            revision,
            ctx.now,
            reason,
            json!({"kind_id": kind_id, "amount_milli": milli, "at": at, "local_at": local_at,
                   "day": day})
            .to_string()
        ],
    )?;
    Ok(())
}

/// Keeps `r` in `source_pending`, unfiled.
fn keep_pending(conn: &Connection, ctx: &Ctx, r: &Record) -> Result<(), Fail> {
    let data = serde_json::to_string(r).map_err(|e| internal(format!("encode: {e}")))?;
    conn.execute(
        "INSERT INTO source_pending (source_ref, source, device_type, day, data, seen_at)
         VALUES (?1, ?2, ?3, ?4, ?5, ?6)
         ON CONFLICT (source_ref) DO UPDATE SET data = ?5, day = ?4, seen_at = ?6",
        params![r.source_ref, r.source, r.device_type, r.day, data, ctx.now],
    )?;
    Ok(())
}

/// Holds `r` in `source_pending` until the owner says which kind its type is, asking once.
fn wait_for_type(
    conn: &Connection,
    ctx: &Ctx,
    r: &Record,
    counts: &mut Counts,
) -> Result<(), Fail> {
    keep_pending(conn, ctx, r)?;
    counts.pending += 1;
    if let Some(id) = ask_type(conn, ctx, &r.source, &r.device_type)? {
        counts.asked.push(id);
    }
    Ok(())
}

/// Updates the device entry `id` of `r` in place: a revision only when the amount changed.
fn update_in_place(
    conn: &Connection,
    ctx: &Ctx,
    r: &Record,
    (id, old, held): (i64, i64, bool),
    milli: i64,
    when: &time::When,
    counts: &mut Counts,
) -> Result<(), Fail> {
    if old != milli {
        revise(conn, ctx, id, "re-synced from the device")?;
        conn.execute(
            "UPDATE entry SET amount_milli = ?2, revision = revision + 1 WHERE id = ?1",
            params![id, milli],
        )?;
        counts.updated += 1;
        if !held {
            counts.day(&when.day);
        }
    }
    let data = serde_json::to_string(r).map_err(|e| internal(format!("encode: {e}")))?;
    conn.execute(
        "UPDATE entry SET at = ?2, local_at = ?3, day = ?4, words = ?5, title = ?6,
                          device_type = ?7, source_data = ?8 WHERE id = ?1",
        params![
            id,
            when.at,
            when.local,
            when.day,
            words_of(r, ctx),
            r.title,
            r.device_type,
            data
        ],
    )?;
    Ok(())
}

/// Stores `r` as a new device entry of `k`, held when the owner has an entry of that kind and
/// day and has not answered the question yet.
fn insert_new(
    conn: &Connection,
    ctx: &Ctx,
    r: &Record,
    k: &Kind,
    milli: i64,
    when: &time::When,
    counts: &mut Counts,
) -> Result<(), Fail> {
    let about = conflict_ref(k.id, &when.day);
    let held = match asked_about(conn, &about)? {
        Asked::Open => true,
        Asked::Answered(Some(Keep::Mine)) => {
            conn.execute(
                "INSERT OR IGNORE INTO source_skip (source_ref, at) VALUES (?1, ?2)",
                params![r.source_ref, ctx.now],
            )?;
            return Ok(());
        }
        Asked::Answered(_) => false,
        Asked::Never => has_manual(conn, k.id, &when.day)?,
    };
    let data = serde_json::to_string(r).map_err(|e| internal(format!("encode: {e}")))?;
    conn.execute(
        "INSERT INTO entry (kind_id, amount_milli, at, local_at, day, words, origin, source_ref,
                            created_at, held, title, device_type, source_data)
         VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12, ?13)",
        params![
            k.id,
            milli,
            when.at,
            when.local,
            when.day,
            words_of(r, ctx),
            format!("source:{}", r.source),
            r.source_ref,
            ctx.now,
            held,
            r.title,
            r.device_type,
            data
        ],
    )?;
    if held {
        counts.held += 1;
        if matches!(asked_about(conn, &about)?, Asked::Never) {
            counts.asked.push(ask_conflict(conn, ctx, k, &when.day)?);
        }
    } else {
        counts.imported += 1;
        counts.day(&when.day);
    }
    Ok(())
}

/// Writes `r` (its type confirmed or not) into the open transaction `conn`. The entry is found
/// by its `source_ref` whatever its origin or state, so a record is never stored twice and an
/// entry the owner deleted never comes back.
fn import(conn: &Connection, ctx: &Ctx, r: &Record, counts: &mut Counts) -> Result<(), Fail> {
    if skipped(conn, &r.source_ref)? {
        return Ok(());
    }
    let existing: Option<(i64, i64, bool, bool)> = conn
        .query_row(
            "SELECT id, amount_milli, deleted, held FROM entry WHERE source_ref = ?1",
            params![r.source_ref],
            |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?, row.get(3)?)),
        )
        .optional()?;
    if existing.is_some_and(|(_, _, deleted, _)| deleted) {
        return Ok(());
    }
    let mut mapping = mapped(conn, &r.source, &r.device_type)?;
    // Steps and runs go to the built-in kinds, with no question (ADR-0152).
    if mapping == Mapping::Unanswered
        && let Some(b) = builtin_of_type(&r.device_type)
        && let Some(k) = ensure_builtin(conn, ctx, b)?
    {
        map_type(conn, ctx, &r.source, &r.device_type, Some(k.id))?;
        close_type_question(conn, ctx, &r.source, &r.device_type, &always(ctx, &k.name))?;
        mapping = Mapping::Kind(k.id);
    }
    let kind_id = match mapping {
        Mapping::Unanswered if existing.is_none() => {
            return wait_for_type(conn, ctx, r, counts);
        }
        // Kept unfiled: the owner may file the type later in Settings.
        Mapping::Ignored if existing.is_none() => return keep_pending(conn, ctx, r),
        Mapping::Unanswered | Mapping::Ignored => return Ok(()),
        Mapping::Kind(kind_id) => kind_id,
    };
    conn.execute(
        "DELETE FROM source_pending WHERE source_ref = ?1",
        params![r.source_ref],
    )?;
    let Some(k) = kind_by_id(conn, kind_id)?.filter(|k| !k.archived) else {
        return Ok(());
    };
    // A kind that takes the day's steps already counts the steps of each activity.
    if r.device_type != STEPS
        && k.unit == "steps"
        && mapped(conn, &r.source, STEPS)? == Mapping::Kind(k.id)
    {
        return Ok(());
    }
    let Some(milli) = amount_for(&k, r) else {
        return Ok(());
    };
    let when = when_of(ctx, r);
    match existing {
        Some((id, old, _, held)) => {
            update_in_place(conn, ctx, r, (id, old, held), milli, &when, counts)
        }
        None => insert_new(conn, ctx, r, &k, milli, &when, counts),
    }
}

fn counts_json(day: &str, counts: &Counts) -> Value {
    json!({
        "day": day,
        "imported": counts.imported,
        "updated": counts.updated,
        "held": counts.held,
        "pending": counts.pending,
        "asked": counts.asked,
    })
}

fn day_events(counts: &Counts) -> Vec<paseka_contracts::generated::c12::EventOut> {
    counts
        .days
        .iter()
        .map(|d| event("activity.day_changed", d, json!({"day": d})))
        .collect()
}

/// `activity_source_sync`: on a source's `day_synced`, reads the day through the source's read
/// tools and writes its records (idempotent on the event's id). A source that is off answers
/// `unavailable`: nothing is imported and the plugin works as without it.
///
/// # Errors
/// A day that is not `YYYY-MM-DD`; a source that failed otherwise than `unavailable` (the host
/// delivers the event again later); a store error.
pub fn sync(
    conn: &mut Connection,
    ctx: &Ctx,
    event_in: Option<&Event>,
    args: &Map<String, Value>,
    relay: &mut dyn Relay,
) -> Result<Done, Fail> {
    let parsed: SyncArgs = parse(args)?;
    let day = event_in
        .and_then(|e| {
            e.day.clone().or_else(|| {
                e.payload
                    .get("day")
                    .and_then(Value::as_str)
                    .map(str::to_owned)
            })
        })
        .or(parsed.day)
        .unwrap_or_else(|| ctx.day.clone());
    if time::parse_date(&day).is_none() {
        return Err(invalid(format!("day {day:?} is not YYYY-MM-DD")));
    }
    let source = event_in
        .map(|e| e.emitter.as_str())
        .filter(|e| *e != "core")
        .unwrap_or(GARMIN);
    if source != GARMIN {
        return Err(invalid(format!(
            "no source {source:?}; garmin is the first"
        )));
    }
    if let Some(e) = event_in {
        let seen = conn
            .query_row(
                "SELECT 1 FROM source_event WHERE id = ?1",
                params![e.id],
                |_| Ok(()),
            )
            .optional()?
            .is_some();
        if seen {
            return Ok(Done::only(
                json!({"day": day, "imported": 0, "repeated": true}),
            ));
        }
    }
    let mut ask = |tool: &str| -> Result<Option<Value>, Refusal> {
        let mut a = Map::new();
        a.insert("day".to_owned(), json!(day));
        match relay.call(tool, a) {
            Ok(v) => Ok(Some(v)),
            // Off, not installed or of another version: unknown, never zero (ADR-0126 §10).
            Err(r)
                if matches!(
                    r.code,
                    RefusalCode::Unavailable
                        | RefusalCode::Off
                        | RefusalCode::NotInstalled
                        | RefusalCode::Version
                ) =>
            {
                Ok(None)
            }
            Err(r) => Err(r),
        }
    };
    let failed = |r: Refusal| Fail {
        code: RefusalCode::Unavailable,
        message: format!("garmin failed, the event will come again: {}", r.message),
    };
    let steps = ask("garmin_day").map_err(failed)?;
    let activities = ask("garmin_activities_day").map_err(failed)?;
    if steps.is_none() && activities.is_none() {
        return Ok(Done::only(json!({
            "day": day,
            "imported": 0,
            "reason": "unavailable",
        })));
    }
    let records = garmin_records(&day, steps.as_ref(), activities.as_ref());
    let tx = conn.transaction()?;
    let mut counts = Counts::default();
    adopt(&tx, ctx, &mut counts)?;
    for r in &records {
        import(&tx, ctx, r, &mut counts)?;
    }
    refresh_type_questions(&tx, ctx)?;
    if let Some(e) = event_in {
        tx.execute(
            "INSERT OR IGNORE INTO source_event (id, at) VALUES (?1, ?2)",
            params![e.id, ctx.now],
        )?;
    }
    tx.commit()?;
    Ok(Done {
        result: counts_json(&day, &counts),
        events: day_events(&counts),
    })
}

/// After the owner logged an entry of `k` on `day`: when a device entry of that kind and day is
/// counted and nothing was asked about them, holds the device's and opens the question; answers
/// its id.
///
/// # Errors
/// A store error.
pub fn after_manual(
    conn: &Connection,
    ctx: &Ctx,
    k: &Kind,
    day: &str,
) -> Result<Option<String>, Fail> {
    let about = conflict_ref(k.id, day);
    if !matches!(asked_about(conn, &about)?, Asked::Never) {
        return Ok(None);
    }
    let held = conn.execute(
        "UPDATE entry SET held = 1 WHERE deleted = 0 AND held = 0 AND kind_id = ?1 AND day = ?2
           AND origin LIKE 'source:%'",
        params![k.id, day],
    )?;
    if held == 0 {
        return Ok(None);
    }
    ask_conflict(conn, ctx, k, day).map(Some)
}

/// Applies an answer to a question of a source (`source_type` or `source_conflict`) in the open
/// transaction `conn`.
///
/// # Errors
/// `invalid` when the reply fits no option (the question stays open); a store error.
pub fn answer(
    conn: &Connection,
    ctx: &Ctx,
    kind_of: &str,
    draft: &str,
    reply: &str,
    options: &[String],
) -> Result<Done, Fail> {
    match kind_of {
        "source_type" => {
            let draft: TypeDraft =
                serde_json::from_str(draft).map_err(|e| internal(format!("its draft: {e}")))?;
            answer_type(conn, ctx, &draft, reply)
        }
        "source_conflict" => {
            let draft: ConflictDraft =
                serde_json::from_str(draft).map_err(|e| internal(format!("its draft: {e}")))?;
            let keep = keep_of(reply, options).ok_or_else(|| {
                invalid("the answer is keep both, keep the watch's or keep mine; the question stays open")
            })?;
            answer_conflict(conn, ctx, &draft, keep)
        }
        other => Err(internal(format!("no source question {other}"))),
    }
}

fn answer_type(conn: &Connection, ctx: &Ctx, draft: &TypeDraft, reply: &str) -> Result<Done, Fail> {
    let choice = if let Some(c) = draft.choices.iter().find(|c| c.label == reply) {
        c.clone()
    } else {
        let text = crate::store::key_of(reply);
        if let Some(k) = find_kind(conn, reply.trim().trim_matches(['«', '»']))? {
            Choice {
                label: reply.to_owned(),
                kind_id: Some(k.id),
                new_name: None,
                new_unit: None,
                ignore: false,
            }
        } else if [
            "нет",
            "не ",
            "никогда",
            "no",
            "never",
            "ignore",
            "don't",
            "игнор",
        ]
        .iter()
        .any(|w| text.starts_with(w))
        {
            Choice {
                label: reply.to_owned(),
                kind_id: None,
                new_name: None,
                new_unit: None,
                ignore: true,
            }
        } else {
            return Err(invalid(
                "the answer names one of the options or a kind of the owner's; the question stays open",
            ));
        }
    };
    let kind_id = if choice.ignore {
        None
    } else if let Some(id) = choice.kind_id {
        Some(id)
    } else if let Some(name) = &choice.new_name {
        Some(match find_kind(conn, name)? {
            Some(k) => k.id,
            None => kind::create(conn, ctx, name, choice.new_unit.as_deref(), Some("sum"))?,
        })
    } else {
        None
    };
    let mut counts = Counts::default();
    file_type(
        conn,
        ctx,
        &draft.source,
        &draft.device_type,
        kind_id,
        &mut counts,
    )?;
    let kind_name = match kind_id {
        Some(id) => kind_by_id(conn, id)?.map(|k| k.name),
        None => None,
    };
    Ok(Done {
        result: json!({
            "source_map": {
                "source": draft.source,
                "device_type": draft.device_type,
                "kind": kind_name,
                "ignored": kind_id.is_none(),
            },
            "imported": counts.imported,
            "held": counts.held,
            "asked": counts.asked,
        }),
        events: day_events(&counts),
    })
}

/// Keeps the owner's choice for `device_type` of `source`: `kind_id`, or none for never.
fn map_type(
    conn: &Connection,
    ctx: &Ctx,
    source: &str,
    device_type: &str,
    kind_id: Option<i64>,
) -> Result<(), Fail> {
    conn.execute(
        "INSERT INTO source_map (source, device_type, kind_id, ignored, confirmed_at)
         VALUES (?1, ?2, ?3, ?4, ?5)
         ON CONFLICT (source, device_type) DO UPDATE SET kind_id = ?3, ignored = ?4,
           confirmed_at = ?5",
        params![source, device_type, kind_id, kind_id.is_none(), ctx.now],
    )?;
    Ok(())
}

/// Files `device_type` of `source` into `kind_id` (none: never), now and for good: keeps the
/// choice, moves the type's entries already filed elsewhere (each retired with a revision and its
/// record filed again; one the owner deleted stays deleted), files the records that wait, and
/// closes the type's question.
fn file_type(
    conn: &Connection,
    ctx: &Ctx,
    source: &str,
    device_type: &str,
    kind_id: Option<i64>,
    counts: &mut Counts,
) -> Result<(), Fail> {
    let before = mapped(conn, source, device_type)?;
    let after = kind_id.map_or(Mapping::Ignored, Mapping::Kind);
    map_type(conn, ctx, source, device_type, kind_id)?;
    if before != after && before != Mapping::Unanswered {
        let filed: Vec<(i64, String, String)> = {
            let mut stmt = conn.prepare(
                "SELECT id, day, source_data FROM entry WHERE deleted = 0 AND origin = ?1
                   AND device_type = ?2 AND source_data IS NOT NULL",
            )?;
            let rows = stmt.query_map(params![format!("source:{source}"), device_type], |r| {
                Ok((r.get(0)?, r.get(1)?, r.get(2)?))
            })?;
            rows.collect::<Result<_, _>>()?
        };
        for (id, day, data) in filed {
            let r: Record = serde_json::from_str(&data)
                .map_err(|e| internal(format!("an entry's record: {e}")))?;
            revise(conn, ctx, id, "the owner filed the device type elsewhere")?;
            conn.execute(
                "UPDATE entry SET deleted = 1, held = 0, source_ref = NULL, revision = revision + 1
                 WHERE id = ?1",
                params![id],
            )?;
            keep_pending(conn, ctx, &r)?;
            counts.day(&day);
        }
    }
    let pending: Vec<String> = {
        let mut stmt = conn.prepare(
            "SELECT data FROM source_pending WHERE source = ?1 AND device_type = ?2
             ORDER BY day, source_ref",
        )?;
        let rows = stmt.query_map(params![source, device_type], |r| r.get(0))?;
        rows.collect::<Result<_, _>>()?
    };
    if kind_id.is_some() {
        for data in pending {
            let r: Record = serde_json::from_str(&data)
                .map_err(|e| internal(format!("a pending record: {e}")))?;
            import(conn, ctx, &r, counts)?;
            conn.execute(
                "DELETE FROM source_pending WHERE source_ref = ?1",
                params![r.source_ref],
            )?;
        }
    }
    close_type_question(
        conn,
        ctx,
        source,
        device_type,
        &filed_words(conn, ctx, source, device_type)?,
    )
}

/// Files the waiting records of every type a built-in kind takes (ADR-0152): the steps and runs
/// a source sent before the kinds were built in, and their questions closed.
///
/// # Errors
/// A store error.
pub fn adopt(conn: &Connection, ctx: &Ctx, counts: &mut Counts) -> Result<(), Fail> {
    let types: Vec<(String, String)> = {
        let mut stmt = conn.prepare(
            "SELECT DISTINCT p.source, p.device_type FROM source_pending p
               LEFT JOIN source_map m ON m.source = p.source AND m.device_type = p.device_type
             WHERE m.source IS NULL ORDER BY p.source, p.device_type",
        )?;
        let rows = stmt.query_map([], |r| Ok((r.get(0)?, r.get(1)?)))?;
        rows.collect::<Result<_, _>>()?
    };
    for (source, device_type) in types {
        if let Some(b) = builtin_of_type(&device_type)
            && let Some(k) = ensure_builtin(conn, ctx, b)?
        {
            file_type(conn, ctx, &source, &device_type, Some(k.id), counts)?;
        }
    }
    Ok(())
}

/// [`adopt`] and [`refresh_type_questions`] before «Ждёт вас» is read: answers the events of the
/// days filed.
///
/// # Errors
/// A store error.
pub fn before_waiting(
    conn: &Connection,
    ctx: &Ctx,
) -> Result<Vec<paseka_contracts::generated::c12::EventOut>, Fail> {
    let mut counts = Counts::default();
    adopt(conn, ctx, &mut counts)?;
    refresh_type_questions(conn, ctx)?;
    Ok(day_events(&counts))
}

// ---------------------------------------------------------------------------------------------
// Settings → Plugins: where each device type goes (the owner may change his answer)

/// The arguments of `activity_source_types`.
#[derive(Debug, Clone, Default, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct TypesArgs {
    #[serde(default)]
    query: Option<String>,
}

/// The arguments of `activity_source_type_set`: the type `<source>:<device type>` and where it
/// goes (`kind:<id>`, `new`, `ignore`); the form sends back its title, which is not stored.
#[derive(Debug, Clone, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct TypeSetArgs {
    id: String,
    kind: String,
    #[serde(default, rename = "title")]
    _title: Option<String>,
}

/// Every device type a source has sent, by source and type.
fn known_types(conn: &Connection) -> Result<Vec<(String, String)>, Fail> {
    let mut stmt = conn.prepare(
        "SELECT source, device_type FROM source_map
         UNION SELECT DISTINCT source, device_type FROM source_pending
         ORDER BY 1, 2",
    )?;
    let rows = stmt.query_map([], |r| Ok((r.get(0)?, r.get(1)?)))?;
    Ok(rows.collect::<Result<_, _>>()?)
}

/// A device type as the Settings list shows it: its title, where it goes, and the choices.
fn type_item(conn: &Connection, ctx: &Ctx, source: &str, device_type: &str) -> Result<Value, Fail> {
    let (label, _) = type_label(device_type, ctx.ru);
    let title = capital(&label);
    let mapping = mapped(conn, source, device_type)?;
    let (n, _) = waiting_of(conn, source, device_type)?;
    // The type in the owner's words with one line on what it is, then the source.
    let mut shown = type_note(device_type, ctx.ru).map_or_else(
        || format!("{title} · {}", source_label(source)),
        |line| format!("{title} — {line} · {}", source_label(source)),
    );
    if n > 0 {
        let what = match mapping {
            Mapping::Unanswered => ctx.say("ждут ответа", "waiting for your answer"),
            _ => ctx.say("не записаны", "not recorded"),
        };
        let _ = write!(shown, " · {what}: {n}");
    }
    let to = |name: &str| {
        if ctx.ru {
            format!("в „{name}“")
        } else {
            format!("in “{name}”")
        }
    };
    let mut choices: Vec<Value> = Vec::new();
    let mut named = false;
    for k in all_kinds(conn)?
        .into_iter()
        .filter(|k| (!k.archived && may_take(k, device_type)) || mapping == Mapping::Kind(k.id))
    {
        named |= crate::store::key_of(&k.name) == crate::store::key_of(&title);
        choices.push(json!({"value": format!("kind:{}", k.id), "label": to(&k.name)}));
    }
    if !named {
        let label = if ctx.ru {
            format!("в новый вид „{title}“")
        } else {
            format!("in a new kind “{title}”")
        };
        choices.push(json!({"value": "new", "label": label}));
    }
    choices.push(json!({"value": "ignore", "label": ctx.say("не записывать", "don't record")}));
    let value = match mapping {
        Mapping::Kind(id) => format!("kind:{id}"),
        Mapping::Ignored => "ignore".to_owned(),
        Mapping::Unanswered => {
            choices.push(
                json!({"value": "ask", "label": ctx.say("ещё не решено", "not decided yet")}),
            );
            "ask".to_owned()
        }
    };
    Ok(json!({
        "id": format!("{source}:{device_type}"),
        "title": shown,
        "kind": value,
        "labels": {"kind": ctx.say("Куда записывать", "Record in")},
        "choices": {"kind": choices},
        "order": ["kind"],
    }))
}

/// `activity_source_types`: every device type a source has sent and where it goes, for Settings
/// → Plugins; with `query`, those whose name holds it.
///
/// # Errors
/// A store error.
pub fn types(conn: &Connection, ctx: &Ctx, args: &TypesArgs) -> Result<Value, Fail> {
    let query = args
        .query
        .as_deref()
        .map_or_else(String::new, crate::store::key_of);
    let mut items = Vec::new();
    for (source, device_type) in known_types(conn)? {
        let (label, _) = type_label(&device_type, ctx.ru);
        if query.is_empty() || label.contains(&query) || device_type.contains(&query) {
            items.push(type_item(conn, ctx, &source, &device_type)?);
        }
    }
    let hint = if items.is_empty() {
        ctx.say(
            "Часы ещё не прислали ни одной тренировки.",
            "No watch has sent a workout yet.",
        )
    } else {
        ctx.say(
            "Куда записывать тренировки каждого типа с часов. Изменение действует для всех будущих и переносит уже записанные.",
            "Where the workouts of each type from your watch go. A change holds for all later ones and moves those already recorded.",
        )
    };
    Ok(json!({"items": items, "hint": hint}))
}

/// `activity_source_type_set`: the owner files a device type elsewhere from Settings: into one of
/// his kinds, a new kind of the type's name, or never; the type's entries move with it.
///
/// # Errors
/// An unknown type or choice, an archived kind, a store error.
pub fn type_set(conn: &mut Connection, ctx: &Ctx, args: &TypeSetArgs) -> Result<Done, Fail> {
    let (source, device_type) = args
        .id
        .split_once(':')
        .ok_or_else(|| invalid("id is <source>:<device type>"))?;
    let tx = conn.transaction()?;
    if !known_types(&tx)?
        .iter()
        .any(|(s, t)| s == source && t == device_type)
    {
        return Err(not_found(format!("no device type {}", args.id)));
    }
    let kind_id = match args.kind.as_str() {
        "ignore" => None,
        "ask" => {
            if mapped(&tx, source, device_type)? != Mapping::Unanswered {
                return Err(invalid("the type is filed already: choose a kind or never"));
            }
            let saved = type_item(&tx, ctx, source, device_type)?;
            tx.commit()?;
            return Ok(Done::only(json!({"saved": saved})));
        }
        "new" => {
            let (label, unit) = type_label(device_type, ctx.ru);
            let title = capital(&label);
            Some(match find_kind(&tx, &title)? {
                Some(k) => k.id,
                None => kind::create(&tx, ctx, &title, Some(unit), Some("sum"))?,
            })
        }
        other => {
            let id = other
                .strip_prefix("kind:")
                .and_then(|n| n.parse::<i64>().ok())
                .ok_or_else(|| invalid(format!("kind {other:?} is kind:<id>, new or ignore")))?;
            let k = kind_by_id(&tx, id)?.ok_or_else(|| not_found(format!("no kind {id}")))?;
            if k.archived {
                return Err(invalid(format!("the kind {:?} is archived", k.name)));
            }
            Some(k.id)
        }
    };
    let mut counts = Counts::default();
    file_type(&tx, ctx, source, device_type, kind_id, &mut counts)?;
    let saved = type_item(&tx, ctx, source, device_type)?;
    tx.commit()?;
    Ok(Done {
        result: json!({"saved": saved, "imported": counts.imported, "held": counts.held}),
        events: day_events(&counts),
    })
}

fn answer_conflict(
    conn: &Connection,
    ctx: &Ctx,
    draft: &ConflictDraft,
    keep: Keep,
) -> Result<Done, Fail> {
    let (kind, day) = (draft.kind_id, draft.day.as_str());
    let device: Vec<(i64, String)> = {
        let mut stmt = conn.prepare(
            "SELECT id, IFNULL(source_ref, '') FROM entry WHERE deleted = 0 AND kind_id = ?1
               AND day = ?2 AND origin LIKE 'source:%'",
        )?;
        let rows = stmt.query_map(params![kind, day], |r| Ok((r.get(0)?, r.get(1)?)))?;
        rows.collect::<Result<_, _>>()?
    };
    let mine: Vec<i64> = {
        let mut stmt = conn.prepare(
            "SELECT id FROM entry WHERE deleted = 0 AND kind_id = ?1 AND day = ?2
               AND origin IN ('chat', 'web')",
        )?;
        let rows = stmt.query_map(params![kind, day], |r| r.get(0))?;
        rows.collect::<Result<_, _>>()?
    };
    let mut deleted = Vec::new();
    match keep {
        Keep::Both | Keep::Device => {
            for (id, _) in &device {
                conn.execute("UPDATE entry SET held = 0 WHERE id = ?1", params![id])?;
            }
            if keep == Keep::Device {
                for id in &mine {
                    revise(conn, ctx, *id, "the owner kept the watch's entry")?;
                    conn.execute(
                        "UPDATE entry SET deleted = 1, revision = revision + 1 WHERE id = ?1",
                        params![id],
                    )?;
                    deleted.push(*id);
                }
            }
        }
        Keep::Mine => {
            for (id, source_ref) in &device {
                revise(conn, ctx, *id, "the owner kept their own entry")?;
                conn.execute(
                    "UPDATE entry SET deleted = 1, held = 0, revision = revision + 1 WHERE id = ?1",
                    params![id],
                )?;
                if !source_ref.is_empty() {
                    conn.execute(
                        "INSERT OR IGNORE INTO source_skip (source_ref, at) VALUES (?1, ?2)",
                        params![source_ref, ctx.now],
                    )?;
                }
                deleted.push(*id);
            }
        }
    }
    let kept = match keep {
        Keep::Both => "both",
        Keep::Device => "device",
        Keep::Mine => "mine",
    };
    Ok(Done {
        result: json!({"kept": kept, "day": day, "deleted": deleted}),
        events: vec![event("activity.day_changed", day, json!({"day": day}))],
    })
}
