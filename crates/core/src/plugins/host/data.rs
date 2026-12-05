//! The core data types between the packages that write them and those that read them (ADR-0160
//! sections 2 and 3, ADR-0167 sections 2, 5 and 8): the host's event namespace `data`, each record
//! checked against its C12 type, the readers of a type, the types of a writer that are subscribed,
//! and the writers' replay when either side is turned on.

use std::time::Instant;

use paseka_contracts::generated::c12::{
    DataType, EventOut, Op, RequestFace, StepsDay, Weight, Workout,
};
use serde::de::DeserializeOwned;
use serde_json::{Map, Value, json};

use super::{DEADLINE, Host, answer, is_day, shaped};
use crate::plugins::manifest::Package;

/// The prefix of the host's event namespace.
pub const NAMESPACE: &str = "data.";
/// The most records one `data.<type>` event carries.
pub const MAX_RECORDS: usize = 100;
/// The longest `source_ref` an audit line quotes.
const QUOTED_REF: usize = 120;

/// Whether event `name` is in the namespace `data`.
pub fn in_namespace(name: &str) -> bool {
    name.starts_with(NAMESPACE)
}

/// The C12 type of event `name`, none outside the namespace or for a type C12 does not define.
pub fn data_type(name: &str) -> Option<DataType> {
    let rest = name.strip_prefix(NAMESPACE)?;
    serde_json::from_value(Value::String(rest.to_owned())).ok()
}

/// Whether records of `ty` are routed to their readers' tools rather than kept by the core
/// (ADR-0167 section 2).
pub fn delivered(ty: DataType) -> bool {
    match ty {
        DataType::StepsDay | DataType::Workout => true,
        DataType::Weight => false,
    }
}

/// The `(reader, tool)` pairs among the enabled `packages` whose `[[reads]]` of `ty` names a tool.
pub fn readers_among(packages: &[Package], ty: DataType) -> Vec<(String, String)> {
    packages
        .iter()
        .flat_map(|p| {
            p.reads()
                .iter()
                .filter(move |r| r.r#type == ty)
                .filter_map(move |r| Some((p.name().to_owned(), r.tool.clone()?)))
        })
        .collect()
}

/// Whether `text` is a snake case key of at most `max` bytes: `^[a-z][a-z0-9_]{0,max-1}$`.
fn is_key(text: &str, max: usize) -> bool {
    let b = text.as_bytes();
    b.first().is_some_and(u8::is_ascii_lowercase)
        && b.len() <= max
        && b.iter()
            .all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || *c == b'_')
}

/// Whether `text` is C12's `SourceRef` of the connector `emitter`.
fn is_source_ref(text: &str, emitter: &str) -> bool {
    let mut parts = text.splitn(3, ':');
    let (Some(connector), Some(what), Some(id)) = (parts.next(), parts.next(), parts.next()) else {
        return false;
    };
    connector == emitter
        && is_key(what, 32)
        && (1..=64).contains(&id.len())
        && id
            .bytes()
            .all(|c| c.is_ascii_alphanumeric() || matches!(c, b'.' | b'_' | b'-'))
}

/// Whether `text` is RFC 3339 with seconds and its offset.
fn is_instant(text: &str) -> bool {
    let Some(rest) = text
        .get(..19)
        .filter(|head| shaped(head, "9999-99-99T99:99:99"))
        .map(|_| &text[19..])
    else {
        return false;
    };
    let rest = match rest.strip_prefix('.') {
        Some(fraction) => {
            let digits = fraction.bytes().take_while(u8::is_ascii_digit).count();
            if !(1..=9).contains(&digits) {
                return false;
            }
            &fraction[digits..]
        }
        None => rest,
    };
    rest == "Z" || shaped(rest, "+99:99") || shaped(rest, "-99:99")
}

/// `record` as `T`, or why not in words that name a field and never a value.
fn typed<T: DeserializeOwned>(record: &Value, ty: DataType) -> Result<T, String> {
    serde_json::from_value(record.clone()).map_err(|e| {
        let message = e.to_string();
        // A type error quotes the value; a missing or unknown field names only the field.
        if message.starts_with("missing field") || message.starts_with("unknown field") {
            message
        } else {
            format!("not a {} record: a field has the wrong type", ty.as_str())
        }
    })
}

/// Checks one record of `ty` from `emitter` against its C12 type; the reason names a field, not
/// its value.
fn check_record(ty: DataType, emitter: &str, record: &Value) -> Result<(), String> {
    let (source_ref, day) = match ty {
        DataType::StepsDay => {
            let r: StepsDay = typed(record, ty)?;
            (r.source_ref, r.day)
        }
        DataType::Workout => {
            let r: Workout = typed(record, ty)?;
            if !is_key(&r.sport, 64) {
                return Err("sport is not a snake case key".to_owned());
            }
            if !(1..=64).contains(&r.source_type.chars().count()) {
                return Err("source_type is not 1 to 64 characters".to_owned());
            }
            if r.title
                .as_ref()
                .is_some_and(|t| !(1..=200).contains(&t.chars().count()))
            {
                return Err("title is not 1 to 200 characters".to_owned());
            }
            if !is_instant(&r.start) {
                return Err("start is not RFC 3339 with its offset".to_owned());
            }
            if !shaped(&r.start_local, "9999-99-99 99:99") {
                return Err("start_local is not YYYY-MM-DD HH:MM".to_owned());
            }
            if r.avg_hr == Some(0) {
                return Err("avg_hr is 0".to_owned());
            }
            (r.source_ref, r.day)
        }
        DataType::Weight => {
            let r: Weight = typed(record, ty)?;
            if !is_instant(&r.at) {
                return Err("at is not RFC 3339 with its offset".to_owned());
            }
            if !shaped(&r.at_local, "9999-99-99 99:99") {
                return Err("at_local is not YYYY-MM-DD HH:MM".to_owned());
            }
            if r.weight_g == 0 {
                return Err("weight_g is 0".to_owned());
            }
            if r.source_type.as_ref().is_some_and(|t| !is_key(t, 64)) {
                return Err("source_type is not a snake case key".to_owned());
            }
            (r.source_ref, r.day)
        }
    };
    if !is_source_ref(&source_ref, emitter) {
        return Err(format!("source_ref is not {emitter}:<what>:<id>"));
    }
    if !is_day(&day) {
        return Err("day is not YYYY-MM-DD".to_owned());
    }
    Ok(())
}

/// The `source_ref` of a record as an audit line quotes it.
fn quoted_ref(record: &Value) -> String {
    match record.get("source_ref").and_then(Value::as_str) {
        Some(text) => format!("{:?}", text.chars().take(QUOTED_REF).collect::<String>()),
        None => "without source_ref".to_owned(),
    }
}

impl Host {
    /// The outbox payload of `event`, a `data.<type>` event of `package`, with only its valid
    /// records; none when the event is dropped. Each drop is an audit line of the emitter naming
    /// the type and the record's `source_ref`.
    pub(super) fn data_payload(&self, package: &Package, event: &EventOut) -> Option<String> {
        let emitter = package.name();
        let name = &event.name;
        let Some(ty) = data_type(name) else {
            self.audit(
                emitter,
                &format!("dropped event {name}: C12 defines no such data type"),
            );
            return None;
        };
        if !package.writes().iter().any(|w| w.r#type == ty) {
            self.audit(
                emitter,
                &format!(
                    "dropped event {name}: {emitter} does not write {}",
                    ty.as_str()
                ),
            );
            return None;
        }
        let records = match event.payload.get("records") {
            Some(Value::Array(records)) if (1..=MAX_RECORDS).contains(&records.len()) => records,
            _ => {
                self.audit(
                    emitter,
                    &format!("dropped event {name}: its payload is not 1 to {MAX_RECORDS} records"),
                );
                return None;
            }
        };
        let mut kept = Vec::with_capacity(records.len());
        for record in records {
            match check_record(ty, emitter, record) {
                Ok(()) => kept.push(record.clone()),
                Err(why) => self.audit(
                    emitter,
                    &format!(
                        "dropped a {} record {} of {emitter}: {why}",
                        ty.as_str(),
                        quoted_ref(record)
                    ),
                ),
            }
        }
        (!kept.is_empty()).then(|| json!({ "records": kept }).to_string())
    }

    /// The `Request.subscribed` of a run of `package`: those of the types it writes that an enabled
    /// package reads, in manifest order; none for a package that writes none.
    pub(super) fn subscribed(&self, package: &Package) -> Option<Vec<DataType>> {
        if package.writes().is_empty() {
            return None;
        }
        let enabled = self.enabled_packages();
        let read = |ty: DataType| {
            enabled
                .iter()
                .any(|p| p.reads().iter().any(|r| r.r#type == ty))
        };
        Some(
            package
                .writes()
                .iter()
                .map(|w| w.r#type)
                .filter(|ty| read(*ty))
                .collect(),
        )
    }

    /// Calls with face `host` and `{type}` each enabled writer's replay of a type `package` reads
    /// with a tool, and `package`'s own replay of a type it writes that an enabled package reads
    /// with a tool; a failure is an audit line of the writer and stops nothing.
    pub(super) fn replay_for(&self, package: &Package, lang: &str) {
        let enabled = self.enabled_packages();
        let mut calls: Vec<(&Package, String, DataType)> = Vec::new();
        for read in package.reads().iter().filter(|r| r.tool.is_some()) {
            for writer in &enabled {
                let replay = writer
                    .writes()
                    .iter()
                    .find(|w| w.r#type == read.r#type)
                    .and_then(|w| w.replay.clone());
                if let Some(replay) = replay {
                    calls.push((writer, replay, read.r#type));
                }
            }
        }
        for written in package.writes() {
            if let Some(replay) = &written.replay
                && !readers_among(&enabled, written.r#type).is_empty()
            {
                calls.push((package, replay.clone(), written.r#type));
            }
        }
        for (writer, tool, ty) in calls {
            let mut args = Map::new();
            args.insert("type".to_owned(), Value::from(ty.as_str()));
            let outcome = self
                .invoke(
                    writer,
                    Op::Call,
                    Some(&tool),
                    args,
                    RequestFace::Host,
                    None,
                    None,
                    lang,
                    Instant::now() + DEADLINE,
                )
                .and_then(answer);
            let what = match outcome {
                Ok(_) => format!("replay of {} for {}", ty.as_str(), package.name()),
                Err(r) => format!(
                    "replay of {} for {} failed: {}",
                    ty.as_str(),
                    package.name(),
                    r.message
                ),
            };
            self.audit(writer.name(), &what);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn event_names_of_the_namespace() {
        assert_eq!(data_type("data.workout"), Some(DataType::Workout));
        assert_eq!(data_type("data.steps_day"), Some(DataType::StepsDay));
        assert_eq!(data_type("data.weight"), Some(DataType::Weight));
        assert_eq!(data_type("data.sleep"), None);
        assert_eq!(data_type("garmin.day_synced"), None);
        assert!(in_namespace("data.sleep") && !in_namespace("database.saved"));
    }

    #[test]
    fn source_refs_belong_to_their_connector() {
        assert!(is_source_ref("watch:activity:90311", "watch"));
        assert!(is_source_ref("watch:steps:2026-01-14", "watch"));
        assert!(!is_source_ref("other:steps:2026-01-14", "watch"));
        assert!(!is_source_ref("watch:steps", "watch"));
        assert!(!is_source_ref("watch:Steps:1", "watch"));
        assert!(!is_source_ref("watch:steps:a b", "watch"));
        assert!(!is_source_ref("watch:steps:a:b", "watch"));
    }

    #[test]
    fn instants_carry_their_offset() {
        for good in [
            "2026-01-14T07:05:00+03:00",
            "2026-01-14T07:05:00Z",
            "2026-01-14T07:05:00.250-05:00",
        ] {
            assert!(is_instant(good), "{good}");
        }
        for bad in [
            "2026-01-14T07:05:00",
            "2026-01-14 07:05:00Z",
            "2026-01-14T07:05:00.+03:00",
            "2026-01-14T07:05Z",
            "",
        ] {
            assert!(!is_instant(bad), "{bad}");
        }
    }

    #[test]
    fn a_record_is_refused_naming_a_field_and_never_a_value() {
        let run = json!({
            "source_ref": "watch:activity:1", "sport": "running", "source_type": "running",
            "start": "2026-01-14T07:05:00+03:00", "start_local": "2026-01-14 07:05",
            "day": "2026-01-14", "duration_s": 1800
        });
        assert_eq!(check_record(DataType::Workout, "watch", &run), Ok(()));
        let mut wrong = run.clone();
        wrong["duration_s"] = json!("secret words");
        let why = check_record(DataType::Workout, "watch", &wrong).unwrap_err();
        assert!(!why.contains("secret"), "{why}");
        let mut missing = run.clone();
        missing.as_object_mut().unwrap().remove("source_ref");
        let why = check_record(DataType::Workout, "watch", &missing).unwrap_err();
        assert!(why.contains("source_ref"), "{why}");
        let mut sport = run;
        sport["sport"] = json!("TrailRun");
        let why = check_record(DataType::Workout, "watch", &sport).unwrap_err();
        assert!(why.starts_with("sport"), "{why}");
    }

    #[test]
    fn a_weight_carries_its_offset_and_whole_grams() {
        let weigh = json!({
            "source_ref": "scale:weight:41", "at": "2026-01-14T07:12:30+02:00",
            "at_local": "2026-01-14 07:12", "day": "2026-01-14", "weight_g": 78450,
            "source_type": "index_scale"
        });
        assert_eq!(check_record(DataType::Weight, "scale", &weigh), Ok(()));
        let mut local = weigh.clone();
        local["at"] = json!("2026-01-14T07:12:30");
        let why = check_record(DataType::Weight, "scale", &local).unwrap_err();
        assert!(why.starts_with("at "), "{why}");
        let mut zero = weigh.clone();
        zero["weight_g"] = json!(0);
        assert!(check_record(DataType::Weight, "scale", &zero).is_err());
        let mut grams = weigh.clone();
        grams["weight_g"] = json!(78450.5);
        assert!(check_record(DataType::Weight, "scale", &grams).is_err());
        let mut kind = weigh.clone();
        kind["source_type"] = json!("INDEX SCALE");
        let why = check_record(DataType::Weight, "scale", &kind).unwrap_err();
        assert!(why.starts_with("source_type"), "{why}");
        assert!(check_record(DataType::Weight, "other", &weigh).is_err());
    }
}
