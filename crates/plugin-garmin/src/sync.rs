//! The sync (ADR-0151): the hourly job and the owner's «sync now» read the last days from
//! Garmin, store what changed and name the changed days, each of which becomes one
//! `garmin.day_synced`, and the changed records, which become `data.<type>` events (ADR-0160);
//! the history's import reads every workout and the last days of steps once, after the owner saw
//! its preview.

use std::collections::BTreeSet;

use rusqlite::{Connection, OptionalExtension, params};
use serde_json::{Value, json};

use crate::garmin::{self, Activity, DaySteps, PAGE, STEPS_SPAN, Trouble};
use crate::net::Https;
use crate::store::sql;
use crate::time::{date, day_of_start, parse_date};

/// Days the hourly job reads: today and the two before (a watch synced late).
pub const RECENT_DAYS: i64 = 3;
/// The most days of one «sync now».
pub const MAX_SYNC_DAYS: i64 = 14;
/// Days of steps the history's import reads unless the owner's setting says otherwise.
pub const HISTORY_DAYS: i64 = 60;
/// The most days of steps the history's import reads.
pub const MAX_HISTORY_DAYS: i64 = 365;
/// The directory under the plugin's state directory whose JSON files `import_files` reads.
pub const IMPORT_DIR: &str = "import";
/// The most files and the largest file `import_files` reads.
pub const MAX_IMPORT_FILES: usize = 20_000;
/// The largest file `import_files` reads, bytes.
pub const MAX_IMPORT_BYTES: u64 = 8 * 1024 * 1024;

/// The most pages of workouts the history reads (100 each).
pub const MAX_PAGES: u32 = 30;

/// An activity's stored fields that tell a change: day, type, name, duration, distance, steps,
/// start, average heart rate, elevation gain.
type Stored = (
    String,
    String,
    String,
    i64,
    Option<i64>,
    Option<i64>,
    String,
    Option<i64>,
    Option<i64>,
);

/// The source as one run sees it: its client and the owner's key.
pub struct Source<'a> {
    /// The HTTPS client through the broker.
    pub https: &'a mut dyn Https,
    /// The owner's Personal API key.
    pub key: &'a str,
}

/// What a sync found.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Found {
    /// The days whose steps or workouts were added or changed.
    pub changed: BTreeSet<String>,
    /// The days whose stored steps row was added or changed in any field.
    pub new_steps: BTreeSet<String>,
    /// The Garmin ids of the workouts added or changed in any stored field.
    pub new_workouts: BTreeSet<String>,
    /// Days of steps read.
    pub step_days: usize,
    /// Workouts read.
    pub activities: usize,
}

/// The token of the key: the stored one while it has an hour left, else a new one.
///
/// # Errors
/// Garmin refused the key or could not be reached.
fn token(conn: &Connection, source: &mut Source<'_>, now: i64) -> Result<String, Trouble> {
    let stored: Option<(String, i64)> = conn
        .query_row(
            "SELECT value, expires_at FROM token WHERE id = 1",
            [],
            |r| Ok((r.get(0)?, r.get(1)?)),
        )
        .optional()
        .map_err(|e| Trouble::Failed(sql(&e)))?;
    if let Some((value, expires)) = stored
        && expires - now > garmin::TOKEN_MARGIN
    {
        return Ok(value);
    }
    let (value, expires) = garmin::new_token(source.https, source.key, now)?;
    conn.execute(
        "INSERT INTO token (id, value, expires_at) VALUES (1, ?1, ?2)
         ON CONFLICT(id) DO UPDATE SET value = ?1, expires_at = ?2",
        params![value, expires],
    )
    .map_err(|e| Trouble::Failed(sql(&e)))?;
    Ok(value)
}

/// The JSON of `path`; a token Garmin no longer accepts is replaced once.
fn fetch(
    conn: &Connection,
    source: &mut Source<'_>,
    now: i64,
    path: &str,
) -> Result<Value, Trouble> {
    let first = token(conn, source, now)?;
    match garmin::get(source.https, &first, path) {
        Err(Trouble::KeyRefused) => {
            conn.execute("DELETE FROM token", [])
                .map_err(|e| Trouble::Failed(sql(&e)))?;
            let second = token(conn, source, now)?;
            garmin::get(source.https, &second, path)
        }
        other => other,
    }
}

/// Stores `days` and adds to `found` the days that were added or changed.
///
/// # Errors
/// A database error.
pub fn store_steps(
    conn: &Connection,
    days: &[DaySteps],
    now: i64,
    found: &mut Found,
) -> Result<(), String> {
    for d in days {
        let before: Option<(i64, Option<i64>, Option<i64>)> = conn
            .query_row(
                "SELECT steps, distance_m, goal FROM day WHERE day = ?1",
                params![d.day],
                |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)),
            )
            .optional()
            .map_err(|e| sql(&e))?;
        let same =
            before.is_some_and(|(steps, distance, _)| (steps, distance) == (d.steps, d.distance_m));
        conn.execute(
            "INSERT INTO day (day, steps, distance_m, goal, synced_at) VALUES (?1, ?2, ?3, ?4, ?5)
             ON CONFLICT(day) DO UPDATE SET steps = ?2, distance_m = ?3, goal = ?4, synced_at = ?5",
            params![d.day, d.steps, d.distance_m, d.goal, now],
        )
        .map_err(|e| sql(&e))?;
        if !same {
            found.changed.insert(d.day.clone());
        }
        if before != Some((d.steps, d.distance_m, d.goal)) {
            found.new_steps.insert(d.day.clone());
        }
    }
    Ok(())
}

/// Stores `list` under the logical day of each start and adds to `found` the days that gained or
/// changed a workout (both days when a workout moved) and the workouts added or changed.
///
/// # Errors
/// A database error.
pub fn store_activities(
    conn: &Connection,
    list: &[Activity],
    day_start: i64,
    now: i64,
    found: &mut Found,
) -> Result<(), String> {
    for a in list {
        let Some(day) = day_of_start(&a.start_local, day_start) else {
            continue;
        };
        let before: Option<(Stored, Option<i64>, Option<i64>)> = conn
            .query_row(
                "SELECT day, kind, name, duration_s, distance_m, steps, start_local, avg_hr,
                        elevation_gain_m, kcal, utc_offset
                 FROM activity WHERE id = ?1",
                params![a.id],
                |r| {
                    Ok((
                        (
                            r.get(0)?,
                            r.get(1)?,
                            r.get(2)?,
                            r.get(3)?,
                            r.get(4)?,
                            r.get(5)?,
                            r.get(6)?,
                            r.get(7)?,
                            r.get(8)?,
                        ),
                        r.get(9)?,
                        r.get(10)?,
                    ))
                },
            )
            .optional()
            .map_err(|e| sql(&e))?;
        let now_row = (
            day.clone(),
            a.kind.clone(),
            a.name.clone(),
            a.duration_s,
            a.distance_m,
            a.steps,
            a.start_local.clone(),
            a.avg_hr,
            a.elevation_gain_m,
        );
        conn.execute(
            "INSERT INTO activity
               (id, day, kind, name, start_local, duration_s, distance_m, steps, kcal, synced_at,
                avg_hr, elevation_gain_m, utc_offset)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12, ?13)
             ON CONFLICT(id) DO UPDATE SET day = ?2, kind = ?3, name = ?4, start_local = ?5,
               duration_s = ?6, distance_m = ?7, steps = ?8, kcal = ?9, synced_at = ?10,
               avg_hr = ?11, elevation_gain_m = ?12, utc_offset = ?13",
            params![
                a.id,
                day,
                a.kind,
                a.name,
                a.start_local,
                a.duration_s,
                a.distance_m,
                a.steps,
                a.kcal,
                now,
                a.avg_hr,
                a.elevation_gain_m,
                a.utc_offset
            ],
        )
        .map_err(|e| sql(&e))?;
        match &before {
            Some((old, _, _)) if *old == now_row => {}
            Some((old, _, _)) => {
                found.changed.insert(old.0.clone());
                found.changed.insert(day);
            }
            None => {
                found.changed.insert(day);
            }
        }
        if before.is_none_or(|(old, kcal, offset)| {
            (old, kcal, offset) != (now_row, a.kcal, a.utc_offset)
        }) {
            found.new_workouts.insert(a.id.clone());
        }
    }
    Ok(())
}

/// Reads the days `from` to `to` (inclusive, day counts) of steps and workouts and stores them.
///
/// # Errors
/// Garmin refused the key, could not be reached, or the store failed.
pub fn sync_span(
    conn: &Connection,
    source: &mut Source<'_>,
    now: i64,
    day_start: i64,
    from: i64,
    to: i64,
) -> Result<Found, Trouble> {
    let mut found = Found::default();
    let mut start = from;
    while start <= to {
        let end = (start + STEPS_SPAN - 1).min(to);
        let answer = fetch(
            conn,
            source,
            now,
            &garmin::steps_path(&date(start), &date(end)),
        )?;
        let days = garmin::parse_steps(&answer);
        found.step_days += days.len();
        store_steps(conn, &days, now, &mut found).map_err(Trouble::Failed)?;
        start = end + 1;
    }
    // A workout just after midnight belongs to the day before under `day_start`.
    let path = garmin::activities_path(0, PAGE, Some(&date(from - 1)), Some(&date(to)));
    let list = garmin::parse_activities(&fetch(conn, source, now, &path)?);
    found.activities = list.len();
    let in_span: Vec<Activity> = list
        .into_iter()
        .filter(|a| {
            day_of_start(&a.start_local, day_start)
                .and_then(|d| parse_date(&d))
                .is_some_and(|d| (from..=to).contains(&d))
        })
        .collect();
    store_activities(conn, &in_span, day_start, now, &mut found).map_err(Trouble::Failed)?;
    Ok(found)
}

/// Every workout Garmin lists, page by page (at most [`MAX_PAGES`]), newest first.
///
/// # Errors
/// Garmin refused the key or could not be reached.
pub fn all_activities(
    conn: &Connection,
    source: &mut Source<'_>,
    now: i64,
) -> Result<Vec<Activity>, Trouble> {
    let mut out = Vec::new();
    for page in 0..MAX_PAGES {
        let answer = fetch(
            conn,
            source,
            now,
            &garmin::activities_path(page * PAGE, PAGE, None, None),
        )?;
        let count = answer.as_array().map_or(0, Vec::len);
        out.extend(garmin::parse_activities(&answer));
        if count < usize::try_from(PAGE).unwrap_or(usize::MAX) {
            break;
        }
    }
    Ok(out)
}

/// The preview of the history's import: workouts by type with the first date, and the days of
/// steps it would read.
pub fn preview(list: &[Activity], step_days: i64) -> Value {
    let mut by_kind: std::collections::BTreeMap<&str, usize> = std::collections::BTreeMap::new();
    for a in list {
        *by_kind.entry(a.kind.as_str()).or_default() += 1;
    }
    let first = list
        .iter()
        .filter_map(|a| a.start_local.get(..10))
        .min()
        .map(str::to_owned);
    json!({
        "activities": list.len(),
        "by_type": by_kind,
        "first_day": first,
        "step_days": step_days,
    })
}

/// Records the outcome of a sync try.
///
/// # Errors
/// A database error.
pub fn record(conn: &Connection, now: i64, trouble: Option<&Trouble>) -> Result<(), String> {
    match trouble {
        None => conn.execute(
            "UPDATE sync SET last_try_at = ?1, last_ok_at = ?1, trouble = NULL, detail = NULL
             WHERE id = 1",
            params![now],
        ),
        Some(t) => conn.execute(
            "UPDATE sync SET last_try_at = ?1, trouble = ?2, detail = ?3 WHERE id = 1",
            params![now, t.code(), t.detail()],
        ),
    }
    .map(|_| ())
    .map_err(|e| sql(&e))
}

/// What `import_files` read.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Read {
    /// Days of steps.
    pub days: Vec<DaySteps>,
    /// Workouts.
    pub activities: Vec<Activity>,
    /// JSON files read.
    pub files: usize,
    /// Files that are neither (too large, not JSON, another shape).
    pub skipped: usize,
}

/// The day of a day file: `calendarDate` and `totalSteps`, alone or under `stats`, the distance
/// as `totalDistanceMeters` or `totalDistance`, the goal as `dailyStepGoal` or `stepGoal`.
fn day_of_file(value: &Value) -> Option<DaySteps> {
    let stats = value
        .get("stats")
        .filter(|s| s.is_object())
        .unwrap_or(value);
    let day = stats.get("calendarDate")?.as_str()?;
    let steps = garmin::whole(stats.get("totalSteps")?)?;
    let pick = |a: &str, b: &str| {
        stats
            .get(a)
            .or_else(|| stats.get(b))
            .and_then(garmin::whole)
    };
    let parsed = garmin::parse_steps(&json!([{
        "calendarDate": day,
        "totalSteps": steps,
        "totalDistance": pick("totalDistanceMeters", "totalDistance"),
        "stepGoal": pick("dailyStepGoal", "stepGoal"),
    }]));
    parsed.into_iter().next()
}

/// The `*.json` files of `d` into `files`; answers its subdirectories. A missing `d` has none.
fn walk(
    d: &std::path::Path,
    files: &mut Vec<std::path::PathBuf>,
) -> Result<Vec<std::path::PathBuf>, String> {
    let mut subdirs = Vec::new();
    let entries = match std::fs::read_dir(d) {
        Ok(entries) => entries,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(subdirs),
        Err(e) => return Err(format!("{}: {e}", d.display())),
    };
    for entry in entries.flatten() {
        let path = entry.path();
        if path.is_dir() {
            subdirs.push(path);
        } else if path.extension().is_some_and(|x| x == "json") {
            files.push(path);
        }
    }
    Ok(subdirs)
}

/// Every `*.json` of `dir` (and of its subdirectories, one level), read as Garmin's workouts or
/// days; none when the directory does not exist.
///
/// # Errors
/// The directory cannot be read, or holds more than [`MAX_IMPORT_FILES`] files.
pub fn read_import(dir: &std::path::Path) -> Result<Read, String> {
    let mut files = Vec::new();
    for sub in walk(dir, &mut files)? {
        walk(&sub, &mut files)?;
    }
    if files.len() > MAX_IMPORT_FILES {
        return Err(format!(
            "more than {MAX_IMPORT_FILES} files in {}",
            dir.display()
        ));
    }
    files.sort();
    let mut out = Read::default();
    for path in files {
        let size = std::fs::metadata(&path).map_or(u64::MAX, |m| m.len());
        let value: Option<Value> = (size <= MAX_IMPORT_BYTES)
            .then(|| std::fs::read(&path).ok())
            .flatten()
            .and_then(|bytes| serde_json::from_slice(&bytes).ok());
        out.files += 1;
        let Some(value) = value else {
            out.skipped += 1;
            continue;
        };
        if value.get("activityId").is_some() {
            out.activities
                .extend(garmin::parse_activities(&json!([value])));
        } else if value.is_array() {
            out.activities.extend(garmin::parse_activities(&value));
        } else if let Some(day) = day_of_file(&value) {
            out.days.push(day);
        } else {
            out.skipped += 1;
        }
    }
    Ok(out)
}
