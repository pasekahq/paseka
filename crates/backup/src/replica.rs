//! `replica-watch` and `replica-check` (ADR-0118 section 16): the watch of each replica's lag and
//! of the replicate unit, which alerts once per episode of bad checks, and the restore of each
//! replica's latest position into the cache directory, checked by size within its budget.

use std::collections::BTreeMap;
use std::ffi::OsString;
use std::fs::{self, DirBuilder};
use std::io::{ErrorKind, Write};
use std::os::unix::fs::DirBuilderExt;
use std::path::Path;
use std::process::{Command, Stdio};
use std::time::{SystemTime, UNIX_EPOCH};

use rustix::fs::statvfs;

use crate::child::printable;
use crate::config::{Check, Config, Replicated, duration_seconds};
use crate::litestream::{Litestream, prepare};
use crate::replicate::OFF;
use crate::restic::ended;
use crate::run::Report;
use crate::shadow::copied_at;
use crate::spool::{Spool, write_atomic};
use crate::sqlite::{self, LIMITS};
use crate::{Dirs, escape_controls, shown, unwritable};

/// The unit of `paseka-backup replicate` the watch asks systemd about.
const REPLICATE_UNIT: &str = "paseka-backup-replicate.service";
/// The watch's state under the cache directory.
const WATCH_STATE: &str = "paseka-backup/replica-watch.state";
/// The directory of the restored copies under the cache directory, made fresh by each check.
const CHECK_DIR: &str = "paseka-backup/replica-check";
/// The oldest change of each database that its replica lacked at the last check, beside
/// [`WATCH_STATE`], which earlier releases refuse with any other line.
const UNSHIPPED: &str = "paseka-backup/replica-watch.unshipped";
/// How far a change's time may lie after its segment's: the bucket's clock stamps the segment, in
/// whole seconds, this host's clock the change.
const CLOCKS_DIFFER_S: u64 = 10;

/// The replicate unit as systemd reports it.
struct UnitState {
    /// `ActiveState`.
    active: String,
    /// `NRestarts`, the automatic restarts since its last start by request.
    restarts: u64,
}

/// What the previous runs of the watch left: the bad checks in a row and the unit's `NRestarts`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct Watched {
    bad: u64,
    restarts: Option<u64>,
}

/// By [`key`], the time of the oldest change a check saw that the replica did not hold yet, in
/// seconds since 1970.
type Unshipped = BTreeMap<String, u64>;

/// `paseka-backup replica-watch`: the lag of each replicated database behind its replica and the
/// state of `REPLICATE_UNIT` from `systemctl --user show`. The second bad check in a row starts an episode and exits 1 with
/// one stderr line per cause; later bad checks print their causes and exit 0, and a good check
/// ends the episode with one line. Returns the exit code.
pub fn replica_watch(
    config: &Config,
    dirs: &Dirs,
    parent: &[(OsString, OsString)],
    out: impl Write,
) -> u8 {
    let mut report = Report::new(out);
    if config.replication.enabled {
        if let Err(line) = watch(config, dirs, parent, &mut report) {
            report.fail(line);
        }
    } else {
        report.line(format_args!("replica-watch: {OFF}"));
    }
    report.flush();
    u8::from(report.failures() > 0)
}

fn watch(
    config: &Config,
    dirs: &Dirs,
    parent: &[(OsString, OsString)],
    report: &mut Report<impl Write>,
) -> Result<(), String> {
    let step = "replica-watch";
    let file = dirs.cache.join(WATCH_STATE);
    let before = read_watched(&file)?;
    let unshipped_file = dirs.cache.join(UNSHIPPED);
    let seen = read_unshipped(&unshipped_file)?;
    let lag_alert = &config.replication.lag_alert;
    let limit = duration_seconds(lag_alert)
        .ok_or_else(|| format!("paseka-backup: {step}: lag_alert {lag_alert} is not a duration"))?;
    let litestream = prepare(config, dirs, parent, step)?;
    let unit = systemd_state(REPLICATE_UNIT)?;
    let mut causes = Vec::new();
    let mut largest = 0;
    let mut unshipped = Unshipped::new();
    for db in &config.replication.databases {
        let Some(changed) = changed(db)? else {
            continue;
        };
        match litestream.last_end(&db.path, step)? {
            None => causes.push(format!("{} has no generation in its replica", named(db))),
            Some(end) => {
                let end = u64::try_from(end.seconds).unwrap_or_default();
                let seen = seen.get(&key(db)).copied();
                let Some(oldest) = oldest_unshipped(seen, changed, end) else {
                    continue;
                };
                unshipped.insert(key(db), oldest);
                let lag = now()?.saturating_sub(oldest);
                largest = largest.max(lag);
                if lag > limit {
                    causes.push(format!(
                        "{} lags its replica by {lag} s, above lag_alert {lag_alert}",
                        named(db)
                    ));
                }
            }
        }
    }
    if unit.active != "active" {
        causes.push(format!("{REPLICATE_UNIT} is {}, not active", unit.active));
    }
    if let Some(previous) = before.restarts
        && unit.restarts > previous
    {
        causes.push(format!(
            "{REPLICATE_UNIT} restarted {} times since the last check, NRestarts {}",
            unit.restarts - previous,
            unit.restarts
        ));
    }
    let bad = if causes.is_empty() {
        0
    } else {
        before.bad.saturating_add(1)
    };
    write_unshipped(&unshipped_file, &unshipped)?;
    write_watched(&file, bad, unit.restarts)?;
    match bad {
        0 if before.bad >= 2 => report.line(format_args!(
            "replica-watch: the episode ended: every replica within lag_alert {lag_alert}, \
             {REPLICATE_UNIT} active"
        )),
        0 => report.line(format_args!(
            "replica-watch: {} databases within lag_alert {lag_alert}, the largest lag {largest} s; \
             {REPLICATE_UNIT} active, NRestarts {}",
            config.replication.databases.len(),
            unit.restarts
        )),
        1 => {
            for cause in &causes {
                report.line(format_args!("replica-watch: {cause}"));
            }
            report.line("replica-watch: one bad check; the next one in a row alerts");
        }
        2 => {
            for cause in &causes {
                report.fail(format!("paseka-backup: {step}: {cause}"));
            }
        }
        _ => {
            for cause in &causes {
                report.line(format_args!("replica-watch: the episode goes on: {cause}"));
            }
        }
    }
    Ok(())
}

/// `module/name path` of a replicated database.
fn named(db: &Replicated) -> String {
    format!("{}/{} {}", db.module, db.name, shown(&db.path))
}

/// The key of `db` in [`Unshipped`].
fn key(db: &Replicated) -> String {
    escape_controls(&format!("{}/{}", db.module, db.name))
}

/// When `db` last changed in a way its replica must follow, in seconds since 1970: when Litestream
/// last copied its WAL, if it copied all of it, else the newer modification time of `db` and its
/// `-wal`. None while `db` does not exist.
fn changed(db: &Replicated) -> Result<Option<u64>, String> {
    let fail = |e: std::io::Error| {
        format!(
            "paseka-backup: replica-watch: {} cannot be read: {e}",
            named(db)
        )
    };
    let mut wal = db.path.as_os_str().to_owned();
    wal.push("-wal");
    let mut newest = match fs::metadata(&db.path).and_then(|m| m.modified()) {
        Ok(time) => time,
        Err(e) if e.kind() == ErrorKind::NotFound => return Ok(None),
        Err(e) => return Err(fail(e)),
    };
    match fs::metadata(wal).and_then(|m| m.modified()) {
        Ok(time) => newest = newest.max(time),
        Err(e) if e.kind() == ErrorKind::NotFound => {}
        Err(e) => return Err(fail(e)),
    }
    copied_at(&db.path)
        .unwrap_or(newest)
        .duration_since(UNIX_EPOCH)
        .map(|since| Some(since.as_secs()))
        .map_err(|_| {
            format!(
                "paseka-backup: replica-watch: {} was modified before 1970",
                named(db)
            )
        })
}

/// The seconds since 1970 of this host's clock.
fn now() -> Result<u64, String> {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|since| since.as_secs())
        .map_err(|_| "paseka-backup: replica-watch: the system time is before 1970".to_owned())
}

/// The oldest change known that a replica ending at `end` lacks: `seen`, the one the previous
/// check left, until the replica passes it, else `changed`, the newest one. None when the replica
/// holds `changed`. A database written all the time keeps its oldest change this way, though its
/// newest one is always recent.
fn oldest_unshipped(seen: Option<u64>, changed: u64, end: u64) -> Option<u64> {
    let lacks = |time: &u64| *time > end.saturating_add(CLOCKS_DIFFER_S);
    lacks(&changed).then(|| seen.filter(lacks).map_or(changed, |seen| seen.min(changed)))
}

/// The watch's state in `file`, none bad and no `NRestarts` while it does not exist.
fn read_watched(file: &Path) -> Result<Watched, String> {
    let fail = |reason: String| refused(file, &reason);
    let Some(text) = read_state(file)? else {
        return Ok(Watched {
            bad: 0,
            restarts: None,
        });
    };
    let mut bad = None;
    let mut restarts = None;
    for line in text.lines() {
        let slot = match line.split_once(' ') {
            Some(("bad", value)) => (&mut bad, value),
            Some(("nrestarts", value)) => (&mut restarts, value),
            _ => return Err(fail(format!("holds \"{}\"", printable(line.as_bytes())))),
        };
        *slot.0 = Some(
            slot.1
                .parse::<u64>()
                .map_err(|_| fail(format!("holds \"{}\"", printable(line.as_bytes()))))?,
        );
    }
    Ok(Watched {
        bad: bad.ok_or_else(|| fail("holds no bad line".to_owned()))?,
        restarts,
    })
}

/// Writes the watch's state: `bad` checks in a row and the unit's `restarts`.
fn write_watched(file: &Path, bad: u64, restarts: u64) -> Result<(), String> {
    write_state(file, &format!("bad {bad}\nnrestarts {restarts}\n"))
}

/// The changes in `file`, one `<seconds> <key>` line each; none while it does not exist.
fn read_unshipped(file: &Path) -> Result<Unshipped, String> {
    let text = read_state(file)?.unwrap_or_default();
    text.lines()
        .map(|line| {
            line.split_once(' ')
                .and_then(|(time, db)| Some((db.to_owned(), time.parse().ok()?)))
                .ok_or_else(|| refused(file, &format!("holds \"{}\"", printable(line.as_bytes()))))
        })
        .collect()
}

/// Writes `unshipped` as [`read_unshipped`] reads it.
fn write_unshipped(file: &Path, unshipped: &Unshipped) -> Result<(), String> {
    let lines: Vec<String> = unshipped
        .iter()
        .map(|(db, time)| format!("{time} {db}\n"))
        .collect();
    write_state(file, &lines.concat())
}

/// The one line of a state file the watch cannot use.
fn refused(file: &Path, reason: &str) -> String {
    format!(
        "paseka-backup: replica-watch: {} {reason}; remove it to start afresh",
        shown(file)
    )
}

/// The text of a state file of the watch; none while it does not exist.
fn read_state(file: &Path) -> Result<Option<String>, String> {
    match fs::read_to_string(file) {
        Ok(text) => Ok(Some(text)),
        Err(e) if e.kind() == ErrorKind::NotFound => Ok(None),
        Err(e) => Err(refused(file, &format!("cannot be read: {e}"))),
    }
}

/// Writes a state file of the watch, its directory made 0700.
fn write_state(file: &Path, text: &str) -> Result<(), String> {
    let fail = |e: std::io::Error| unwritable("replica-watch", file, &e);
    if let Some(dir) = file.parent() {
        DirBuilder::new()
            .recursive(true)
            .mode(0o700)
            .create(dir)
            .map_err(fail)?;
    }
    write_atomic(file, text.as_bytes()).map_err(fail)
}

/// `unit`'s state from `systemctl --user show` of the `systemctl` on PATH; an error is one line:
/// systemctl cannot be run, fails, or prints no `ActiveState` or `NRestarts`.
fn systemd_state(unit: &str) -> Result<UnitState, String> {
    let fail = |reason: String| format!("paseka-backup: replica-watch: systemctl {reason}");
    let out = Command::new("systemctl")
        .args(["--user", "show", unit, "--property=ActiveState,NRestarts"])
        .stdin(Stdio::null())
        .output()
        .map_err(|e| fail(format!("cannot be run: {e}")))?;
    if !out.status.success() {
        let text = String::from_utf8_lossy(&out.stderr);
        return Err(fail(format!(
            "--user show {unit} {}: {}",
            ended(out.status),
            printable(text.lines().next().unwrap_or_default().as_bytes())
        )));
    }
    let text = String::from_utf8_lossy(&out.stdout);
    let value = |key: &str| {
        text.lines()
            .find_map(|line| line.strip_prefix(key)?.strip_prefix('='))
            .ok_or_else(|| fail(format!("--user show {unit} printed no {key}")))
    };
    let active = value("ActiveState")?.to_owned();
    let restarts = value("NRestarts")?;
    let restarts = restarts
        .parse::<u64>()
        .map_err(|_| fail(format!("--user show {unit} printed NRestarts={restarts}")))?;
    Ok(UnitState { active, restarts })
}

/// `paseka-backup replica-check`: for each replicated database, its replica's latest position
/// restored into a fresh directory under the cache directory, checked by the copy's size within
/// its budget and removed, one line each; it waits for the spool's lock first. Returns the exit
/// code, 1 when any database fails.
pub fn replica_check(
    config: &Config,
    dirs: &Dirs,
    parent: &[(OsString, OsString)],
    out: impl Write,
) -> u8 {
    let mut report = Report::new(out);
    if config.replication.enabled {
        if let Err(line) = check(config, dirs, parent, &mut report) {
            report.fail(line);
        }
    } else {
        report.line(format_args!("replica-check: {OFF}"));
    }
    report.flush();
    u8::from(report.failures() > 0)
}

fn check(
    config: &Config,
    dirs: &Dirs,
    parent: &[(OsString, OsString)],
    report: &mut Report<impl Write>,
) -> Result<(), String> {
    let step = "replica-check";
    let litestream = prepare(config, dirs, parent, step)?;
    let spool = Spool::wait(&config.spool, &mut || {
        report.line(format_args!(
            "replica-check: the spool {} is locked by another run; waiting for it",
            shown(&config.spool)
        ));
        report.flush();
    })?;
    let dir = dirs.cache.join(CHECK_DIR);
    let fail = |e: std::io::Error| unwritable(step, &dir, &e);
    match fs::remove_dir_all(&dir) {
        Err(e) if e.kind() != ErrorKind::NotFound => return Err(fail(e)),
        _ => {}
    }
    DirBuilder::new()
        .recursive(true)
        .mode(0o700)
        .create(&dir)
        .map_err(fail)?;
    for (n, db) in config.replication.databases.iter().enumerate() {
        let copy = dir.join(format!("{n}.sqlite3"));
        let checked = check_one(&litestream, db, &dir, &copy, report);
        sqlite::remove(&copy);
        match checked {
            Ok(line) => report.line(line),
            Err(line) => report.fail(line),
        }
    }
    fs::remove_dir_all(&dir).map_err(fail)?;
    drop(spool);
    Ok(())
}

/// Restores `db`'s latest position into `copy` in `dir` and checks it; its one line either way.
fn check_one(
    litestream: &Litestream,
    db: &Replicated,
    dir: &Path,
    copy: &Path,
    report: &mut Report<impl Write>,
) -> Result<String, String> {
    let step = "replica-check";
    let fail = |reason: String| format!("paseka-backup: {step}: {} {reason}", named(db));
    let size = match fs::metadata(&db.path) {
        Ok(meta) => meta.len(),
        Err(e) if e.kind() == ErrorKind::NotFound => {
            return Ok(format!(
                "replica-check: {} does not exist yet; nothing to restore",
                named(db)
            ));
        }
        Err(e) => return Err(fail(format!("cannot be read: {e}"))),
    };
    let stat = statvfs(dir).map_err(|e| fail(format!("free space of {}: {e}", shown(dir))))?;
    let free = stat.f_bavail.saturating_mul(stat.f_frsize);
    if size > free {
        return Err(fail(format!(
            "is {size} bytes, more than the {free} bytes free in {}; not restored",
            shown(dir)
        )));
    }
    let restored = litestream.restore(&db.path, copy, None)?;
    if !restored.success {
        let line = restored.failure(report, step);
        return Err(format!("{line} restoring {}", named(db)));
    }
    let used = sqlite::verify(copy, Check::Auto, &LIMITS).map_err(fail)?;
    Ok(format!(
        "replica-check: {}: the latest position restored, {} check ok",
        named(db),
        used.name()
    ))
}
