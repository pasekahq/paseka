//! The day's weight (ADR-0167 section 10): the last live weigh-in of the core data layer's type
//! `weight` on or before a day, read through the host's `data_query`. Nutrition shows it and
//! computes nothing from it; it writes no weigh-in.

use paseka_contracts::generated::c12::{DataQueryResult, DataRecord, RefusalCode};
use serde_json::{Value, json};

use crate::time;
use crate::tools::{Calls, Fail, internal};

/// The host's tool that reads the layer.
pub const QUERY: &str = "data_query";
/// The most records one `data_query` page holds.
const QUERY_LIMIT: u64 = 500;
/// The days before the asked day the first query covers.
const NEAR_DAYS: i64 = 30;

/// A live weigh-in as the layer shows it.
struct Weigh {
    id: u64,
    at: i64,
    grams: i64,
    local_at: String,
    day: String,
}

/// The weigh-in of the layer's record `r`.
fn weigh_of(r: &DataRecord) -> Result<Weigh, Fail> {
    let bad = |what: &str| internal(format!("{QUERY}: weight record {}: {what}", r.id));
    Ok(Weigh {
        id: r.id,
        at: r
            .at
            .as_deref()
            .and_then(time::instant)
            .ok_or_else(|| bad("at is not RFC 3339"))?,
        grams: r
            .value
            .get("weight_g")
            .and_then(Value::as_i64)
            .ok_or_else(|| bad("weight_g is not whole grams"))?,
        local_at: r
            .at_local
            .clone()
            .ok_or_else(|| bad("it has no at_local"))?,
        day: r.day.clone(),
    })
}

/// The last weigh-in by time of the days `from..=to`, paged with `next`.
fn latest(host: &mut Calls<'_>, from: i64, to: i64) -> Result<Option<Weigh>, Fail> {
    let mut last: Option<Weigh> = None;
    let mut after = None;
    loop {
        let mut args = json!({"type": "weight", "from": time::date(from), "to": time::date(to),
                              "limit": QUERY_LIMIT});
        if let Some(after) = after {
            args["after"] = json!(after);
        }
        let page: DataQueryResult = serde_json::from_value(host(QUERY, args)?)
            .map_err(|e| internal(format!("{QUERY}: {e}")))?;
        for r in &page.records {
            let w = weigh_of(r)?;
            if last.as_ref().is_none_or(|l| (w.at, w.id) > (l.at, l.id)) {
                last = Some(w);
            }
        }
        match page.next {
            Some(next) => after = Some(next),
            None => return Ok(last),
        }
    }
}

/// The last weigh-in on or before `day`: within [`NEAR_DAYS`] before it, else any earlier.
fn last_by(host: &mut Calls<'_>, day: i64) -> Result<Option<Weigh>, Fail> {
    // The earliest day C12's `Day` allows.
    let earliest = time::days_from_civil(0, 1, 1);
    let near = (day - NEAR_DAYS).max(earliest);
    if let Some(w) = latest(host, near, day)? {
        return Ok(Some(w));
    }
    if near == earliest {
        return Ok(None);
    }
    latest(host, earliest, near - 1)
}

/// `nutrition_day`'s `weight` of `day`: the last weigh-in on or before it as the C12 `Stat` fields
/// of its kg (its local time as the note) with its `day` and `local_at`. None when there is none
/// or the layer holds the type for a move.
///
/// # Errors
/// Any other refusal of `data_query`; a record that does not parse.
pub fn of_day(host: &mut Calls<'_>, day: i64) -> Result<Option<Value>, Fail> {
    let w = match last_by(host, day) {
        Ok(Some(w)) => w,
        Ok(None) => return Ok(None),
        Err(f) if f.code == RefusalCode::Unavailable => return Ok(None),
        Err(f) => return Err(f),
    };
    Ok(Some(json!({
        "value": kg(w.grams)?,
        "unit": "kg",
        "target": null,
        "state": "unknown",
        "note": w.local_at,
        "day": w.day,
        "local_at": w.local_at,
    })))
}

/// The kg of `grams`: a whole number when whole.
fn kg(grams: i64) -> Result<Value, Fail> {
    if grams % 1_000 == 0 {
        return Ok(json!(grams / 1_000));
    }
    let text = format!(
        "{}{}.{:03}",
        if grams < 0 { "-" } else { "" },
        grams.abs() / 1_000,
        grams.abs() % 1_000
    );
    text.parse::<f64>()
        .map(|f| json!(f))
        .map_err(|e| internal(format!("{QUERY}: weight_g {grams}: {e}")))
}
