//! The core's settings and its one evening summary (ADR-0139, ADR-0177 section 1): the owner's
//! `summary_time`, kept in the registry's `core_state`, and once per logical day at that time one
//! `evening_summary` event in the owner inbox with the block of every enabled plugin whose
//! `evening = true` schedule's run gave a `notify`. With the owner's [`SUMMARY_STYLE`]
//! [`STYLE_ASSISTANT`] (ADR-0203) the event asks the assistant to write the summary itself from
//! the day: it goes without a block too, and says when the day began and which numbers of a block
//! no record stands behind.

use std::path::Path;
use std::time::Instant;

use paseka_contracts::generated::c1::Kind;
use paseka_contracts::generated::c12::{Op, RequestFace};
use serde_json::{Map, Value, json};

use super::notify::{MAX_REF, MAX_TEXT};
use super::{DEADLINE, Host, NOTIFY, answer, lock, parse_hhmm};
use crate::inbox::publish_event;
use crate::plugins::manifest::text_in;
use crate::status::utc;

/// The core setting of the evening summary's time; empty turns the summary off.
pub const SUMMARY_TIME: &str = "summary_time";
/// Its default: off, so turning a plugin on sends nothing unasked (as the plugins' own times,
/// ADR-0129 amendment of 2026-11-30).
pub const DEFAULT_SUMMARY_TIME: &str = "";
/// The core setting of who writes the summary (ADR-0203).
pub const SUMMARY_STYLE: &str = "summary_style";
/// Its default: the blocks in order, each a line. An install changes only when its owner says so.
pub const STYLE_BRIEF: &str = "brief";
/// The assistant writes the summary from the day and asks about what was not logged.
pub const STYLE_ASSISTANT: &str = "assistant";
/// The most names of a block's `no_records`, and the most characters of one (C12 `NotifyPayload`).
const MAX_NO_RECORDS: (usize, usize) = (16, 64);
/// The `core_state` key of the last logical day the summary was handled for.
const LAST_SUMMARY: &str = "last_summary_day";
/// A summary later than this many seconds after its time (the host was down) is skipped.
pub(super) const LATE: i64 = 3 * 3_600;
/// Seconds before a failed publish is tried again.
const RETRY: i64 = 60;
/// The most bytes of the event's payload: C1's 65536 with room to spare.
pub(super) const MAX_PAYLOAD: usize = 60_000;
/// The prefix of the event's id, before the logical day.
pub const EVENT_PREFIX: &str = "core:evening:";

impl Host {
    /// The owner's `summary_time`: what they set, else [`DEFAULT_SUMMARY_TIME`]; empty is off.
    pub fn summary_time(&self) -> String {
        self.core_value(SUMMARY_TIME)
    }

    /// Whether the owner chose the summary the assistant writes itself (ADR-0203).
    pub fn summary_by_assistant(&self) -> bool {
        self.core_value(SUMMARY_STYLE) == STYLE_ASSISTANT
    }

    /// The Unix time of `summary_time` in the logical day of `now`; none when it is off.
    pub fn summary_at(&self, now: i64) -> Option<i64> {
        self.time_at(&self.summary_time(), now)
    }

    /// The Unix time of the local time `hhmm` in the logical day of `now`; none when `hhmm` is
    /// not `HH:MM`.
    pub(super) fn time_at(&self, hhmm: &str, now: i64) -> Option<i64> {
        let minutes = i64::from(parse_hhmm(hhmm)?);
        let begin = self.next_boundary(now) - 86_400;
        let start = i64::from(self.settings.day_start);
        Some(begin + (minutes - start).rem_euclid(1_440) * 60)
    }

    /// Sends the evening summary of the logical day of `now` when its time has come and it was
    /// not handled yet, and answers when to look again: none while the summary is off or no
    /// inbox is configured. Missed by more than three hours (the host was down), the day is
    /// skipped; a failed publish is tried again a minute later. Those three hours may pass the end
    /// of the day, so the day before is handled first when it was not yet.
    pub fn evening(&self, now: i64) -> Option<i64> {
        let (root, socket) = self.settings.inbox.clone()?;
        let at = self.summary_at(now)?;
        let day = self.day_of(now);
        let tomorrow = self.summary_at(self.next_boundary(now) + 60)?;
        let last = lock(&self.registry).state(LAST_SUMMARY).ok().flatten();
        // Without a record the summary never ran, so it missed nothing.
        let before = self.day_before(now);
        if (last.as_deref()).is_some_and(|l| l < self.day_of(before).as_str())
            && let Some(due) = self.summary_at(before).filter(|due| *due <= now)
            && !self.send_evening(&root, &socket, before, due, now)
        {
            return Some(now + RETRY);
        }
        if last.as_deref().is_some_and(|l| l >= day.as_str()) {
            return Some(tomorrow);
        }
        if now < at {
            return Some(at);
        }
        let done = self.send_evening(&root, &socket, now, at, now);
        Some(if done { tomorrow } else { now + RETRY })
    }

    /// Handles the summary of the logical day of `moment`, due at `at`, at `now`: publishes it, or
    /// skips it with an audit line when it is over [`LATE`]. False when the publish failed and the
    /// day stays open.
    fn send_evening(&self, root: &Path, socket: &Path, moment: i64, at: i64, now: i64) -> bool {
        let day = self.day_of(moment);
        if now - at > LATE {
            self.audit(
                "core",
                &format!("evening summary of {day} skipped: missed its time"),
            );
            self.summary_done(&day);
            return true;
        }
        match self.publish_evening(root, socket, &day, moment) {
            Ok(id) => {
                if let Some(id) = id {
                    self.audit(
                        "core",
                        &format!("evening summary of {day} published as {id}"),
                    );
                }
                self.summary_done(&day);
                true
            }
            Err(e) => {
                eprintln!("paseka-plugins: evening summary of {day}: {e}");
                false
            }
        }
    }

    /// A Unix time in the last hour of the logical day before that of `now`. It steps back by hours:
    /// a day has 23 or 25 of them when the clocks change.
    fn day_before(&self, now: i64) -> i64 {
        let today = self.day_of(now);
        let mut before = now - 3_600;
        while self.day_of(before) == today {
            before -= 3_600;
        }
        before
    }

    /// Marks the day before `now` as handled when the owner turns the summary on: it was off then.
    pub(super) fn summary_turned_on(&self, now: i64) {
        let before = self.day_of(self.day_before(now));
        let last = lock(&self.registry).state(LAST_SUMMARY).ok().flatten();
        if last.is_none_or(|last| last < before) {
            self.summary_done(&before);
        }
    }

    fn summary_done(&self, day: &str) {
        if let Err(e) = lock(&self.registry).set_state(LAST_SUMMARY, day) {
            eprintln!("paseka-plugins: {e}");
        }
    }

    /// The blocks of the evening summary of `day`: one per enabled plugin with an `evening = true`
    /// schedule whose run of its tool for `day` gave a `notify`, in name order, each the plugin,
    /// its title and the first notify's `text` and `ref`, and for the assistant's own summary its
    /// `no_records`. A failed run, with an audit line, or a run with no notify gives no block, and
    /// a second notify is ignored.
    pub fn evening_blocks(&self, day: &str) -> Vec<Value> {
        let lang = self.lang().to_owned();
        let by_assistant = self.summary_by_assistant();
        let mut blocks = Vec::new();
        for package in self.packages() {
            let Some(tool) = package.evening_tool().map(str::to_owned) else {
                continue;
            };
            if !self.enabled(package.name()) {
                continue;
            }
            let mut args = Map::new();
            args.insert("day".into(), json!(day));
            let run = self.invoke(
                &package,
                Op::Call,
                Some(tool.as_str()),
                args,
                RequestFace::Host,
                None,
                None,
                &lang,
                Instant::now() + DEADLINE,
                true,
            );
            let response = match run {
                Ok(response) if response.ok => response,
                failed => {
                    let why = failed.and_then(answer).err().map(|r| r.message);
                    self.audit(
                        package.name(),
                        &format!("evening run of {tool} failed: {}", why.unwrap_or_default()),
                    );
                    continue;
                }
            };
            let notify = response
                .events
                .as_deref()
                .unwrap_or_default()
                .iter()
                .find(|e| e.name == NOTIFY);
            let field = |key: &str| {
                notify
                    .and_then(|n| n.payload.get(key))
                    .and_then(Value::as_str)
                    .map(str::to_owned)
            };
            let Some(text) = field("text") else {
                continue;
            };
            let mut block = Map::new();
            block.insert("plugin".into(), json!(package.name()));
            block.insert(
                "title".into(),
                json!(text_in(&package.manifest.title, &lang)),
            );
            block.insert(
                "text".into(),
                json!(text.chars().take(MAX_TEXT).collect::<String>()),
            );
            if let Some(reference) = field("ref") {
                block.insert(
                    "ref".into(),
                    json!(reference.chars().take(MAX_REF).collect::<String>()),
                );
            }
            let unlogged = notify.and_then(|n| n.payload.get("no_records"));
            if let Some(names) = unlogged.and_then(Value::as_array).filter(|_| by_assistant) {
                let (most, chars) = MAX_NO_RECORDS;
                let names: Vec<String> = names
                    .iter()
                    .filter_map(Value::as_str)
                    .take(most)
                    .map(|name| name.chars().take(chars).collect())
                    .collect();
                block.insert("no_records".into(), json!(names));
            }
            blocks.push(Value::Object(block));
        }
        blocks
    }

    /// The payload of the evening summary of `day` with `blocks`, the largest block's text and
    /// ref dropped while the payload is over `MAX_PAYLOAD`. The assistant's own summary also has
    /// its `style`, `from`, the UTC time at which the logical day of `now` began, and `goals`,
    /// the core's goals of the day ([`Host::aims_of_day`]): the turn of an event is not given them
    /// as an owner turn is.
    pub fn evening_payload(&self, day: &str, mut blocks: Vec<Value>, now: i64) -> String {
        let from = self.next_boundary(now) - 86_400;
        let by_assistant = self.summary_by_assistant();
        let goals = if by_assistant {
            self.aims_of_day(from).unwrap_or_else(|e| {
                eprintln!("paseka-plugins: evening summary of {day}: {}", e.message);
                Vec::new()
            })
        } else {
            Vec::new()
        };
        loop {
            let mut payload = json!({
                "source": "core",
                "summary": "evening",
                "day": day,
                "lang": self.lang(),
                "blocks": blocks,
            });
            if by_assistant {
                payload["style"] = json!(STYLE_ASSISTANT);
                payload["from"] = json!(utc(u64::try_from(from).unwrap_or(0)));
                payload["goals"] = json!(goals);
            }
            let payload = payload.to_string();
            if payload.len() <= MAX_PAYLOAD {
                return payload;
            }
            let largest = blocks
                .iter_mut()
                .filter(|b| b.get("text").is_some())
                .max_by_key(|b| b.to_string().len());
            let Some(Value::Object(block)) = largest else {
                return payload.chars().take(MAX_PAYLOAD / 4).collect();
            };
            block.remove("text");
            block.remove("ref");
            block.remove("no_records");
            block.insert("unavailable".into(), json!("too long for the summary"));
        }
    }

    /// Publishes the summary of `day`, which holds the Unix time `moment`, to the inbox at
    /// `socket`, signed with the key of `root`,
    /// and answers its event id; none when no enabled plugin has a block, unless the assistant
    /// writes the summary: the day is more than the blocks. An id the inbox already holds (a retry
    /// after a lost answer) counts as published.
    fn publish_evening(
        &self,
        root: &Path,
        socket: &Path,
        day: &str,
        moment: i64,
    ) -> Result<Option<String>, String> {
        let blocks = self.evening_blocks(day);
        if blocks.is_empty() && !self.summary_by_assistant() {
            return Ok(None);
        }
        let id = format!("{EVENT_PREFIX}{day}");
        publish_event(
            root,
            socket,
            Kind::EveningSummary,
            &id,
            &self.evening_payload(day, blocks, moment),
        )?;
        Ok(Some(id))
    }
}
