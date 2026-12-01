//! The hive's board for the dashboard (ADR-0130, amendment of 2026-11-30; ADR-0145): the hive read
//! only through its long-lived reader `<hive_mcp.hive_command> reader` (`HIVE_CONFIG=hive_mcp.hive_config`,
//! the keys `paseka-hive-mcp` reads), started once and asked over its stdin and stdout, so a read
//! costs no process start; the CLI's `board --json`, `inspect` and `file` only while the hive has
//! no reader. The board snapshot is kept for [`FRESH`]; and the plain views the client shows of
//! it: the agents' board in five columns, and Home's "done today" and "next" (held cards and the
//! next start of the owner's series from the board's `series`).
//!
//! Once there is a snapshot, every request is answered from it at once, however old it is, while
//! one background read refreshes it when it is older than [`FRESH`] (the answer says
//! `refreshing` and the snapshot's age); only the first request after a start waits, and
//! [`Board::warm`] reads the first snapshot before any request comes.
//!
//! The hive decides where a card stands (`hive-py`, `api.board`); this module only splits the
//! hive's columns `in_progress` and `waiting` by the card's state and wait cause, and writes each
//! time as the install's wall time, so the client converts no epoch (ADR-0130 section 4).

use std::collections::HashMap;
use std::io::{BufRead as _, BufReader, Read as _, Write as _};
use std::path::PathBuf;
use std::process::{Child, ChildStdin, Command, Stdio};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex, MutexGuard, mpsc};
use std::thread;
use std::time::{Duration, Instant};

use serde_json::{Map, Value, json};

/// How long one snapshot is served before a background read refreshes it.
pub const FRESH: Duration = Duration::from_secs(15);
/// The longest one CLI run, or one answer of the reader, may take before it is killed.
pub const TIMEOUT: Duration = Duration::from_secs(20);
/// After the reader ended without one answer (a hive without `reader`, a broken install), the
/// CLI serves for this long before the reader is started again.
pub const READER_BACKOFF: Duration = Duration::from_secs(60);
/// The most bytes of stdout read (of one CLI run, or of one answer line of the reader).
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
/// The most characters of a card's report the card view gives (`file <id> REPORT.md`).
pub const MAX_REPORT: usize = 64 * 1024;
/// The most characters of a goal, a judge's reason or a steer the card view gives.
pub const MAX_TEXT: usize = 6000;
/// The most characters of a gate's output, an error or a head's command the card view gives.
pub const MAX_LINE: usize = 2000;
/// The most recent actions of a working head the card view gives.
pub const MAX_ACTIONS: usize = 10;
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

/// What gives the hive's board snapshot: the hive, or a stand-in in tests.
pub trait Board: Send + Sync {
    /// The hive's board (`api.board`, the CLI's `board --json`).
    ///
    /// # Errors
    /// One line saying why there is no snapshot.
    fn snapshot(&self) -> Result<Value, String>;

    /// Whether a newer snapshot is being read now, so the client asks again soon.
    fn refreshing(&self) -> bool {
        false
    }

    /// How old the snapshot [`Board::snapshot`] gave is; none when it is read for the request.
    fn age(&self) -> Option<Duration> {
        None
    }

    /// Reads the first snapshot in the background, so that no request waits for it.
    fn warm(&self) {}

    /// One card from the inside, read only: the hive's `inspect` of the card (its dashboard view)
    /// and, when the card's workspace has one, its `REPORT.md`; none for a card the hive does not
    /// know.
    ///
    /// # Errors
    /// One line saying why the card cannot be read.
    fn card(&self, id: &str) -> Result<Option<CardRead>, String> {
        let _ = id;
        Err("this board reads no single card".into())
    }
}

/// What the hive gives of one card.
#[derive(Debug, Clone, PartialEq)]
pub struct CardRead {
    /// The card's `inspect` snapshot.
    pub inspect: Value,
    /// Its `REPORT.md` as `file <id> REPORT.md` gives it, none when the card has no report file.
    pub report: Option<Value>,
}

/// Whether `id` is a hive card's id: `h_` and 4 to 32 lowercase hex digits.
pub fn card_id(id: &str) -> bool {
    id.strip_prefix("h_").is_some_and(|hex| {
        (4..=32).contains(&hex.len())
            && hex
                .bytes()
                .all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b))
    })
}

/// The board of the hive: its reader, else its CLI; one board read at a time, at most one per
/// [`FRESH`]; cards read in parallel.
pub struct Cli {
    inner: Arc<Inner>,
}

struct Inner {
    cli: HiveCli,
    fresh: Duration,
    reader: Reader,
    /// The last snapshot and when its read ended.
    cache: Mutex<Option<(Instant, Value)>>,
    /// Held for the whole of a board read: one at a time.
    run: Mutex<()>,
    /// Whether a background read is going.
    refreshing: Mutex<bool>,
    /// Held for a card read through the CLI (two Python processes of 30 to 40 MB under the
    /// unit's memory cap), never for one through the reader.
    cli_card: Mutex<()>,
}

impl Cli {
    /// The board of `cli`.
    pub fn new(cli: HiveCli) -> Self {
        Self::with_ages(cli, FRESH)
    }

    /// The board of `cli` with its snapshot fresh for `fresh`.
    pub fn with_ages(cli: HiveCli, fresh: Duration) -> Self {
        Self::with_timeouts(cli, fresh, TIMEOUT)
    }

    /// The board of `cli` with its snapshot fresh for `fresh` and the reader's answers awaited
    /// for `timeout`.
    pub fn with_timeouts(cli: HiveCli, fresh: Duration, timeout: Duration) -> Self {
        Self {
            inner: Arc::new(Inner {
                reader: Reader::new(cli.clone(), timeout),
                cli,
                fresh,
                cache: Mutex::new(None),
                run: Mutex::new(()),
                refreshing: Mutex::new(false),
                cli_card: Mutex::new(()),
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

    /// One read of the board that stores its snapshot; a request that finds a read going waits
    /// for it and takes its snapshot when it is fresh.
    fn refresh(&self) -> Result<Value, String> {
        let _run = lock(&self.run);
        if let Some((age, value)) = self.cached()
            && age < self.fresh
        {
            return Ok(value);
        }
        let value = match self.reader.ask(json!({"op": "board"})) {
            Some(Ok(Answer::Ok(value))) => value,
            Some(Ok(Answer::None)) => return Err("the hive's reader gave no board".into()),
            Some(Err(e)) => return Err(e),
            None => run(&self.cli)?,
        };
        *lock(&self.cache) = Some((Instant::now(), value.clone()));
        Ok(value)
    }
}

/// Starts one background read of `inner`, which clears `refreshing` when it ends; whether it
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

impl Cli {
    fn refresh_behind(&self) {
        let mut refreshing = lock(&self.inner.refreshing);
        if !*refreshing {
            *refreshing = background(Arc::clone(&self.inner));
        }
    }

    /// A card through the CLI: `inspect <id> --json --no-github` and `file <id> REPORT.md`.
    fn cli_card(&self, id: &str) -> Result<Option<CardRead>, String> {
        let _one = lock(&self.inner.cli_card);
        let cli = &self.inner.cli;
        let inspect = match run_args(cli, &["inspect", id, "--json", "--no-github"]) {
            Ok(out) => serde_json::from_slice::<Value>(&out)
                .map_err(|e| format!("the hive's card is not JSON: {e}"))?,
            Err(Failure::Refused(line)) if line.ends_with("no such card") => return Ok(None),
            Err(Failure::Refused(line)) => return Err(format!("the hive's CLI failed: {line}")),
            Err(Failure::Other(e)) => return Err(e),
        };
        let limit = MAX_REPORT.to_string();
        // A card without REPORT.md (not run yet, or a report kept in the hive only) has none.
        let report = run_args(cli, &["file", id, "REPORT.md", "--limit", &limit])
            .ok()
            .and_then(|out| serde_json::from_slice::<Value>(&out).ok())
            .filter(|v| v["text"].is_string());
        Ok(Some(CardRead { inspect, report }))
    }
}

impl Board for Cli {
    fn snapshot(&self) -> Result<Value, String> {
        match self.inner.cached() {
            Some((age, value)) => {
                if age >= self.inner.fresh {
                    self.refresh_behind();
                }
                Ok(value)
            }
            None => self.inner.refresh(),
        }
    }

    fn refreshing(&self) -> bool {
        *lock(&self.inner.refreshing)
    }

    fn age(&self) -> Option<Duration> {
        self.inner.cached().map(|(age, _)| age)
    }

    fn warm(&self) {
        if self.inner.cached().is_none() {
            self.refresh_behind();
        }
    }

    fn card(&self, id: &str) -> Result<Option<CardRead>, String> {
        if !card_id(id) {
            return Ok(None);
        }
        let request = json!({"op": "card", "card": id, "report_limit": MAX_REPORT});
        match self.inner.reader.ask(request) {
            Some(Ok(Answer::Ok(mut read))) => {
                let report = Some(read["report"].take()).filter(|v| v["text"].is_string());
                let inspect = read["inspect"].take();
                if inspect.is_object() {
                    Ok(Some(CardRead { inspect, report }))
                } else {
                    Err("the hive's reader gave a card without its snapshot".into())
                }
            }
            Some(Ok(Answer::None)) => Ok(None),
            Some(Err(e)) => Err(e),
            None => self.cli_card(id),
        }
    }
}

/// One answer of the reader.
#[derive(Debug)]
enum Answer {
    /// `ok`: the value asked for.
    Ok(Value),
    /// `none`: the hive does not know the card.
    None,
}

/// What the reader's stdout thread hands a waiting request.
#[derive(Debug)]
enum Handed {
    /// The reader's answer.
    Answer(Answer),
    /// The reader's `error` line.
    Failed(String),
    /// The reader ended before it answered; the request goes to the CLI.
    Gone,
}

/// The hive's long-lived reader `<argv> reader` (hive-py `hive/reader.py`): one JSON request per
/// line on its stdin, one answer per line on its stdout, matched by `id`, several at once.
/// Started on the first read and kept; started again after it ends; while it cannot start or
/// ends without one answer, [`Reader::ask`] gives none and the CLI serves.
struct Reader {
    cli: HiveCli,
    timeout: Duration,
    proc: Mutex<Option<Proc>>,
    next: AtomicU64,
    /// Until when the CLI serves instead (the reader ended without an answer).
    off_until: Arc<Mutex<Option<Instant>>>,
}

struct Proc {
    child: Child,
    stdin: ChildStdin,
    /// The requests sent and not answered yet.
    pending: Arc<Mutex<HashMap<u64, mpsc::Sender<Handed>>>>,
    /// Cleared by the stdout thread when the reader's stdout ends.
    alive: Arc<AtomicBool>,
}

impl Proc {
    fn stop(mut self) {
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}

impl Reader {
    fn new(cli: HiveCli, timeout: Duration) -> Self {
        Self {
            cli,
            timeout,
            proc: Mutex::new(None),
            next: AtomicU64::new(1),
            off_until: Arc::new(Mutex::new(None)),
        }
    }

    /// The reader's answer to `request` (without `id`); none when the reader is not available, so
    /// the CLI serves this request.
    fn ask(&self, mut request: Value) -> Option<Result<Answer, String>> {
        let id = self.next.fetch_add(1, Ordering::Relaxed);
        request["id"] = json!(id);
        let mut line = request.to_string();
        line.push('\n');
        let (tx, rx) = mpsc::channel();
        let (pending, alive) = {
            let mut slot = lock(&self.proc);
            if let Some(p) = slot.take_if(|p| !p.alive.load(Ordering::Acquire)) {
                p.stop();
            }
            if slot.is_none() {
                *slot = Some(self.start()?);
            }
            let proc = slot.as_mut()?;
            lock(&proc.pending).insert(id, tx);
            if proc
                .stdin
                .write_all(line.as_bytes())
                .and_then(|()| proc.stdin.flush())
                .is_err()
            {
                if let Some(p) = slot.take() {
                    p.stop();
                }
                return None;
            }
            (Arc::clone(&proc.pending), Arc::clone(&proc.alive))
        };
        match rx.recv_timeout(self.timeout) {
            Ok(Handed::Answer(answer)) => Some(Ok(answer)),
            Ok(Handed::Failed(e)) => Some(Err(e)),
            Ok(Handed::Gone) | Err(mpsc::RecvTimeoutError::Disconnected) => None,
            Err(mpsc::RecvTimeoutError::Timeout) => {
                lock(&pending).remove(&id);
                // A reader that does not answer in time is stopped; the next read starts another.
                let mut slot = lock(&self.proc);
                if let Some(p) = slot.take_if(|p| Arc::ptr_eq(&p.alive, &alive)) {
                    p.stop();
                }
                Some(Err(format!(
                    "the hive's reader did not answer within {} s",
                    self.timeout.as_secs()
                )))
            }
        }
    }

    /// Starts the reader with its stdout and stderr threads; none while it is off.
    fn start(&self) -> Option<Proc> {
        if lock(&self.off_until).is_some_and(|until| Instant::now() < until) {
            return None;
        }
        let mut command = command(&self.cli, &["reader"])
            .map_err(|e| eprintln!("paseka-api: board: {e}"))
            .ok()?;
        command.stdin(Stdio::piped());
        let mut child = match command.spawn() {
            Ok(child) => child,
            Err(e) => {
                eprintln!("paseka-api: board: the hive's reader could not be started: {e}");
                *lock(&self.off_until) = Some(Instant::now() + READER_BACKOFF);
                return None;
            }
        };
        let (Some(stdin), Some(stdout), Some(stderr)) =
            (child.stdin.take(), child.stdout.take(), child.stderr.take())
        else {
            let _ = child.kill();
            let _ = child.wait();
            return None;
        };
        let pending: Arc<Mutex<HashMap<u64, mpsc::Sender<Handed>>>> = Arc::default();
        let alive = Arc::new(AtomicBool::new(true));
        let (p, a, off) = (
            Arc::clone(&pending),
            Arc::clone(&alive),
            Arc::clone(&self.off_until),
        );
        let started = thread::Builder::new()
            .name("hive-reader".into())
            .spawn(move || answers(stdout, &p, &a, &off))
            .is_ok();
        let _ = thread::Builder::new()
            .name("hive-reader-err".into())
            .spawn(move || {
                for line in BufReader::new(stderr.take(MAX_STDERR as u64)).lines() {
                    let Ok(line) = line else { break };
                    let line: String = line.chars().take(200).collect();
                    eprintln!("paseka-api: board: hive reader: {line}");
                }
            });
        let proc = Proc {
            child,
            stdin,
            pending,
            alive,
        };
        if started {
            Some(proc)
        } else {
            proc.stop();
            None
        }
    }
}

/// The reader's stdout thread: hands each answer to its request; at the end of stdout, hands
/// every waiting request [`Gone`] and, when the reader never answered, turns it off for
/// [`READER_BACKOFF`].
fn answers(
    stdout: std::process::ChildStdout,
    pending: &Mutex<HashMap<u64, mpsc::Sender<Handed>>>,
    alive: &AtomicBool,
    off_until: &Mutex<Option<Instant>>,
) {
    let mut out = BufReader::new(stdout);
    let mut answered = false;
    let mut line = Vec::new();
    loop {
        line.clear();
        match (&mut out)
            .take(MAX_STDOUT as u64 + 1)
            .read_until(b'\n', &mut line)
        {
            Ok(0) | Err(_) => break,
            Ok(n) if n > MAX_STDOUT => {
                eprintln!("paseka-api: board: the hive's reader wrote a line longer than is read");
                break;
            }
            Ok(_) => {}
        }
        let Ok(mut v) = serde_json::from_slice::<Value>(&line) else {
            continue;
        };
        let Some(id) = v["id"].as_u64() else { continue };
        answered = true;
        let handed = if v.get("ok").is_some() {
            Handed::Answer(Answer::Ok(v["ok"].take()))
        } else if v["none"] == json!(true) {
            Handed::Answer(Answer::None)
        } else {
            let e = v["error"].as_str().unwrap_or("no answer").chars().take(300);
            Handed::Failed(format!(
                "the hive's reader failed: {}",
                e.collect::<String>()
            ))
        };
        if let Some(tx) = lock(pending).remove(&id) {
            let _ = tx.send(handed);
        }
    }
    alive.store(false, Ordering::Release);
    if !answered {
        eprintln!(
            "paseka-api: board: the hive's reader ended without an answer; the CLI serves for {} s",
            READER_BACKOFF.as_secs()
        );
        *lock(off_until) = Some(Instant::now() + READER_BACKOFF);
    }
    for (_, tx) in lock(pending).drain() {
        let _ = tx.send(Handed::Gone);
    }
}

/// Runs `<argv> board --json` with the environment cleared to [`KEPT_ENV`] and `HIVE_CONFIG`.
fn run(cli: &HiveCli) -> Result<Value, String> {
    let out = run_args(cli, &["board", "--json"]).map_err(|e| match e {
        Failure::Refused(line) => format!("the hive's CLI failed: {line}"),
        Failure::Other(e) => e,
    })?;
    serde_json::from_slice(&out).map_err(|e| format!("the hive's board is not JSON: {e}"))
}

/// Why a run of the CLI gave no output.
#[derive(Debug)]
enum Failure {
    /// It exited with an error; the last line it wrote to stderr.
    Refused(String),
    /// It could not be started, timed out or wrote too much.
    Other(String),
}

/// `<argv> <extra>` with the environment cleared to [`KEPT_ENV`] and `HIVE_CONFIG`, stdout and
/// stderr piped, stdin closed.
fn command(cli: &HiveCli, extra: &[&str]) -> Result<Command, String> {
    let (program, args) = cli
        .argv
        .split_first()
        .ok_or_else(|| "hive_mcp.hive_command is empty".to_owned())?;
    let mut command = Command::new(program);
    command
        .args(args)
        .args(extra)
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
    Ok(command)
}

/// Runs `<argv> <args>` with the environment cleared to [`KEPT_ENV`] and `HIVE_CONFIG`; its
/// stdout of at most [`MAX_STDOUT`] bytes.
fn run_args(cli: &HiveCli, extra: &[&str]) -> Result<Vec<u8>, Failure> {
    let mut child = command(cli, extra)
        .map_err(Failure::Other)?
        .spawn()
        .map_err(|e| Failure::Other(format!("the hive's CLI could not be started: {e}")))?;
    let stdout = reader(child.stdout.take(), MAX_STDOUT);
    let stderr = reader(child.stderr.take(), MAX_STDERR);
    let status = wait(&mut child, TIMEOUT).map_err(Failure::Other)?;
    let out = stdout.join().unwrap_or_default();
    let err = stderr.join().unwrap_or_default();
    if out.len() > MAX_STDOUT {
        return Err(Failure::Other(
            "the hive's answer is larger than is read".into(),
        ));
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
        return Err(Failure::Refused(format!("({status}) {last}")));
    }
    Ok(out)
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

/// `text` cut to `n` characters, with a mark of how many were left out.
fn cut(text: &str, n: usize) -> String {
    let count = text.chars().count();
    if count <= n {
        return text.to_owned();
    }
    let mut out: String = text.chars().take(n).collect();
    out.push_str("\n… [+");
    out.push_str(&(count - n).to_string());
    out.push(']');
    out
}

/// The string at `value`, cut to `n` characters; none for no string or a blank one.
fn text(value: &Value, n: usize) -> Option<Value> {
    value
        .as_str()
        .filter(|t| !t.trim().is_empty())
        .map(|t| json!(cut(t, n)))
}

/// `keys` of `from` copied into `out` as they are, a null left out.
fn copy(out: &mut Map<String, Value>, from: &Value, keys: &[&str]) {
    for key in keys {
        if let Some(v) = from.get(*key).filter(|v| !v.is_null()) {
            out.insert((*key).into(), v.clone());
        }
    }
}

/// `key` of `from` as the install's wall time under `name`, when it is a time.
fn time(
    out: &mut Map<String, Value>,
    name: &str,
    from: &Value,
    key: &str,
    local: &dyn Fn(i64) -> String,
) {
    if let Some(at) = int(&from[key]) {
        out.insert(name.into(), json!(local(at)));
    }
}

/// Where a card stands in the hive's queue and what it waits for.
fn wait_view(q: &Value, now: i64, local: &dyn Fn(i64) -> String) -> Value {
    let mut wait = Map::new();
    copy(
        &mut wait,
        q,
        &["column", "position", "queue_length", "retry_streak"],
    );
    if let Some(w) = q["wait"].as_object() {
        let w = Value::Object(w.clone());
        copy(&mut wait, &w, &["cause", "badge", "cards"]);
        if let Some(r) = text(&w["reason"], MAX_LINE) {
            wait.insert("reason".into(), r);
        }
        if let Some(until) = int(&w["until"]) {
            if until - now <= 366 * 86_400 {
                wait.insert("until_local".into(), json!(local(until)));
            } else {
                wait.insert("open_ended".into(), json!(true));
            }
        }
    }
    time(&mut wait, "retry_local", q, "retry_at", local);
    time(&mut wait, "since_local", q, "waiting_since", local);
    for key in ["executor_wait", "budget_wait"] {
        if let Some(v) = q.get(key).filter(|v| !v.is_null()) {
            wait.insert(key.into(), json!(cut(&v.to_string(), 300)));
        }
    }
    Value::Object(wait)
}

/// A card's epic, children, the cards it waits on and those that wait on it, as id, state and
/// title.
fn links_view(l: &Value) -> Value {
    let brief = |v: &Value| -> Value {
        let mut m = Map::new();
        copy(&mut m, v, &["id", "state", "title"]);
        Value::Object(m)
    };
    let list = |v: &Value| -> Value {
        Value::Array(
            v.as_array()
                .map_or(&[][..], Vec::as_slice)
                .iter()
                .map(|x| {
                    if x.is_string() {
                        json!({"id": x})
                    } else {
                        brief(x)
                    }
                })
                .collect(),
        )
    };
    let mut links = Map::new();
    for key in ["children", "blocked_by", "blocks", "followups"] {
        let v = list(&l[key]);
        if v.as_array().is_some_and(|a| !a.is_empty()) {
            links.insert(key.into(), v);
        }
    }
    for key in ["parent", "followup_of", "series"] {
        match &l[key] {
            Value::String(id) => {
                links.insert(key.into(), json!({"id": id}));
            }
            v @ Value::Object(_) => {
                links.insert(key.into(), brief(v));
            }
            _ => {}
        }
    }
    Value::Object(links)
}

/// Every round of a card: its runs, gate, judge, events and verdict.
fn rounds_view(rounds: &Value, local: &dyn Fn(i64) -> String) -> Value {
    let rounds: Vec<Value> = rounds
        .as_array()
        .map_or(&[][..], Vec::as_slice)
        .iter()
        .map(|r| {
            let mut round = Map::new();
            copy(&mut round, r, &["round"]);
            if let Some(v) = r["verdict"].as_object() {
                let v = Value::Object(v.clone());
                let mut m = Map::new();
                copy(&mut m, &v, &["result", "by", "detail"]);
                round.insert("verdict".into(), Value::Object(m));
            }
            let runs: Vec<Value> = r["runs"]
                .as_array()
                .map_or(&[][..], Vec::as_slice)
                .iter()
                .map(|run| {
                    let mut m = Map::new();
                    copy(
                        &mut m,
                        run,
                        &[
                            "role",
                            "member",
                            "vendor",
                            "model",
                            "effort",
                            "step",
                            "status",
                            "outcome",
                            "verdict",
                            "exit_code",
                            "duration_s",
                        ],
                    );
                    time(&mut m, "started_local", run, "started_at", local);
                    time(&mut m, "ended_local", run, "ended_at", local);
                    for key in ["error", "provider_failure"] {
                        if let Some(v) = text(&run[key], MAX_LINE) {
                            m.insert(key.into(), v);
                        }
                    }
                    if let Some(first) = run["report"]
                        .as_str()
                        .and_then(|t| t.lines().find(|l| !l.trim().is_empty()))
                    {
                        m.insert("result_line".into(), json!(cut(first.trim(), 400)));
                    }
                    Value::Object(m)
                })
                .collect();
            round.insert("runs".into(), Value::Array(runs));
            if let Some(g) = r["gate"].as_object() {
                let g = Value::Object(g.clone());
                let mut m = Map::new();
                copy(&mut m, &g, &["passed", "exit_code"]);
                if let Some(v) = text(&g["output"], MAX_LINE) {
                    m.insert("output".into(), v);
                }
                time(&mut m, "at_local", &g, "at", local);
                round.insert("gate".into(), Value::Object(m));
            }
            if let Some(j) = r["judge"].as_object() {
                let j = Value::Object(j.clone());
                let mut m = Map::new();
                copy(&mut m, &j, &["verdict"]);
                if let Some(v) = text(&j["reason"], MAX_TEXT) {
                    m.insert("reason".into(), v);
                }
                time(&mut m, "at_local", &j, "at", local);
                round.insert("judge".into(), Value::Object(m));
            }
            let events: Vec<Value> = r["events"]
                .as_array()
                .map_or(&[][..], Vec::as_slice)
                .iter()
                .map(|e| {
                    let mut m = Map::new();
                    copy(&mut m, e, &["kind"]);
                    time(&mut m, "at_local", e, "at", local);
                    if let Some(v) = text(&e["data"]["reason"], MAX_LINE) {
                        m.insert("reason".into(), v);
                    }
                    Value::Object(m)
                })
                .collect();
            if !events.is_empty() {
                round.insert("events".into(), Value::Array(events));
            }
            Value::Object(round)
        })
        .collect();
    Value::Array(rounds)
}

/// What a card's working heads do now: model, how long, what they wait on, their last actions.
fn heads_view(heads: &Value, local: &dyn Fn(i64) -> String) -> Value {
    let heads: Vec<Value> = heads
        .as_array()
        .map_or(&[][..], Vec::as_slice)
        .iter()
        .map(|head| {
            let mut m = Map::new();
            copy(
                &mut m,
                head,
                &[
                    "role",
                    "round",
                    "vendor",
                    "model",
                    "effort",
                    "status",
                    "running_s",
                    "heartbeat_age_s",
                ],
            );
            let w = &head["waiting_on"];
            if w.is_object() {
                let mut on = Map::new();
                copy(&mut on, w, &["for_s", "pull_requests", "workflow_runs"]);
                if let Some(v) = text(&w["now"], 300).or_else(|| text(&w["command"], 300)) {
                    on.insert("command".into(), v);
                }
                m.insert("waiting_on".into(), Value::Object(on));
            }
            let actions = head["actions"].as_array().map_or(&[][..], Vec::as_slice);
            let skip = actions.len().saturating_sub(MAX_ACTIONS);
            let actions: Vec<Value> = actions[skip..]
                .iter()
                .map(|a| {
                    let mut m = Map::new();
                    copy(&mut m, a, &["kind"]);
                    if let Some(v) = text(&a["text"], 300) {
                        m.insert("text".into(), v);
                    }
                    time(&mut m, "at_local", a, "at", local);
                    Value::Object(m)
                })
                .collect();
            m.insert("actions".into(), Value::Array(actions));
            Value::Object(m)
        })
        .collect();
    Value::Array(heads)
}

/// The client's view of one card (the dashboard's card on the agents' board, read only): what
/// it is and where it stands, what waits on what, every round with its runs, gate and judge,
/// what the working heads do now, the steers and the report. Built field by field from the
/// hive's `inspect` (which masks credentials) and `file REPORT.md`: no prompt, process id,
/// unit, path or token count; every time the install's wall time.
pub fn card_view(read: &CardRead, now: i64, local: &dyn Fn(i64) -> String) -> Value {
    let ins = &read.inspect;
    let c = &ins["card"];
    let mut out = Map::new();
    out.insert("id".into(), ins["card_id"].clone());
    copy(
        &mut out,
        c,
        &[
            "title",
            "kind",
            "state",
            "wait_reason",
            "card_class",
            "step",
            "round",
            "review",
            "source",
            "created_by",
            "acceptance_kind",
            "result",
        ],
    );
    for (key, n) in [
        ("goal", MAX_TEXT),
        ("judge_criteria", MAX_TEXT),
        ("feedback", MAX_TEXT),
        ("block_reason", MAX_LINE),
        ("acceptance", MAX_LINE),
    ] {
        if let Some(v) = text(&c[key], n) {
            out.insert(key.into(), v);
        }
    }
    time(&mut out, "created_local", c, "created_at", local);
    time(&mut out, "updated_local", c, "updated_at", local);
    time(&mut out, "finished_local", c, "finished_at", local);
    if let Some(start) = int(&c["created_at"]) {
        let end = int(&c["finished_at"]).unwrap_or(now);
        out.insert("age_s".into(), json!((end - start).max(0)));
    }

    out.insert("wait".into(), wait_view(&ins["queue"], now, local));

    out.insert("links".into(), links_view(&ins["links"]));

    out.insert("rounds".into(), rounds_view(&ins["rounds"], local));

    out.insert("heads".into(), heads_view(&ins["heads"]["heads"], local));

    // The owner's and the secretary's steers.
    let steers: Vec<Value> = ins["steers"]
        .as_array()
        .map_or(&[][..], Vec::as_slice)
        .iter()
        .map(|s| {
            let mut m = Map::new();
            copy(&mut m, s, &["by", "after_round", "delivery", "method"]);
            if let Some(v) = text(&s["text"], MAX_TEXT) {
                m.insert("text".into(), v);
            }
            Value::Object(m)
        })
        .collect();
    out.insert("steers".into(), Value::Array(steers));

    // The report: the workspace's REPORT.md, else the last report a run left in the hive.
    let report = match &read.report {
        Some(f) => f["text"].as_str().map(|t| {
            json!({"text": cut(t, MAX_REPORT), "truncated": f["truncated"].as_bool().unwrap_or(false),
                   "from": "file"})
        }),
        None => ins["rounds"]
            .as_array()
            .map_or(&[][..], Vec::as_slice)
            .iter()
            .rev()
            .flat_map(|r| r["runs"].as_array().map_or(&[][..], Vec::as_slice).iter().rev())
            .find_map(|run| run["report"].as_str().filter(|t| !t.trim().is_empty()))
            .map(|t| json!({"text": cut(t, MAX_REPORT), "truncated": false, "from": "run"})),
    };
    if let Some(r) = report {
        out.insert("report".into(), r);
    }
    out.insert("now_local".into(), json!(local(now)));
    Value::Object(out)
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
                "[ \"$1\" = reader ] && exit 2; \
                 n=$(( $(cat {c} 2>/dev/null || echo 0) + 1 )); echo $n > {c}; sleep {delay}; \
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
        let board = Cli::with_ages(counting_cli("swr", "1"), Duration::ZERO);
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
    fn an_old_board_is_served_at_once_and_warm_reads_the_first_one_behind() {
        let board = Cli::with_ages(counting_cli("old", "1"), Duration::ZERO);
        let started = Instant::now();
        board.warm();
        assert!(started.elapsed() < Duration::from_millis(500));
        assert!(board.refreshing() && board.age().is_none());
        settle(&board);
        // However old the snapshot is, the request does not wait for the hive.
        thread::sleep(Duration::from_millis(1100));
        let started = Instant::now();
        assert_eq!(board.snapshot().unwrap(), json!({"n": 1}));
        assert!(started.elapsed() < Duration::from_millis(500));
        assert!(board.age().unwrap() >= Duration::from_secs(1));
        settle(&board);
        assert_eq!(board.snapshot().unwrap(), json!({"n": 2}));
        settle(&board);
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

    /// What `inspect <id> --json --no-github` gives of a card in its second round: a first
    /// round the judge sent back, a working head, a steer.
    pub(crate) fn inspected() -> Value {
        json!({"version": 1, "now": 1000.0, "card_id": "h_0000abcd",
            "card": {"title": "Доска: карточки открываются", "kind": "task", "card_class": "owner_task",
                "owner_visible": 1, "state": "running", "wait_reason": null, "round": 2, "step": 4,
                "review": 0, "priority": 100, "tag": null, "source": "msg:1", "created_by": "secretary",
                "created_at": 100.0, "updated_at": 900.0, "finished_at": null,
                "acceptance": "test -s REPORT.md", "acceptance_kind": "judge",
                "judge_criteria": "PR merged", "block_reason": null, "result": null, "assignee": null,
                "executor": null, "model": null, "effort": null, "workdir": "/srv/hive/cards/h_0000abcd",
                "goal": "Карточки доски открываются", "feedback": "1. Нет скриншота"},
            "links": {"parent": "h_0000eeee", "children": [], "followup_of": null, "followups": [],
                "blocked_by": [], "blocks": [{"id": "h_0000ffff", "state": "blocked"}], "series": null},
            "rounds": [
                {"round": 1, "runs": [{"run_id": 7, "role": "worker", "member": null, "vendor": "claude",
                    "model": "m-1", "effort": "high", "step": 4, "status": "exited", "unit": "hive-run-7",
                    "run_dir": "/srv/hive/cards/h_0000abcd/.hive/r1", "started_at": 200.0, "ended_at": 500.0,
                    "duration_s": 300.0, "exit_code": 0, "outcome": "ok", "verdict": null, "error": null,
                    "provider_failure": null, "tokens_in": 10, "tokens_out": 2, "report_file": "REPORT.md",
                    "report": "\nRESULT: done — first\nmore"}],
                 "gate": {"command": "test -s REPORT.md", "passed": true, "exit_code": 0, "output": "",
                    "at": 510.0, "duration_s": 0.01},
                 "judge": {"verdict": "rework", "route": "hive-judge", "reason": "1. Нет скриншота", "at": 520.0},
                 "events": [{"kind": "retry", "at": 521.0, "actor": "dispatcher",
                    "data": {"round": 1, "reason": "judge rework"}}],
                 "verdict": {"result": "FAIL", "by": "judge", "detail": "rework"}},
                {"round": 2, "runs": [{"run_id": 9, "role": "worker", "member": null, "vendor": "claude",
                    "model": "m-1", "effort": "high", "step": 4, "status": "running", "unit": "hive-run-9",
                    "run_dir": "/srv/x", "started_at": 600.0, "ended_at": null, "duration_s": null,
                    "exit_code": null, "outcome": null, "verdict": null, "error": null,
                    "provider_failure": null, "tokens_in": null, "tokens_out": null,
                    "report_file": "REPORT.md", "report": null}],
                 "gate": null, "judge": null, "events": [], "verdict": null}],
            "heads": {"heads": [{"run_id": 9, "role": "worker", "round": 2, "vendor": "claude",
                "model": "m-1", "effort": "high", "status": "running", "unit": "hive-run-9", "pid": 42,
                "started_at": 600.0, "running_s": 400.0, "heartbeat_age_s": 1.0,
                "commands": [{"pid": 43, "cmdline": "gh pr checks 5 --watch", "age_s": 60.0}],
                "pull_requests": [], "workflow_runs": [],
                "waiting_on": {"unit": "hive-run-9", "command": "gh pr checks 5 --watch",
                    "now": "gh pr checks 5 --watch", "for_s": 60.0, "linked_units": [],
                    "pull_requests": [5], "workflow_runs": []},
                "actions": [{"at": 990.0, "kind": "tool", "text": "Bash: cargo test"}],
                "log": {"size": 1, "updated_at": 999.0}}], "gate_jobs": [], "repos": []},
            "queue": {"column": "in_progress", "wait": null, "admission_class": "owner",
                "not_before": null, "retry_at": null, "retry_streak": 0, "executor_wait": null,
                "budget_wait": null},
            "steers": [{"id": 3, "by": "secretary", "text": "Снимок 1440×900", "after_round": 1,
                "delivery": "delivered", "method": "live", "reason": null, "run": 9}],
            "deliveries": [], "files": {"workdir": "/srv/hive/cards/h_0000abcd", "entries": []}})
    }

    #[test]
    fn a_card_id_is_h_and_hex() {
        assert!(card_id("h_2be7846a"));
        assert!(card_id("h_0000"));
        for bad in [
            "",
            "h_",
            "h_xyz1",
            "h_ABCD",
            "2be7846a",
            "h_2be7846a/..",
            "h_00 1",
            "h_123",
        ] {
            assert!(!card_id(bad), "{bad}");
        }
    }

    #[test]
    fn the_card_view_gives_rounds_judge_report_and_steers_and_no_internals() {
        let read = CardRead {
            inspect: inspected(),
            report: Some(json!({"path": "REPORT.md", "size": 20, "offset": 0,
                "text": "RESULT: done — second\n", "truncated": false})),
        };
        let v = card_view(&read, 1000, &local);
        assert_eq!(v["id"], "h_0000abcd");
        assert_eq!(v["title"], "Доска: карточки открываются");
        assert_eq!(v["state"], "running");
        assert_eq!(v["goal"], "Карточки доски открываются");
        assert_eq!(v["feedback"], "1. Нет скриншота");
        assert_eq!(v["created_local"], "T100");
        assert_eq!(v["age_s"], 900);
        assert_eq!(v["wait"]["column"], "in_progress");
        assert_eq!(v["links"]["parent"], json!({"id": "h_0000eeee"}));
        assert_eq!(
            v["links"]["blocks"],
            json!([{"id": "h_0000ffff", "state": "blocked"}])
        );
        let r1 = &v["rounds"][0];
        assert_eq!(
            r1["verdict"],
            json!({"result": "FAIL", "by": "judge", "detail": "rework"})
        );
        assert_eq!(
            r1["judge"],
            json!({"verdict": "rework", "reason": "1. Нет скриншота", "at_local": "T520"})
        );
        assert_eq!(
            r1["gate"],
            json!({"passed": true, "exit_code": 0, "at_local": "T510"})
        );
        assert_eq!(r1["runs"][0]["model"], "m-1");
        assert_eq!(r1["runs"][0]["started_local"], "T200");
        assert_eq!(r1["runs"][0]["result_line"], "RESULT: done — first");
        assert_eq!(r1["events"][0]["kind"], "retry");
        assert!(v["rounds"][1].get("verdict").is_none());
        let head = &v["heads"][0];
        assert_eq!(head["waiting_on"]["pull_requests"], json!([5]));
        assert_eq!(head["waiting_on"]["command"], "gh pr checks 5 --watch");
        assert_eq!(head["actions"][0]["text"], "Bash: cargo test");
        assert_eq!(v["steers"][0]["text"], "Снимок 1440×900");
        assert_eq!(v["report"]["text"], "RESULT: done — second\n");
        assert_eq!(v["report"]["from"], "file");
        // Field by field: no workspace path, unit, pid, run directory or token count leaves.
        let all = v.to_string();
        for internal in [
            "/srv/",
            "hive-run-",
            "\"pid\"",
            "run_dir",
            "tokens_",
            "workdir",
            "_at\"",
        ] {
            assert!(!all.contains(internal), "{internal} in {all}");
        }
    }

    #[test]
    fn without_report_md_the_last_runs_report_is_shown_and_long_texts_are_cut() {
        let mut inspect = inspected();
        inspect["card"]["goal"] = json!("я".repeat(MAX_TEXT + 5));
        let v = card_view(
            &CardRead {
                inspect,
                report: None,
            },
            1000,
            &local,
        );
        assert_eq!(v["report"]["from"], "run");
        assert_eq!(v["report"]["text"], "\nRESULT: done — first\nmore");
        let goal = v["goal"].as_str().unwrap();
        assert!(goal.ends_with("… [+5]"), "{}", &goal[goal.len() - 20..]);
    }

    #[test]
    fn the_cli_reads_a_card_with_inspect_and_file_and_knows_an_unknown_one() {
        let dir = std::env::temp_dir().join(format!("paseka-api-card-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let script = dir.join("hive.sh");
        std::fs::write(
            &script,
            "#!/bin/sh
             case \"$*\" in
             'inspect h_0000abcd --json --no-github') printf '{\"card_id\":\"h_0000abcd\",\"card\":{\"title\":\"t\"}}' ;;
             'file h_0000abcd REPORT.md --limit 65536') printf '{\"text\":\"RESULT: done\",\"truncated\":false}' ;;
             'inspect h_00000bad --json --no-github') echo 'no such card' >&2; exit 1 ;;
             'inspect h_0000dead --json --no-github') echo 'database is locked' >&2; exit 1 ;;
             'inspect h_00000e00 --json --no-github') printf '{\"card_id\":\"h_00000e00\"}' ;;
             'file h_00000e00 REPORT.md --limit 65536') echo 'hive: REPORT.md: no such file' >&2; exit 2 ;;
             *) exit 9 ;;
             esac
",
        )
        .unwrap();
        let board = Cli::new(HiveCli {
            argv: vec!["/bin/sh".into(), script.display().to_string()],
            config: dir.join("hive.toml"),
        });
        let read = board.card("h_0000abcd").unwrap().unwrap();
        assert_eq!(read.inspect["card"]["title"], "t");
        assert_eq!(read.report.unwrap()["text"], "RESULT: done");
        assert_eq!(board.card("h_00000bad").unwrap(), None);
        assert_eq!(board.card("../x").unwrap(), None);
        let e = board.card("h_0000dead").unwrap_err();
        assert!(e.contains("database is locked"), "{e}");
        let bare = board.card("h_00000e00").unwrap().unwrap();
        assert_eq!(bare.report, None);
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// A hive whose `reader` answers board and card requests (a card `h_0000abcd` after 1 s, in
    /// the background, so two of them run at once) and counts its starts in `starts`.
    fn reader_hive(name: &str) -> (PathBuf, HiveCli) {
        let dir =
            std::env::temp_dir().join(format!("paseka-api-reader-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let script = dir.join("hive.sh");
        std::fs::write(
            &script,
            r#"[ "$1" = reader ] || { echo "cli $*" >&2; exit 9; }
echo started >> "$(dirname "$HIVE_CONFIG")/starts"
while IFS= read -r line; do
  id=$(printf '%s' "$line" | sed 's/.*"id":\([0-9]*\).*/\1/')
  case "$line" in
    *'"op":"board"'*) printf '{"id":%s,"ok":{"columns":{},"n":%s}}\n' "$id" "$id" ;;
    *'"card":"h_0000abcd"'*) (sleep 1; printf '{"id":%s,"ok":{"inspect":{"card_id":"h_0000abcd","card":{"title":"t"}},"report":{"text":"RESULT: done","truncated":false}}}\n' "$id") & ;;
    *'"card":"h_00000e00"'*) printf '{"id":%s,"ok":{"inspect":{"card_id":"h_00000e00"},"report":null}}\n' "$id" ;;
    *'"card":"h_0000dead"'*) printf '{"id":%s,"error":"OperationalError: disk I/O error"}\n' "$id" ;;
    *'"card":"h_0000beef"'*) exit 1 ;;
    *) printf '{"id":%s,"none":true}\n' "$id" ;;
  esac
done
wait
"#,
        )
        .unwrap();
        let cli = HiveCli {
            argv: vec!["/bin/sh".into(), script.display().to_string()],
            config: dir.join("hive.toml"),
        };
        (dir, cli)
    }

    fn starts(dir: &std::path::Path) -> usize {
        std::fs::read_to_string(dir.join("starts"))
            .unwrap_or_default()
            .lines()
            .count()
    }

    #[test]
    fn the_reader_is_started_once_and_reads_cards_in_parallel() {
        let (dir, cli) = reader_hive("once");
        let board = Arc::new(Cli::new(cli));
        assert_eq!(board.snapshot().unwrap()["n"], 1);
        let started = Instant::now();
        let both: Vec<_> = (0..2)
            .map(|_| {
                let board = Arc::clone(&board);
                thread::spawn(move || board.card("h_0000abcd").unwrap().unwrap())
            })
            .collect();
        for read in both {
            let read = read.join().unwrap();
            assert_eq!(read.inspect["card"]["title"], "t");
            assert_eq!(read.report.unwrap()["text"], "RESULT: done");
        }
        // No card waits for another: two reads of 1 s take about 1 s, not 2.
        assert!(
            started.elapsed() < Duration::from_millis(1800),
            "{:?}",
            started.elapsed()
        );
        assert_eq!(board.card("h_00000e00").unwrap().unwrap().report, None);
        assert_eq!(board.card("h_00000bad").unwrap(), None);
        assert_eq!(board.card("../x").unwrap(), None);
        let e = board.card("h_0000dead").unwrap_err();
        assert!(e.contains("disk I/O error"), "{e}");
        assert_eq!(starts(&dir), 1, "one reader serves every read");
        // A reader that ends mid-request hands that request to the CLI, and the next read starts
        // a new reader.
        let e = board.card("h_0000beef").unwrap_err();
        assert!(e.contains("the hive's CLI failed"), "{e}");
        assert_eq!(board.card("h_00000bad").unwrap(), None);
        assert_eq!(starts(&dir), 2);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn a_reader_that_does_not_answer_in_time_is_stopped_and_started_again() {
        let (dir, cli) = reader_hive("slow");
        let board = Cli::with_timeouts(cli, FRESH, Duration::from_millis(300));
        let e = board.card("h_0000abcd").unwrap_err();
        assert!(e.contains("did not answer"), "{e}");
        assert_eq!(board.card("h_00000bad").unwrap(), None);
        assert_eq!(starts(&dir), 2);
        let _ = std::fs::remove_dir_all(&dir);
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
