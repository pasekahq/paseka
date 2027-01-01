//! `insights [DAYS]` (ADR-0127 section 5.3): the owner's own report of the last days from the
//! local store. It is local, so it shows the owner's names, MCP servers included.

use std::collections::BTreeMap;
use std::fmt::Write as _;

use crate::collect;
use crate::outward;
use crate::store::sql;
use crate::time::{self, DAY_MS};

/// How often each name came.
type Counts = BTreeMap<String, u64>;

/// What the turns of the report add up to.
#[derive(Default)]
struct Totals {
    turns: usize,
    requests: u64,
    tokens_in: u64,
    tokens_out: u64,
    compactions: u64,
    routes: Counts,
    models: Counts,
    /// The calls of each tool and how many failed.
    tools: BTreeMap<String, (u64, u64)>,
    errors: Counts,
    signals: Counts,
    hours: [u64; 24],
    first_visible: Vec<u64>,
    total: Vec<u64>,
}

/// The report of the `days` days up to `now_ms`, at most the [`collect::KEEP_TURN_DAYS`] the turns
/// are kept.
pub fn insights(conn: &rusqlite::Connection, days: u64, now_ms: i64) -> Result<String, String> {
    let days = days.clamp(1, collect::KEEP_TURN_DAYS);
    let from = now_ms - (days as i64) * DAY_MS;
    let ids: Vec<i64> = {
        let mut stmt = conn
            .prepare("SELECT id FROM turn WHERE at_ms >= ?1 ORDER BY at_ms")
            .map_err(sql)?;
        stmt.query_map([from], |r| r.get(0))
            .map_err(sql)?
            .collect::<Result<_, _>>()
            .map_err(sql)?
    };
    let title = format!("Insights of the last {days} days (UTC), local only\n");
    if ids.is_empty() {
        return Ok(title + "no turns in the journal yet\n");
    }
    let mut totals = Totals::default();
    for id in ids {
        let turn = collect::load_turn(conn, id)?;
        totals.add(turn, &collect::signals_of(conn, id)?);
    }
    Ok(title + &totals.text())
}

impl Totals {
    /// Adds one turn with its raw `signals`.
    fn add(&mut self, turn: outward::Turn, signals: &[String]) {
        self.turns += 1;
        self.requests += turn.requests;
        self.tokens_in += turn.tokens_in;
        self.tokens_out += turn.tokens_out;
        self.compactions += turn.compactions;
        let mut names = outward::effective(signals, turn.positive);
        if turn.positive {
            names.push("reaction_positive".into());
        }
        for name in names {
            *self.signals.entry(name).or_default() += 1;
        }
        let route = turn.route.unwrap_or_else(|| "-".into());
        *self.routes.entry(route).or_default() += 1;
        if let (Some(v), Some(m)) = (&turn.vendor, &turn.model) {
            *self.models.entry(format!("{v}/{m}")).or_default() += turn.requests;
        }
        for call in turn.tools {
            let entry = self.tools.entry(call.name).or_default();
            entry.0 += 1;
            entry.1 += u64::from(call.is_error);
        }
        if let Some(error) = turn.error {
            *self.errors.entry(error).or_default() += 1;
        }
        self.hours[time::hour_of(turn.at_ms) as usize] += 1;
        self.first_visible.extend(turn.first_visible_ms);
        self.total.extend(turn.total_ms);
    }

    /// The lines of the report under its title.
    fn text(self) -> String {
        let mut out = String::new();
        let _ = writeln!(
            out,
            "overview: {} turns, {} requests, {} tokens in, {} out, {} compactions",
            self.turns, self.requests, self.tokens_in, self.tokens_out, self.compactions
        );
        let _ = writeln!(out, "routes: {}", list(&self.routes));
        let _ = writeln!(out, "models (requests): {}", list(&self.models));
        let _ = writeln!(out, "tools: {}", or_dash(tool_list(&self.tools)));
        for (name, values) in [
            ("first visible", self.first_visible),
            ("final reply", self.total),
        ] {
            let _ = match outward::percentiles(values) {
                Some(p) => writeln!(
                    out,
                    "{name}: p50 {} ms, p90 {} ms, max {} ms over {} turns",
                    p.p50, p.p90, p.max, p.count
                ),
                None => writeln!(out, "{name}: not measured yet"),
            };
        }
        let _ = writeln!(out, "errors: {}", or_dash(list(&self.errors)));
        let _ = writeln!(out, "cases by signal: {}", or_dash(list(&self.signals)));
        let busiest = self
            .hours
            .iter()
            .enumerate()
            .max_by_key(|(_, n)| **n)
            .map_or(0, |(h, _)| h);
        let _ = writeln!(out, "busiest hour: {busiest:02}:00 UTC");
        out
    }
}

/// The 12 most frequent names of `counts` with their numbers.
fn list(counts: &Counts) -> String {
    let mut sorted: Vec<_> = counts.iter().collect();
    sorted.sort_by(|a, b| b.1.cmp(a.1).then(a.0.cmp(b.0)));
    let named: Vec<String> = sorted
        .iter()
        .take(12)
        .map(|(name, n)| format!("{name} {n}"))
        .collect();
    named.join(", ")
}

/// The 15 most called of `tools` with their calls and failures.
fn tool_list(tools: &BTreeMap<String, (u64, u64)>) -> String {
    let mut sorted: Vec<_> = tools.iter().collect();
    sorted.sort_by(|a, b| b.1.0.cmp(&a.1.0).then(a.0.cmp(b.0)));
    let named: Vec<String> = sorted
        .iter()
        .take(15)
        .map(|(name, (calls, failed))| {
            if *failed > 0 {
                format!("{name} {calls} ({failed} failed)")
            } else {
                format!("{name} {calls}")
            }
        })
        .collect();
    named.join(", ")
}

/// `text`, or `-` when it is empty.
fn or_dash(text: String) -> String {
    if text.is_empty() { "-".into() } else { text }
}
