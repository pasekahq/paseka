//! `insights [DAYS]` (ADR-0127 section 5.3): the owner's own report of the last days from the
//! local store. It is local, so it shows the owner's names, MCP servers included.

use std::collections::BTreeMap;
use std::fmt::Write as _;

use crate::collect;
use crate::outward;
use crate::store::sql;
use crate::time::{self, DAY_MS};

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
    let mut out = String::new();
    let _ = writeln!(out, "Insights of the last {days} days (UTC), local only");
    if ids.is_empty() {
        let _ = writeln!(out, "no turns in the journal yet");
        return Ok(out);
    }
    let (mut tokens_in, mut tokens_out, mut requests, mut compactions) = (0, 0, 0, 0);
    let mut routes: BTreeMap<String, u64> = BTreeMap::new();
    let mut models: BTreeMap<String, u64> = BTreeMap::new();
    let mut tools: BTreeMap<String, (u64, u64)> = BTreeMap::new();
    let mut errors: BTreeMap<String, u64> = BTreeMap::new();
    let mut signals: BTreeMap<String, u64> = BTreeMap::new();
    let mut hours = [0u64; 24];
    let (mut first, mut total) = (Vec::new(), Vec::new());
    for id in &ids {
        let t = collect::load_turn(conn, *id)?;
        tokens_in += t.tokens_in;
        tokens_out += t.tokens_out;
        requests += t.requests;
        compactions += t.compactions;
        *routes
            .entry(t.route.clone().unwrap_or_else(|| "-".into()))
            .or_default() += 1;
        if let (Some(v), Some(m)) = (&t.vendor, &t.model) {
            *models.entry(format!("{v}/{m}")).or_default() += t.requests;
        }
        for c in &t.tools {
            let e = tools.entry(c.name.clone()).or_default();
            e.0 += 1;
            e.1 += u64::from(c.is_error);
        }
        if let Some(e) = &t.error {
            *errors.entry(e.clone()).or_default() += 1;
        }
        let mut names = outward::effective(&collect::signals_of(conn, *id)?, t.positive);
        if t.positive {
            names.push("reaction_positive".into());
        }
        for s in names {
            *signals.entry(s).or_default() += 1;
        }
        hours[time::hour_of(t.at_ms) as usize] += 1;
        first.extend(t.first_visible_ms);
        total.extend(t.total_ms);
    }
    let _ = writeln!(
        out,
        "overview: {} turns, {requests} requests, {tokens_in} tokens in, {tokens_out} out, {compactions} compactions",
        ids.len()
    );
    let list = |m: &BTreeMap<String, u64>| {
        let mut v: Vec<_> = m.iter().collect();
        v.sort_by(|a, b| b.1.cmp(a.1).then(a.0.cmp(b.0)));
        v.iter()
            .take(12)
            .map(|(k, n)| format!("{k} {n}"))
            .collect::<Vec<_>>()
            .join(", ")
    };
    let _ = writeln!(out, "routes: {}", list(&routes));
    let _ = writeln!(out, "models (requests): {}", list(&models));
    let mut tl: Vec<_> = tools.iter().collect();
    tl.sort_by(|a, b| b.1.0.cmp(&a.1.0).then(a.0.cmp(b.0)));
    let tl: Vec<String> = tl
        .iter()
        .take(15)
        .map(|(k, (n, e))| {
            if *e > 0 {
                format!("{k} {n} ({e} failed)")
            } else {
                format!("{k} {n}")
            }
        })
        .collect();
    let _ = writeln!(
        out,
        "tools: {}",
        if tl.is_empty() {
            "-".into()
        } else {
            tl.join(", ")
        }
    );
    for (name, values) in [("first visible", first), ("final reply", total)] {
        match outward::percentiles(values) {
            Some(p) => {
                let _ = writeln!(
                    out,
                    "{name}: p50 {} ms, p90 {} ms, max {} ms over {} turns",
                    p.p50, p.p90, p.max, p.count
                );
            }
            None => {
                let _ = writeln!(out, "{name}: not measured yet");
            }
        }
    }
    let _ = writeln!(
        out,
        "errors: {}",
        if errors.is_empty() {
            "-".into()
        } else {
            list(&errors)
        }
    );
    let _ = writeln!(
        out,
        "cases by signal: {}",
        if signals.is_empty() {
            "-".into()
        } else {
            list(&signals)
        }
    );
    let busiest = hours
        .iter()
        .enumerate()
        .max_by_key(|(_, n)| **n)
        .map_or(0, |(h, _)| h);
    let _ = writeln!(out, "busiest hour: {busiest:02}:00 UTC");
    Ok(out)
}
