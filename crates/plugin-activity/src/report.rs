//! The views (ADR-0147 sections 6 and 8): a day with one stat per goal in force, its entries and
//! the value of every kind (0 when none); a period or an ISO week of days by kind with its
//! totals; and the goals of a day as C12 `GoalState` for the core's goal nudges (ADR-0143).

use std::collections::{HashMap, HashSet};

use rusqlite::Connection;
use serde::Deserialize;
use serde_json::{Map, Value, json};

use crate::tools::{
    Ctx, Entry, Fail, Judged, Kind, all_kinds, capital, entries_between, entry_json, invalid,
    judged_on, unit_label, value_of,
};
use crate::{amount, entry, time};

/// The arguments of a tool of one day: `day` (today by default).
#[derive(Debug, Clone, Default, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct DayArgs {
    #[serde(default)]
    day: Option<String>,
}

/// The arguments of `activity_period`.
#[derive(Debug, Clone, Default, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct PeriodArgs {
    #[serde(default)]
    to: Option<String>,
    #[serde(default)]
    days: Option<i64>,
    #[serde(default)]
    week: bool,
}

/// The longest period a view asks, days.
const PERIOD_MAX: i64 = 92;

/// How recent the last entry of an `auto` kind is for it to be active, days.
pub const ACTIVE_DAYS: i64 = 30;

/// The ids of the active kinds on `today`: archived ones never; `always` ones; and `auto` ones
/// with an entry in the last [`ACTIVE_DAYS`] days, a goal in force, or created in that time and
/// still without an entry (a kind just made, before its first one). An import of old history
/// creates kinds with old entries only, so they are not active.
///
/// # Errors
/// A store error.
pub fn active_kinds(conn: &Connection, ctx: &Ctx) -> Result<HashSet<i64>, Fail> {
    let today = ctx.today();
    let since = time::date(today - ACTIVE_DAYS + 1);
    let mut last: HashMap<i64, String> = HashMap::new();
    {
        let mut stmt = conn.prepare(
            "SELECT kind_id, MAX(day) FROM entry WHERE deleted = 0 AND held = 0 GROUP BY kind_id",
        )?;
        let rows = stmt.query_map([], |r| Ok((r.get::<_, i64>(0)?, r.get::<_, String>(1)?)))?;
        for row in rows {
            let (kind, day) = row?;
            last.insert(kind, day);
        }
    }
    let with_goal: HashSet<i64> = judged_on(conn, today)?.iter().map(|j| j.kind.id).collect();
    let recent = ctx.now - ACTIVE_DAYS * 86_400;
    Ok(all_kinds(conn)?
        .into_iter()
        .filter(|k| !k.archived)
        .filter(|k| match k.shown.as_str() {
            "always" => true,
            "never" => false,
            _ => match last.get(&k.id) {
                Some(day) => *day >= since || with_goal.contains(&k.id),
                None => k.created_at >= recent || with_goal.contains(&k.id),
            },
        })
        .map(|k| k.id)
        .collect())
}

/// A judged goal as C12 `GoalState` reads one item (ADR-0143 section 1): its id, the kind's name,
/// the period, the unit, the value so far, the bounds, the state, what remains, and whether pace
/// through the day applies.
pub fn goal_item(j: &Judged, ctx: &Ctx) -> Value {
    let mut out = Map::new();
    out.insert("id".to_owned(), json!(j.id()));
    out.insert("label".to_owned(), json!(j.kind.name));
    out.insert("period".to_owned(), json!(j.period));
    // C12 `GoalItem.unit` is at most 16 characters; a free unit longer than that is cut.
    let unit: String = unit_label(&j.kind.unit, ctx.ru).chars().take(16).collect();
    out.insert("unit".to_owned(), json!(unit));
    out.insert("value".to_owned(), amount::number(j.value));
    if let Some(min) = j.goal.min {
        out.insert("min".to_owned(), amount::number(min));
    }
    if let Some(max) = j.goal.max {
        out.insert("max".to_owned(), amount::number(max));
    }
    out.insert("state".to_owned(), json!(j.state));
    if let Some(left) = j.remaining() {
        out.insert("remaining".to_owned(), amount::number(left));
    }
    out.insert("pace".to_owned(), json!(!j.kind.one_go));
    Value::Object(out)
}

/// A judged goal as one stat of the tab: `{id, title, stat}` (ADR-0147 section 9).
fn stat_item(j: &Judged, ctx: &Ctx) -> Value {
    let name = capital(&j.kind.name);
    let title = match (j.period, ctx.ru) {
        ("week", true) => format!("{name} за неделю"),
        ("week", false) => format!("{name}, this week"),
        (_, true) => format!("{name} за день"),
        (_, false) => format!("{name}, day"),
    };
    json!({
        "id": j.id(),
        "title": title,
        "stat": {
            "value": amount::number(j.value),
            "target": j.target(),
            "state": j.state,
            "unit": unit_label(&j.kind.unit, ctx.ru),
        },
    })
}

/// `activity_day`: one stat per goal in force on the day, the day's entries, the value of every
/// live kind (0 without an entry), the goals as `GoalState` items and the open questions' count.
/// The tab's stats and ledger and the evening summary's block read it.
///
/// # Errors
/// A day that is not `YYYY-MM-DD`, a store error.
pub fn day(conn: &Connection, ctx: &Ctx, args: &DayArgs) -> Result<Value, Fail> {
    let d = ctx.day_or_today(args.day.as_deref())?;
    let day = time::date(d);
    let judged = judged_on(conn, d)?;
    let all = all_kinds(conn)?;
    let kinds: HashMap<i64, &Kind> = all.iter().map(|k| (k.id, k)).collect();
    let entries = entries_between(conn, &day, &day)?;
    let values: Vec<Value> = all
        .iter()
        .filter(|k| !k.archived)
        .map(|k| {
            json!({
                "kind": k.name,
                "value": amount::number(value_of(k, &entries)),
                "unit": unit_label(&k.unit, ctx.ru),
            })
        })
        .collect();
    let waiting = entry::open_questions(conn, ctx)?.len();
    Ok(json!({
        "day": day,
        "stats": judged.iter().map(|j| stat_item(j, ctx)).collect::<Vec<_>>(),
        "stats_empty": ctx.say(
            "Целей пока нет: задайте их в Настройки → Плагины → «Спорт и движение» или скажите в чате, например «цель 50 отжиманий в день».",
            "No goals yet: set them in Settings → Plugins → «Sport and movement», or say one in the chat, such as \"goal 50 push-ups a day\".",
        ),
        "entries": entries
            .iter()
            .map(|e| entry_json(e, kinds.get(&e.kind_id).copied(), ctx))
            .collect::<Vec<_>>(),
        "values": values,
        "goals": judged.iter().map(|j| goal_item(j, ctx)).collect::<Vec<_>>(),
        "waiting": waiting,
    }))
}

/// `activity_goals`: the goals in force on the day as C12 `GoalState` (ADR-0143 section 1).
///
/// # Errors
/// A day that is not `YYYY-MM-DD`, a store error.
pub fn goals(conn: &Connection, ctx: &Ctx, args: &DayArgs) -> Result<Value, Fail> {
    let d = ctx.day_or_today(args.day.as_deref())?;
    let items: Vec<Value> = within_goal_state(judged_on(conn, d)?)
        .iter()
        .map(|j| goal_item(j, ctx))
        .collect();
    Ok(json!({"day": time::date(d), "items": items}))
}

/// The most items of a C12 `GoalState` (`items.maxItems`).
pub const GOAL_ITEMS_MAX: usize = 64;

/// At most [`GOAL_ITEMS_MAX`] of `judged`, in their order: the `under` ones first, as only they can
/// be a nudge (ADR-0143 section 3), then the others. The kinds have no limit of their own, and a
/// day and a week goal of 33 kinds would already break the contract.
fn within_goal_state(judged: Vec<Judged>) -> Vec<Judged> {
    if judged.len() <= GOAL_ITEMS_MAX {
        return judged;
    }
    let mut kept: Vec<usize> = (0..judged.len())
        .filter(|&i| judged[i].state == "under")
        .chain((0..judged.len()).filter(|&i| judged[i].state != "under"))
        .take(GOAL_ITEMS_MAX)
        .collect();
    kept.sort_unstable();
    judged
        .into_iter()
        .enumerate()
        .filter(|(i, _)| kept.binary_search(i).is_ok())
        .map(|(_, j)| j)
        .collect()
}

/// The value of `k` on each of `days` over `entries`, thousandths.
fn per_day(k: &Kind, days: &[String], entries: &[Entry]) -> Vec<i64> {
    days.iter()
        .map(|d| {
            let of_day: Vec<Entry> = entries.iter().filter(|e| e.day == *d).cloned().collect();
            value_of(k, &of_day)
        })
        .collect()
}

/// `activity_period`: the value of each shown kind on each day of a period, 30 days to `to` by
/// default, or with `week` the ISO week of `to` from Monday, up to today; the period's total of
/// each (a `max` kind's best day). A day without an entry is 0. A kind is shown when it is
/// active ([`active_kinds`]) or has an entry in the period, so an old week shows its kinds.
///
/// # Errors
/// A day that is not `YYYY-MM-DD`, a period out of range, a store error.
pub fn period(conn: &Connection, ctx: &Ctx, args: &PeriodArgs) -> Result<Value, Fail> {
    let to = ctx.day_or_today(args.to.as_deref())?;
    let today = ctx.today();
    let (from, last) = if args.week {
        let monday = time::monday_of(to);
        (monday, (monday + 6).min(today.max(monday)))
    } else {
        let n = args.days.unwrap_or(30);
        if !(1..=PERIOD_MAX).contains(&n) {
            return Err(invalid(format!("days is 1 to {PERIOD_MAX}")));
        }
        (to - n + 1, to)
    };
    let days = time::days_between(from, last);
    let first = time::date(from);
    let end = time::date(last);
    let entries = entries_between(conn, &first, &end)?;
    let active = active_kinds(conn, ctx)?;
    let kinds: Vec<Kind> = all_kinds(conn)?
        .into_iter()
        .filter(|k| active.contains(&k.id) || entries.iter().any(|e| e.kind_id == k.id))
        .collect();
    if kinds.is_empty() {
        return Ok(json!({"from": first, "to": end, "metrics": [], "days": [], "sums": {}}));
    }
    let labels: Vec<String> = kinds.iter().map(|k| k.label(ctx.ru)).collect();
    let columns: Vec<Vec<i64>> = kinds.iter().map(|k| per_day(k, &days, &entries)).collect();
    let mut rows: Vec<Value> = Vec::with_capacity(days.len());
    for (i, (n, d)) in (from..).zip(&days).enumerate() {
        let totals: Map<String, Value> = labels
            .iter()
            .zip(&columns)
            .map(|(label, column)| (label.clone(), amount::number(column[i])))
            .collect();
        let states = goal_states(conn, ctx, n, "day", &kinds)?;
        rows.push(json!({"day": d, "totals": totals, "states": states}));
    }
    let sums: Map<String, Value> = kinds
        .iter()
        .zip(&labels)
        .zip(&columns)
        .map(|((k, label), column)| {
            let total = if k.is_max() {
                column.iter().copied().max().unwrap_or(0)
            } else {
                column.iter().sum()
            };
            (label.clone(), amount::number(total))
        })
        .collect();
    let mut out = json!({
        "from": first,
        "to": end,
        "week": args.week,
        "metrics": labels,
        "days": rows,
        "sums": sums,
    });
    if args.week {
        // The week's goals judged on the last day shown: the sums line is the week's value.
        out["sums_states"] = Value::Object(goal_states(conn, ctx, last, "week", &kinds)?);
    }
    Ok(out)
}

/// The state (`met`, `under` or `over`) of each goal of `period` in force on `day`, by the label
/// of its kind among `kinds`, judged as `activity_day` judges it ([`judged_on`]); a kind without
/// such a goal has no key. The tables mark their cells by it (C12 `matrix`, ADR-0147 section 9).
fn goal_states(
    conn: &Connection,
    ctx: &Ctx,
    day: i64,
    period: &str,
    kinds: &[Kind],
) -> Result<Map<String, Value>, Fail> {
    Ok(judged_on(conn, day)?
        .into_iter()
        .filter(|j| j.period == period)
        .filter_map(|j| {
            kinds
                .iter()
                .find(|k| k.id == j.kind.id)
                .map(|k| (k.label(ctx.ru), json!(j.state)))
        })
        .collect())
}
