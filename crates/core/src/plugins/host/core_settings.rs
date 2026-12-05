//! The core's own settings (ADR-0139, ADR-0143 section 4, ADR-0167 section 4.1), kept in the
//! registry's `core_state` as `setting.<key>`: the evening summary's time, the quiet window, the
//! goal nudges' and the data layer's primary source. A stored empty text, or none, is the default.

use paseka_contracts::generated::c12::{Refusal, RefusalCode, SettingEntry, SettingType};

use super::{Host, lock, parse_hhmm, refusal};
use crate::plugins::manifest::text_in;

/// One core setting: its key, type, default, labels and the labels of its values.
struct Spec {
    key: &'static str,
    ty: SettingType,
    default: &'static str,
    en: &'static str,
    ru: &'static str,
    options: &'static [&'static str],
    options_en: &'static [&'static str],
    options_ru: &'static [&'static str],
    /// The bounds of an `int`.
    bounds: Option<(i64, i64)>,
}

/// The quiet window's start, `HH:MM` in `engine.timezone`.
pub const QUIET_START: &str = "quiet_start";
/// The quiet window's end.
pub const QUIET_END: &str = "quiet_end";
/// Goal nudges at all.
pub const GOAL_NUDGES: &str = "goal_nudges";
/// `rarely`, `normally`, `often`: N, M and the slack.
pub const INTENSITY: &str = "goal_nudges_intensity";
/// N, at most so many used nudges a logical day; empty takes the intensity's.
pub const MAX_PER_DAY: &str = "goal_nudges_max_per_day";
/// M, at least so many hours between two used nudges; empty takes the intensity's.
pub const MIN_GAP_HOURS: &str = "goal_nudges_min_gap_hours";
/// The removed setting of the goal line's tone (ADR-0143, amendment of the tone): the line speaks
/// in the agent's usual voice. A value still stored under it is never read, shown or offered.
pub const REMOVED_TONE: &str = "goal_nudges_tone";
/// Plugins whose goals are never nudged about, separated by commas.
pub const EXCLUDE: &str = "goal_nudges_exclude";
/// The lone evening message of ADR-0143 section 8.
pub const LONE_MESSAGE: &str = "goal_nudges_lone_message";
/// The data layer's primary source of the stored types, a connector's name; unset by default and
/// not in the core Settings list.
pub const PRIMARY_SOURCE: &str = "primary_source";

const SPECS: &[Spec] = &[
    Spec {
        key: super::evening::SUMMARY_TIME,
        ty: SettingType::Time,
        default: super::evening::DEFAULT_SUMMARY_TIME,
        en: "Evening summary at (off when empty)",
        ru: "Вечерняя сводка в (пусто — не присылать)",
        options: &[],
        options_en: &[],
        options_ru: &[],
        bounds: None,
    },
    Spec {
        key: QUIET_START,
        ty: SettingType::Time,
        default: "01:00",
        en: "Quiet hours from",
        ru: "Тихие часы: с",
        options: &[],
        options_en: &[],
        options_ru: &[],
        bounds: None,
    },
    Spec {
        key: QUIET_END,
        ty: SettingType::Time,
        default: "08:00",
        en: "Quiet hours until",
        ru: "Тихие часы: до",
        options: &[],
        options_en: &[],
        options_ru: &[],
        bounds: None,
    },
    Spec {
        key: GOAL_NUDGES,
        ty: SettingType::Bool,
        default: "true",
        en: "Blend into replies what is still missing for my goals",
        ru: "Подмешивать в ответы, чего не хватает до целей",
        options: &[],
        options_en: &[],
        options_ru: &[],
        bounds: None,
    },
    Spec {
        key: INTENSITY,
        ty: SettingType::Enum,
        default: "normally",
        en: "Goal nudges: how often",
        ru: "Подсказки по целям: как часто",
        options: &["rarely", "normally", "often"],
        options_en: &["Rarely", "Normally", "Often"],
        options_ru: &["Редко", "Обычно", "Часто"],
        bounds: None,
    },
    Spec {
        key: EXCLUDE,
        ty: SettingType::Set,
        default: "",
        en: "Goal nudges: never about",
        ru: "Подсказки по целям: не напоминать про",
        options: &[],
        options_en: &[],
        options_ru: &[],
        bounds: None,
    },
    Spec {
        key: LONE_MESSAGE,
        ty: SettingType::Bool,
        default: "false",
        en: "Write separately if I was silent all day",
        ru: "Писать отдельно, если я молчал весь день",
        options: &[],
        options_en: &[],
        options_ru: &[],
        bounds: None,
    },
    Spec {
        key: MAX_PER_DAY,
        ty: SettingType::Int,
        default: "",
        en: "Goal nudges: at most so many a day (empty: by how often)",
        ru: "Подсказки по целям: не больше стольких в день (пусто — по частоте)",
        options: &[],
        options_en: &[],
        options_ru: &[],
        bounds: Some((1, 6)),
    },
    Spec {
        key: MIN_GAP_HOURS,
        ty: SettingType::Int,
        default: "",
        en: "Goal nudges: at most once in so many hours (empty: by how often)",
        ru: "Подсказки по целям: не чаще раза в столько часов (пусто — по частоте)",
        options: &[],
        options_en: &[],
        options_ru: &[],
        bounds: Some((1, 12)),
    },
];

/// The keys the agent's `goal_nudges` tool may set: the quiet window and the goal nudges'.
pub const GOAL_KEYS: [&str; 8] = [
    QUIET_START,
    QUIET_END,
    GOAL_NUDGES,
    INTENSITY,
    MAX_PER_DAY,
    MIN_GAP_HOURS,
    EXCLUDE,
    LONE_MESSAGE,
];

fn spec(key: &str) -> Option<&'static Spec> {
    SPECS.iter().find(|s| s.key == key)
}

fn state_key(key: &str) -> String {
    format!("setting.{key}")
}

/// The values of a `set` text: trimmed, without empties and repeats, in their order.
pub fn set_values(text: &str) -> Vec<String> {
    let mut out: Vec<String> = Vec::new();
    for part in text.split(',').map(str::trim).filter(|p| !p.is_empty()) {
        if !out.iter().any(|o| o == part) {
            out.push(part.to_owned());
        }
    }
    out
}

impl Host {
    /// The value of the core setting `key` in force: what the owner stored, or its default when
    /// the stored text is empty or missing; empty for an unknown key.
    pub fn core_value(&self, key: &str) -> String {
        let default = spec(key).map_or("", |s| s.default);
        lock(&self.registry)
            .state(&state_key(key))
            .ok()
            .flatten()
            .filter(|v| !v.is_empty())
            .unwrap_or_else(|| default.to_owned())
    }

    /// The core setting [`PRIMARY_SOURCE`], none when unset.
    ///
    /// # Errors
    /// The registry failed.
    pub(super) fn primary_source(&self) -> Result<Option<String>, String> {
        Ok(lock(&self.registry)
            .state(&state_key(PRIMARY_SOURCE))?
            .filter(|v| !v.is_empty()))
    }

    /// Sets the core's [`PRIMARY_SOURCE`] to `package`'s own setting of that name when the core's
    /// is unset and the package's is not; the copy is an audit line of the core.
    ///
    /// # Errors
    /// The registry failed.
    pub(super) fn adopt_primary_source(&self, package: &str) -> Result<(), String> {
        if self.primary_source()?.is_some() {
            return Ok(());
        }
        let rows = lock(&self.registry).settings(package)?;
        let Some((_, _, value)) = rows
            .into_iter()
            .rfind(|(key, _, value)| key == PRIMARY_SOURCE && !value.trim().is_empty())
        else {
            return Ok(());
        };
        let value = value.trim();
        lock(&self.registry).set_state(&state_key(PRIMARY_SOURCE), value)?;
        self.audit(
            "core",
            &format!("setting {PRIMARY_SOURCE} = {value:?} from {package}"),
        );
        Ok(())
    }

    /// The installed plugins with a `[goals]`, as `(name, title in lang)`.
    fn goal_plugins(&self, lang: &str) -> Vec<(String, String)> {
        self.packages()
            .into_iter()
            .filter(|p| p.manifest.goals.is_some())
            .map(|p| (p.name().to_owned(), text_in(&p.manifest.title, lang)))
            .collect()
    }

    /// The core's own settings in `lang`: the evening summary's time, the quiet window and the
    /// goal nudges' (ADR-0143 section 4).
    pub fn core_settings(&self, lang: &str) -> Vec<SettingEntry> {
        let ru = lang == "ru";
        let mut out = Vec::new();
        for s in SPECS {
            let (options, labels) = if s.key == EXCLUDE {
                let plugins = self.goal_plugins(lang);
                (
                    Some(plugins.iter().map(|(n, _)| n.clone()).collect()),
                    Some(plugins.into_iter().map(|(_, t)| t).collect()),
                )
            } else if s.options.is_empty() {
                (None, None)
            } else {
                let labels = if ru { s.options_ru } else { s.options_en };
                (
                    Some(s.options.iter().map(|o| (*o).to_owned()).collect()),
                    Some(labels.iter().map(|o| (*o).to_owned()).collect()),
                )
            };
            out.push(SettingEntry {
                key: s.key.to_owned(),
                r#type: s.ty,
                value: self.core_value(s.key),
                default: s.default.to_owned(),
                label: (if ru { s.ru } else { s.en }).to_owned(),
                dated: false,
                valid_from: None,
                options,
                option_labels: labels,
                unit: None,
            });
        }
        out
    }

    /// The text `value` of the core setting `key` checked and normalised, as it is stored.
    ///
    /// # Errors
    /// `not_found` for another key, `invalid` for a value outside its type or bounds.
    pub fn check_core_setting(&self, key: &str, value: &str) -> Result<String, Refusal> {
        let Some(s) = spec(key) else {
            return Err(refusal(
                RefusalCode::NotFound,
                format!("the core has no setting {key}"),
            ));
        };
        let value = value.trim();
        if value.is_empty() {
            return Ok(String::new());
        }
        let bad = |why: String| Err(refusal(RefusalCode::Invalid, why));
        match s.ty {
            SettingType::Time => {
                if parse_hhmm(value).is_none() {
                    return bad(format!("{key} must be HH:MM or empty"));
                }
                let other = match key {
                    QUIET_START => Some(QUIET_END),
                    QUIET_END => Some(QUIET_START),
                    _ => None,
                };
                if let Some(other) = other
                    && self.core_value(other) == value
                {
                    return bad("quiet_start and quiet_end must differ".to_owned());
                }
                Ok(value.to_owned())
            }
            SettingType::Bool if value == "true" || value == "false" => Ok(value.to_owned()),
            SettingType::Bool => bad(format!("{key} must be true or false")),
            SettingType::Enum if s.options.contains(&value) => Ok(value.to_owned()),
            SettingType::Enum => bad(format!("{key} must be one of {}", s.options.join(", "))),
            SettingType::Int => {
                let (lo, hi) = s.bounds.unwrap_or((i64::MIN, i64::MAX));
                match value.parse::<i64>() {
                    Ok(n) if (lo..=hi).contains(&n) => Ok(n.to_string()),
                    _ => bad(format!(
                        "{key} must be a whole number from {lo} to {hi} or empty"
                    )),
                }
            }
            SettingType::Set => {
                let known: Vec<String> = self
                    .goal_plugins("en")
                    .into_iter()
                    .map(|(n, _)| n)
                    .collect();
                let values = set_values(value);
                if let Some(unknown) = values.iter().find(|v| !known.contains(v)) {
                    return bad(format!("{unknown} is not an installed plugin with goals"));
                }
                Ok(values.join(","))
            }
            SettingType::Decimal | SettingType::Range => bad(format!("{key} has no such value")),
        }
    }

    /// Sets the core setting `key` to `value` and answers it; the daemon's loop wakes to the
    /// new time.
    ///
    /// # Errors
    /// As [`Host::check_core_setting`], or `internal` when the registry fails.
    pub fn set_core_setting(
        &self,
        key: &str,
        value: &str,
        lang: &str,
    ) -> Result<SettingEntry, Refusal> {
        let value = self.check_core_setting(key, value)?;
        lock(&self.registry)
            .set_state(&state_key(key), &value)
            .map_err(|e| refusal(RefusalCode::Internal, e))?;
        self.audit("core", &format!("setting {key} = {value:?}"));
        self.notify();
        self.core_settings(lang)
            .into_iter()
            .find(|s| s.key == key)
            .ok_or_else(|| refusal(RefusalCode::Internal, "the setting vanished"))
    }
}
