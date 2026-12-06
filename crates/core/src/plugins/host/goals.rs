//! Goal nudges of the core (ADR-0143): each plugin with a `[goals]` read tool answers what is
//! still missing today (`GoalState`); the host keeps the last answer per plugin (`goal_state`),
//! refreshed after the plugin's writes, delivered events, enable, a day's close and a settings
//! change, never on a timer. `goals_context` gives the engine at most one offer for an owner turn
//! through the gate of section 5 and the filters of section 3, on the stored rows only;
//! `goals_nudged` counts a used offer toward N and M and starts the 30-minute pause after a
//! skipped one. The agent's `goal_nudges` tool sets the settings and pauses the nudges. A plugin
//! turned on during a logical day takes no part in that day's offers or lone message: its numbers
//! start when it was turned on, not when the day did, and the talk around turning it on is setup
//! (ADR-0143, amendment of 2026-12-06).
//!
//! The gate and the filters are the pure [`gate`] over a [`Moment`], so they are tested with a
//! fake clock.

use std::time::Instant;

use paseka_contracts::generated::c12::{
    GoalItem, GoalItemState, GoalOffer, GoalOfferItem, GoalPeriod, GoalState, GoalsContext,
    GoalsNone, GoalsNudged, GoalsNudgedOutcome, Lang, Op, Refusal, RefusalCode, RequestFace,
};
use serde_json::{Map, Value, json};

use super::core_settings::{
    EXCLUDE, GOAL_KEYS, GOAL_NUDGES, INTENSITY, MAX_PER_DAY, MIN_GAP_HOURS, QUIET_END, QUIET_START,
    REMOVED_TONE, set_values,
};
use super::{DEADLINE, Host, answer, is_day, lock, parse_hhmm, refusal};
use crate::plugins::manifest::Package;
use crate::plugins::registry::OfferLedger;

/// The host's own `agent` tool of the goal nudges' settings and pause (ADR-0143 section 5).
pub const GOAL_NUDGES_TOOL: &str = "goal_nudges";
/// Minutes before the quiet window's start after which no gap counts as closable.
pub const LAST_CALL_MINUTES: i64 = 120;
/// Seconds of the pause after a skipped offer.
pub const SKIP_PAUSE: i64 = 30 * 60;
/// Seconds after which an offer without a report counts as skipped.
pub const OFFER_TIMEOUT: i64 = 10 * 60;
/// The most gaps in one offer.
pub const MAX_ITEMS: usize = 3;
/// Offers older than this many seconds are forgotten.
const OFFER_KEEP: i64 = 8 * 86_400;
/// The `core_state` key of the last day of the owner's pause (`goal_nudges {pause_until}`).
const PAUSE_UNTIL: &str = "goal_nudges.pause_until";
/// The `core_state` key of the time of the owner's last turn (the last `goals_context`).
pub const LAST_TURN: &str = "goal_nudges.last_turn";
/// The prefix of the `core_state` key of the logical day a plugin with `[goals]` was turned on,
/// before the plugin's name; empty while it is off.
const TURNED_ON: &str = "goal_nudges.turned_on.";

/// How often the goal nudges come: N a day, M hours apart and the pace's slack `s`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Intensity {
    /// 1 a day, 6 h apart, slack 0.3.
    Rarely,
    /// 2 a day, 4 h apart, slack 0.2.
    Normally,
    /// 3 a day, 2 h apart, slack 0.1.
    Often,
}

impl Intensity {
    /// The intensity of a setting's text; `normally` for anything else.
    pub fn of(text: &str) -> Self {
        match text {
            "rarely" => Self::Rarely,
            "often" => Self::Often,
            _ => Self::Normally,
        }
    }

    /// `(N, M hours, s)`.
    pub const fn preset(self) -> (i64, i64, f64) {
        match self {
            Self::Rarely => (1, 6, 0.3),
            Self::Normally => (2, 4, 0.2),
            Self::Often => (3, 2, 0.1),
        }
    }
}

/// The goal nudges' settings in force.
#[derive(Debug, Clone, PartialEq)]
pub struct Nudging {
    /// `goal_nudges`.
    pub on: bool,
    /// N.
    pub max_per_day: i64,
    /// M in hours.
    pub min_gap_hours: i64,
    /// The pace's slack `s`.
    pub slack: f64,
    /// `goal_nudges_exclude`.
    pub exclude: Vec<String>,
    /// `quiet_start` in minutes after midnight.
    pub quiet_start: u32,
    /// `quiet_end` in minutes after midnight.
    pub quiet_end: u32,
}

impl Default for Nudging {
    fn default() -> Self {
        let (n, m, s) = Intensity::Normally.preset();
        Self {
            on: true,
            max_per_day: n,
            min_gap_hours: m,
            slack: s,
            exclude: Vec::new(),
            quiet_start: 60,
            quiet_end: 8 * 60,
        }
    }
}

impl Nudging {
    /// Minutes of the waking window, from the quiet window's end to its next start.
    pub fn waking(&self) -> i64 {
        match (i64::from(self.quiet_start) - i64::from(self.quiet_end)).rem_euclid(1_440) {
            0 => 1_440,
            w => w,
        }
    }

    /// Minutes since the quiet window ended at local `minute`.
    pub fn elapsed(&self, minute: u32) -> i64 {
        (i64::from(minute) - i64::from(self.quiet_end)).rem_euclid(1_440)
    }
}

/// The moment of a gate's question: the Unix time, the local minute of the day and the
/// weekday of the logical day (Monday 0).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Moment {
    /// Unix seconds.
    pub now: i64,
    /// Local minutes after midnight.
    pub minute: u32,
    /// The logical day's weekday, Monday 0 to Sunday 6.
    pub weekday: u32,
}

/// Minutes of the day (0 to 1440) as a float.
fn minutes(m: i64) -> f64 {
    f64::from(i32::try_from(m).unwrap_or(1_440))
}

/// The gaps of `states` that pass the filters of ADR-0143 section 3 at `at` (the plugin's own
/// numbers, at most [`MAX_ITEMS`], the largest share missing first). The quiet window and the
/// last call are the gate's.
pub fn gaps(n: &Nudging, at: &Moment, states: &[(String, GoalState)]) -> Vec<GoalOfferItem> {
    let waking = minutes(n.waking());
    let elapsed = n.elapsed(at.minute);
    let mut out: Vec<(f64, GoalOfferItem)> = Vec::new();
    for (plugin, state) in states {
        if n.exclude.iter().any(|e| e == plugin) {
            continue;
        }
        for item in &state.items {
            if let Some(gap) = gap(n, at, waking, elapsed, item) {
                out.push((
                    gap,
                    GoalOfferItem {
                        plugin: plugin.clone(),
                        label: item.label.clone(),
                        value: item.value,
                        min: item.min,
                        remaining: item.remaining.unwrap_or(0.0),
                        unit: item.unit.clone(),
                        period: item.period,
                    },
                ));
            }
        }
    }
    out.sort_by(|a, b| b.0.total_cmp(&a.0));
    out.into_iter().take(MAX_ITEMS).map(|(_, i)| i).collect()
}

/// The share of `item`'s minimum still missing when it passes the filters, else none.
fn gap(n: &Nudging, at: &Moment, waking: f64, elapsed: i64, item: &GoalItem) -> Option<f64> {
    // 1. Under with something left; an `over` is never a nudge.
    let remaining = item.remaining.filter(|r| *r > 0.0)?;
    let min = item.min.filter(|m| *m > 0.0)?;
    if item.state != GoalItemState::Under {
        return None;
    }
    // 3. Behind pace: the value is below the share of the period's waking time passed, less
    // the slack (ADR-0143 section 3, amended: the slack is subtracted from the share).
    if item.pace != Some(false) {
        let day = minutes(elapsed) / waking;
        let share = match item.period {
            GoalPeriod::Day => day,
            GoalPeriod::Week => (f64::from(at.weekday) + day) / 7.0,
        };
        if item.value >= min * (share - n.slack) {
            return None;
        }
    }
    // 4. Not a crumb.
    if remaining < min * n.slack {
        return None;
    }
    // 5. Closable: before the item's own `due`.
    if let Some(due) = item.due.as_deref().and_then(parse_hhmm)
        && elapsed >= n.elapsed(due)
    {
        return None;
    }
    Some(remaining / min)
}

/// The gate of ADR-0143 section 5 at `at`: the gaps of an offer, or why there is none.
///
/// # Errors
/// The reason of no offer.
pub fn gate(
    n: &Nudging,
    at: &Moment,
    ledger: &OfferLedger,
    paused: bool,
    states: &[(String, GoalState)],
) -> Result<Vec<GoalOfferItem>, GoalsNone> {
    if !n.on {
        return Err(GoalsNone::Off);
    }
    if paused {
        return Err(GoalsNone::Paused);
    }
    let elapsed = n.elapsed(at.minute);
    let waking = n.waking();
    if elapsed >= waking {
        return Err(GoalsNone::Quiet);
    }
    if elapsed >= waking - LAST_CALL_MINUTES {
        return Err(GoalsNone::LastCall);
    }
    if ledger.used_today >= n.max_per_day {
        return Err(GoalsNone::MaxPerDay);
    }
    if ledger
        .last_used
        .is_some_and(|t| at.now - t < n.min_gap_hours * 3_600)
    {
        return Err(GoalsNone::MinGap);
    }
    if ledger.last_skipped.is_some_and(|t| at.now - t < SKIP_PAUSE) {
        return Err(GoalsNone::SkipPause);
    }
    if ledger.pending_since.is_some() {
        return Err(GoalsNone::Pending);
    }
    let items = gaps(n, at, states);
    if items.is_empty() {
        return Err(GoalsNone::NoGaps);
    }
    Ok(items)
}

impl Host {
    /// The goal nudges' settings in force.
    pub fn nudging(&self) -> Nudging {
        let preset = Intensity::of(&self.core_value(INTENSITY)).preset();
        let number = |key: &str, fallback: i64| self.core_value(key).parse().unwrap_or(fallback);
        Nudging {
            on: self.core_value(GOAL_NUDGES) != "false",
            max_per_day: number(MAX_PER_DAY, preset.0),
            min_gap_hours: number(MIN_GAP_HOURS, preset.1),
            slack: preset.2,
            exclude: set_values(&self.core_value(EXCLUDE)),
            quiet_start: parse_hhmm(&self.core_value(QUIET_START)).unwrap_or(60),
            quiet_end: parse_hhmm(&self.core_value(QUIET_END)).unwrap_or(480),
        }
    }

    /// The moment of Unix time `now` in the owner's zone.
    pub fn moment(&self, now: i64) -> Moment {
        let local = now + self.zone.offset_at(now);
        let logical = (local - i64::from(self.settings.day_start) * 60).div_euclid(86_400);
        Moment {
            now,
            minute: u32::try_from(local.rem_euclid(86_400) / 60).unwrap_or(0),
            // 1970-01-01 was a Thursday.
            weekday: u32::try_from((logical + 3).rem_euclid(7)).unwrap_or(0),
        }
    }

    /// The stored goal states of the logical day `day` of the enabled plugins.
    pub fn goal_states(&self, day: &str) -> Vec<(String, GoalState)> {
        let rows = lock(&self.registry).goal_states(day).unwrap_or_default();
        rows.into_iter()
            .filter(|(plugin, _)| self.enabled(plugin))
            .filter_map(|(plugin, text)| {
                serde_json::from_str::<GoalState>(&text)
                    .ok()
                    .map(|s| (plugin, s))
            })
            .collect()
    }

    /// The stored goal states of the logical day `day` that may be nudged about: those of the
    /// enabled plugins not turned on during `day` ([`Host::refresh_goals`] keeps that day).
    pub fn nudgeable_states(&self, day: &str) -> Vec<(String, GoalState)> {
        let states = self.goal_states(day);
        let registry = lock(&self.registry);
        states
            .into_iter()
            .filter(|(plugin, _)| {
                registry
                    .state(&format!("{TURNED_ON}{plugin}"))
                    .ok()
                    .flatten()
                    .is_none_or(|on| on.as_str() < day)
            })
            .collect()
    }

    /// Asks `package`'s `[goals]` tool for the logical day of now and stores its answer; a
    /// failure keeps the old row and is one audit line. A package without `[goals]`, or off,
    /// loses its row. The first refresh of an enabled package after it was off, or never seen on
    /// (a host upgraded to this rule), keeps the logical day as the one it was turned on; an
    /// enable of a package that is on keeps the day it has.
    pub fn refresh_goals(&self, package: &Package) {
        let name = package.name();
        let turned_on = format!("{TURNED_ON}{name}");
        let Some(goals) = package
            .manifest
            .goals
            .as_ref()
            .filter(|_| self.enabled(name))
        else {
            let registry = lock(&self.registry);
            if let Err(e) = registry.drop_goal_state(name) {
                eprintln!("paseka-plugins: {e}");
            }
            if package.manifest.goals.is_some()
                && let Err(e) = registry.set_state(&turned_on, "")
            {
                eprintln!("paseka-plugins: {e}");
            }
            return;
        };
        let now = super::now();
        let day = self.day_of(now);
        {
            let registry = lock(&self.registry);
            let kept = registry.state(&turned_on).ok().flatten();
            if kept.is_none_or(|on| on.is_empty())
                && let Err(e) = registry.set_state(&turned_on, &day)
            {
                eprintln!("paseka-plugins: {e}");
            }
        }
        let mut args = Map::new();
        args.insert("day".into(), json!(day));
        let fetched = self
            .invoke(
                package,
                Op::Call,
                Some(goals.tool.as_str()),
                args,
                RequestFace::Host,
                None,
                None,
                self.lang(),
                Instant::now() + DEADLINE,
            )
            .and_then(answer)
            .and_then(|value| {
                serde_json::from_value::<GoalState>(value).map_err(|e| {
                    refusal(RefusalCode::Internal, format!("not a C12 GoalState: {e}"))
                })
            })
            .and_then(|state| {
                if state.day == day {
                    Ok(state)
                } else {
                    Err(refusal(
                        RefusalCode::Internal,
                        format!("asked for {day}, answered {}", state.day),
                    ))
                }
            });
        let stored = fetched.and_then(|state| {
            let text = serde_json::to_string(&state)
                .map_err(|e| refusal(RefusalCode::Internal, e.to_string()))?;
            lock(&self.registry)
                .set_goal_state(name, &day, &text, now)
                .map_err(|e| refusal(RefusalCode::Internal, e))
        });
        if let Err(refused) = stored {
            self.audit(
                name,
                &format!("goal state of {day} not refreshed: {}", refused.message),
            );
        }
    }

    /// [`Host::refresh_goals`] for every installed package.
    pub fn refresh_all_goals(&self) {
        for package in self.packages() {
            if package.manifest.goals.is_some() {
                self.refresh_goals(&package);
            }
        }
    }

    /// Whether the owner paused the nudges through the logical day `day`.
    pub(super) fn paused(&self, day: &str) -> bool {
        lock(&self.registry)
            .state(PAUSE_UNTIL)
            .ok()
            .flatten()
            .is_some_and(|until| !until.is_empty() && until.as_str() >= day)
    }

    /// The answer of `goals_context` at `now` in `lang`: at most one offer, recorded; and the
    /// time of the owner's turn.
    pub fn goals_context(&self, now: i64, lang: &str) -> GoalsContext {
        let day = self.day_of(now);
        let ledger = {
            let registry = lock(&self.registry);
            if let Err(e) = registry.set_state(LAST_TURN, &now.to_string()) {
                eprintln!("paseka-plugins: {e}");
            }
            if let Err(e) =
                registry.expire_offers(now - OFFER_TIMEOUT, OFFER_TIMEOUT, now - OFFER_KEEP)
            {
                eprintln!("paseka-plugins: {e}");
            }
            registry.offer_ledger(&day).unwrap_or_default()
        };
        let n = self.nudging();
        let states = self.nudgeable_states(&day);
        let items = match gate(&n, &self.moment(now), &ledger, self.paused(&day), &states) {
            Ok(items) => items,
            Err(none) => {
                return GoalsContext {
                    offer: None,
                    none: Some(none),
                };
            }
        };
        let seq = self.runs.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
        let salt = crate::plugins::mcp::random_hex(4).unwrap_or_default();
        let id = format!("g-{now}-{seq}{salt}");
        if let Err(e) = lock(&self.registry).add_offer(&id, &day, now) {
            eprintln!("paseka-plugins: {e}");
            return GoalsContext {
                offer: None,
                none: Some(GoalsNone::Pending),
            };
        }
        GoalsContext {
            offer: Some(GoalOffer {
                id,
                lang: if lang == "ru" { Lang::Ru } else { Lang::En },
                tone: None,
                items,
            }),
            none: None,
        }
    }

    /// The answer of `goals_nudged`: the offer `id` used or skipped at `now`; a second report
    /// changes nothing.
    ///
    /// # Errors
    /// `not_found` for an unknown offer, `internal` when the registry fails.
    pub fn goals_nudged(&self, id: &str, used: bool, now: i64) -> Result<GoalsNudged, Refusal> {
        let outcome = lock(&self.registry)
            .report_offer(id, used, now)
            .map_err(|e| refusal(RefusalCode::Internal, e))?
            .ok_or_else(|| refusal(RefusalCode::NotFound, format!("no goal offer {id}")))?;
        Ok(GoalsNudged {
            offer_id: id.to_owned(),
            outcome: if outcome == "used" {
                GoalsNudgedOutcome::Used
            } else {
                GoalsNudgedOutcome::Skipped
            },
        })
    }

    /// Whether an enabled plugin has a `[goals]`: the agent's `goal_nudges` tool is listed.
    pub fn has_goals(&self) -> bool {
        self.packages()
            .iter()
            .any(|p| p.manifest.goals.is_some() && self.enabled(p.name()))
    }

    /// The tool [`GOAL_NUDGES_TOOL`]: stores the values of `args.set` (each checked before any
    /// is stored) and `args.pause_until` (`YYYY-MM-DD`, `today`, or empty to resume), and
    /// answers the goal nudges' settings, the pause and what changed.
    ///
    /// # Errors
    /// `invalid` arguments or values, `not_found` for a key that is not the goal nudges'.
    pub fn agent_goal_nudges(
        &self,
        args: &Map<String, Value>,
        lang: &str,
    ) -> Result<Value, Refusal> {
        let bad = |m: String| refusal(RefusalCode::Invalid, m);
        let today = self.day_of(super::now());
        let mut values = Vec::new();
        match args.get("set") {
            None | Some(Value::Null) => {}
            Some(Value::Object(set)) => {
                for (key, value) in set {
                    if key == REMOVED_TONE {
                        return Err(refusal(
                            RefusalCode::NotFound,
                            format!(
                                "{key} was removed: the goal line speaks in your usual voice; \
                                 keep the owner's wish about how it sounds in memory"
                            ),
                        ));
                    }
                    if !GOAL_KEYS.contains(&key.as_str()) {
                        return Err(refusal(
                            RefusalCode::NotFound,
                            format!("{key} is not a setting of the goal nudges"),
                        ));
                    }
                    let text = match value {
                        Value::String(text) => text.trim().to_owned(),
                        Value::Number(n) => n.to_string(),
                        Value::Bool(b) => b.to_string(),
                        Value::Array(items) if items.iter().all(Value::is_string) => items
                            .iter()
                            .filter_map(Value::as_str)
                            .collect::<Vec<_>>()
                            .join(","),
                        _ => return Err(bad(format!("{key}: a text, a number or a bool"))),
                    };
                    values.push((key.clone(), self.check_core_setting(key, &text)?));
                }
            }
            Some(_) => return Err(bad("set maps setting keys to values".to_owned())),
        }
        let pause = match args.get("pause_until") {
            None | Some(Value::Null) => None,
            Some(Value::String(s)) if s.trim() == "today" => Some(today.clone()),
            Some(Value::String(s)) if s.trim().is_empty() => Some(String::new()),
            Some(Value::String(s)) if is_day(s.trim()) => Some(s.trim().to_owned()),
            Some(_) => {
                return Err(bad(
                    "pause_until is YYYY-MM-DD, today, or empty to resume".to_owned()
                ));
            }
        };
        for (key, value) in &values {
            self.set_core_setting(key, value, lang)?;
        }
        let mut changed: Vec<String> = values.into_iter().map(|(k, _)| k).collect();
        if let Some(until) = &pause {
            lock(&self.registry)
                .set_state(PAUSE_UNTIL, until)
                .map_err(|e| refusal(RefusalCode::Internal, e))?;
            self.audit("core", &format!("goal nudges paused until {until:?}"));
            changed.push("pause_until".to_owned());
        }
        let until = lock(&self.registry)
            .state(PAUSE_UNTIL)
            .ok()
            .flatten()
            .filter(|u| !u.is_empty() && u.as_str() >= today.as_str());
        let settings: Vec<_> = self
            .core_settings(lang)
            .into_iter()
            .filter(|s| GOAL_KEYS.contains(&s.key.as_str()))
            .collect();
        Ok(json!({"changed": changed, "pause_until": until, "settings": settings}))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A fake clock: 2026-01-14 (a Wednesday) at local `hh:mm` in UTC.
    fn at(hh: u32, mm: u32) -> Moment {
        let day = 20_467_i64 * 86_400;
        Moment {
            now: day + i64::from(hh * 3_600 + mm * 60),
            minute: hh * 60 + mm,
            weekday: 2,
        }
    }

    fn item(id: &str, value: f64, min: Option<f64>, max: Option<f64>) -> GoalItem {
        let state = match (min, max) {
            (_, Some(max)) if value > max => GoalItemState::Over,
            (Some(min), _) if value < min => GoalItemState::Under,
            _ => GoalItemState::Met,
        };
        GoalItem {
            id: id.to_owned(),
            label: id.to_owned(),
            period: GoalPeriod::Day,
            unit: "g".to_owned(),
            value,
            min,
            max,
            state,
            remaining: min.map(|m| (m - value).max(0.0)),
            due: None,
            pace: None,
        }
    }

    fn food(items: Vec<GoalItem>) -> Vec<(String, GoalState)> {
        vec![(
            "food".to_owned(),
            GoalState {
                day: "2026-01-14".to_owned(),
                items,
            },
        )]
    }

    /// Protein far behind: 0 of 120 g.
    fn behind() -> Vec<(String, GoalState)> {
        food(vec![item("protein", 0.0, Some(120.0), None)])
    }

    fn none() -> OfferLedger {
        OfferLedger::default()
    }

    #[test]
    fn goal_gate_offers_a_gap_in_the_afternoon() {
        let items = gate(&Nudging::default(), &at(15, 0), &none(), false, &behind()).unwrap();
        assert_eq!(items.len(), 1);
        assert_eq!(items[0].label, "protein");
        assert_eq!(items[0].remaining, 120.0);
        assert_eq!(items[0].plugin, "food");
    }

    #[test]
    fn goal_gate_gives_no_offer_inside_the_quiet_window() {
        let n = Nudging::default();
        for (hh, mm) in [(1, 0), (3, 30), (7, 59)] {
            assert_eq!(
                gate(&n, &at(hh, mm), &none(), false, &behind()),
                Err(GoalsNone::Quiet),
                "{hh}:{mm}"
            );
        }
        // The window's end opens the day; a window across midnight works the same.
        assert_ne!(
            gate(&n, &at(8, 0), &none(), false, &behind()),
            Err(GoalsNone::Quiet)
        );
        let late = Nudging {
            quiet_start: 22 * 60,
            quiet_end: 6 * 60,
            ..Nudging::default()
        };
        assert_eq!(
            gate(&late, &at(23, 0), &none(), false, &behind()),
            Err(GoalsNone::Quiet)
        );
    }

    #[test]
    fn goal_gate_gives_no_offer_after_the_last_call() {
        let n = Nudging::default();
        // Quiet from 01:00: the last call is 23:00, and too little day is left after it.
        assert!(gate(&n, &at(22, 59), &none(), false, &behind()).is_ok());
        for (hh, mm) in [(23, 0), (23, 30), (0, 45)] {
            assert_eq!(
                gate(&n, &at(hh, mm), &none(), false, &behind()),
                Err(GoalsNone::LastCall),
                "{hh}:{mm}"
            );
        }
    }

    #[test]
    fn goal_gate_allows_at_most_n_used_nudges_a_day() {
        let n = Nudging::default();
        assert_eq!(n.max_per_day, 2);
        let t = at(20, 0);
        let one = OfferLedger {
            used_today: 1,
            last_used: Some(t.now - 5 * 3_600),
            ..none()
        };
        assert!(gate(&n, &t, &one, false, &behind()).is_ok());
        let two = OfferLedger {
            used_today: 2,
            ..one
        };
        assert_eq!(
            gate(&n, &t, &two, false, &behind()),
            Err(GoalsNone::MaxPerDay)
        );
        let rarely = Nudging {
            max_per_day: Intensity::Rarely.preset().0,
            ..n
        };
        assert_eq!(
            gate(&rarely, &t, &one, false, &behind()),
            Err(GoalsNone::MaxPerDay)
        );
    }

    #[test]
    fn goal_gate_suppresses_a_second_offer_within_m_hours() {
        let n = Nudging::default();
        assert_eq!(n.min_gap_hours, 4);
        let t = at(16, 0);
        let used = |ago: i64| OfferLedger {
            used_today: 1,
            last_used: Some(t.now - ago),
            ..none()
        };
        assert_eq!(
            gate(&n, &t, &used(4 * 3_600 - 1), false, &behind()),
            Err(GoalsNone::MinGap)
        );
        assert_eq!(
            gate(&n, &t, &used(60), false, &behind()),
            Err(GoalsNone::MinGap)
        );
        assert!(gate(&n, &t, &used(4 * 3_600), false, &behind()).is_ok());
    }

    #[test]
    fn goal_gate_pauses_30_minutes_after_a_skip_and_waits_for_a_report() {
        let n = Nudging::default();
        let t = at(15, 0);
        let skipped = |ago: i64| OfferLedger {
            last_skipped: Some(t.now - ago),
            ..none()
        };
        assert_eq!(
            gate(&n, &t, &skipped(29 * 60), false, &behind()),
            Err(GoalsNone::SkipPause)
        );
        assert!(gate(&n, &t, &skipped(30 * 60), false, &behind()).is_ok());
        let pending = OfferLedger {
            pending_since: Some(t.now - 60),
            ..none()
        };
        assert_eq!(
            gate(&n, &t, &pending, false, &behind()),
            Err(GoalsNone::Pending)
        );
    }

    #[test]
    fn goal_gate_is_silent_when_off_or_paused() {
        let off = Nudging {
            on: false,
            ..Nudging::default()
        };
        assert_eq!(
            gate(&off, &at(15, 0), &none(), false, &behind()),
            Err(GoalsNone::Off)
        );
        assert_eq!(
            gate(&Nudging::default(), &at(15, 0), &none(), true, &behind()),
            Err(GoalsNone::Paused)
        );
    }

    #[test]
    fn goal_gate_gives_no_offer_without_gaps_met_or_over() {
        let n = Nudging::default();
        let t = at(18, 0);
        let met_and_over = food(vec![
            item("protein", 130.0, Some(120.0), None),
            item("energy", 2_000.0, Some(1_800.0), Some(2_200.0)),
            item("sugar", 14.0, None, Some(10.0)),
            item("fat", 120.0, Some(50.0), Some(80.0)),
        ]);
        assert_eq!(
            gate(&n, &t, &none(), false, &met_and_over),
            Err(GoalsNone::NoGaps)
        );
        assert_eq!(gate(&n, &t, &none(), false, &[]), Err(GoalsNone::NoGaps));
    }

    #[test]
    fn goal_gaps_follow_the_pace() {
        let n = Nudging::default();
        // Waking 08:00-01:00 (17 h), slack 0.2. Early on nobody is behind, even with nothing.
        assert_eq!(gaps(&n, &at(9, 0), &behind()), []);
        assert_eq!(gaps(&n, &at(11, 0), &behind()), []);
        // At 18:00 (f = 10/17) a third of the protein eaten is behind; two thirds are not.
        let third = food(vec![item("protein", 40.0, Some(120.0), None)]);
        assert_eq!(gaps(&n, &at(18, 0), &third).len(), 1);
        let two_thirds = food(vec![item("protein", 80.0, Some(120.0), None)]);
        assert_eq!(gaps(&n, &at(18, 0), &two_thirds), []);
        // Pace off: a goal done in one go counts as soon as the day starts.
        let mut once = item("run", 0.0, Some(5.0), None);
        once.pace = Some(false);
        assert_eq!(gaps(&n, &at(9, 0), &food(vec![once])).len(), 1);
        // A week goal uses the share of the week: Wednesday evening (f = 0.39), 5 of 50 is
        // behind and 30 of 50 is not.
        let mut week = item("pushups", 5.0, Some(50.0), None);
        week.period = GoalPeriod::Week;
        assert_eq!(gaps(&n, &at(20, 0), &food(vec![week.clone()])).len(), 1);
        week.value = 30.0;
        week.remaining = Some(20.0);
        assert_eq!(gaps(&n, &at(20, 0), &food(vec![week])), []);
    }

    #[test]
    fn goal_gaps_drop_crumbs_due_items_and_exclusions() {
        let n = Nudging::default();
        // 4 g of 25 g of fibre left is below the slack's share (5 g): a crumb, even with the
        // pace off (behind pace already implies more than a crumb is left).
        let mut crumb = item("fibre", 21.0, Some(25.0), None);
        crumb.pace = Some(false);
        assert_eq!(gaps(&n, &at(22, 0), &food(vec![crumb.clone()])), []);
        crumb.value = 20.0;
        crumb.remaining = Some(5.0);
        assert_eq!(gaps(&n, &at(22, 0), &food(vec![crumb])).len(), 1);
        // After its `due` a gap is no longer closable today.
        let mut due = item("steps", 0.0, Some(10_000.0), None);
        due.due = Some("21:00".to_owned());
        assert_eq!(gaps(&n, &at(20, 59), &food(vec![due.clone()])).len(), 1);
        assert_eq!(gaps(&n, &at(21, 0), &food(vec![due])), []);
        // An excluded plugin is never nudged about.
        let excluded = Nudging {
            exclude: vec!["food".to_owned()],
            ..Nudging::default()
        };
        assert_eq!(gaps(&excluded, &at(18, 0), &behind()), []);
    }

    #[test]
    fn goal_gaps_never_nudge_an_over_and_keep_the_three_largest() {
        let n = Nudging::default();
        // An `over` with a minimum (fat above its range) is never a gap.
        let mut over = item("fat", 120.0, Some(50.0), Some(80.0));
        over.remaining = Some(10.0);
        assert_eq!(gaps(&n, &at(20, 0), &food(vec![over])), []);
        let many = food(vec![
            item("a", 50.0, Some(100.0), None),
            item("b", 0.0, Some(100.0), None),
            item("c", 30.0, Some(100.0), None),
            item("d", 10.0, Some(100.0), None),
        ]);
        let labels: Vec<String> = gaps(&n, &at(22, 0), &many)
            .into_iter()
            .map(|i| i.label)
            .collect();
        assert_eq!(labels, ["b", "d", "c"]);
    }
}
