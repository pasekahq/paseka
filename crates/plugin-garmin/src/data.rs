//! The core data types garmin writes (ADR-0160 sections 2 and 3, ADR-0165, ADR-0167): its stored
//! days, workouts, weigh-ins and nights as C12's `steps_day`, `workout`, `weight` and `sleep`
//! records, sent as `data.<type>` events of at most [`BATCH`] records. One mapping serves the
//! sync, the history's import and the replay; its `source_ref`s `garmin:steps:<day>`,
//! `garmin:activity:<id>`, `garmin:weight:<samplePk>` and `garmin:sleep:<calendarDate>` are the
//! keys readers file by.

use std::collections::BTreeSet;

use paseka_contracts::generated::c12::{
    DataType, EventOut, Sleep, SleepKind, StepsDay, Weight, Workout,
};
use rusqlite::{Connection, OptionalExtension, Row, params};
use serde_json::{Map, Value, json};

use crate::sync::Found;
use crate::time::{date, parse_date};
use crate::tools::{Fail, internal};

/// The most records of one `data.<type>` event.
pub const BATCH: usize = 100;
/// The longest title a record carries, characters.
const TITLE_MAX: usize = 200;
/// The largest UTC offset a start may carry, seconds.
const MAX_OFFSET: i64 = 18 * 3_600;
/// The longest night, seconds.
const MAX_NIGHT: i64 = 24 * 3_600;

/// Which stored records go out.
#[derive(Debug, Clone, Copy)]
pub enum Pick<'a> {
    /// Every record of a day on or after the day given, or every record.
    From(Option<&'a str>),
    /// The records of these keys: days for `steps_day` and `sleep`, Garmin ids for `workout` and
    /// `weight`.
    Keys(&'a BTreeSet<String>),
}

/// What went out: the events, how many records they carry, and each stored record that forms
/// no valid record as `{source_ref, cause}`.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct Sent {
    /// The `data.<type>` events.
    pub events: Vec<EventOut>,
    /// Records in them.
    pub records: usize,
    /// The stored records left out, with their cause.
    pub defects: Vec<Value>,
}

/// A stored day's steps row.
struct DayRow {
    day: String,
    steps: i64,
    goal: Option<i64>,
}

/// A stored workout row.
struct WorkoutRow {
    id: String,
    day: String,
    kind: String,
    name: String,
    start_local: String,
    duration_s: i64,
    distance_m: Option<i64>,
    steps: Option<i64>,
    kcal: Option<i64>,
    avg_hr: Option<i64>,
    elevation_gain_m: Option<i64>,
    utc_offset: Option<i64>,
}

/// A stored weigh-in row.
struct WeighRow {
    id: String,
    day: String,
    at: i64,
    utc_offset: i64,
    grams: i64,
    source_type: Option<String>,
}

const WEIGH_COLUMNS: &str = "SELECT id, day, at, utc_offset, grams, source_type FROM weigh_in";

fn weigh_row(r: &Row<'_>) -> rusqlite::Result<WeighRow> {
    Ok(WeighRow {
        id: r.get(0)?,
        day: r.get(1)?,
        at: r.get(2)?,
        utc_offset: r.get(3)?,
        grams: r.get(4)?,
        source_type: r.get(5)?,
    })
}

/// A stored night row.
struct NightRow {
    day: String,
    start_at: i64,
    start_offset: i64,
    end_at: i64,
    end_offset: i64,
    asleep_s: Option<i64>,
    deep_s: Option<i64>,
    light_s: Option<i64>,
    rem_s: Option<i64>,
    awake_s: Option<i64>,
    score: Option<i64>,
}

const NIGHT_COLUMNS: &str = "SELECT day, start_at, start_offset, end_at, end_offset, asleep_s,
    deep_s, light_s, rem_s, awake_s, score FROM night";

fn night_row(r: &Row<'_>) -> rusqlite::Result<NightRow> {
    Ok(NightRow {
        day: r.get(0)?,
        start_at: r.get(1)?,
        start_offset: r.get(2)?,
        end_at: r.get(3)?,
        end_offset: r.get(4)?,
        asleep_s: r.get(5)?,
        deep_s: r.get(6)?,
        light_s: r.get(7)?,
        rem_s: r.get(8)?,
        awake_s: r.get(9)?,
        score: r.get(10)?,
    })
}

const DAY_COLUMNS: &str = "SELECT day, steps, goal FROM day";
const WORKOUT_COLUMNS: &str = "SELECT id, day, kind, name, start_local, duration_s, distance_m,
    steps, kcal, avg_hr, elevation_gain_m, utc_offset FROM activity";

fn day_row(r: &Row<'_>) -> rusqlite::Result<DayRow> {
    Ok(DayRow {
        day: r.get(0)?,
        steps: r.get(1)?,
        goal: r.get(2)?,
    })
}

fn workout_row(r: &Row<'_>) -> rusqlite::Result<WorkoutRow> {
    Ok(WorkoutRow {
        id: r.get(0)?,
        day: r.get(1)?,
        kind: r.get(2)?,
        name: r.get(3)?,
        start_local: r.get(4)?,
        duration_s: r.get(5)?,
        distance_m: r.get(6)?,
        steps: r.get(7)?,
        kcal: r.get(8)?,
        avg_hr: r.get(9)?,
        elevation_gain_m: r.get(10)?,
        utc_offset: r.get(11)?,
    })
}

/// A measure as a record carries it: present only when `keep` holds.
fn measure(value: Option<i64>, keep: fn(i64) -> bool) -> Option<u64> {
    value
        .filter(|v| keep(*v))
        .and_then(|v| u64::try_from(v).ok())
}

/// The `steps_day` record of a stored day; none for a day of 0 steps.
fn steps_record(row: &DayRow) -> Option<StepsDay> {
    let steps = measure(Some(row.steps), |s| s > 0)?;
    Some(StepsDay {
        source_ref: format!("garmin:steps:{}", row.day),
        day: row.day.clone(),
        steps,
        goal: measure(row.goal, |g| g > 0),
    })
}

/// A Garmin type key as a snake case key: lower case, `-` and space as `_`, other characters
/// dropped, at most 64.
fn clean_type(text: &str) -> Option<String> {
    let kept: String = text
        .trim()
        .to_lowercase()
        .chars()
        .map(|c| if c == '-' || c == ' ' { '_' } else { c })
        .filter(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || *c == '_')
        .take(64)
        .collect();
    kept.starts_with(|c: char| c.is_ascii_lowercase())
        .then_some(kept)
}

/// `±HH:MM` of an offset in seconds.
fn offset_text(offset: i64) -> Result<String, String> {
    if offset % 60 != 0 || offset.abs() > MAX_OFFSET {
        return Err(format!(
            "its UTC offset of {offset} s is not whole minutes within 18 hours"
        ));
    }
    let sign = if offset < 0 { '-' } else { '+' };
    let minutes = offset.abs() / 60;
    Ok(format!("{sign}{:02}:{:02}", minutes / 60, minutes % 60))
}

/// The `workout` record of a stored workout, or why it forms none.
fn workout_record(row: &WorkoutRow) -> Result<Workout, String> {
    let id = row.id.trim();
    if id.is_empty() || id.len() > 64 || !id.bytes().all(|b| b.is_ascii_alphanumeric()) {
        return Err("its id is not 1 to 64 letters and digits".to_owned());
    }
    let sport = clean_type(&row.kind)
        .ok_or_else(|| format!("its type {:?} is not a snake case key", row.kind))?;
    let wall = row
        .start_local
        .get(..19)
        .filter(|w| w.is_ascii() && w.as_bytes()[10] == b'T' && parse_date(&w[..10]).is_some())
        .ok_or_else(|| "its local start is not YYYY-MM-DDTHH:MM:SS".to_owned())?;
    let offset = row.utc_offset.ok_or_else(|| {
        "no UTC offset of its start: Garmin's answer stored for it had no startTimeGMT; \
         garmin_history import reads it again"
            .to_owned()
    })?;
    if parse_date(&row.day).is_none() {
        return Err("its day is not YYYY-MM-DD".to_owned());
    }
    let title = row.name.trim().chars().take(TITLE_MAX).collect::<String>();
    Ok(Workout {
        source_ref: format!("garmin:activity:{id}"),
        source_type: sport.clone(),
        sport,
        title: (!title.is_empty()).then_some(title),
        start: format!("{wall}{}", offset_text(offset)?),
        start_local: wall[..16].replace('T', " "),
        day: row.day.clone(),
        duration_s: measure(Some(row.duration_s), |d| d >= 0)
            .ok_or_else(|| "its duration is negative".to_owned())?,
        distance_m: measure(row.distance_m, |d| d > 0),
        avg_hr: measure(row.avg_hr, |hr| hr > 0),
        elevation_gain_m: measure(row.elevation_gain_m, |m| m >= 0),
        kcal: measure(row.kcal, |k| k > 0),
        steps: measure(row.steps, |s| s > 0),
    })
}

/// The local wall time `YYYY-MM-DDTHH:MM:SS` of Unix time `at` at the UTC offset `offset`.
fn wall(at: i64, offset: i64) -> String {
    let local = at + offset;
    let secs = local.rem_euclid(86_400);
    format!(
        "{}T{:02}:{:02}:{:02}",
        date(local.div_euclid(86_400)),
        secs / 3_600,
        secs % 3_600 / 60,
        secs % 60
    )
}

/// The `sleep` record of a stored night, kind `night`, or why it forms none.
fn night_record(row: &NightRow) -> Result<Sleep, String> {
    if parse_date(&row.day).is_none() {
        return Err("its day is not YYYY-MM-DD".to_owned());
    }
    if row.end_at <= row.start_at || row.end_at - row.start_at > MAX_NIGHT {
        return Err("its end is not after its start within 24 hours".to_owned());
    }
    let (start_offset, end_offset) = (offset_text(row.start_offset)?, offset_text(row.end_offset)?);
    let (start, end) = (
        wall(row.start_at, row.start_offset),
        wall(row.end_at, row.end_offset),
    );
    let seconds = |v: Option<i64>| measure(v, |s| (0..=MAX_NIGHT).contains(&s));
    Ok(Sleep {
        source_ref: format!("garmin:sleep:{}", row.day),
        kind: SleepKind::Night,
        start: format!("{start}{start_offset}"),
        start_local: start[..16].replace('T', " "),
        end: format!("{end}{end_offset}"),
        end_local: end[..16].replace('T', " "),
        day: row.day.clone(),
        asleep_s: seconds(row.asleep_s),
        deep_s: seconds(row.deep_s),
        light_s: seconds(row.light_s),
        rem_s: seconds(row.rem_s),
        awake_s: seconds(row.awake_s),
        score: measure(row.score, |s| (0..=100).contains(&s)),
        source_type: None,
        words: None,
        deleted: None,
    })
}

/// The `weight` record of a stored weigh-in, or why it forms none.
fn weigh_record(row: &WeighRow) -> Result<Weight, String> {
    let id = row.id.trim();
    if id.is_empty() || id.len() > 64 || !id.bytes().all(|b| b.is_ascii_alphanumeric()) {
        return Err("its id is not 1 to 64 letters and digits".to_owned());
    }
    if parse_date(&row.day).is_none() {
        return Err("its day is not YYYY-MM-DD".to_owned());
    }
    let offset = offset_text(row.utc_offset)?;
    let wall = wall(row.at, row.utc_offset);
    Ok(Weight {
        source_ref: format!("garmin:weight:{id}"),
        at: format!("{wall}{offset}"),
        at_local: wall[..16].replace('T', " "),
        day: row.day.clone(),
        weight_g: measure(Some(row.grams), |g| g > 0)
            .ok_or_else(|| "its weight is not above 0".to_owned())?,
        source_type: row.source_type.clone().filter(|t| {
            t.len() <= 64
                && t.starts_with(|c: char| c.is_ascii_lowercase())
                && t.bytes()
                    .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'_')
        }),
        words: None,
        deleted: None,
    })
}

/// `records` as `data.<ty>` events of at most [`BATCH`] each.
fn batches(ty: DataType, records: &[Value]) -> Vec<EventOut> {
    records
        .chunks(BATCH)
        .map(|chunk| {
            let mut payload = Map::new();
            payload.insert("records".to_owned(), Value::Array(chunk.to_vec()));
            EventOut {
                name: format!("data.{}", ty.as_str()),
                day: None,
                payload,
            }
        })
        .collect()
}

fn record_error(e: &serde_json::Error) -> Fail {
    internal(format!("record: {e}"))
}

/// The stored rows of `pick`, in day order for `From`.
fn rows<T>(
    conn: &Connection,
    columns: &str,
    key: &str,
    order: &str,
    pick: Pick<'_>,
    read: fn(&Row<'_>) -> rusqlite::Result<T>,
) -> Result<Vec<T>, Fail> {
    match pick {
        Pick::From(from) => {
            let mut stmt = conn.prepare(&format!("{columns} WHERE day >= ?1 ORDER BY {order}"))?;
            let list = stmt
                .query_map(params![from.unwrap_or("")], read)?
                .collect::<Result<Vec<_>, _>>()?;
            Ok(list)
        }
        Pick::Keys(keys) => {
            let mut stmt = conn.prepare(&format!("{columns} WHERE {key} = ?1"))?;
            let mut list = Vec::with_capacity(keys.len());
            for k in keys {
                let row = stmt
                    .query_row(params![k], read)
                    .optional()?
                    .ok_or_else(|| internal(format!("no stored record {k}")))?;
                list.push(row);
            }
            Ok(list)
        }
    }
}

/// The stored records of `ty` that `pick` names, mapped and batched.
///
/// # Errors
/// A store error.
pub fn send(conn: &Connection, ty: DataType, pick: Pick<'_>) -> Result<Sent, Fail> {
    let mut records = Vec::new();
    let mut defects = Vec::new();
    match ty {
        DataType::StepsDay => {
            for row in rows(conn, DAY_COLUMNS, "day", "day", pick, day_row)? {
                if let Some(record) = steps_record(&row) {
                    records.push(serde_json::to_value(record).map_err(|e| record_error(&e))?);
                }
            }
        }
        DataType::Workout => {
            let order = "day, start_local, id";
            for row in rows(conn, WORKOUT_COLUMNS, "id", order, pick, workout_row)? {
                match workout_record(&row) {
                    Ok(record) => {
                        records.push(serde_json::to_value(record).map_err(|e| record_error(&e))?);
                    }
                    Err(cause) => defects.push(json!({
                        "source_ref": format!("garmin:activity:{}", row.id.trim()),
                        "cause": cause,
                    })),
                }
            }
        }
        DataType::Weight => {
            let order = "day, at, id";
            for row in rows(conn, WEIGH_COLUMNS, "id", order, pick, weigh_row)? {
                match weigh_record(&row) {
                    Ok(record) => {
                        records.push(serde_json::to_value(record).map_err(|e| record_error(&e))?);
                    }
                    Err(cause) => defects.push(json!({
                        "source_ref": format!("garmin:weight:{}", row.id.trim()),
                        "cause": cause,
                    })),
                }
            }
        }
        DataType::Sleep => {
            for row in rows(conn, NIGHT_COLUMNS, "day", "day", pick, night_row)? {
                match night_record(&row) {
                    Ok(record) => {
                        records.push(serde_json::to_value(record).map_err(|e| record_error(&e))?);
                    }
                    Err(cause) => defects.push(json!({
                        "source_ref": format!("garmin:sleep:{}", row.day),
                        "cause": cause,
                    })),
                }
            }
        }
        // Garmin keeps no meals.
        DataType::Meal => {}
    }
    Ok(Sent {
        events: batches(ty, &records),
        records: records.len(),
        defects,
    })
}

/// The records a sync or an import added or changed, every type: the events and the answer's
/// `sent` (`{steps_day, workout, weight, sleep, defects}`).
///
/// # Errors
/// A store error.
pub fn send_found(conn: &Connection, found: &Found) -> Result<(Value, Vec<EventOut>), Fail> {
    let steps = send(conn, DataType::StepsDay, Pick::Keys(&found.new_steps))?;
    let workouts = send(conn, DataType::Workout, Pick::Keys(&found.new_workouts))?;
    let weighs = send(conn, DataType::Weight, Pick::Keys(&found.new_weigh_ins))?;
    let nights = send(conn, DataType::Sleep, Pick::Keys(&found.new_nights))?;
    let mut defects = workouts.defects;
    defects.extend(weighs.defects);
    defects.extend(nights.defects);
    let summary = json!({
        "steps_day": steps.records,
        "workout": workouts.records,
        "weight": weighs.records,
        "sleep": nights.records,
        "defects": defects,
    });
    let mut events = steps.events;
    events.extend(workouts.events);
    events.extend(weighs.events);
    events.extend(nights.events);
    Ok((summary, events))
}
