//! The plugins' open questions ("Waiting for you" on Home): each enabled plugin's `<name>_waiting`
//! client tool, asked one after another.
//!
//! Asking them is one program run per plugin (and its relays), tens of milliseconds and more
//! under I/O load, and Home asks on every open. So the daemon keeps the list per language
//! ([`Host::refresh_waiting`] on its own thread): a list stays good until a run that may change a
//! plugin's questions ([`may_change`]), a plugin turned off or a setting set; after such a change
//! the next read asks the plugins itself (an answer given on Home is gone from it at once) and the
//! refresher has usually done it already. A list older than [`FRESH`] is still answered, and the
//! refresher asks again behind it (a question that falls due with time, the salary's day). Without
//! the refresher (the tests, the console) every read asks the plugins, as before.

use std::collections::HashMap;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Condvar, Mutex, PoisonError};
use std::time::{Duration, Instant};

use paseka_contracts::generated::c12::{Face, Op, ToolKind, WaitingEntry};
use serde_json::{Map, Value};

use super::{Host, lock};
use crate::plugins::manifest::Package;

/// How long a list unchanged by any write is answered without asking again behind it.
pub const FRESH: Duration = Duration::from_secs(60);
/// The most characters of an open question's `url` carried to the client, which must be
/// `https://`: characters, as the schema's `maxLength` counts them, not bytes.
const MAX_URL: usize = 2_048;
/// The most characters of an open question's `copy` text carried to the client.
const MAX_COPY: usize = 1_000;

/// The kept lists and the refresher's wake-up.
#[derive(Debug, Default)]
pub struct Cache {
    /// Bumped by every change that may touch a plugin's questions.
    changes: AtomicU64,
    state: Mutex<State>,
    wake: Condvar,
}

#[derive(Debug, Default)]
struct State {
    /// Whether a refresher runs; without one nothing is kept.
    refresher: bool,
    /// Whether the refresher should look at the lists.
    due: bool,
    lists: HashMap<String, Kept>,
}

#[derive(Debug)]
struct Kept {
    entries: Vec<WaitingEntry>,
    /// [`Cache::changes`] when the asking began.
    changes: u64,
    at: Instant,
}

impl Kept {
    fn stale(&self, changes: u64) -> bool {
        self.changes != changes || self.at.elapsed() >= FRESH
    }
}

/// Whether a run of `package` with `op`, `tool` and `args` may change its open questions: any run
/// but a read tool's call and the bare list of its `<name>_waiting` (no arguments: no question
/// asked or answered).
pub fn may_change(
    package: &Package,
    op: Op,
    tool: Option<&str>,
    args: Option<&Map<String, Value>>,
) -> bool {
    let Some(tool) = tool.filter(|_| op == Op::Call) else {
        return true;
    };
    if package.tool(tool).is_some_and(|t| t.kind == ToolKind::Read) {
        return false;
    }
    let listing =
        tool.strip_suffix("_waiting") == Some(package.name()) && args.is_none_or(Map::is_empty);
    !listing
}

impl Host {
    /// The open questions of every enabled plugin with a `<name>_waiting` client tool: the kept
    /// list when the refresher runs and no change came since it was asked, else asked now.
    pub fn waiting(&self, lang: &str) -> Vec<WaitingEntry> {
        let cache = &self.waiting;
        let changes = cache.changes.load(Ordering::Acquire);
        {
            let mut state = lock(&cache.state);
            if !state.refresher {
                drop(state);
                return self.ask_waiting(lang);
            }
            if let Some(kept) = state.lists.get(lang)
                && kept.changes == changes
            {
                let entries = kept.entries.clone();
                if kept.at.elapsed() >= FRESH {
                    state.due = true;
                    cache.wake.notify_all();
                }
                return entries;
            }
        }
        let entries = self.ask_waiting(lang);
        self.keep_waiting(lang, &entries, changes);
        entries
    }

    /// Says that a plugin's questions may have changed: the next read asks again, and the
    /// refresher asks at once.
    pub fn waiting_changed(&self) {
        let cache = &self.waiting;
        cache.changes.fetch_add(1, Ordering::AcqRel);
        let mut state = lock(&cache.state);
        if state.refresher {
            state.due = true;
            cache.wake.notify_all();
        }
    }

    /// The refresher, for ever: keeps the list of the host's language from the start, and asks
    /// each kept list again when it is stale. The daemon runs it on its own thread.
    pub fn refresh_waiting(&self) {
        {
            let mut state = lock(&self.waiting.state);
            state.refresher = true;
            state.due = true;
            let lang = self.settings.lang.to_owned();
            state.lists.entry(lang).or_insert_with(|| Kept {
                entries: Vec::new(),
                changes: u64::MAX,
                at: Instant::now(),
            });
        }
        loop {
            self.refresh_waiting_once();
        }
    }

    /// Waits until a refresh is due, then asks every stale kept list again.
    fn refresh_waiting_once(&self) {
        let cache = &self.waiting;
        let stale: Vec<String> = {
            let mut state = lock(&cache.state);
            while !state.due {
                state = cache
                    .wake
                    .wait(state)
                    .unwrap_or_else(PoisonError::into_inner);
            }
            state.due = false;
            let changes = cache.changes.load(Ordering::Acquire);
            state
                .lists
                .iter()
                .filter(|(_, kept)| kept.stale(changes))
                .map(|(lang, _)| lang.clone())
                .collect()
        };
        for lang in stale {
            let changes = cache.changes.load(Ordering::Acquire);
            let entries = self.ask_waiting(&lang);
            self.keep_waiting(&lang, &entries, changes);
        }
    }

    /// Keeps `entries`, asked from `changes` on, unless a list asked later is kept already.
    fn keep_waiting(&self, lang: &str, entries: &[WaitingEntry], changes: u64) {
        let mut state = lock(&self.waiting.state);
        if !state.refresher {
            return;
        }
        let newer = state
            .lists
            .get(lang)
            .is_some_and(|kept| kept.changes != u64::MAX && kept.changes > changes);
        if !newer {
            state.lists.insert(
                lang.to_owned(),
                Kept {
                    entries: entries.to_vec(),
                    changes,
                    at: Instant::now(),
                },
            );
        }
    }

    /// Asks every enabled plugin with a `<name>_waiting` client tool for its open questions.
    fn ask_waiting(&self, lang: &str) -> Vec<WaitingEntry> {
        let mut out = Vec::new();
        for package in self.packages() {
            let tool = format!("{}_waiting", package.name());
            if !self.enabled(package.name()) || package.tool(&tool).is_none() {
                continue;
            }
            let result = match self.call(package.name(), &tool, Map::new(), Face::Client, lang) {
                Ok(result) => result,
                Err(e) => {
                    eprintln!("paseka-plugins: {tool}: {}", e.message);
                    continue;
                }
            };
            let open = result
                .get("open")
                .and_then(Value::as_array)
                .cloned()
                .unwrap_or_default();
            for item in open {
                let text = |key: &str| {
                    item.get(key)
                        .and_then(Value::as_str)
                        .unwrap_or_default()
                        .to_owned()
                };
                let id = match item.get("id") {
                    Some(Value::String(s)) => s.clone(),
                    Some(other) => other.to_string(),
                    None => continue,
                };
                out.push(WaitingEntry {
                    plugin: package.name().to_owned(),
                    id,
                    question: text("question"),
                    options: item
                        .get("options")
                        .and_then(Value::as_array)
                        .map(|a| {
                            a.iter()
                                .filter_map(Value::as_str)
                                .map(str::to_owned)
                                .collect()
                        })
                        .unwrap_or_default(),
                    created_at: item.get("created_at").and_then(Value::as_u64).unwrap_or(0),
                    url: item
                        .get("url")
                        .and_then(Value::as_str)
                        .filter(|u| u.starts_with("https://") && u.chars().count() <= MAX_URL)
                        .map(str::to_owned),
                    copy: item
                        .get("copy")
                        .and_then(Value::as_str)
                        .filter(|c| c.chars().count() <= MAX_COPY)
                        .map(str::to_owned),
                });
            }
        }
        out
    }
}
