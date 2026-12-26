//! The install's wall time beside the Unix times of an answer: the browser shows that text and
//! converts no epoch (ADR-0130 section 4).

use serde_json::{Value, json};

/// The whole seconds of a Unix time, a fraction rounded down, also before 1970.
#[allow(clippy::cast_possible_truncation)] // a finite time within the bounds checked first
pub fn int(value: &Value) -> Option<i64> {
    value
        .as_f64()
        .filter(|f| f.is_finite() && f.abs() < 1e15)
        .map(|f| f.floor() as i64)
}

/// Gives `value`, at any depth, the text `local` makes of each time field named in `names`, beside
/// it: `<x>_local` for `<x>_at`, `<name>_local` for any other name. An absent time gets none.
pub fn with_local(value: &mut Value, names: &[&str], local: &dyn Fn(i64) -> String) {
    match value {
        Value::Object(fields) => {
            for name in names {
                if let Some(at) = fields.get(*name).and_then(int) {
                    let stem = name.strip_suffix("_at").unwrap_or(name);
                    fields.insert(format!("{stem}_local"), json!(local(at)));
                }
            }
            for field in fields.values_mut() {
                with_local(field, names, local);
            }
        }
        Value::Array(items) => {
            for item in items {
                with_local(item, names, local);
            }
        }
        _ => {}
    }
}
