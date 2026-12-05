//! Weigh-ins (ADR-0165, ADR-0167 section 10): the owner's body weight, kept by the core's data
//! layer, which joins a weigh-in's paths (a scale's record, the owner's entry by hand), chooses
//! what it shows and keeps its revisions. This program reaches the layer only through the host:
//!
//! - `activity_weight_log` sends the owner's entry as one `data.weight` record
//!   `activity:hand:<id>` with the owner's words, after asking `data_query` for the same weight by
//!   hand within the hour; whether it joins a scale's weigh-in is the layer's rule, not this one's;
//! - `activity_weight_correct` calls `data_correct`;
//! - `activity_weight` reads with `data_query`: the day's weight is the day's last record by time;
//! - `activity_weight_export` answers the weigh-ins of the store's own tables (`weigh_in`,
//!   `weigh_in_source`, `weigh_in_revision`) as the layer's import pages.
//!
//! A weigh-in is not a kind: it has no day's sum, no goal and no place in the week's matrix.

use std::fmt::Write as _;

use rusqlite::{Connection, params};
use serde::Deserialize;
use serde_json::{Map, Value, json};

use paseka_contracts::generated::c12::{DataQueryResult, DataRecord, EventOut, RefusalCode};

use crate::tools::{Calls, Ctx, Done, Fail, capital, internal, invalid, not_found};
use crate::{amount, time};

/// The `source` of the owner's entries by hand.
pub const HAND: &str = "hand";
/// The host's tool that reads the layer.
pub const QUERY: &str = "data_query";
/// The host's tool by which the owner corrects a record of the layer.
pub const CORRECT: &str = "data_correct";
/// The tool the host calls to move the store's weigh-ins into the layer.
pub const EXPORT_TOOL: &str = "activity_weight_export";
/// How near in time the same weight by hand is a duplicate.
pub const DUPLICATE_SECONDS: i64 = 3_600;
/// The days `activity_weight` shows by default.
pub const DEFAULT_DAYS: i64 = 90;
/// The most days `activity_weight` shows.
pub const MAX_DAYS: i64 = 366;
/// The most weigh-ins one export page holds.
pub const EXPORT_PAGE: usize = 100;
/// The lightest and heaviest weight taken, grams.
const MIN_GRAMS: i64 = 1_000;
const MAX_GRAMS: i64 = 500_000;
/// The most weigh-ins `activity_weight` lists.
const MAX_LISTED: usize = 60;
/// The days the change in `last` looks back.
const CHANGE_DAYS: i64 = 30;
/// The most records one `data_query` page holds.
const QUERY_LIMIT: u64 = 500;
/// The first day a read of the whole history starts from.
const EPOCH: &str = "1970-01-01";
/// The most characters of the owner's words a hand entry keeps.
const MAX_WORDS: usize = 2_000;
/// The store's revision reasons a source caused, by the layer's cause.
const SOURCE_ADDED: [&str; 2] = [
    "a second source of the same weigh-in",
    "the owner logged the same weigh-in by hand",
];
const SOURCE_CHANGED: &str = "the source sent it again changed";
const PRIMARY_CHANGED: &str = "the primary source changed";

/// One live path of a weigh-in as the layer delivered it.
#[derive(Debug, Clone, PartialEq, Eq)]
struct Path {
    source: String,
    grams: i64,
    at: i64,
    local_at: String,
    source_type: Option<String>,
    words: Option<String>,
}

/// A live weigh-in as the layer shows it.
#[derive(Debug, Clone, PartialEq, Eq)]
struct Weigh {
    id: u64,
    revision: u64,
    grams: i64,
    at: i64,
    local_at: String,
    day: String,
    fixed: bool,
    paths: Vec<Path>,
}

/// The weigh-in of the layer's record `r`.
fn weigh_of(r: &DataRecord) -> Result<Weigh, Fail> {
    let bad = |what: &str| internal(format!("{QUERY}: weight record {}: {what}", r.id));
    let grams = |value: &Map<String, Value>| {
        value
            .get("weight_g")
            .and_then(Value::as_i64)
            .ok_or_else(|| bad("weight_g is not whole grams"))
    };
    let text = |value: &Map<String, Value>, key: &str| {
        value.get(key).and_then(Value::as_str).map(str::to_owned)
    };
    let mut paths = Vec::new();
    for s in r.sources.iter().filter(|s| !s.removed) {
        let d = &s.delivered;
        paths.push(Path {
            source: s.source.clone(),
            grams: grams(d)?,
            at: text(d, "at")
                .as_deref()
                .and_then(time::instant)
                .ok_or_else(|| bad("a path's at is not RFC 3339"))?,
            local_at: text(d, "at_local").ok_or_else(|| bad("a path has no at_local"))?,
            source_type: text(d, "source_type"),
            words: text(d, "words"),
        });
    }
    Ok(Weigh {
        id: r.id,
        revision: r.revision,
        grams: grams(&r.value)?,
        at: r
            .at
            .as_deref()
            .and_then(time::instant)
            .ok_or_else(|| bad("at is not RFC 3339"))?,
        local_at: r
            .at_local
            .clone()
            .ok_or_else(|| bad("it has no at_local"))?,
        day: r.day.clone(),
        fixed: r.corrected,
        paths,
    })
}

/// The live weigh-ins of the days `from..=to` from the layer, paged with `next`, by time.
fn between(host: &mut Calls<'_>, from: &str, to: &str) -> Result<Vec<Weigh>, Fail> {
    let mut out = Vec::new();
    let mut after = None;
    loop {
        let mut args = json!({"type": "weight", "from": from, "to": to, "limit": QUERY_LIMIT});
        if let Some(after) = after {
            args["after"] = json!(after);
        }
        let page: DataQueryResult = serde_json::from_value(host(QUERY, args)?)
            .map_err(|e| internal(format!("{QUERY}: {e}")))?;
        for r in page.records {
            out.push(weigh_of(&r)?);
        }
        match page.next {
            Some(next) => after = Some(next),
            None => break,
        }
    }
    out.sort_by_key(|w| (w.at, w.id));
    Ok(out)
}

/// The live weigh-in `id` from the layer.
fn by_id(host: &mut Calls<'_>, id: u64) -> Result<Weigh, Fail> {
    let page: DataQueryResult = serde_json::from_value(host(
        QUERY,
        json!({"type": "weight", "ids": [id], "limit": 1}),
    )?)
    .map_err(|e| internal(format!("{QUERY}: {e}")))?;
    page.records
        .into_iter()
        .next()
        .map(|r| weigh_of(&r))
        .transpose()?
        .ok_or_else(|| not_found(format!("no weigh-in {id}")))
}

// ---------------------------------------------------------------------------------------------
// By hand

fn chat_origin() -> String {
    "chat".to_owned()
}

/// The arguments of `activity_weight_log`.
#[derive(Debug, Clone, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct LogArgs {
    /// The weight in kg as the owner said it: decimal text or a number.
    weight_kg: Value,
    /// Local `HH:MM` or `YYYY-MM-DD HH:MM`; now by default.
    #[serde(default)]
    at: Option<String>,
    /// The web form's logical day `YYYY-MM-DD` (with `time`), instead of `at`.
    #[serde(default)]
    day: Option<String>,
    /// The web form's local `HH:MM` (with `day`), instead of `at`.
    #[serde(default)]
    time: Option<String>,
    /// The owner's words verbatim, when said.
    #[serde(default)]
    words: Option<String>,
    /// `chat` (default) or `web`.
    #[serde(default = "chat_origin")]
    origin: String,
    /// Log even when the same weight was logged by hand within the hour.
    #[serde(default)]
    force: bool,
}

/// The arguments of `activity_weight_correct`.
#[derive(Debug, Clone, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct CorrectArgs {
    /// The weigh-in: the layer's record id.
    id: Value,
    /// Why.
    reason: String,
    /// Delete it.
    #[serde(default)]
    delete: bool,
    /// The right weight in kg.
    #[serde(default)]
    weight_kg: Option<Value>,
    /// The right local time `HH:MM` or `YYYY-MM-DD HH:MM`.
    #[serde(default)]
    at: Option<String>,
}

/// The arguments of `activity_weight`.
#[derive(Debug, Clone, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ReportArgs {
    /// The last day shown, today by default.
    #[serde(default)]
    to: Option<String>,
    /// How many days up to `to`: 7 to 366, 90 by default.
    #[serde(default)]
    days: Option<i64>,
}

/// Text that is not empty after trimming.
fn given(text: Option<&String>) -> Option<&str> {
    text.map(|t| t.trim()).filter(|t| !t.is_empty())
}

/// Grams of the owner's kg.
fn grams_of(value: &Value) -> Result<i64, Fail> {
    let grams = amount::parse_value(value).map_err(|e| invalid(format!("weight_kg: {e}")))?;
    if !(MIN_GRAMS..=MAX_GRAMS).contains(&grams) {
        return Err(invalid(format!(
            "weight_kg {} is not a body weight in kg (1 to 500)",
            amount::exact(grams)
        )));
    }
    Ok(grams)
}

/// When a hand entry was: `at`, else the form's `day` and `time` (a time before `day_start`
/// belongs to the next calendar date of that logical day; a past day without a time is its noon),
/// else now.
fn when_of(ctx: &Ctx, args: &LogArgs) -> Result<time::When, Fail> {
    let at = match (
        given(args.at.as_ref()),
        given(args.day.as_ref()),
        given(args.time.as_ref()),
    ) {
        (Some(at), _, _) => Some(at.to_owned()),
        (None, None, None) => None,
        (None, day, clock) => {
            let day = ctx.day_or_today(day)?;
            match clock {
                Some(t) => {
                    let secs = time::parse_hhmm(t)
                        .ok_or_else(|| invalid(format!("time {t:?} is not HH:MM")))?;
                    let date = if secs < ctx.day_start { day + 1 } else { day };
                    Some(format!("{} {t}", time::date(date)))
                }
                None if day == ctx.today() => None,
                None => Some(format!("{} 12:00", time::date(day))),
            }
        }
    };
    time::when(at.as_deref(), ctx.now, ctx.offset, ctx.day_start).map_err(invalid)
}

/// The next id of the owner's entries by hand; never one used before.
fn next_hand(conn: &mut Connection) -> Result<i64, Fail> {
    let tx = conn.transaction()?;
    tx.execute("UPDATE weight_hand SET last = last + 1 WHERE id = 1", [])?;
    let id = tx.query_row("SELECT last FROM weight_hand WHERE id = 1", [], |r| {
        r.get(0)
    })?;
    tx.commit()?;
    Ok(id)
}

/// `activity_weight_log`: one weigh-in by hand, sent to the layer as a `data.weight` record; the
/// layer files it after this run, so the answer is the entry sent, without a record id.
///
/// # Errors
/// A weight that is not a body weight in kg, a time in the future, a duplicate within the hour,
/// the refusal of `data_query`.
pub fn log(
    conn: &mut Connection,
    ctx: &Ctx,
    host: &mut Calls<'_>,
    args: &LogArgs,
) -> Result<Done, Fail> {
    if !crate::entry::ORIGINS.contains(&args.origin.as_str()) {
        return Err(invalid(format!("origin {:?} is chat or web", args.origin)));
    }
    let grams = grams_of(&args.weight_kg)?;
    let when = when_of(ctx, args)?;
    let words = given(args.words.as_ref()).map(|w| w.chars().take(MAX_WORDS).collect::<String>());
    if !args.force {
        let day = time::parse_date(&when.day).ok_or_else(|| internal("a logical day"))?;
        let near = between(host, &time::date(day - 1), &time::date(day + 1))?;
        let twin = near.iter().find(|w| {
            w.paths.iter().any(|p| {
                p.source == HAND && p.grams == grams && (p.at - when.at).abs() <= DUPLICATE_SECONDS
            })
        });
        if let Some(w) = twin {
            return Err(Fail {
                code: RefusalCode::Duplicate,
                message: format!(
                    "the same weight was logged by hand within the hour (weigh-in {}); \
                     set force only when the owner says it is another weigh-in",
                    w.id
                ),
            });
        }
    }
    let id = next_hand(conn)?;
    let mut record = json!({
        "source_ref": format!("activity:{HAND}:{id}"),
        "at": time::rfc3339(when.at, ctx.offset),
        "at_local": when.local,
        "day": when.local.get(..10).unwrap_or_default(),
        "weight_g": grams,
        "source_type": args.origin,
    });
    if let Some(words) = &words {
        record["words"] = json!(words);
    }
    let path = Path {
        source: HAND.to_owned(),
        grams,
        at: when.at,
        local_at: when.local.clone(),
        source_type: Some(args.origin.clone()),
        words,
    };
    let source = path_json(&path, ctx);
    let label = path_label(&path, ctx);
    let logged = json!({
        "id": null,
        "day": when.day,
        "local_at": when.local,
        "weight_kg": amount::number(grams),
        "text": kg_text(grams, ctx),
        "detail": label,
        "sources": [source],
        "fixed": false,
        "revision": null,
    });
    let mut payload = Map::new();
    payload.insert("records".to_owned(), json!([record]));
    Ok(Done {
        result: json!({
            "logged": logged,
            "note": ctx.word("weight.logged", "The weight is logged."),
        }),
        events: vec![EventOut {
            name: "data.weight".to_owned(),
            day: None,
            payload,
        }],
    })
}

/// `activity_weight_correct`: the right weight or time of a weigh-in, or its deletion, with the
/// reason, by the host's `data_correct`; the layer keeps the previous version and no later
/// record overrides the owner's value.
///
/// # Errors
/// No reason, no id, nothing to change, the refusals of the checks and of `data_correct`.
pub fn correct(ctx: &Ctx, host: &mut Calls<'_>, args: &CorrectArgs) -> Result<Done, Fail> {
    let reason = args.reason.trim();
    if reason.is_empty() {
        return Err(invalid("a correction gives its reason"));
    }
    let id = match &args.id {
        Value::Number(n) => n.as_u64(),
        Value::String(s) => s.trim().parse::<u64>().ok(),
        _ => None,
    }
    .filter(|id| *id > 0)
    .ok_or_else(|| invalid("id names a weigh-in"))?;
    if args.delete {
        host(
            CORRECT,
            json!({"type": "weight", "id": id, "delete": true, "reason": reason}),
        )?;
        return Ok(Done::only(json!({"deleted": id})));
    }
    let grams = args.weight_kg.as_ref().map(grams_of).transpose()?;
    let mut change = json!({"type": "weight", "id": id, "reason": reason});
    if let Some(at) = given(args.at.as_ref()) {
        // A bare `HH:MM` is a time of the weigh-in's own date, not of today.
        let full = if at.contains([' ', 'T']) {
            at.to_owned()
        } else {
            let w = by_id(host, id)?;
            format!("{} {at}", w.local_at.get(..10).unwrap_or_default())
        };
        let t = time::when(Some(&full), ctx.now, ctx.offset, ctx.day_start).map_err(invalid)?;
        change["at"] = json!(time::rfc3339(t.at, ctx.offset));
        change["at_local"] = json!(t.local);
    } else if grams.is_none() {
        return Err(invalid("a correction names weight_kg, at or delete"));
    }
    if let Some(grams) = grams {
        change["weight_g"] = json!(grams);
    }
    let record: DataRecord = serde_json::from_value(host(CORRECT, change)?)
        .map_err(|e| internal(format!("{CORRECT}: {e}")))?;
    let w = weigh_of(&record)?;
    Ok(Done::only(json!({"weigh_in": weigh_json(&w, ctx)})))
}

// ---------------------------------------------------------------------------------------------
// The view

/// A weight as the owner reads it: `78,45` and the unit in the asked language.
fn kg_text(grams: i64, ctx: &Ctx) -> String {
    format!(
        "{} {}",
        amount::shown(grams, ctx.ru),
        ctx.word("weight.kg", "kg")
    )
}

/// A path as the owner reads it: `Garmin, scale`, `by hand`.
fn path_label(p: &Path, ctx: &Ctx) -> String {
    if p.source == HAND {
        return ctx.word("weight.by_hand", "by hand").to_owned();
    }
    let kind = match p.source_type.as_deref() {
        Some("index_scale" | "scale" | "smart_scale") => Some(ctx.word("weight.scale", "scale")),
        Some("manual") => Some(ctx.word("weight.typed", "typed in the app")),
        _ => None,
    };
    let name = capital(&p.source);
    kind.map_or(name.clone(), |k| format!("{name}, {k}"))
}

/// A path as the tools answer it: an entry by hand names where it was typed (`chat` or `web`),
/// a connector's record `source:<name>`.
fn path_json(p: &Path, ctx: &Ctx) -> Value {
    let origin = if p.source == HAND {
        json!(p.source_type)
    } else {
        json!(format!("source:{}", p.source))
    };
    let mut s = json!({
        "source": p.source,
        "label": path_label(p, ctx),
        "origin": origin,
        "weight_kg": amount::number(p.grams),
        "local_at": p.local_at,
    });
    if let Some(words) = &p.words {
        s["words"] = json!(words);
    }
    s
}

/// A weigh-in as the tools answer it, with every live path it came by.
fn weigh_json(w: &Weigh, ctx: &Ctx) -> Value {
    let detail = w
        .paths
        .iter()
        .map(|p| path_label(p, ctx))
        .collect::<Vec<_>>()
        .join(" + ");
    let detail = if w.fixed {
        format!("{detail} · {}", ctx.word("weight.corrected", "corrected"))
    } else {
        detail
    };
    json!({
        "id": w.id,
        "day": w.day,
        "local_at": w.local_at,
        "weight_kg": amount::number(w.grams),
        "text": kg_text(w.grams, ctx),
        "detail": detail,
        "sources": w.paths.iter().map(|p| path_json(p, ctx)).collect::<Vec<_>>(),
        "fixed": w.fixed,
        "revision": w.revision,
    })
}

/// The weigh-ins `activity_weight` reads: those of its period, and the history before it once
/// a look back needs it.
struct History {
    from: i64,
    period: Vec<Weigh>,
    earlier: Option<Vec<Weigh>>,
}

impl History {
    /// The last weigh-in on or before `day`.
    fn last_by(&mut self, host: &mut Calls<'_>, day: i64) -> Result<Option<Weigh>, Fail> {
        let text = time::date(day);
        if let Some(w) = self.period.iter().rev().find(|w| w.day <= text) {
            return Ok(Some(w.clone()));
        }
        let earlier = match &self.earlier {
            Some(earlier) => earlier,
            None => self
                .earlier
                .insert(between(host, EPOCH, &time::date(self.from - 1))?),
        };
        Ok(earlier.iter().rev().find(|w| w.day <= text).cloned())
    }
}

/// `activity_weight`: the last weigh-in as a C12 `Stat` (`last`) and as a weigh-in with its change
/// over 30 days (`last_weigh_in`), the day series (a day's weight is its last record by time), the
/// period's weigh-ins with their paths, and the floor the chart starts from.
///
/// # Errors
/// A malformed day or number of days; the refusal of `data_query`.
pub fn report(ctx: &Ctx, host: &mut Calls<'_>, args: &ReportArgs) -> Result<Value, Fail> {
    let to = ctx.day_or_today(args.to.as_deref())?;
    let days = args.days.unwrap_or(DEFAULT_DAYS);
    if !(7..=MAX_DAYS).contains(&days) {
        return Err(invalid(format!("days is 7 to {MAX_DAYS}")));
    }
    let from = to - days + 1;
    let (from_text, to_text) = (time::date(from), time::date(to));
    let mut history = History {
        from,
        period: between(host, &from_text, &to_text)?,
        earlier: None,
    };
    let in_period = &history.period;
    let series: Vec<Value> = time::days_between(from, to)
        .into_iter()
        .map(|day| {
            let day_last = in_period.iter().rev().find(|w| w.day == day);
            json!({"day": day, "weight_kg": day_last.map(|w| amount::number(w.grams))})
        })
        .collect();
    let floor = in_period
        .iter()
        .map(|w| w.grams)
        .min()
        .map(|g| json!((g / 1_000 - 1).max(0)));
    let skip = in_period.len().saturating_sub(MAX_LISTED);
    let records: Vec<Value> = in_period[skip..]
        .iter()
        .map(|w| weigh_json(w, ctx))
        .collect();
    let count = in_period.len();
    let (last, last_weigh_in) = match history.last_by(host, to)? {
        Some(w) => {
            let shown = weigh_json(&w, ctx);
            let day = time::parse_date(&w.day).unwrap_or(to);
            let mut note = format!(
                "{} {} · {}",
                time::short_day(day, ctx.ru),
                w.local_at.get(11..16).unwrap_or_default(),
                shown["detail"].as_str().unwrap_or_default()
            );
            let change = history
                .last_by(host, day - CHANGE_DAYS)?
                .map(|old| w.grams - old.grams);
            if let Some(delta) = change {
                let sign = match delta.cmp(&0) {
                    std::cmp::Ordering::Greater => "+",
                    std::cmp::Ordering::Less => "−",
                    std::cmp::Ordering::Equal => "±",
                };
                let _ = write!(
                    note,
                    " · {sign}{} {}",
                    kg_text(delta.abs(), ctx),
                    ctx.word("weight.in_30_days", "in 30 days")
                );
            }
            let mut weigh_in = shown;
            weigh_in["change_30d_kg"] = change.map_or(Value::Null, amount::number);
            (
                json!({
                    "value": amount::number(w.grams),
                    "target": null,
                    "state": "unknown",
                    "unit": "kg",
                    "note": note,
                }),
                weigh_in,
            )
        }
        None => (
            json!({"value": null, "target": null, "state": "unknown", "unit": "kg",
                   "note": ctx.word("weight.none", "no weigh-in yet")}),
            Value::Null,
        ),
    };
    Ok(json!({
        "unit": "kg",
        "from": from_text,
        "to": to_text,
        "last": last,
        "last_weigh_in": last_weigh_in,
        "metrics": ["weight_kg"],
        "days": series,
        "floor": floor,
        "records": records,
        "count": count,
    }))
}

// ---------------------------------------------------------------------------------------------
// The move into the layer

/// The arguments of `activity_weight_export` (C12 `DataImport`).
#[derive(Debug, Clone, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ExportArgs {
    /// The type to move: only `weight`.
    r#type: String,
    /// The `next` of the page before.
    #[serde(default)]
    after: Option<String>,
}

/// A weigh-in as the store's tables keep it.
struct Stored {
    id: i64,
    grams: i64,
    at: i64,
    local_at: String,
    fixed: bool,
    deleted: bool,
}

/// A path as `weigh_in_source` keeps it.
struct StoredPath {
    source_ref: String,
    source: String,
    origin: String,
    grams: i64,
    at: i64,
    local_at: String,
    source_type: Option<String>,
    words: Option<String>,
    seen_at: i64,
}

/// The UTC offset, whole minutes, of Unix time `at` whose local time `local_at` is written to the
/// minute.
fn offset_of(at: i64, local_at: &str) -> Result<i64, Fail> {
    let local = time::parse_local(local_at)
        .ok_or_else(|| internal(format!("a stored local time {local_at:?} is malformed")))?;
    Ok(-(at - local).div_euclid(60) * 60)
}

/// The cause of a stored revision with `reason`; the last revision of a deleted weigh-in is its
/// deletion.
fn cause_of(reason: &str, deletion: bool) -> &'static str {
    if SOURCE_ADDED.contains(&reason) {
        "source_added"
    } else if reason == SOURCE_CHANGED {
        "source_changed"
    } else if reason == PRIMARY_CHANGED {
        "primary_changed"
    } else if deletion {
        "owner_deleted"
    } else {
        "owner_corrected"
    }
}

/// The layer's `source_ref` of a stored path: the owner's `hand:<id>` is `activity:hand:<id>`.
fn layer_ref(source_ref: &str) -> String {
    if source_ref.starts_with("hand:") {
        format!("activity:{source_ref}")
    } else {
        source_ref.to_owned()
    }
}

/// The delivered record of a stored path in the type's form.
fn delivered(p: &StoredPath) -> Result<Value, Fail> {
    let mut d = json!({
        "source_ref": layer_ref(&p.source_ref),
        "at": time::rfc3339(p.at, offset_of(p.at, &p.local_at)?),
        "at_local": p.local_at,
        "day": p.local_at.get(..10).unwrap_or_default(),
        "weight_g": p.grams,
    });
    let source_type = if p.source == HAND {
        Some(&p.origin)
    } else {
        p.source_type.as_ref()
    };
    if let Some(t) = source_type {
        d["source_type"] = json!(t);
    }
    if let Some(words) = &p.words {
        d["words"] = json!(words);
    }
    Ok(d)
}

/// The previous version a stored revision keeps, in the layer's form.
fn previous_of(id: i64, revision: i64, text: &str) -> Result<Value, Fail> {
    let bad = || internal(format!("weigh-in {id}: revision {revision} is malformed"));
    let p: Value = serde_json::from_str(text).map_err(|_| bad())?;
    let at = p["at"].as_i64().ok_or_else(bad)?;
    let local_at = p["local_at"].as_str().ok_or_else(bad)?;
    Ok(json!({
        "at": time::rfc3339(at, offset_of(at, local_at)?),
        "at_local": local_at,
        "day": p["day"].as_str().ok_or_else(bad)?,
        "value": {"weight_g": p["grams"].as_i64().ok_or_else(bad)?},
        "corrected": p["fixed"].as_bool().ok_or_else(bad)?,
        "deleted": null,
        "revision": revision,
    }))
}

/// One weigh-in of the store as an import record: its shown time and value, every path and
/// every revision.
fn export_record(conn: &Connection, w: &Stored) -> Result<Value, Fail> {
    let paths: Vec<StoredPath> = {
        let mut stmt = conn.prepare(
            "SELECT source_ref, source, origin, grams, at, local_at, source_type, words, seen_at
             FROM weigh_in_source WHERE weigh_in_id = ?1 ORDER BY rowid",
        )?;
        let rows = stmt.query_map(params![w.id], |r| {
            Ok(StoredPath {
                source_ref: r.get(0)?,
                source: r.get(1)?,
                origin: r.get(2)?,
                grams: r.get(3)?,
                at: r.get(4)?,
                local_at: r.get(5)?,
                source_type: r.get(6)?,
                words: r.get(7)?,
                seen_at: r.get(8)?,
            })
        })?;
        rows.collect::<Result<_, _>>()?
    };
    let revisions: Vec<(i64, i64, String, String)> = {
        let mut stmt = conn.prepare(
            "SELECT revision, at, reason, previous FROM weigh_in_revision
             WHERE weigh_in_id = ?1 ORDER BY revision",
        )?;
        let rows = stmt.query_map(params![w.id], |r| {
            Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?))
        })?;
        rows.collect::<Result<_, _>>()?
    };
    let mut value = json!({"weight_g": w.grams});
    let shown = paths
        .iter()
        .filter(|p| (p.grams, p.at, p.local_at.as_str()) == (w.grams, w.at, w.local_at.as_str()))
        .min_by_key(|p| p.source == HAND);
    if !w.fixed
        && let Some(p) = shown
        && let Some(t) = delivered(p)?.get("source_type")
    {
        value["source_type"] = t.clone();
    }
    let sources = paths
        .iter()
        .map(|p| {
            Ok(json!({
                "source": p.source,
                "source_ref": layer_ref(&p.source_ref),
                "delivered": delivered(p)?,
                "first_seen": p.seen_at,
                "last_seen": p.seen_at,
                "removed": false,
            }))
        })
        .collect::<Result<Vec<_>, Fail>>()?;
    let last = revisions.len();
    let revisions = revisions
        .iter()
        .enumerate()
        .map(|(i, (revision, at, reason, previous))| {
            let cause = cause_of(reason, w.deleted && i + 1 == last);
            let mut r = json!({
                "at": at,
                "cause": cause,
                "previous": previous_of(w.id, *revision, previous)?,
            });
            if cause.starts_with("owner_") {
                r["reason"] = json!(reason);
            }
            Ok(r)
        })
        .collect::<Result<Vec<_>, Fail>>()?;
    let mut record = json!({
        "at": time::rfc3339(w.at, offset_of(w.at, &w.local_at)?),
        "at_local": w.local_at,
        "value": value,
        "corrected": w.fixed,
        "sources": sources,
        "revisions": revisions,
    });
    if w.deleted {
        record["deleted"] = json!("owner");
    }
    Ok(record)
}

/// `activity_weight_export`: one page (C12 `DataImportPage`) of the store's weigh-ins, live and
/// deleted, by id after `after`, each with every path and every revision; hand refs `hand:<id>`
/// become `activity:hand:<id>`.
///
/// # Errors
/// A type other than `weight`, a malformed `after`, a malformed stored row, a store error.
pub fn export(conn: &Connection, args: &ExportArgs) -> Result<Value, Fail> {
    if args.r#type != "weight" {
        return Err(invalid(format!(
            "{EXPORT_TOOL} moves weight, not {}",
            args.r#type
        )));
    }
    let after = args
        .after
        .as_deref()
        .map(|a| {
            a.parse::<i64>()
                .map_err(|_| invalid("after is the next of the page before"))
        })
        .transpose()?
        .unwrap_or(0);
    let stored: Vec<Stored> = {
        let mut stmt = conn.prepare(&format!(
            "SELECT id, grams, at, local_at, fixed, deleted FROM weigh_in
             WHERE id > ?1 ORDER BY id LIMIT {}",
            EXPORT_PAGE + 1
        ))?;
        let rows = stmt.query_map(params![after], |r| {
            Ok(Stored {
                id: r.get(0)?,
                grams: r.get(1)?,
                at: r.get(2)?,
                local_at: r.get(3)?,
                fixed: r.get(4)?,
                deleted: r.get(5)?,
            })
        })?;
        rows.collect::<Result<_, _>>()?
    };
    let more = stored.len() > EXPORT_PAGE;
    let page = &stored[..stored.len().min(EXPORT_PAGE)];
    let records = page
        .iter()
        .map(|w| export_record(conn, w))
        .collect::<Result<Vec<_>, _>>()?;
    let mut answer = json!({"records": records});
    if more && let Some(last) = page.last() {
        answer["next"] = json!(last.id.to_string());
    }
    Ok(answer)
}
