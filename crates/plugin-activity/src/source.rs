//! Sources (ADR-0141 section 4, ADR-0147 phase 2): a device plugin's records become the owner's
//! entries. On `garmin.day_synced` the host calls `activity_source_sync`; the program reads the
//! day through garmin's read tools (`garmin_day`, `garmin_activities_day`) and:
//!
//! - writes each record as an entry with `origin = source:garmin` and the device's id as
//!   `source_ref`; a re-sync updates that entry in place (a revision only when the amount
//!   changed) and never adds a second one;
//! - asks once per device type which kind of the owner's it is, or whether to ignore it, and
//!   keeps the answer in `source_map`; the records of an unanswered type wait in
//!   `source_pending` and are imported by the answer;
//! - asks once per kind and day when a manual entry and a device's may describe the same thing:
//!   keep both, keep the device's or keep mine. Until the answer the owner's entry counts and the
//!   device's is held (kept, not counted). «Keep mine» remembers the device's ids, so a re-sync
//!   does not bring them back.
//!
//! The device's title of an activity is data: it is stored in `title` and shown, never read as
//! words or as an instruction.

use rusqlite::{Connection, OptionalExtension, params};
use serde::{Deserialize, Serialize};
use serde_json::{Map, Value, json};

use paseka_contracts::generated::c12::{Event, Refusal, RefusalCode};

use crate::tools::{
    Ctx, Done, Fail, Kind, all_kinds, event, find_kind, internal, invalid, kind_by_id, parse,
};
use crate::{Relay, amount, kind, time};

/// The listener of the sources' `day_synced` events.
pub const SYNC_TOOL: &str = "activity_source_sync";
/// The first source (ADR-0141 section 4).
pub const GARMIN: &str = "garmin";
/// The device type of a day's step count.
pub const STEPS: &str = "steps";
/// The longest device title kept, characters.
const TITLE_MAX: usize = 200;

/// A source's name as the owner reads it.
pub fn source_label(source: &str) -> String {
    match source {
        GARMIN => "Garmin".to_owned(),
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
}

/// A device type as the owner reads it, and the unit a new kind of it gets.
pub fn type_label(device_type: &str, ru: bool) -> (String, &'static str) {
    let (r, e, unit) = match device_type {
        STEPS => ("шаги", "steps", "steps"),
        "running" | "street_running" => ("бег", "running", "km"),
        "trail_running" => ("трейл", "trail running", "km"),
        "treadmill_running" | "indoor_running" => ("бег на дорожке", "treadmill running", "km"),
        "walking" | "casual_walking" | "speed_walking" => ("ходьба", "walking", "km"),
        "hiking" => ("хайкинг", "hiking", "km"),
        "cycling" | "road_biking" | "gravel_cycling" => ("велосипед", "cycling", "km"),
        "mountain_biking" => ("горный велосипед", "mountain biking", "km"),
        "indoor_cycling" => ("велотренажёр", "indoor cycling", "min"),
        "lap_swimming" | "open_water_swimming" | "swimming" => ("плавание", "swimming", "m"),
        "strength_training" => ("силовая", "strength training", "min"),
        "yoga" => ("йога", "yoga", "min"),
        "pilates" => ("пилатес", "pilates", "min"),
        "cardio" | "indoor_cardio" => ("кардио", "cardio", "min"),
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
struct Counts {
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
    let (label, unit) = type_label(device_type, ctx.ru);
    let live: Vec<Kind> = all_kinds(conn)?
        .into_iter()
        .filter(|k| !k.archived)
        .collect();
    let mut choices: Vec<Choice> = live
        .iter()
        .filter(|k| device_type != STEPS || k.unit == "steps" || k.unit == "count")
        .map(|k| Choice {
            label: format!("«{}»", k.name),
            kind_id: Some(k.id),
            new_name: None,
            new_unit: None,
            ignore: false,
        })
        .collect();
    if find_kind(conn, &label)?.is_none() {
        choices.push(Choice {
            label: format!("{} «{label}»", ctx.say("Новый вид", "New kind")),
            kind_id: None,
            new_name: Some(label.clone()),
            new_unit: Some(unit.to_owned()),
            ignore: false,
        });
    }
    choices.push(Choice {
        label: ctx.say("Не записывать", "Don't record").to_owned(),
        kind_id: None,
        new_name: None,
        new_unit: None,
        ignore: true,
    });
    let name = source_label(source);
    let question = if device_type == STEPS {
        format!(
            "{} {name} {}",
            ctx.say("С часов", "Your"),
            ctx.say(
                "пришли шаги за день. Куда их записывать?",
                "watch sent the day's steps. Where should they go?"
            )
        )
    } else if ctx.ru {
        format!("С часов {name} пришла тренировка «{label}». К какому виду её относить?")
    } else {
        format!("Your {name} watch sent a workout «{label}». Which kind is it?")
    };
    let options: Vec<String> = choices.iter().map(|c| c.label.clone()).collect();
    let draft = serde_json::to_string(&TypeDraft {
        source: source.to_owned(),
        device_type: device_type.to_owned(),
        choices,
    })
    .map_err(|e| internal(format!("encode: {e}")))?;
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

/// Holds `r` in `source_pending` until the owner says which kind its type is, asking once.
fn wait_for_type(
    conn: &Connection,
    ctx: &Ctx,
    r: &Record,
    counts: &mut Counts,
) -> Result<(), Fail> {
    let data = serde_json::to_string(r).map_err(|e| internal(format!("encode: {e}")))?;
    conn.execute(
        "INSERT INTO source_pending (source_ref, source, device_type, day, data, seen_at)
         VALUES (?1, ?2, ?3, ?4, ?5, ?6)
         ON CONFLICT (source_ref) DO UPDATE SET data = ?5, day = ?4, seen_at = ?6",
        params![r.source_ref, r.source, r.device_type, r.day, data, ctx.now],
    )?;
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
    conn.execute(
        "UPDATE entry SET at = ?2, local_at = ?3, day = ?4, words = ?5, title = ?6 WHERE id = ?1",
        params![id, when.at, when.local, when.day, words_of(r, ctx), r.title],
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
    conn.execute(
        "INSERT INTO entry (kind_id, amount_milli, at, local_at, day, words, origin, source_ref,
                            created_at, held, title)
         VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11)",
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
            r.title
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
    let kind_id = match mapped(conn, &r.source, &r.device_type)? {
        Mapping::Unanswered if existing.is_none() => {
            return wait_for_type(conn, ctx, r, counts);
        }
        Mapping::Unanswered => return Ok(()),
        Mapping::Ignored => None,
        Mapping::Kind(kind_id) => Some(kind_id),
    };
    conn.execute(
        "DELETE FROM source_pending WHERE source_ref = ?1",
        params![r.source_ref],
    )?;
    let Some(kind_id) = kind_id else {
        return Ok(());
    };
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
    for r in &records {
        import(&tx, ctx, r, &mut counts)?;
    }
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
        } else if ["нет", "не ", "no", "ignore", "don't", "игнор"]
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
    conn.execute(
        "INSERT INTO source_map (source, device_type, kind_id, ignored, confirmed_at)
         VALUES (?1, ?2, ?3, ?4, ?5)
         ON CONFLICT (source, device_type) DO UPDATE SET kind_id = ?3, ignored = ?4,
           confirmed_at = ?5",
        params![
            draft.source,
            draft.device_type,
            kind_id,
            kind_id.is_none(),
            ctx.now
        ],
    )?;
    let pending: Vec<String> = {
        let mut stmt = conn.prepare(
            "SELECT data FROM source_pending WHERE source = ?1 AND device_type = ?2
             ORDER BY day, source_ref",
        )?;
        let rows = stmt.query_map(params![draft.source, draft.device_type], |r| r.get(0))?;
        rows.collect::<Result<_, _>>()?
    };
    let mut counts = Counts::default();
    for data in pending {
        let r: Record =
            serde_json::from_str(&data).map_err(|e| internal(format!("a pending record: {e}")))?;
        import(conn, ctx, &r, &mut counts)?;
        conn.execute(
            "DELETE FROM source_pending WHERE source_ref = ?1",
            params![r.source_ref],
        )?;
    }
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
