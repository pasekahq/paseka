//! The owner's plans for a coming day (ADR-0203 section 5): the text the assistant keeps with the
//! tool [`DAY_PLAN`], such as the answer to the evening summary's question, one per logical day in
//! the registry's `core_state`. The morning summary of the day carries it (`lone`), whatever goal
//! lines are due then.

use std::collections::BTreeMap;

use paseka_civil::days_from_civil;
use paseka_contracts::generated::c12::{Refusal, RefusalCode};
use serde_json::{Map, Value, json};

use super::{Host, lock, refusal};
use crate::plugins::layer::is_date;
use crate::plugins::registry::Registry;

/// Name of the tool that keeps and reads the plans of a day.
pub const DAY_PLAN: &str = "day_plan";
/// The `core_state` key of the plans, a JSON object of day to text.
const PLANS: &str = "day_plans";
/// The most characters of a day's plans.
pub const MAX_PLAN: usize = 2_000;
/// The most days ahead a plan is kept for: a later one is a goal, a reminder or an event.
pub const MAX_AHEAD: i64 = 31;

const DESCRIPTION: &str = "The owner's plans for a coming day, in their own words. Call it with \
    text when the owner says what they plan for tomorrow or another day, such as in answer to the \
    evening summary's question: the core's morning summary of that day carries the text. text \
    replaces what was kept for the day, so give the whole plan; an empty text removes it. Without \
    text it answers what is kept, for a morning briefing. When morning_summary_at in the answer is \
    null, no morning summary will carry the plan: keep it where the owner's morning briefing reads \
    it, or set a reminder. A thing with a time of its own also needs a reminder or a calendar event \
    when the owner asks for one. Never write a plan the owner did not name.";

const SCHEMA: &str = r#"{"type":"object","additionalProperties":false,"properties":{
"day":{"type":"string","pattern":"^[0-9]{4}-[0-9]{2}-[0-9]{2}$","description":"The day of the plans, today to 31 days ahead."},
"text":{"type":"string","description":"The plans, one line each, at most 2000 characters; empty removes them; absent only reads."}},
"required":["day"]}"#;

/// The tool as `tools/list` shows it.
pub fn plan_tool() -> Value {
    json!({
        "name": DAY_PLAN,
        "description": DESCRIPTION,
        "inputSchema": serde_json::from_slice::<Value>(SCHEMA.as_bytes()).unwrap_or_default(),
    })
}

fn invalid(message: impl Into<String>) -> Refusal {
    refusal(RefusalCode::Invalid, message)
}

/// The day count of a `YYYY-MM-DD` day.
fn day_count(day: &str) -> Option<i64> {
    if !is_date(day) {
        return None;
    }
    let mut parts = day.split('-').map(str::parse::<i64>);
    let (y, m, d) = (
        parts.next()?.ok()?,
        parts.next()?.ok()?,
        parts.next()?.ok()?,
    );
    Some(days_from_civil(y, m, d))
}

/// Every plan `registry` keeps, by day.
fn plans(registry: &Registry) -> Result<BTreeMap<String, String>, String> {
    Ok(registry
        .state(PLANS)?
        .and_then(|text| serde_json::from_slice(text.as_bytes()).ok())
        .unwrap_or_default())
}

impl Host {
    /// The owner's plans of the logical day `day`; none when none are kept.
    ///
    /// # Errors
    /// The registry failed.
    pub fn plan_of(&self, day: &str) -> Result<Option<String>, String> {
        Ok(plans(&lock(&self.registry))?.remove(day))
    }

    /// The tool [`DAY_PLAN`] at `now`: with `text` keeps the plans of `day` and drops those of
    /// past days, without it reads them. Answers the day, its text and the time of the morning
    /// summary that will carry it, null when none will.
    ///
    /// # Errors
    /// `invalid` for a day that is not one from today to [`MAX_AHEAD`] days ahead or a text over
    /// [`MAX_PLAN`] characters, `internal` when the registry fails.
    pub fn agent_plan(&self, args: &Map<String, Value>, now: i64) -> Result<Value, Refusal> {
        let internal = |e: String| refusal(RefusalCode::Internal, e);
        let today = self.day_of(now);
        let day = args.get("day").and_then(Value::as_str).unwrap_or_default();
        let ahead = day_count(day)
            .zip(day_count(&today))
            .map(|(day, today)| day - today);
        if !ahead.is_some_and(|n| (0..=MAX_AHEAD).contains(&n)) {
            return Err(invalid(format!(
                "day must be a day YYYY-MM-DD from today, {today}, to {MAX_AHEAD} days ahead"
            )));
        }
        let text = match args.get("text") {
            None | Some(Value::Null) => self.plan_of(day).map_err(internal)?,
            Some(Value::String(text)) => {
                let text = text.trim();
                if text.chars().count() > MAX_PLAN {
                    return Err(invalid(format!(
                        "text must be at most {MAX_PLAN} characters"
                    )));
                }
                // One lock over the read and the write: another session's plan is not lost.
                let registry = lock(&self.registry);
                let mut plans = plans(&registry).map_err(internal)?;
                plans.retain(|kept, _| *kept >= today);
                if text.is_empty() {
                    plans.remove(day);
                } else {
                    plans.insert(day.to_owned(), text.to_owned());
                }
                registry
                    .set_state(PLANS, &json!(plans).to_string())
                    .map_err(internal)?;
                plans.remove(day)
            }
            Some(_) => return Err(invalid("text must be a string")),
        };
        Ok(json!({
            "day": day,
            "text": text,
            "morning_summary_at": self.morning_to_come(day),
        }))
    }
}
