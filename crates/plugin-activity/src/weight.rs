//! Weigh-ins (ADR-0165): the owner's body weight, by hand (`activity_weight_log`, corrected with
//! `activity_weight_correct`) or from any connector that provides the C12 type `weigh_in`, shown
//! by `activity_weight` on "Sport and movement". A weigh-in is not a kind: it has no day's sum, no
//! goal and no place in the week's matrix.
//!
//! - Every path a weigh-in came by is a row of `weigh_in_source`: the owner's hand entry or a
//!   connector's record by its `source_ref`, so a redelivery or a replay updates its path in place
//!   and never doubles.
//! - The same weigh-in by two paths is one: a record or a hand entry joins the live weigh-in
//!   nearest in time that has no path of its own source, when they are at most
//!   [`JOIN_SECONDS`] and [`JOIN_GRAMS`] apart. Two weigh-ins of one connector, or two hand
//!   entries, are never joined.
//! - A weigh-in shows the owner's correction; else the primary source's record, else another
//!   connector's (the first linked), else the hand entry; and names every path.
//! - The day's weight is its last weigh-in.

use std::fmt::Write as _;

use rusqlite::{Connection, OptionalExtension, params};
use serde::Deserialize;
use serde_json::{Value, json};

use paseka_contracts::generated::c12::{Event, RefusalCode, WeighInPayload};

use crate::tools::{Ctx, Done, Fail, capital, internal, invalid, not_found};
use crate::{amount, time};

/// The `source` of the owner's hand entries.
pub const HAND: &str = "hand";
/// How far apart in time two paths of one weigh-in may be.
pub const JOIN_SECONDS: i64 = 3 * 3_600;
/// How far apart in grams two paths of one weigh-in may be.
pub const JOIN_GRAMS: i64 = 500;
/// How near in time the same weight by hand is a duplicate.
pub const DUPLICATE_SECONDS: i64 = 3_600;
/// The days `activity_weight` shows by default.
pub const DEFAULT_DAYS: i64 = 90;
/// The most days `activity_weight` shows.
pub const MAX_DAYS: i64 = 366;
/// The lightest and heaviest weight taken, grams.
const MIN_GRAMS: i64 = 1_000;
const MAX_GRAMS: i64 = 500_000;
/// The most weigh-ins `activity_weight` lists.
const MAX_LISTED: usize = 60;
/// The days the change in `last` looks back.
const CHANGE_DAYS: i64 = 30;

/// One path of a weigh-in as `weigh_in_source` keeps it.
#[derive(Debug, Clone, PartialEq, Eq)]
struct Path {
    source_ref: String,
    source: String,
    origin: String,
    grams: i64,
    at: i64,
    local_at: String,
    source_type: Option<String>,
    words: Option<String>,
}

/// A weigh-in as the store keeps it.
#[derive(Debug, Clone, PartialEq, Eq)]
struct WeighIn {
    id: i64,
    grams: i64,
    at: i64,
    local_at: String,
    day: String,
    fixed: bool,
    revision: i64,
}

const WEIGH_SELECT: &str = "SELECT id, grams, at, local_at, day, fixed, revision FROM weigh_in";

fn weigh_row(r: &rusqlite::Row<'_>) -> rusqlite::Result<WeighIn> {
    Ok(WeighIn {
        id: r.get(0)?,
        grams: r.get(1)?,
        at: r.get(2)?,
        local_at: r.get(3)?,
        day: r.get(4)?,
        fixed: r.get(5)?,
        revision: r.get(6)?,
    })
}

/// The live weigh-in `id`, if any.
fn live(conn: &Connection, id: i64) -> Result<Option<WeighIn>, Fail> {
    Ok(conn
        .query_row(
            &format!("{WEIGH_SELECT} WHERE deleted = 0 AND id = ?1"),
            params![id],
            weigh_row,
        )
        .optional()?)
}

/// The paths of weigh-in `id`, in the order they were linked.
fn paths_of(conn: &Connection, id: i64) -> Result<Vec<Path>, Fail> {
    let mut stmt = conn.prepare(
        "SELECT source_ref, source, origin, grams, at, local_at, source_type, words
         FROM weigh_in_source WHERE weigh_in_id = ?1 ORDER BY rowid",
    )?;
    let rows = stmt.query_map(params![id], |r| {
        Ok(Path {
            source_ref: r.get(0)?,
            source: r.get(1)?,
            origin: r.get(2)?,
            grams: r.get(3)?,
            at: r.get(4)?,
            local_at: r.get(5)?,
            source_type: r.get(6)?,
            words: r.get(7)?,
        })
    })?;
    Ok(rows.collect::<Result<_, _>>()?)
}

/// The path a weigh-in shows: the primary source's, else the first connector's, else the hand
/// entry.
fn shown_path<'a>(paths: &'a [Path], primary: Option<&str>) -> Option<&'a Path> {
    primary
        .and_then(|name| paths.iter().find(|p| p.source == name))
        .or_else(|| paths.iter().find(|p| p.source != HAND))
        .or_else(|| paths.first())
}

/// The logical day of a local `YYYY-MM-DD HH:MM`.
fn day_of(ctx: &Ctx, local_at: &str) -> String {
    let local = local_at
        .get(..10)
        .and_then(time::parse_date)
        .map(|d| d * 86_400 + local_at.get(11..16).and_then(time::parse_hhmm).unwrap_or(0));
    local.map_or_else(
        || local_at.get(..10).unwrap_or_default().to_owned(),
        |l| time::day_of_local(l, ctx.day_start),
    )
}

fn previous_json(w: &WeighIn) -> String {
    json!({"grams": w.grams, "at": w.at, "local_at": w.local_at, "day": w.day, "fixed": w.fixed})
        .to_string()
}

/// Keeps the previous version of `w` with `reason` and counts a revision.
fn revise(conn: &Connection, ctx: &Ctx, w: &WeighIn, reason: &str) -> Result<(), Fail> {
    conn.execute(
        "INSERT INTO weigh_in_revision (weigh_in_id, revision, at, reason, previous)
         VALUES (?1, ?2, ?3, ?4, ?5)",
        params![w.id, w.revision, ctx.now, reason, previous_json(w)],
    )?;
    conn.execute(
        "UPDATE weigh_in SET revision = revision + 1 WHERE id = ?1",
        params![w.id],
    )?;
    Ok(())
}

/// Shows on weigh-in `id` the value of its paths (unless the owner fixed it), with a revision
/// when the weight or the time changes; answers whether it changed.
fn refresh(conn: &Connection, ctx: &Ctx, id: i64, reason: &str) -> Result<bool, Fail> {
    let Some(w) = live(conn, id)? else {
        return Ok(false);
    };
    if w.fixed {
        return Ok(false);
    }
    let paths = paths_of(conn, id)?;
    let primary = crate::source::primary(conn, ctx)?;
    let Some(p) = shown_path(&paths, primary.as_deref()) else {
        return Ok(false);
    };
    if (p.grams, p.at, p.local_at.as_str()) == (w.grams, w.at, w.local_at.as_str()) {
        return Ok(false);
    }
    revise(conn, ctx, &w, reason)?;
    conn.execute(
        "UPDATE weigh_in SET grams = ?2, at = ?3, local_at = ?4, day = ?5 WHERE id = ?1",
        params![id, p.grams, p.at, p.local_at, day_of(ctx, &p.local_at)],
    )?;
    Ok(true)
}

/// The live weigh-in a path of `source` at `at` of `grams` joins: the nearest in time within
/// [`JOIN_SECONDS`] and [`JOIN_GRAMS`] that has no path of `source`.
fn join_target(conn: &Connection, source: &str, at: i64, grams: i64) -> Result<Option<i64>, Fail> {
    Ok(conn
        .query_row(
            "SELECT w.id FROM weigh_in w
             WHERE w.deleted = 0 AND w.at BETWEEN ?1 - ?4 AND ?1 + ?4
               AND abs(w.grams - ?2) <= ?5
               AND NOT EXISTS (SELECT 1 FROM weigh_in_source s
                               WHERE s.weigh_in_id = w.id AND s.source = ?3)
             ORDER BY abs(w.at - ?1), w.id LIMIT 1",
            params![at, grams, source, JOIN_SECONDS, JOIN_GRAMS],
            |r| r.get(0),
        )
        .optional()?)
}

fn link(conn: &Connection, ctx: &Ctx, id: i64, p: &Path) -> Result<(), Fail> {
    conn.execute(
        "INSERT INTO weigh_in_source (source_ref, weigh_in_id, source, origin, grams, at, local_at,
                                      source_type, words, seen_at)
         VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10)",
        params![
            p.source_ref,
            id,
            p.source,
            p.origin,
            p.grams,
            p.at,
            p.local_at,
            p.source_type,
            p.words,
            ctx.now
        ],
    )?;
    Ok(())
}

/// A new weigh-in of path `p` (its `source_ref` given by `make_ref` once the id is known).
fn insert_new(
    conn: &Connection,
    ctx: &Ctx,
    p: &mut Path,
    make_ref: impl Fn(i64) -> Option<String>,
) -> Result<i64, Fail> {
    conn.execute(
        "INSERT INTO weigh_in (grams, at, local_at, day, created_at) VALUES (?1, ?2, ?3, ?4, ?5)",
        params![p.grams, p.at, p.local_at, day_of(ctx, &p.local_at), ctx.now],
    )?;
    let id = conn.last_insert_rowid();
    if let Some(r) = make_ref(id) {
        p.source_ref = r;
    }
    link(conn, ctx, id, p)?;
    Ok(id)
}

// ---------------------------------------------------------------------------------------------
// From connectors

/// What a delivery did.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
struct Counts {
    imported: usize,
    linked: usize,
    updated: usize,
}

/// Unix seconds of RFC 3339 with seconds and its offset.
fn instant(text: &str) -> Option<i64> {
    let day = time::parse_date(text.get(..10)?)?;
    if text.as_bytes().get(10) != Some(&b'T') {
        return None;
    }
    let secs = time::parse_hhmm(text.get(11..16)?)? + text.get(17..19)?.parse::<i64>().ok()?;
    let mut rest = text.get(19..)?;
    if let Some(fraction) = rest.strip_prefix('.') {
        let digits = fraction.bytes().take_while(u8::is_ascii_digit).count();
        rest = &fraction[digits..];
    }
    let offset = if rest == "Z" {
        0
    } else {
        let sign = match rest.as_bytes().first()? {
            b'+' => 1,
            b'-' => -1,
            _ => return None,
        };
        sign * time::parse_hhmm(rest.get(1..)?)?
    };
    Some(day * 86_400 + secs - offset)
}

/// The path of a connector's record.
fn record_path(source: &str, r: paseka_contracts::generated::c12::WeighIn) -> Result<Path, Fail> {
    let at = instant(&r.at).ok_or_else(|| {
        invalid(format!(
            "{}: at is not RFC 3339 with its offset",
            r.source_ref
        ))
    })?;
    let grams = i64::try_from(r.weight_g)
        .ok()
        .filter(|g| (MIN_GRAMS..=MAX_GRAMS).contains(g))
        .ok_or_else(|| invalid(format!("{}: weight_g is out of range", r.source_ref)))?;
    Ok(Path {
        source_ref: r.source_ref,
        source: source.to_owned(),
        origin: format!("source:{source}"),
        grams,
        at,
        local_at: r.at_local,
        source_type: r.source_type,
        words: None,
    })
}

/// Files one connector record, by its `source_ref`.
fn file(conn: &Connection, ctx: &Ctx, mut p: Path, counts: &mut Counts) -> Result<(), Fail> {
    conn.execute(
        "INSERT INTO source_primary (id, first, applied) VALUES (1, ?1, ?2)
         ON CONFLICT (id) DO NOTHING",
        params![p.source, ctx.primary_source.as_deref().unwrap_or(&p.source)],
    )?;
    let known: Option<(i64, i64, i64, String, Option<String>)> = conn
        .query_row(
            "SELECT weigh_in_id, grams, at, local_at, source_type FROM weigh_in_source
             WHERE source_ref = ?1",
            params![p.source_ref],
            |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?, r.get(4)?)),
        )
        .optional()?;
    if let Some((id, grams, at, local_at, source_type)) = known {
        if (grams, at, &local_at, &source_type) != (p.grams, p.at, &p.local_at, &p.source_type) {
            conn.execute(
                "UPDATE weigh_in_source SET grams = ?2, at = ?3, local_at = ?4, source_type = ?5,
                                            seen_at = ?6
                 WHERE source_ref = ?1",
                params![
                    p.source_ref,
                    p.grams,
                    p.at,
                    p.local_at,
                    p.source_type,
                    ctx.now
                ],
            )?;
            refresh(conn, ctx, id, "the source sent it again changed")?;
            counts.updated += 1;
        }
        return Ok(());
    }
    if let Some(id) = join_target(conn, &p.source, p.at, p.grams)? {
        link(conn, ctx, id, &p)?;
        refresh(conn, ctx, id, "a second source of the same weigh-in")?;
        counts.linked += 1;
        return Ok(());
    }
    insert_new(conn, ctx, &mut p, |_| None)?;
    counts.imported += 1;
    Ok(())
}

/// `activity_data` with a `data.weigh_in` event: files each record by its `source_ref`;
/// idempotent on the event's id and on each record.
///
/// # Errors
/// A payload that is not C12's `WeighInPayload`; a store error.
pub fn consume(conn: &mut Connection, ctx: &Ctx, e: &Event) -> Result<Done, Fail> {
    let payload: WeighInPayload = serde_json::from_value(Value::Object(e.payload.clone()))
        .map_err(|err| invalid(format!("{}: {err}", e.name)))?;
    let total = payload.records.len();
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
            json!({"records": total, "imported": 0, "repeated": true}),
        ));
    }
    let tx = conn.transaction()?;
    let mut counts = Counts::default();
    // A record this program cannot take (a time without its offset, a weight outside 1 to 500
    // kg) is skipped and named; the rest of the event is filed.
    let mut skipped = Vec::new();
    for r in payload.records {
        let source_ref = r.source_ref.clone();
        match record_path(&e.emitter, r) {
            Ok(p) => file(&tx, ctx, p, &mut counts)?,
            Err(why) => skipped.push(json!({"source_ref": source_ref, "cause": why.message})),
        }
    }
    tx.execute(
        "INSERT OR IGNORE INTO source_event (id, at) VALUES (?1, ?2)",
        params![e.id, ctx.now],
    )?;
    tx.commit()?;
    Ok(Done::only(json!({
        "records": total,
        "imported": counts.imported,
        "linked": counts.linked,
        "updated": counts.updated,
        "skipped": skipped,
    })))
}

/// Shows again every live weigh-in of more than one path under the primary source now in force;
/// `follow_primary` calls it when the primary changed.
///
/// # Errors
/// A store error.
pub fn follow_primary(conn: &Connection, ctx: &Ctx) -> Result<(), Fail> {
    let shared: Vec<i64> = {
        let mut stmt = conn.prepare(
            "SELECT s.weigh_in_id FROM weigh_in_source s JOIN weigh_in w ON w.id = s.weigh_in_id
             WHERE w.deleted = 0 GROUP BY s.weigh_in_id HAVING COUNT(*) > 1 ORDER BY s.weigh_in_id",
        )?;
        let rows = stmt.query_map([], |r| r.get(0))?;
        rows.collect::<Result<_, _>>()?
    };
    for id in shared {
        refresh(conn, ctx, id, "the primary source changed")?;
    }
    Ok(())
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
    /// The owner's words verbatim, when he said them.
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
    /// The weigh-in.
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

/// `activity_weight_log`: one weigh-in by hand; it joins a connector's weigh-in of the same
/// moment and weight.
///
/// # Errors
/// A weight that is not a body weight in kg, a time in the future, a duplicate within the hour.
pub fn log(conn: &mut Connection, ctx: &Ctx, args: &LogArgs) -> Result<Done, Fail> {
    if !crate::entry::ORIGINS.contains(&args.origin.as_str()) {
        return Err(invalid(format!("origin {:?} is chat or web", args.origin)));
    }
    let grams = grams_of(&args.weight_kg)?;
    let when = when_of(ctx, args)?;
    let words = given(args.words.as_ref()).map(|w| w.chars().take(2000).collect::<String>());
    let tx = conn.transaction()?;
    if !args.force {
        let twin: Option<i64> = tx
            .query_row(
                "SELECT weigh_in_id FROM weigh_in_source s JOIN weigh_in w ON w.id = s.weigh_in_id
                 WHERE w.deleted = 0 AND s.source = ?1 AND s.grams = ?2
                   AND s.at BETWEEN ?3 - ?4 AND ?3 + ?4 LIMIT 1",
                params![HAND, grams, when.at, DUPLICATE_SECONDS],
                |r| r.get(0),
            )
            .optional()?;
        if let Some(id) = twin {
            return Err(Fail {
                code: RefusalCode::Duplicate,
                message: format!(
                    "the same weight was logged by hand within the hour (weigh-in {id}); \
                     set force only when the owner says it is another weigh-in"
                ),
            });
        }
    }
    let mut p = Path {
        source_ref: String::new(),
        source: HAND.to_owned(),
        origin: args.origin.clone(),
        grams,
        at: when.at,
        local_at: when.local.clone(),
        source_type: None,
        words,
    };
    let (id, joined) = match join_target(&tx, HAND, when.at, grams)? {
        Some(id) => {
            p.source_ref = format!("hand:{id}");
            link(&tx, ctx, id, &p)?;
            refresh(&tx, ctx, id, "the owner logged the same weigh-in by hand")?;
            (id, true)
        }
        None => (
            insert_new(&tx, ctx, &mut p, |id| Some(format!("hand:{id}")))?,
            false,
        ),
    };
    let w = live(&tx, id)?.ok_or_else(|| internal("the weigh-in is gone"))?;
    let shown = weigh_json(&tx, ctx, &w)?;
    tx.commit()?;
    let note = if joined {
        ctx.word(
            "weight.joined",
            "This is the weigh-in a source already sent: it is one weigh-in with both sources.",
        )
    } else {
        ctx.word("weight.logged", "The weight is logged.")
    };
    Ok(Done::only(
        json!({"logged": shown, "joined": joined, "note": note}),
    ))
}

/// `activity_weight_correct`: the right weight or time of a weigh-in, or its deletion, with the
/// reason; the previous version is kept and no later record overrides the owner's value.
///
/// # Errors
/// No such weigh-in, no reason, nothing to change, the refusals of the checks.
pub fn correct(conn: &mut Connection, ctx: &Ctx, args: &CorrectArgs) -> Result<Done, Fail> {
    let reason = args.reason.trim();
    if reason.is_empty() {
        return Err(invalid("a correction gives its reason"));
    }
    let id = match &args.id {
        Value::Number(n) => n.as_i64(),
        Value::String(s) => s.trim().parse::<i64>().ok(),
        _ => None,
    }
    .ok_or_else(|| invalid("id names a weigh-in"))?;
    let tx = conn.transaction()?;
    let w = live(&tx, id)?.ok_or_else(|| not_found(format!("no weigh-in {id}")))?;
    if args.delete {
        revise(&tx, ctx, &w, reason)?;
        tx.execute("UPDATE weigh_in SET deleted = 1 WHERE id = ?1", params![id])?;
        tx.commit()?;
        return Ok(Done::only(json!({"deleted": id})));
    }
    let grams = args.weight_kg.as_ref().map(grams_of).transpose()?;
    // A bare `HH:MM` is a time of the weigh-in's own date, not of today.
    let when = given(args.at.as_ref())
        .map(|at| {
            let full = if at.contains([' ', 'T']) {
                at.to_owned()
            } else {
                format!("{} {at}", w.local_at.get(..10).unwrap_or_default())
            };
            time::when(Some(&full), ctx.now, ctx.offset, ctx.day_start).map_err(invalid)
        })
        .transpose()?;
    if grams.is_none() && when.is_none() {
        return Err(invalid("a correction names weight_kg, at or delete"));
    }
    revise(&tx, ctx, &w, reason)?;
    let (at, local, day) = when.map_or_else(
        || (w.at, w.local_at.clone(), w.day.clone()),
        |t| (t.at, t.local, t.day),
    );
    tx.execute(
        "UPDATE weigh_in SET grams = ?2, at = ?3, local_at = ?4, day = ?5, fixed = 1 WHERE id = ?1",
        params![id, grams.unwrap_or(w.grams), at, local, day],
    )?;
    let now = live(&tx, id)?.ok_or_else(|| internal("the weigh-in is gone"))?;
    let shown = weigh_json(&tx, ctx, &now)?;
    tx.commit()?;
    Ok(Done::only(json!({"weigh_in": shown})))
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

/// A weigh-in as the tools answer it, with every path it came by.
fn weigh_json(conn: &Connection, ctx: &Ctx, w: &WeighIn) -> Result<Value, Fail> {
    let paths = paths_of(conn, w.id)?;
    let detail = paths
        .iter()
        .map(|p| path_label(p, ctx))
        .collect::<Vec<_>>()
        .join(" + ");
    let detail = if w.fixed {
        format!("{detail} · {}", ctx.word("weight.corrected", "corrected"))
    } else {
        detail
    };
    let sources: Vec<Value> = paths
        .iter()
        .map(|p| {
            let mut s = json!({
                "source": p.source,
                "label": path_label(p, ctx),
                "origin": p.origin,
                "weight_kg": amount::number(p.grams),
                "local_at": p.local_at,
            });
            if let Some(words) = &p.words {
                s["words"] = json!(words);
            }
            s
        })
        .collect();
    Ok(json!({
        "id": w.id,
        "day": w.day,
        "local_at": w.local_at,
        "weight_kg": amount::number(w.grams),
        "text": kg_text(w.grams, ctx),
        "detail": detail,
        "sources": sources,
        "fixed": w.fixed,
        "revision": w.revision,
    }))
}

/// The live weigh-ins of the days `from..=to`, by time.
fn between(conn: &Connection, from: &str, to: &str) -> Result<Vec<WeighIn>, Fail> {
    let mut stmt = conn.prepare(&format!(
        "{WEIGH_SELECT} WHERE deleted = 0 AND day >= ?1 AND day <= ?2 ORDER BY at, id"
    ))?;
    let rows = stmt.query_map(params![from, to], weigh_row)?;
    Ok(rows.collect::<Result<_, _>>()?)
}

/// The last live weigh-in on or before day `to`.
fn last_by(conn: &Connection, to: &str) -> Result<Option<WeighIn>, Fail> {
    Ok(conn
        .query_row(
            &format!(
                "{WEIGH_SELECT} WHERE deleted = 0 AND day <= ?1 ORDER BY at DESC, id DESC LIMIT 1"
            ),
            params![to],
            weigh_row,
        )
        .optional()?)
}

/// `activity_weight`: the last weigh-in as a C12 `Stat` (`last`) and as a weigh-in with its change
/// over 30 days (`last_weigh_in`), the day series, the period's weigh-ins with
/// their paths, and the floor the chart starts from.
///
/// # Errors
/// A malformed day or number of days; a store error.
pub fn report(conn: &Connection, ctx: &Ctx, args: &ReportArgs) -> Result<Value, Fail> {
    let to = ctx.day_or_today(args.to.as_deref())?;
    let days = args.days.unwrap_or(DEFAULT_DAYS);
    if !(7..=MAX_DAYS).contains(&days) {
        return Err(invalid(format!("days is 7 to {MAX_DAYS}")));
    }
    let from = to - days + 1;
    let (from_text, to_text) = (time::date(from), time::date(to));
    let in_period = between(conn, &from_text, &to_text)?;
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
    let (last, last_weigh_in) = match last_by(conn, &to_text)? {
        Some(w) => {
            let shown = weigh_json(conn, ctx, &w)?;
            let mut note = format!(
                "{} {} · {}",
                time::short_day(time::parse_date(&w.day).unwrap_or(to), ctx.ru),
                w.local_at.get(11..16).unwrap_or_default(),
                shown["detail"].as_str().unwrap_or_default()
            );
            let back = time::date(time::parse_date(&w.day).unwrap_or(to) - CHANGE_DAYS);
            let change = last_by(conn, &back)?.map(|old| w.grams - old.grams);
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
    let skip = in_period.len().saturating_sub(MAX_LISTED);
    let records = in_period[skip..]
        .iter()
        .map(|w| weigh_json(conn, ctx, w))
        .collect::<Result<Vec<_>, _>>()?;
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
        "count": in_period.len(),
    }))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn instants_read_their_offset() {
        assert_eq!(instant("1970-01-01T02:00:00+02:00"), Some(0));
        assert_eq!(instant("1970-01-01T00:00:00Z"), Some(0));
        assert_eq!(instant("1970-01-01T00:00:01.250-01:00"), Some(3_601));
        assert_eq!(instant("1970-01-01 00:00:00Z"), None);
        assert_eq!(instant("1970-01-01T00:00:00"), None);
    }

    #[test]
    fn a_weigh_in_shows_the_primary_then_a_connector_then_the_hand() {
        let path = |source: &str, grams: i64| Path {
            source_ref: format!("{source}:weight:1"),
            source: source.to_owned(),
            origin: String::new(),
            grams,
            at: 0,
            local_at: String::new(),
            source_type: None,
            words: None,
        };
        let paths = [
            path(HAND, 78_400),
            path("scale", 78_350),
            path("watch", 78_300),
        ];
        assert_eq!(shown_path(&paths, None).unwrap().grams, 78_350);
        assert_eq!(shown_path(&paths, Some("watch")).unwrap().grams, 78_300);
        assert_eq!(
            shown_path(&paths[..1], Some("watch")).unwrap().grams,
            78_400
        );
    }
}
