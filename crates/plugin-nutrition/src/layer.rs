//! The meals published to the core data layer (ADR-0167 section 4.3): one C12 `Meal` record per
//! stored meal, sent as `data.meal` events of at most [`BATCH`] records. The catalogue, dishes,
//! portions and items stay in the store.

use std::collections::BTreeSet;

use paseka_contracts::generated::c12::{EventOut, Meal};
use rusqlite::{Connection, params};
use serde_json::Map;

use crate::time;
use crate::tools::{Fail, internal};
use crate::values::{self, Values};

/// The most records one `data.meal` event carries.
pub const BATCH: usize = 100;

/// The totals a `meal` record carries.
const PUBLISHED: [&str; 4] = ["energy_kcal", "protein_g", "fat_g", "carbs_g"];

/// One stored meal as the record needs it: id, `at`, `local_at`, `day` and its items.
struct Row {
    id: i64,
    at: i64,
    local: String,
    day: String,
    items: Vec<(Values, BTreeSet<String>)>,
}

/// The record of every stored meal by id, or only of meal `only`.
///
/// # Errors
/// The store failed or holds a meal whose time or values do not parse.
pub fn records(conn: &Connection, only: Option<i64>) -> Result<Vec<Meal>, Fail> {
    let mut stmt = conn.prepare(
        "SELECT m.id, m.at, m.local_at, m.day, i.nutrients, i.estimates
         FROM meal m LEFT JOIN meal_item i ON i.meal_id = m.id
         WHERE ?1 IS NULL OR m.id = ?1 ORDER BY m.id, i.pos",
    )?;
    let rows = stmt.query_map(params![only], |r| {
        Ok((
            r.get::<_, i64>(0)?,
            r.get::<_, i64>(1)?,
            r.get::<_, String>(2)?,
            r.get::<_, String>(3)?,
            r.get::<_, Option<String>>(4)?,
            r.get::<_, Option<String>>(5)?,
        ))
    })?;
    let mut meals: Vec<Row> = Vec::new();
    for row in rows {
        let (id, at, local, day, nutrients, estimates) = row?;
        if meals.last().is_none_or(|m| m.id != id) {
            meals.push(Row {
                id,
                at,
                local,
                day,
                items: Vec::new(),
            });
        }
        if let (Some(nutrients), Some(estimates), Some(meal)) =
            (nutrients, estimates, meals.last_mut())
        {
            let values: Values = serde_json::from_str(&nutrients)
                .map_err(|e| internal(format!("meal {id}: stored values: {e}")))?;
            let estimates: BTreeSet<String> = serde_json::from_str(&estimates)
                .map_err(|e| internal(format!("meal {id}: stored estimates: {e}")))?;
            meal.items.push((values, estimates));
        }
    }
    meals.iter().map(record).collect()
}

/// The record of meal `id`.
///
/// # Errors
/// No meal `id` is stored, or [`records`] failed.
pub fn record_of(conn: &Connection, id: i64) -> Result<Meal, Fail> {
    records(conn, Some(id))?
        .pop()
        .ok_or_else(|| internal(format!("no meal {id} to publish")))
}

fn record(meal: &Row) -> Result<Meal, Fail> {
    let local = time::parse_local(&meal.local).ok_or_else(|| {
        internal(format!(
            "meal {}: local_at is not YYYY-MM-DD HH:MM",
            meal.id
        ))
    })?;
    // `local_at` keeps whole minutes of `at`, so the offset is their difference at the minute.
    let offset = local - (meal.at - meal.at.rem_euclid(60));
    let totals = values::totals(meal.items.iter().map(|(v, e)| (v, e)));
    let mut amounts = [0.0; 4];
    let mut estimate = false;
    for (amount, key) in amounts.iter_mut().zip(PUBLISHED) {
        let total = totals
            .get(key)
            .ok_or_else(|| internal(format!("meal {}: no total of {key}", meal.id)))?;
        *amount = (total.value.unwrap_or(0.0) * 10.0).round() / 10.0;
        estimate |= total.estimated || !total.complete;
    }
    let [energy_kcal, protein_g, fat_g, carbs_g] = amounts;
    Ok(Meal {
        source_ref: format!("nutrition:meal:{}", meal.id),
        at: time::rfc3339(meal.at, offset),
        at_local: meal.local.clone(),
        day: meal.day.clone(),
        energy_kcal,
        protein_g,
        fat_g,
        carbs_g,
        estimate,
        deleted: None,
    })
}

/// `records` as `data.meal` events of at most [`BATCH`] records each.
///
/// # Errors
/// A record does not encode.
pub fn events(records: &[Meal]) -> Result<Vec<EventOut>, Fail> {
    records
        .chunks(BATCH)
        .map(|chunk| {
            let encoded = serde_json::to_value(chunk)
                .map_err(|e| internal(format!("encode a meal record: {e}")))?;
            let mut payload = Map::new();
            payload.insert("records".to_owned(), encoded);
            Ok(EventOut {
                name: "data.meal".to_owned(),
                day: None,
                payload,
            })
        })
        .collect()
}

/// The one `data.meal` event of meal `id` as stored now.
///
/// # Errors
/// See [`record_of`].
pub fn changed(conn: &Connection, id: i64) -> Result<EventOut, Fail> {
    one(record_of(conn, id)?)
}

/// The one `data.meal` event of `record`.
///
/// # Errors
/// See [`events`].
pub fn one(record: Meal) -> Result<EventOut, Fail> {
    events(&[record])?
        .pop()
        .ok_or_else(|| internal("no meal record to send"))
}
