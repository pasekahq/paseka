//! The core's data layer as the weight and sleep tools reach it (ADR-0167 sections 6 and 7): its
//! records read page by page with the host's `data_query`, the owner's hand ids, and how a path
//! is named to the owner.

use rusqlite::Connection;
use serde_json::{Value, json};

use paseka_contracts::generated::c12::{DataQueryResult, DataRecord};

use crate::tools::{Calls, Ctx, Fail, capital, internal, invalid};

/// The `source` of the owner's entries by hand.
pub const HAND: &str = "hand";
/// The host's tool that reads the layer.
pub const QUERY: &str = "data_query";
/// The host's tool by which the owner corrects a record of the layer.
pub const CORRECT: &str = "data_correct";
/// The most characters of the owner's words a hand entry keeps.
pub const MAX_WORDS: usize = 2_000;
/// The most records one `data_query` page holds.
const QUERY_LIMIT: u64 = 500;

/// The live records of type `ty` whose `day` is in `from..=to`, every page, in the layer's order.
///
/// # Errors
/// The refusal of `data_query`, or an answer that is not a `DataQueryResult`.
pub fn between(
    host: &mut Calls<'_>,
    ty: &str,
    from: &str,
    to: &str,
) -> Result<Vec<DataRecord>, Fail> {
    let mut out = Vec::new();
    let mut after = None;
    loop {
        let mut args = json!({"type": ty, "from": from, "to": to, "limit": QUERY_LIMIT});
        if let Some(after) = after {
            args["after"] = json!(after);
        }
        let page: DataQueryResult = serde_json::from_value(host(QUERY, args)?)
            .map_err(|e| internal(format!("{QUERY}: {e}")))?;
        out.extend(page.records);
        match page.next {
            Some(next) => after = Some(next),
            None => break,
        }
    }
    Ok(out)
}

/// The live record `id` of type `ty`, none when the layer has no such live record.
///
/// # Errors
/// The refusal of `data_query`, or an answer that is not a `DataQueryResult`.
pub fn by_id(host: &mut Calls<'_>, ty: &str, id: u64) -> Result<Option<DataRecord>, Fail> {
    let page: DataQueryResult =
        serde_json::from_value(host(QUERY, json!({"type": ty, "ids": [id], "limit": 1}))?)
            .map_err(|e| internal(format!("{QUERY}: {e}")))?;
    Ok(page.records.into_iter().next())
}

/// A record id the owner gave as a number or digits.
///
/// # Errors
/// `invalid` naming `what` when it is not a positive whole number.
pub fn record_id(value: &Value, what: &str) -> Result<u64, Fail> {
    match value {
        Value::Number(n) => n.as_u64(),
        Value::String(s) => s.trim().parse::<u64>().ok(),
        _ => None,
    }
    .filter(|id| *id > 0)
    .ok_or_else(|| invalid(format!("id names {what}")))
}

/// Text that is not empty after trimming.
pub fn given(text: Option<&String>) -> Option<&str> {
    text.map(|t| t.trim()).filter(|t| !t.is_empty())
}

/// The owner's words, trimmed and cut to [`MAX_WORDS`] characters; none when empty.
pub fn words_of(text: Option<&String>) -> Option<String> {
    given(text).map(|w| w.chars().take(MAX_WORDS).collect())
}

/// The `source_ref` prefix of this program's entries by hand.
pub const HAND_REF: &str = "activity:hand:";

/// The `source_ref` of a new entry by hand of any type. Its id is random: a counter in this store
/// starts over when the plugin is installed again, while the layer keeps the entries before that.
///
/// # Errors
/// A store error.
pub fn new_hand_ref(conn: &Connection) -> Result<String, Fail> {
    let id: String = conn.query_row("SELECT lower(hex(randomblob(16)))", [], |r| r.get(0))?;
    Ok(format!("{HAND_REF}{id}"))
}

/// A path as the owner reads it: `Garmin, scale`, `Garmin`, `by hand`.
pub fn source_label(source: &str, source_type: Option<&str>, ctx: &Ctx) -> String {
    if source == HAND {
        return ctx.word("by_hand", "by hand").to_owned();
    }
    let kind = match source_type {
        Some("index_scale" | "scale" | "smart_scale") => Some(ctx.word("weight.scale", "scale")),
        Some("manual") => Some(ctx.word("weight.typed", "typed in the app")),
        _ => None,
    };
    let name = capital(source);
    kind.map_or(name.clone(), |k| format!("{name}, {k}"))
}
