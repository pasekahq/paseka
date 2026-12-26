//! The values of food (ADR-0133 section 4): the seven required nutrients, each always a number
//! (a best guess marked an estimate when not known; the owner, 2026-12-01), and the optional ones;
//! totals where no item is zero and a legacy `null` is never counted as zero, and the state of a
//! total against its target.

use std::collections::{BTreeMap, BTreeSet};

use serde_json::{Value, json};

/// The seven values every item carries, each a number (`null` only in rows stored before
/// 2026-12-01).
pub const SEVEN: [&str; 7] = [
    "energy_kcal",
    "protein_g",
    "fat_g",
    "carbs_g",
    "sat_fat_g",
    "free_sugar_g",
    "fibre_g",
];
/// The optional values; absent is unknown.
pub const OPTIONAL: [&str; 2] = ["caffeine_mg", "salt_g"];

/// Values by nutrient: `Some(None)` is a known unknown, a missing key is not given.
pub type Values = BTreeMap<String, Option<f64>>;

/// Whether `key` is a nutrient.
pub fn is_nutrient(key: &str) -> bool {
    SEVEN.contains(&key) || OPTIONAL.contains(&key)
}

/// The unit of a nutrient key.
pub fn unit_of(key: &str) -> &'static str {
    if key.ends_with("_kcal") {
        "kcal"
    } else if key.ends_with("_mg") {
        "mg"
    } else if key.ends_with("_share") {
        "%"
    } else {
        "g"
    }
}

/// Checks the keys and numbers of `values`: nutrients only, finite and not negative.
///
/// # Errors
/// The first offending key, as one line.
pub fn check(values: &Values, what: &str) -> Result<(), String> {
    for (key, value) in values {
        if !is_nutrient(key) {
            return Err(format!("{what}: {key} is not a nutrient"));
        }
        if let Some(v) = value
            && !(v.is_finite() && *v >= 0.0)
        {
            return Err(format!("{what}: {key} must be a number of 0 or more"));
        }
    }
    Ok(())
}

/// The seven keys missing from `values` or given as `null`: every one needs a number, a best
/// guess marked an estimate when it is not known (the owner, 2026-12-01).
pub fn missing(values: &Values) -> Vec<&'static str> {
    SEVEN
        .iter()
        .copied()
        .filter(|k| values.get(*k).copied().flatten().is_none())
        .collect()
}

/// `values` scaled by `factor`, unknown kept unknown.
pub fn scaled(values: &Values, factor: f64) -> Values {
    values
        .iter()
        .map(|(k, v)| (k.clone(), v.map(|x| round(x * factor))))
        .collect()
}

/// `x` rounded to two decimals, so stored and answered numbers do not carry float noise.
pub fn round(x: f64) -> f64 {
    (x * 100.0).round() / 100.0
}

/// One total: the sum of the known values, whether every item knew it, whether any was an
/// estimate.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Total {
    /// The sum of the known values; none when no item knew it.
    pub value: Option<f64>,
    /// Whether every item knew it.
    pub complete: bool,
    /// Whether any summed value was an estimate.
    pub estimated: bool,
}

impl Total {
    /// Whether the value is only the known part of the sum: some item lacks it.
    pub fn is_partial(&self) -> bool {
        self.value.is_some() && !self.complete
    }
}

/// Totals of every nutrient over items given as `(values, estimates)`: an item missing one makes
/// it incomplete, and one no item knows has no value. Over no item [`SEVEN`] are 0, an empty day
/// ate nothing, and [`OPTIONAL`] have no total.
pub fn totals<'a>(
    items: impl IntoIterator<Item = (&'a Values, &'a BTreeSet<String>)>,
) -> BTreeMap<String, Total> {
    let items: Vec<(&Values, &BTreeSet<String>)> = items.into_iter().collect();
    let mut keys: BTreeSet<String> = SEVEN.iter().map(|k| (*k).to_owned()).collect();
    if !items.is_empty() {
        keys.extend(OPTIONAL.iter().map(|k| (*k).to_owned()));
    }
    let mut out = BTreeMap::new();
    for key in keys {
        let mut total = Total {
            value: items.is_empty().then_some(0.0),
            complete: true,
            estimated: false,
        };
        for (values, estimates) in &items {
            match values.get(&key).copied().flatten() {
                Some(v) => {
                    total.value = Some(round(total.value.unwrap_or(0.0) + v));
                    total.estimated |= estimates.contains(&key);
                }
                None => total.complete = false,
            }
        }
        out.insert(key, total);
    }
    out
}

/// The JSON of totals: `{key: {value, complete, estimated}}`.
pub fn totals_json(totals: &BTreeMap<String, Total>) -> Value {
    let map: serde_json::Map<String, Value> = totals
        .iter()
        .map(|(k, t)| {
            (
                k.clone(),
                json!({"value": t.value, "complete": t.complete, "estimated": t.estimated}),
            )
        })
        .collect();
    Value::Object(map)
}

/// A target: a lower and an upper bound, either may be absent.
#[derive(Debug, Clone, Copy, PartialEq, Default)]
pub struct Target {
    /// The lower bound.
    pub min: Option<f64>,
    /// The upper bound.
    pub max: Option<f64>,
}

impl Target {
    /// Whether it bounds nothing.
    pub fn is_none(&self) -> bool {
        self.min.is_none() && self.max.is_none()
    }
}

/// The state of `value` (complete or not) against `target`: `met`, `over`, `under` or `unknown`.
/// An incomplete total is `over` only when its known part is already over, else `unknown`.
pub fn state(value: Option<f64>, complete: bool, target: Target) -> &'static str {
    let Some(v) = value else {
        return "unknown";
    };
    if target.is_none() {
        return "unknown";
    }
    if target.max.is_some_and(|max| v > max) {
        return "over";
    }
    if !complete {
        return "unknown";
    }
    if target.min.is_some_and(|min| v < min) {
        return "under";
    }
    "met"
}

/// A C12 `Stat` as JSON.
pub fn stat(value: Option<f64>, complete: bool, target: Target, unit: &str) -> Value {
    let target_json = if target.is_none() {
        Value::Null
    } else {
        let mut t = serde_json::Map::new();
        if let Some(min) = target.min {
            t.insert("min".to_owned(), json!(min));
        }
        if let Some(max) = target.max {
            t.insert("max".to_owned(), json!(max));
        }
        Value::Object(t)
    };
    json!({
        "value": value,
        "target": target_json,
        "state": state(value, complete, target),
        "unit": unit,
        "complete": complete,
    })
}

/// The share of energy (percent) of `grams` of a nutrient of `kcal_per_g`; none unless both
/// totals are complete; 0 when there is no energy (an empty day).
pub fn share(nutrient: &Total, kcal_per_g: f64, energy: &Total) -> Option<f64> {
    match (nutrient.value, energy.value) {
        (Some(g), Some(e)) if nutrient.complete && energy.complete => Some(if e > 0.0 {
            round(g * kcal_per_g / e * 100.0)
        } else {
            0.0
        }),
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn values(pairs: &[(&str, Option<f64>)]) -> Values {
        pairs.iter().map(|(k, v)| ((*k).to_owned(), *v)).collect()
    }

    #[test]
    fn unknown_is_never_summed_as_zero() {
        let a = values(&[("energy_kcal", Some(100.0)), ("protein_g", None)]);
        let b = values(&[("energy_kcal", Some(50.5)), ("protein_g", Some(10.0))]);
        let none = BTreeSet::new();
        let t = totals([(&a, &none), (&b, &none)]);
        assert_eq!(t["energy_kcal"].value, Some(150.5));
        assert!(t["energy_kcal"].complete);
        assert_eq!(t["protein_g"].value, Some(10.0));
        assert!(!t["protein_g"].complete);
        assert!(!t["fat_g"].complete);
        assert_eq!(t["fat_g"].value, None, "no item knew it");
    }

    #[test]
    fn an_empty_day_is_zero_not_unknown() {
        let t = totals(std::iter::empty::<(&Values, &BTreeSet<String>)>());
        for key in SEVEN {
            assert_eq!(t[key].value, Some(0.0), "{key}");
            assert!(t[key].complete, "{key}");
        }
        assert!(!t.contains_key("caffeine_mg"));
        assert_eq!(share(&t["free_sugar_g"], 4.0, &t["energy_kcal"]), Some(0.0));
    }

    #[test]
    fn states_against_targets() {
        let range = Target {
            min: Some(1800.0),
            max: Some(2200.0),
        };
        assert_eq!(state(Some(2000.0), true, range), "met");
        assert_eq!(state(Some(1500.0), true, range), "under");
        assert_eq!(state(Some(1500.0), false, range), "unknown");
        assert_eq!(state(Some(2500.0), false, range), "over");
        assert_eq!(state(None, true, range), "unknown");
        assert_eq!(state(Some(1.0), true, Target::default()), "unknown");
    }

    #[test]
    fn checks_refuse_negative_and_foreign_keys() {
        assert!(check(&values(&[("energy_kcal", Some(-1.0))]), "item 1").is_err());
        assert!(check(&values(&[("vitamin_c", Some(1.0))]), "item 1").is_err());
        assert!(check(&values(&[("fibre_g", None)]), "item 1").is_ok());
        assert_eq!(missing(&values(&[("energy_kcal", Some(1.0))])).len(), 6);
        assert_eq!(
            missing(&values(&[("energy_kcal", Some(1.0)), ("fibre_g", None)])).len(),
            6,
            "null is not a value"
        );
    }
}
