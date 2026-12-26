//! The people of the core's goals (ADR-0130 section 4, ADR-0189 section 4): the core keeps raw
//! entity ids, so who they are now, and which ids a person's goals are kept under, comes from the
//! garden at each read.

use std::collections::{BTreeMap, BTreeSet};

use paseka_contracts::generated::c7::PersonNow;
use serde_json::{Value, json};

use crate::host::Refusal;
use crate::who::Garden;

/// The most ids of one `aims_heads`, the host's bound.
pub const MAX_IDS: usize = 200;
/// The most bytes of an id a goal can keep; the host refuses a request that has a longer one.
pub const MAX_ID_BYTES: usize = 200;

/// Gives each of `goals` whose people were looked for `people_now`, those people as they are now;
/// `people`, the ids the core keeps, stays as it is.
///
/// # Errors
/// The garden's refusal; every goal that keeps an id is then without `people_now`.
pub fn with_people(goals: &mut [Value], garden: &mut Garden<'_>) -> Result<(), Refusal> {
    let learned = garden.learn(goals.iter().filter_map(kept_ids).flatten());
    for goal in goals {
        let Some(ids) = kept_ids(goal) else { continue };
        if learned.is_ok() || ids.is_empty() {
            let people = garden.shown(&ids);
            goal["people_now"] = people;
        }
    }
    learned
}

/// The ids of its people `goal` keeps; none when they were never looked for.
fn kept_ids(goal: &Value) -> Option<Vec<&str>> {
    let ids = goal.get("people")?.as_array()?;
    Some(ids.iter().filter_map(Value::as_str).collect())
}

/// Every id a goal of `person`, asked for as `asked`, can be kept under.
pub fn ids_of<'a>(asked: &'a str, person: &'a PersonNow) -> Vec<&'a str> {
    let ids: BTreeSet<&str> = person
        .merged
        .iter()
        .map(String::as_str)
        .chain([asked, person.entity.as_str()])
        .filter(|id| id.len() <= MAX_ID_BYTES)
        .collect();
    ids.into_iter().collect()
}

/// One list of the goals of `lists`, answers of `aims_heads`: each goal once, newest first, `cut`
/// when one of them is.
///
/// # Errors
/// `internal` for an answer that is no list of goals.
pub fn joined(lists: Vec<Value>) -> Result<Value, Refusal> {
    let bad = || Refusal::new("internal", "the plugin host's answer is no list of goals");
    let mut goals = BTreeMap::new();
    let mut cut = false;
    for mut list in lists {
        cut |= list["cut"] == true;
        let Some(Value::Array(some)) = list.get_mut("aims").map(Value::take) else {
            return Err(bad());
        };
        for goal in some {
            let id = goal["id"].as_i64().ok_or_else(bad)?;
            goals.insert(id, goal);
        }
    }
    let newest: Vec<Value> = goals.into_values().rev().collect();
    Ok(json!({"aims": newest, "cut": cut}))
}
