//! The settings of `paseka-feedback` from `paseka.toml` (C9 `[feedback]`, `engine.events_file`,
//! `engine.language`), read only through `paseka_contracts::config`.

use std::ffi::OsString;
use std::io;
use std::path::{Path, PathBuf};

use paseka_contracts::config::{self, Config, Value};

use crate::time;

/// The install language.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Language {
    /// `ru`.
    Ru,
    /// `en`.
    En,
}

impl Language {
    /// The wire value.
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Ru => "ru",
            Self::En => "en",
        }
    }
}

/// `feedback.share`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Share {
    /// Every batch is offered and leaves only after the owner's yes.
    Ask,
    /// Nothing is offered.
    Off,
}

/// The settings every command runs with.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Settings {
    /// The store's directory, `$XDG_STATE_HOME/paseka/feedback`: the store, its lock, the spool
    /// and the exported files.
    pub dir: PathBuf,
    /// `engine.events_file`: the engine's event journal; none when unset.
    pub events: Option<PathBuf>,
    /// `engine.language`.
    pub language: Language,
    /// `feedback.collect`.
    pub collect: bool,
    /// `feedback.share`.
    pub share: Share,
    /// `feedback.retry_window` in seconds.
    pub retry_window_s: u64,
    /// `feedback.slow_first_ms`.
    pub slow_first_ms: u64,
    /// `feedback.slow_total_ms`.
    pub slow_total_ms: u64,
    /// `feedback.negative_reactions`, one emoji each.
    pub negative: Vec<String>,
    /// `feedback.positive_reactions`, one emoji each.
    pub positive: Vec<String>,
    /// `feedback.bug_drafts_per_day`.
    pub bug_drafts_per_day: u64,
    /// `engine.c6_socket`: where `draft` asks the engine for the story.
    pub c6_socket: Option<PathBuf>,
    /// `feedback.bug_route`.
    pub bug_route: String,
    /// `feedback.bug_window`.
    pub bug_window: u64,
    /// The names the owner chose: the MCP servers of `engine.mcp.<name>` and the route aliases of
    /// `engine.routes.<alias>` but paseka's own; the guard removes them by exact match.
    pub owner_names: Vec<String>,
}

/// The default `feedback.negative_reactions`.
pub const NEGATIVE: &str = "👎 💩 🤬 😡 🤮 🙈";
/// The default `feedback.positive_reactions`.
pub const POSITIVE: &str = "👍 ❤ 🔥 👏 🙏 💯";

impl Settings {
    /// The defaults of ADR-0127 section 13 with the store in `dir`.
    pub fn defaults(dir: PathBuf) -> Self {
        Self {
            dir,
            events: None,
            language: Language::En,
            collect: true,
            share: Share::Ask,
            retry_window_s: 120,
            slow_first_ms: 30_000,
            slow_total_ms: 180_000,
            negative: emoji(NEGATIVE),
            positive: emoji(POSITIVE),
            bug_drafts_per_day: 5,
            c6_socket: None,
            bug_route: "compact".to_owned(),
            bug_window: 6,
            owner_names: Vec::new(),
        }
    }

    /// The settings of the `paseka.toml` that `flag`, `PASEKA_CONFIG`, `XDG_CONFIG_HOME` or `HOME`
    /// names, read through `env`. Without a `--config` flag a missing file means the defaults.
    pub fn load(
        flag: Option<&Path>,
        env: impl Fn(&str) -> Option<OsString> + Copy,
    ) -> Result<Self, String> {
        let default_dir = default_dir(env)?;
        let path = Config::find(flag, env).map_err(|e| e.to_string())?;
        let config = match Config::load(&path) {
            Ok(config) => config,
            Err(config::Error::Read(_, e))
                if e.kind() == io::ErrorKind::NotFound && flag.is_none() =>
            {
                return Ok(Self::defaults(default_dir));
            }
            Err(e) => return Err(e.to_string()),
        };
        Self::from_config(&config, default_dir)
    }

    /// The settings of a decoded `config`, with the store in `default_dir`.
    pub fn from_config(config: &Config, default_dir: PathBuf) -> Result<Self, String> {
        let at = |key: &str, line: usize, what: &str| {
            format!("config {} line {line}: {key} {what}", config.path.display())
        };
        let mut s = Self::defaults(default_dir);
        s.language = match config.language().map_err(|e| e.to_string())? {
            config::Language::Ru => Language::Ru,
            config::Language::En => Language::En,
        };
        if let Some(e) = config.get("engine.events_file")
            && let Value::String(v) = &e.value
            && !v.is_empty()
        {
            s.events = Some(PathBuf::from(v));
        }
        if let Some(e) = config.get("engine.c6_socket")
            && let Value::String(v) = &e.value
            && !v.is_empty()
        {
            s.c6_socket = Some(PathBuf::from(v));
        }
        for entry in &config.entries {
            let name = ["engine.mcp.", "engine.routes."]
                .iter()
                .find_map(|p| entry.key.strip_prefix(p))
                .and_then(|rest| rest.split('.').next());
            if let Some(name) = name
                && !["main", "compact", "small"].contains(&name)
                && !s.owner_names.iter().any(|n| n == name)
            {
                s.owner_names.push(name.to_owned());
            }
        }
        for entry in config
            .entries
            .iter()
            .filter(|e| e.key.starts_with("feedback."))
        {
            let key = entry.key.as_str();
            let line = entry.line;
            match (key, &entry.value) {
                ("feedback.collect", Value::Bool(v)) => s.collect = *v,
                ("feedback.share", Value::String(v)) => {
                    s.share = match v.as_str() {
                        "ask" => Share::Ask,
                        "off" => Share::Off,
                        "auto" => {
                            return Err(at(
                                key,
                                line,
                                "auto is reserved and refused in the alpha and the beta: use ask or off",
                            ));
                        }
                        _ => return Err(at(key, line, "must be one of ask, off")),
                    };
                }
                ("feedback.retry_window", v) => {
                    s.retry_window_s =
                        seconds(v).ok_or_else(|| at(key, line, "must be seconds"))?;
                }
                ("feedback.slow_first_ms", Value::Integer(v)) if *v > 0 => {
                    s.slow_first_ms = v.unsigned_abs();
                }
                ("feedback.slow_total_ms", Value::Integer(v)) if *v > 0 => {
                    s.slow_total_ms = v.unsigned_abs();
                }
                ("feedback.bug_drafts_per_day", Value::Integer(v)) if *v >= 0 => {
                    s.bug_drafts_per_day = v.unsigned_abs();
                }
                ("feedback.bug_route", Value::String(v)) if !v.is_empty() => {
                    s.bug_route.clone_from(v);
                }
                ("feedback.bug_window", Value::Integer(v)) if (0..=20).contains(v) => {
                    s.bug_window = v.unsigned_abs();
                }
                ("feedback.bug_window", _) => return Err(at(key, line, "must be 0 to 20")),
                ("feedback.negative_reactions", Value::String(v)) => s.negative = emoji(v),
                ("feedback.positive_reactions", Value::String(v)) => s.positive = emoji(v),
                (
                    "feedback.slow_first_ms"
                    | "feedback.slow_total_ms"
                    | "feedback.bug_drafts_per_day",
                    _,
                ) => return Err(at(key, line, "must be a positive integer")),
                ("feedback.bug_offer", Value::String(v))
                    if ["draft", "ask", "off"].contains(&v.as_str()) => {}
                ("feedback.bug_offer", _) => {
                    return Err(at(key, line, "must be one of draft, ask, off"));
                }
                // Read by the engine and the channel, or by later phases.
                _ => {}
            }
        }
        Ok(s)
    }

    /// `<dir>/spool`, the marks.
    pub fn spool(&self) -> PathBuf {
        self.dir.join("spool")
    }

    /// `<dir>/out`, the exported documents.
    pub fn out(&self) -> PathBuf {
        self.dir.join("out")
    }
}

/// `$XDG_STATE_HOME/paseka/feedback`, else `$HOME/.local/state/paseka/feedback`.
pub fn default_dir(env: impl Fn(&str) -> Option<OsString>) -> Result<PathBuf, String> {
    let var = |name: &str| env(name).map(PathBuf::from).filter(|p| p.is_absolute());
    if let Some(state) = var("XDG_STATE_HOME") {
        return Ok(state.join("paseka/feedback"));
    }
    var("HOME")
        .map(|home| home.join(".local/state/paseka/feedback"))
        .ok_or_else(|| "HOME must be set to an absolute path".to_owned())
}

fn seconds(value: &Value) -> Option<u64> {
    match value {
        Value::Integer(n) if *n >= 0 => Some(n.unsigned_abs()),
        Value::String(text) => time::duration_s(text),
        _ => None,
    }
}

/// The emoji of a set written as text separated by spaces, each without variation selectors.
pub fn emoji(text: &str) -> Vec<String> {
    text.split_whitespace().map(bare_emoji).collect()
}

/// `text` without variation selectors and skin tone modifiers, so `❤️` and `❤` are one emoji.
pub fn bare_emoji(text: &str) -> String {
    text.chars()
        .filter(|c| !matches!(*c, '\u{FE0E}' | '\u{FE0F}' | '\u{1F3FB}'..='\u{1F3FF}'))
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn emoji_sets_ignore_variation_selectors() {
        let set = emoji(POSITIVE);
        assert!(set.contains(&bare_emoji("❤\u{FE0F}")));
        assert!(set.contains(&bare_emoji("👍\u{1F3FD}")));
        assert_eq!(emoji(NEGATIVE).len(), 6);
    }
}
