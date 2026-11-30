//! The hive's board for the dashboard (ADR-0130, amendment of 2026-11-30): one run of the hive's
//! CLI `board --json` (`hive_mcp.hive_command` with `HIVE_CONFIG=hive_mcp.hive_config`, the
//! keys `paseka-hive-mcp` reads), kept for [`FRESH`], read only; and the plain views the client
//! shows of it: the agents' board in five columns, and Home's "done today" and "next" (held cards
//! and the next start of the owner's series from the board's `series`).
//!
//! A snapshot older than [`FRESH`] is still served at once while one run refreshes it in the
//! background (stale-while-revalidate); only a request without a snapshot younger than
//! [`STALE_MAX`] waits for the CLI, whose run takes 0.3 s on an idle host and seconds on a busy
//! one (before, the board page waited for it on nearly every open and poll).
//!
//! The hive decides where a card stands (`hive-py`, `api.board`); this module only splits the
//! hive's columns `in_progress` and `waiting` by the card's state and wait cause, and writes each
//! time as the install's wall time, so the client converts no epoch (ADR-0130 section 4).

use std::io::Read as _;
use std::path::PathBuf;
use std::process::{Child, Command, Stdio};
use std::sync::{Arc, Mutex, MutexGuard};
use std::thread;
use std::time::{Duration, Instant};

use serde_json::{Map, Value, json};

/// How long one snapshot is served before the CLI runs again.
pub const FRESH: Duration = Duration::from_secs(15);
/// The oldest snapshot served while a background run refreshes it; an older one is refreshed
/// before the answer, so a failing CLI shows as a failure, not as an old board.
pub const STALE_MAX: Duration = Duration::from_secs(10 * 60);
/// The longest one CLI run may take before it is killed.
pub const TIMEOUT: Duration = Duration::from_secs(20);
/// The most bytes of stdout read.
pub const MAX_STDOUT: usize = 4 * 1024 * 1024;
/// The most bytes of stderr read.
pub const MAX_STDERR: usize = 16 * 1024;
/// The most cards of the column `done` shown.
pub const MAX_DONE: usize = 40;
/// The most entries of each of Home's lists.
pub const MAX_HOME: usize = 12;
/// How far ahead Home's "next" looks.
pub const HORIZON_S: i64 = 14 * 86_400;
/// The board's columns, in the order the client draws them.
pub const COLUMNS: [&str; 5] = ["queue", "working", "waiting", "check", "done"];
/// Variables of the daemon's environment the CLI keeps; everything else is cleared.
pub const KEPT_ENV: [&str; 4] = ["PATH", "HOME", "LANG", "XDG_RUNTIME_DIR"];
const POLL: Duration = Duration::from_millis(20);

/// The hive's CLI as `[hive_mcp]` names it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct HiveCli {
    /// `hive_mcp.hive_command` split on whitespace; the first word is an absolute path.
    pub argv: Vec<String>,
    /// `hive_mcp.hive_config`, absolute.
    pub config: PathBuf,
}

/// What gives the hive's board snapshot: the CLI, or a stand-in in tests.
pub trait Board: Send + Sync {
    /// The output of `board --json`.
    ///
    /// # Errors
    /// One line saying why there is no snapshot.
    fn snapshot(&self) -> Result<Value, String>;

    /// Whether a newer snapshot is being read now, so the client asks again soon.
    fn refreshing(&self) -> bool {
        false
    }
}

/// The board of the hive's CLI, one run per [`FRESH`] at most, one run at a time.
pub struct Cli {
    inner: Arc<Inner>,
}

struct Inner {
    cli: HiveCli,
    fresh: Duration,
    stale_max: Duration,
    /// The last snapshot and when its run ended.
    cache: Mutex<Option<(Instant, Value)>>,
    /// Held for the whole of a run: one run at a time.
    run: Mutex<()>,
    /// Whether a background run is going.
    refreshing: Mutex<bool>,
}

impl Cli {
    /// The board of `cli`.
    pub fn new(cli: HiveCli) -> Self {
        Self::with_ages(cli, FRESH, STALE_MAX)
    }

    /// The board of `cli` with its snapshot fresh for `fresh` and served stale until `stale_max`.
    pub fn with_ages(cli: HiveCli, fresh: Duration, stale_max: Duration) -> Self {
        Self {
            inner: Arc::new(Inner {
                cli,
                fresh,
                stale_max,
                cache: Mutex::new(None),
                run: Mutex::new(()),
                refreshing: Mutex::new(false),
            }),
        }
    }
}

fn lock<T>(m: &Mutex<T>) -> MutexGuard<'_, T> {
    m.lock().unwrap_or_else(std::sync::PoisonError::into_inner)
}

impl Inner {
    /// The cached snapshot and its age.
    fn cached(&self) -> Option<(Duration, Value)> {
        lock(&self.cache)
            .as_ref()
            .map(|(at, value)| (at.elapsed(), value.clone()))
    }

    /// One run of the CLI that stores its snapshot; a request that finds a run going waits for
    /// it and takes its snapshot when it is fresh.
    fn refresh(&self) -> Result<Value, String> {
        let _run = lock(&self.run);
        if let Some((age, value)) = self.cached()
            && age < self.fresh
        {
            return Ok(value);
        }
        let value = run(&self.cli)?;
        *lock(&self.cache) = Some((Instant::now(), value.clone()));
        Ok(value)
    }
}

/// Starts one background run of `inner`, which clears `refreshing` when it ends; whether it
/// started.
fn background(inner: Arc<Inner>) -> bool {
    thread::Builder::new()
        .name("board-refresh".into())
        .spawn(move || {
            if let Err(e) = inner.refresh() {
                eprintln!("paseka-api: board: background refresh: {e}");
            }
            *lock(&inner.refreshing) = false;
        })
        .is_ok()
}

impl Board for Cli {
    fn snapshot(&self) -> Result<Value, String> {
        match self.inner.cached() {
            Some((age, value)) if age < self.inner.fresh => Ok(value),
            Some((age, value)) if age < self.inner.stale_max => {
                let mut refreshing = lock(&self.inner.refreshing);
                if !*refreshing {
                    *refreshing = background(Arc::clone(&self.inner));
                }
                Ok(value)
            }
            _ => self.inner.refresh(),
        }
    }

    fn refreshing(&self) -> bool {
        *lock(&self.inner.refreshing)
    }
}

/// Runs `<argv> board --json` with the environment cleared to [`KEPT_ENV`] and `HIVE_CONFIG`.
fn run(cli: &HiveCli) -> Result<Value, String> {
    let (program, args) = cli
        .argv
        .split_first()
        .ok_or_else(|| "hive_mcp.hive_command is empty".to_owned())?;
    let mut command = Command::new(program);
    command
        .args(args)
        .args(["board", "--json"])
        .env_clear()
        .env("HIVE_CONFIG", &cli.config)
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());
    for name in KEPT_ENV {
        if let Some(value) = std::env::var_os(name) {
            command.env(name, value);
        }
    }
    let mut child = command
        .spawn()
        .map_err(|e| format!("the hive's CLI could not be started: {e}"))?;
    let stdout = reader(child.stdout.take(), MAX_STDOUT);
    let stderr = reader(child.stderr.take(), MAX_STDERR);
    let status = wait(&mut child, TIMEOUT)?;
    let out = stdout.join().unwrap_or_default();
    let err = stderr.join().unwrap_or_default();
    if out.len() > MAX_STDOUT {
        return Err("the hive's board is larger than is read".into());
    }
    if !status.success() {
        let last = String::from_utf8_lossy(&err)
            .lines()
            .rev()
            .find(|l| !l.trim().is_empty())
            .unwrap_or("")
            .chars()
            .take(200)
            .collect::<String>();
        return Err(format!("the hive's CLI failed ({status}): {last}"));
    }
    serde_json::from_slice(&out).map_err(|e| format!("the hive's board is not JSON: {e}"))
}

fn reader<R: std::io::Read + Send + 'static>(
    pipe: Option<R>,
    cap: usize,
) -> thread::JoinHandle<Vec<u8>> {
    thread::spawn(move || {
        let mut out = Vec::new();
        if let Some(pipe) = pipe {
            // One byte past the cap tells a too long output from one of exactly the cap.
            let _ = pipe
                .take(u64::try_from(cap).unwrap_or(u64::MAX).saturating_add(1))
                .read_to_end(&mut out);
        }
        out
    })
}

fn wait(child: &mut Child, timeout: Duration) -> Result<std::process::ExitStatus, String> {
    let started = Instant::now();
    loop {
        match child.try_wait() {
            Ok(Some(status)) => return Ok(status),
            Ok(None) if started.elapsed() >= timeout => {
                let _ = child.kill();
                let _ = child.wait();
                return Err(format!(
                    "the hive's CLI did not finish within {} s",
                    timeout.as_secs()
                ));
            }
            Ok(None) => thread::sleep(POLL),
            Err(e) => return Err(format!("the hive's CLI: {e}")),
        }
    }
}

/// The column of a card of the hive's column `column` with `state` and wait `cause`.
pub fn column_of(column: &str, state: &str, cause: Option<&str>) -> Option<&'static str> {
    match (column, state, cause) {
        ("in_progress", "check" | "review", _) => Some("check"),
        ("in_progress", _, _) => Some("working"),
        ("waiting", _, Some("queue")) => Some("queue"),
        ("waiting", _, _) => Some("waiting"),
        ("done", _, _) => Some("done"),
        _ => None,
    }
}

/// The whole seconds of a Unix time the hive writes as a float.
#[allow(clippy::cast_possible_truncation)] // a finite time within the bounds checked first
fn int(value: &Value) -> Option<i64> {
    value
        .as_f64()
        .filter(|f| f.is_finite() && f.abs() < 1e15)
        .map(|f| f.floor() as i64)
}

/// The client's entry of one card of the hive's board.
fn entry(card: &Value, column: &str, now: i64, local: &dyn Fn(i64) -> String) -> Value {
    let mut out = Map::new();
    for key in [
        "id",
        "title",
        "state",
        "card_class",
        "step",
        "round",
        "parent",
    ] {
        if let Some(v) = card.get(key).filter(|v| !v.is_null()) {
            out.insert(key.into(), v.clone());
        }
    }
    let created = int(&card["created_at"]);
    if let Some(at) = created {
        out.insert("created_local".into(), json!(local(at)));
    }
    let since = if column == "waiting" || column == "queue" {
        int(&card["waiting_since"]).or(created)
    } else if column == "done" {
        None
    } else {
        int(&card["updated_at"]).or(created)
    };
    if let Some(at) = since {
        out.insert("since_local".into(), json!(local(at)));
        out.insert("for_s".into(), json!((now - at).max(0)));
    }
    if column == "done"
        && let Some(at) = int(&card["finished_at"])
    {
        out.insert("finished_local".into(), json!(local(at)));
        if let Some(start) = created {
            out.insert("took_s".into(), json!((at - start).max(0)));
        }
    }
    if let Some(cause) = card["cause"].as_str() {
        let mut wait = Map::new();
        wait.insert("cause".into(), json!(cause));
        if let Some(reason) = card["reason"].as_str().filter(|r| !r.trim().is_empty()) {
            wait.insert(
                "reason".into(),
                json!(reason.chars().take(300).collect::<String>()),
            );
        }
        if let Some(cards) = card["cards"].as_array().filter(|c| !c.is_empty()) {
            wait.insert("cards".into(), Value::Array(cards.clone()));
        }
        if let Some(until) = int(&card["until"]) {
            // A hold more than a year ahead is a hold without a date.
            if until - now <= 366 * 86_400 {
                wait.insert("until_local".into(), json!(local(until)));
            } else {
                wait.insert("open_ended".into(), json!(true));
            }
        }
        out.insert("wait".into(), Value::Object(wait));
    }
    Value::Object(out)
}

/// The agents' board of `snapshot` at `now`: `{"columns": [{key, count, cards}]}` in
/// [`COLUMNS`] order, the hive's order kept in each, at most [`MAX_DONE`] done cards.
pub fn columns(snapshot: &Value, now: i64, local: &dyn Fn(i64) -> String) -> Value {
    let mut split: Vec<(&str, Vec<Value>)> = COLUMNS.iter().map(|c| (*c, Vec::new())).collect();
    for hive_column in ["in_progress", "waiting", "done"] {
        for card in snapshot["columns"][hive_column]
            .as_array()
            .map_or(&[][..], Vec::as_slice)
        {
            let Some(key) = column_of(
                hive_column,
                card["state"].as_str().unwrap_or(""),
                card["cause"].as_str(),
            ) else {
                continue;
            };
            if let Some((_, list)) = split.iter_mut().find(|(k, _)| *k == key) {
                list.push(entry(card, key, now, local));
            }
        }
    }
    let columns: Vec<Value> = split
        .into_iter()
        .map(|(key, mut cards)| {
            let count = cards.len();
            if key == "done" {
                cards.truncate(MAX_DONE);
            }
            json!({"key": key, "count": count, "cards": cards})
        })
        .collect();
    json!({"now_local": local(now), "columns": columns})
}

/// Whether a card is the owner's work, not the hive's own housekeeping.
fn owners(card: &Value) -> bool {
    !matches!(card["card_class"].as_str(), Some("system" | "series_run"))
}

/// Home's "done today": the owner's cards the hive finished on the owner's day `today`
/// (`day_of` gives the logical day of a Unix time), newest first.
pub fn done_today(snapshot: &Value, today: &str, day_of: &dyn Fn(i64) -> String) -> Value {
    let mut list: Vec<(i64, Value)> = snapshot["columns"]["done"]
        .as_array()
        .map_or(&[][..], Vec::as_slice)
        .iter()
        .filter(|card| owners(card))
        .filter_map(|card| {
            let at = int(&card["finished_at"])?;
            (day_of(at) == today).then(|| (at, card.clone()))
        })
        .collect();
    list.sort_by_key(|a| std::cmp::Reverse(a.0));
    Value::Array(
        list.into_iter()
            .take(MAX_HOME)
            .map(|(_, card)| json!({"id": card["id"], "title": card["title"], "kind": "card"}))
            .collect(),
    )
}

/// Whether an open series of the hive's `series` list is one Home shows: a plugin's schedule
/// (`source` `plugin:<name>`) or a reminder series (a `reminder` text), the owner's either way.
fn owners_series(series: &Value) -> bool {
    series["source"]
        .as_str()
        .is_some_and(|s| s.starts_with("plugin:"))
        || series["reminder"]
            .as_str()
            .is_some_and(|r| !r.trim().is_empty())
}

/// Home's "next": the owner's cards the hive holds until a time within [`HORIZON_S`] of `now`,
/// and the next start of each owner's open series (`owners_series`) within it, soonest first,
/// each with that time as the install's wall time.
pub fn next(snapshot: &Value, now: i64, local: &dyn Fn(i64) -> String) -> Value {
    let within = |at: i64| at > now && at - now <= HORIZON_S;
    let cards = snapshot["columns"]["waiting"]
        .as_array()
        .map_or(&[][..], Vec::as_slice)
        .iter()
        .filter(|card| owners(card) && card["cause"] == "hold")
        .filter_map(|card| {
            let until = int(&card["until"])?;
            within(until).then_some((until, card, "card"))
        });
    let series = snapshot["series"]
        .as_array()
        .map_or(&[][..], Vec::as_slice)
        .iter()
        .filter(|series| owners_series(series))
        .filter_map(|series| {
            let at = int(&series["next_start"])?;
            within(at).then_some((at, series, "series"))
        });
    let mut list: Vec<(i64, &Value, &str)> = cards.chain(series).collect();
    list.sort_by_key(|a| a.0);
    Value::Array(
        list.into_iter()
            .take(MAX_HOME)
            .map(|(at, card, kind)| {
                json!({"id": card["id"], "title": card["title"], "kind": kind, "at_local": local(at)})
            })
            .collect(),
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A hive CLI that counts its runs, takes `delay` seconds and prints `{"n": <run>}`.
    fn counting_cli(name: &str, delay: &str) -> HiveCli {
        let dir =
            std::env::temp_dir().join(format!("paseka-api-board-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let script = dir.join("hive.sh");
        let count = dir.join("runs");
        std::fs::write(
            &script,
            format!(
                "n=$(( $(cat {c} 2>/dev/null || echo 0) + 1 )); echo $n > {c}; sleep {delay}; \
                 printf '{{\"n\": %s}}' $n\n",
                c = count.display()
            ),
        )
        .unwrap();
        HiveCli {
            argv: vec!["/bin/sh".into(), script.display().to_string()],
            config: dir.join("hive.toml"),
        }
    }

    fn settle(board: &Cli) {
        let until = Instant::now() + Duration::from_secs(20);
        while board.refreshing() && Instant::now() < until {
            thread::sleep(Duration::from_millis(20));
        }
        assert!(!board.refreshing(), "the background run did not end");
    }

    #[test]
    fn a_stale_board_is_served_at_once_and_refreshed_behind() {
        let board = Cli::with_ages(
            counting_cli("swr", "1"),
            Duration::ZERO,
            Duration::from_secs(600),
        );
        assert_eq!(board.snapshot().unwrap(), json!({"n": 1}));
        let started = Instant::now();
        assert_eq!(board.snapshot().unwrap(), json!({"n": 1}));
        assert!(
            started.elapsed() < Duration::from_millis(500),
            "a stale snapshot waited for the CLI: {:?}",
            started.elapsed()
        );
        assert!(board.refreshing());
        // A second request while the run goes starts no other run.
        assert_eq!(board.snapshot().unwrap(), json!({"n": 1}));
        settle(&board);
        assert_eq!(board.snapshot().unwrap(), json!({"n": 2}));
        settle(&board);
    }

    #[test]
    fn a_board_older_than_stale_max_waits_for_a_run() {
        let board = Cli::with_ages(counting_cli("old", "0"), Duration::ZERO, Duration::ZERO);
        assert_eq!(board.snapshot().unwrap(), json!({"n": 1}));
        assert_eq!(board.snapshot().unwrap(), json!({"n": 2}));
        assert!(!board.refreshing());
    }

    #[test]
    fn a_fresh_board_runs_the_cli_once() {
        let board = Cli::new(counting_cli("fresh", "0"));
        assert_eq!(board.snapshot().unwrap(), json!({"n": 1}));
        assert_eq!(board.snapshot().unwrap(), json!({"n": 1}));
        assert!(!board.refreshing());
    }

    fn local(t: i64) -> String {
        format!("T{t}")
    }

    fn snapshot() -> Value {
        json!({"now": 1000.5, "done_window_s": 172_800, "archive": [], "columns": {
            "in_progress": [
                {"id": "h_00000001", "title": "runs", "state": "running", "card_class": "owner_task",
                 "step": 3, "round": 1, "created_at": 100.0, "updated_at": 400.0},
                {"id": "h_00000002", "title": "checked", "state": "check", "card_class": "owner_task",
                 "step": 2, "round": 2, "created_at": 200.0, "updated_at": 900.0}],
            "waiting": [
                {"id": "h_00000003", "title": "queued", "state": "queued", "card_class": "owner_task",
                 "created_at": 300.0, "badge": "slot", "cause": "queue", "reason": null, "cards": [],
                 "until": null, "waiting_since": 950.0},
                {"id": "h_00000004", "title": "held", "state": "created", "card_class": "owner_task",
                 "created_at": 50.0, "badge": "external", "cause": "hold", "reason": null, "cards": [],
                 "until": 5000.0, "waiting_since": 60.0},
                {"id": "h_00000005", "title": "forever", "state": "created", "card_class": "owner_task",
                 "created_at": 50.0, "badge": "external", "cause": "hold", "reason": null, "cards": [],
                 "until": 999_999_999.0, "waiting_since": 60.0},
                {"id": "h_00000006", "title": "deps", "state": "blocked", "card_class": "owner_task",
                 "created_at": 70.0, "badge": "card", "cause": "dependency", "reason": "x",
                 "cards": ["h_00000001"], "until": null, "waiting_since": 80.0},
                {"id": "h_00000007", "title": "sys", "state": "created", "card_class": "system",
                 "created_at": 50.0, "badge": "external", "cause": "hold", "reason": null, "cards": [],
                 "until": 3000.0, "waiting_since": 60.0}],
            "done": [
                {"id": "h_00000008", "title": "today", "state": "done", "card_class": "owner_task",
                 "created_at": 10.0, "finished_at": 990.0},
                {"id": "h_00000009", "title": "yesterday", "state": "done", "card_class": "owner_task",
                 "created_at": 10.0, "finished_at": 20.0},
                {"id": "h_0000000a", "title": "housekeeping", "state": "done", "card_class": "system",
                 "created_at": 10.0, "finished_at": 995.0}]}})
    }

    #[test]
    fn five_columns_split_by_state_and_cause() {
        let board = columns(&snapshot(), 1000, &local);
        let keys: Vec<&str> = board["columns"]
            .as_array()
            .unwrap()
            .iter()
            .map(|c| c["key"].as_str().unwrap())
            .collect();
        assert_eq!(keys, COLUMNS);
        let ids = |i: usize| -> Vec<String> {
            board["columns"][i]["cards"]
                .as_array()
                .unwrap()
                .iter()
                .map(|c| c["id"].as_str().unwrap().to_owned())
                .collect()
        };
        assert_eq!(ids(0), ["h_00000003"]);
        assert_eq!(ids(1), ["h_00000001"]);
        assert_eq!(
            ids(2),
            ["h_00000004", "h_00000005", "h_00000006", "h_00000007"]
        );
        assert_eq!(ids(3), ["h_00000002"]);
        assert_eq!(ids(4), ["h_00000008", "h_00000009", "h_0000000a"]);
        let working = &board["columns"][1]["cards"][0];
        assert_eq!(working["since_local"], "T400");
        assert_eq!(working["for_s"], 600);
        let held = &board["columns"][2]["cards"][0];
        assert_eq!(held["wait"]["cause"], "hold");
        assert_eq!(held["wait"]["until_local"], "T5000");
        assert_eq!(held["for_s"], 940);
        assert_eq!(board["columns"][2]["cards"][1]["wait"]["open_ended"], true);
        assert_eq!(
            board["columns"][2]["cards"][2]["wait"]["cards"],
            json!(["h_00000001"])
        );
        let done = &board["columns"][4]["cards"][0];
        assert_eq!(done["finished_local"], "T990");
        assert_eq!(done["took_s"], 980);
        assert!(done.get("for_s").is_none());
    }

    #[test]
    fn home_lists_only_the_owners_cards() {
        let day_of = |t: i64| if t >= 500 { "today" } else { "before" }.to_owned();
        let done = done_today(&snapshot(), "today", &day_of);
        assert_eq!(
            done,
            json!([{"id": "h_00000008", "title": "today", "kind": "card"}])
        );
        let next = next(&snapshot(), 1000, &local);
        assert_eq!(
            next,
            json!([{"id": "h_00000004", "title": "held", "kind": "card", "at_local": "T5000"}])
        );
    }

    #[test]
    fn next_adds_the_owners_series_within_two_weeks() {
        let mut snap = snapshot();
        snap["series"] = json!([
            {"id": "h_000000a1", "title": "Питание: что вы ели?", "source": "plugin:nutrition",
             "reminder": "Что вы ели?", "next_start": 2000.0},
            {"id": "h_000000a2", "title": "Позвонить маме", "source": "msg:1", "reminder": "Позвони маме",
             "next_start": 6000.0},
            {"id": "h_000000a3", "title": "Утренняя сводка", "source": "cron:1", "reminder": null,
             "next_start": 1500.0},
            {"id": "h_000000a4", "title": "Питание: итоги", "source": "plugin:nutrition", "reminder": "Итоги",
             "next_start": 1_210_601.0},
            {"id": "h_000000a5", "title": "без времени", "source": "plugin:x", "reminder": "x", "next_start": null}]);
        let next = next(&snap, 1000, &local);
        assert_eq!(
            next,
            json!([
                {"id": "h_000000a1", "title": "Питание: что вы ели?", "kind": "series", "at_local": "T2000"},
                {"id": "h_00000004", "title": "held", "kind": "card", "at_local": "T5000"},
                {"id": "h_000000a2", "title": "Позвонить маме", "kind": "series", "at_local": "T6000"}])
        );
    }

    #[test]
    fn an_unknown_column_is_left_out() {
        assert_eq!(column_of("archive", "done", None), None);
        assert_eq!(column_of("in_progress", "review", None), Some("check"));
        assert_eq!(
            column_of("waiting", "queued", Some("retry")),
            Some("waiting")
        );
    }

    #[test]
    fn the_cli_runs_with_its_config_and_a_cleared_environment() {
        let dir = std::env::temp_dir().join(format!("paseka-api-board-{}", std::process::id()));
        let _ = std::fs::create_dir_all(&dir);
        let script = dir.join("hive.sh");
        std::fs::write(
            &script,
            "#!/bin/sh\n[ \"$1 $2\" = 'board --json' ] || exit 3\n[ -z \"$SECRET\" ] || exit 4\nprintf '{\"columns\":{},\"config\":\"%s\"}' \"$HIVE_CONFIG\"\n",
        )
        .unwrap();
        let cli = HiveCli {
            argv: vec!["/bin/sh".into(), script.display().to_string()],
            config: PathBuf::from("/etc/hive.toml"),
        };
        let board = Cli::new(cli);
        assert_eq!(board.snapshot().unwrap()["config"], "/etc/hive.toml");
        let failing = HiveCli {
            argv: vec![
                "/bin/sh".into(),
                "-c".into(),
                "echo oops >&2; exit 5".into(),
            ],
            config: PathBuf::from("/etc/hive.toml"),
        };
        let e = run(&failing).unwrap_err();
        assert!(e.contains("oops"), "{e}");
        let _ = std::fs::remove_dir_all(&dir);
    }
}
