//! The core's settings and its one evening summary (ADR-0139): the owner's `summary_time`, kept
//! in the registry's `core_state`, and once per logical day at that time one `evening_summary`
//! event in the owner inbox with the block of every enabled plugin that has an `[evening]`.

use std::path::Path;
use std::time::{Duration, Instant};

use paseka_contracts::generated::c1::{EventTrust, Kind};
use paseka_contracts::generated::c12::{
    Op, Refusal, RefusalCode, RequestFace, SettingEntry, SettingType,
};
use serde_json::{Map, Value, json};

use super::{DEADLINE, Host, answer, lock, parse_hhmm, refusal};
use crate::inbox;
use crate::plugins::manifest::text_in;

/// The core setting of the evening summary's time; empty turns the summary off.
pub const SUMMARY_TIME: &str = "summary_time";
/// Its default: off, so turning a plugin on sends nothing unasked (as the plugins' own times,
/// ADR-0129 amendment of 2026-11-30).
pub const DEFAULT_SUMMARY_TIME: &str = "";
/// The `core_state` key holding `summary_time` once the owner set it.
const SUMMARY_TIME_STATE: &str = "setting.summary_time";
/// The `core_state` key of the last logical day the summary was handled for.
const LAST_SUMMARY: &str = "last_summary_day";
/// A summary later than this many seconds after its time (the host was down) is skipped.
const LATE: i64 = 3 * 3_600;
/// Seconds before a failed publish is tried again.
const RETRY: i64 = 60;
/// The most bytes of the event's payload: C1's 65536 with room to spare.
const MAX_PAYLOAD: usize = 60_000;
/// The prefix of the event's id, before the logical day.
pub const EVENT_PREFIX: &str = "core:evening:";

impl Host {
    /// The owner's `summary_time`: what they set, else [`DEFAULT_SUMMARY_TIME`]; empty is off.
    pub fn summary_time(&self) -> String {
        lock(&self.registry)
            .state(SUMMARY_TIME_STATE)
            .ok()
            .flatten()
            .unwrap_or_else(|| DEFAULT_SUMMARY_TIME.to_owned())
    }

    /// The core's own settings in `lang`: the evening summary's time.
    pub fn core_settings(&self, lang: &str) -> Vec<SettingEntry> {
        let label = if lang == "ru" {
            "Вечерняя сводка в (пусто — не присылать)"
        } else {
            "Evening summary at (off when empty)"
        };
        vec![SettingEntry {
            key: SUMMARY_TIME.to_owned(),
            r#type: SettingType::Time,
            value: self.summary_time(),
            default: DEFAULT_SUMMARY_TIME.to_owned(),
            label: label.to_owned(),
            dated: false,
            valid_from: None,
            options: None,
            option_labels: None,
            unit: None,
        }]
    }

    /// Sets the core setting `key` to `value` and answers it; the daemon's loop wakes to the
    /// new time.
    ///
    /// # Errors
    /// `not_found` for another key, `invalid` for a value that is not `HH:MM` or empty.
    pub fn set_core_setting(
        &self,
        key: &str,
        value: &str,
        lang: &str,
    ) -> Result<SettingEntry, Refusal> {
        if key != SUMMARY_TIME {
            return Err(refusal(
                RefusalCode::NotFound,
                format!("the core has no setting {key}"),
            ));
        }
        if !value.is_empty() && parse_hhmm(value).is_none() {
            return Err(refusal(
                RefusalCode::Invalid,
                format!("{key} must be HH:MM or empty"),
            ));
        }
        lock(&self.registry)
            .set_state(SUMMARY_TIME_STATE, value)
            .map_err(|e| refusal(RefusalCode::Internal, e))?;
        self.audit("core", &format!("setting {key} = {value:?}"));
        self.notify();
        self.core_settings(lang)
            .into_iter()
            .find(|s| s.key == key)
            .ok_or_else(|| refusal(RefusalCode::Internal, "the setting vanished"))
    }

    /// The Unix time of `summary_time` in the logical day of `now`; none when it is off.
    pub fn summary_at(&self, now: i64) -> Option<i64> {
        let minutes = i64::from(parse_hhmm(&self.summary_time())?);
        let begin = self.next_boundary(now) - 86_400;
        let start = i64::from(self.settings.day_start);
        Some(begin + (minutes - start).rem_euclid(1_440) * 60)
    }

    /// Sends the evening summary of the logical day of `now` when its time has come and it was
    /// not handled yet, and answers when to look again: none while the summary is off or no
    /// inbox is configured. Missed by more than three hours (the host was down), the day is
    /// skipped; a failed publish is tried again a minute later.
    pub fn evening(&self, now: i64) -> Option<i64> {
        let (root, socket) = self.settings.inbox.clone()?;
        let at = self.summary_at(now)?;
        let day = self.day_of(now);
        let tomorrow = self.summary_at(self.next_boundary(now) + 60)?;
        let last = lock(&self.registry).state(LAST_SUMMARY).ok().flatten();
        if last.as_deref().is_some_and(|l| l >= day.as_str()) {
            return Some(tomorrow);
        }
        if now < at {
            return Some(at);
        }
        if now - at > LATE {
            self.audit(
                "core",
                &format!("evening summary of {day} skipped: missed its time"),
            );
            self.summary_done(&day);
            return Some(tomorrow);
        }
        match self.publish_evening(&root, &socket, &day) {
            Ok(Some(id)) => {
                self.audit(
                    "core",
                    &format!("evening summary of {day} published as {id}"),
                );
                self.summary_done(&day);
                Some(tomorrow)
            }
            Ok(None) => {
                self.summary_done(&day);
                Some(tomorrow)
            }
            Err(e) => {
                eprintln!("paseka-plugins: evening summary of {day}: {e}");
                Some(now + RETRY)
            }
        }
    }

    fn summary_done(&self, day: &str) {
        if let Err(e) = lock(&self.registry).set_state(LAST_SUMMARY, day) {
            eprintln!("paseka-plugins: {e}");
        }
    }

    /// The blocks of the evening summary of `day`: one per enabled plugin with an `[evening]`,
    /// in name order, each its title, its `text` and its read tool's result or the refusal.
    pub fn evening_blocks(&self, day: &str) -> Vec<Value> {
        let lang = self.lang().to_owned();
        let mut blocks = Vec::new();
        for package in self.packages() {
            let Some(evening) = package.manifest.evening.clone() else {
                continue;
            };
            if !self.enabled(package.name()) {
                continue;
            }
            let mut block = Map::new();
            block.insert("plugin".into(), json!(package.name()));
            block.insert(
                "title".into(),
                json!(text_in(&package.manifest.title, &lang)),
            );
            if let Some(text) = &evening.text {
                block.insert("text".into(), json!(text_in(text, &lang)));
            }
            let mut args = Map::new();
            args.insert("day".into(), json!(day));
            let result = self
                .invoke(
                    &package,
                    Op::Call,
                    Some(evening.tool.as_str()),
                    args,
                    RequestFace::Host,
                    None,
                    None,
                    &lang,
                    Instant::now() + DEADLINE,
                )
                .and_then(answer);
            match result {
                Ok(value) => block.insert("result".into(), value),
                Err(refused) => block.insert("unavailable".into(), json!(refused.message)),
            };
            blocks.push(Value::Object(block));
        }
        blocks
    }

    /// The payload of the evening summary of `day` with `blocks`, each block's result dropped
    /// (largest first) while the text is over [`MAX_PAYLOAD`].
    pub fn evening_payload(&self, day: &str, mut blocks: Vec<Value>) -> String {
        loop {
            let payload = json!({
                "source": "core",
                "summary": "evening",
                "day": day,
                "lang": self.lang(),
                "blocks": blocks,
            })
            .to_string();
            if payload.len() <= MAX_PAYLOAD {
                return payload;
            }
            let largest = blocks
                .iter_mut()
                .filter(|b| b.get("result").is_some())
                .max_by_key(|b| b["result"].to_string().len());
            let Some(Value::Object(block)) = largest else {
                return payload.chars().take(MAX_PAYLOAD / 4).collect();
            };
            block.remove("result");
            block.insert("unavailable".into(), json!("too long for the summary"));
        }
    }

    /// Publishes the summary of `day` to the inbox at `socket`, signed with the key of `root`,
    /// and answers its event id; none when no enabled plugin has a block. An id the inbox
    /// already holds (a retry after a lost answer) counts as published.
    fn publish_evening(
        &self,
        root: &Path,
        socket: &Path,
        day: &str,
    ) -> Result<Option<String>, String> {
        let blocks = self.evening_blocks(day);
        if blocks.is_empty() {
            return Ok(None);
        }
        let id = format!("{EVENT_PREFIX}{day}");
        let mut packet = Map::new();
        packet.insert("version".into(), json!(1));
        packet.insert("kind".into(), json!(Kind::EveningSummary.as_str()));
        packet.insert("id".into(), json!(id));
        packet.insert("payload".into(), json!(self.evening_payload(day, blocks)));
        // The time the summary was built, which may differ from the `now` it is due at.
        packet.insert("source_ts".into(), json!(super::now().max(0)));
        packet.insert(
            "trust".into(),
            json!(EventTrust::UntrustedSourceData.as_str()),
        );
        let signed = inbox::signed_packet(root, packet).map_err(|e| e.to_string())?;
        let body = serde_json::to_vec(&json!({ "packet": signed })).map_err(|e| e.to_string())?;
        let uid = inbox::own_uid().map_err(|e| e.to_string())?;
        let (status, answer) = crate::c6::exchange(
            socket,
            "POST /v1/publish",
            Some(&body),
            (Duration::from_secs(5), Duration::from_secs(30)),
            Some(uid),
        )
        .map_err(|e| format!("{}: {e}", socket.display()))?;
        match status {
            200 | 409 => Ok(Some(id)),
            _ => Err(format!("the inbox answered {status}: {answer}")),
        }
    }
}
