//! `paseka-backup backup` (ADR-0118 sections 6, 8 and 11): the spool, restic and its password,
//! the plan, the database copies, `manifest.json` and the stale spool files, the two lists, then
//! per repository its init when it is a new local one and one `restic backup`.

use std::collections::BTreeMap;
use std::ffi::OsString;
use std::fmt::Display;
use std::fs::{self, DirBuilder, File};
use std::io::{ErrorKind, Read, Write};
use std::os::unix::ffi::OsStrExt;
use std::os::unix::fs::{DirBuilderExt, OpenOptionsExt};
use std::path::{Path, PathBuf};
use std::time::Instant;

use serde_json::json;

use crate::config::{Config, Kind, NIGHTLY_TAG, Repository, Url};
use crate::copy::{self, Copies, FINGERPRINTS};
use crate::plan::{self, Plan};
use crate::restic::{Output, Restic, ended};
use crate::spool::{LOCK, Spool, write_atomic};
use crate::{Dirs, shown, sqlite};

/// The list of spool files with their sources, read by a restore.
pub const MANIFEST: &str = "manifest.json";
/// restic's `--files-from-verbatim`, removed after the run.
pub const FILES_FROM: &str = ".files-from";
/// restic's `--exclude-file`, removed after the run.
pub const EXCLUDES: &str = ".excludes";

const HEX: &[u8; 16] = b"0123456789abcdef";

/// The spool's own files, which are no state's.
const OWN: [&str; 5] = [LOCK, FINGERPRINTS, MANIFEST, FILES_FROM, EXCLUDES];

/// One spool file a state of this run names.
struct Named {
    source: PathBuf,
    kind: &'static str,
    module: String,
}

/// The run's stdout and its failures, each one stderr line.
struct Report<W: Write> {
    out: W,
    failures: usize,
}

impl<W: Write> Report<W> {
    fn line(&mut self, line: impl Display) {
        let _ = writeln!(self.out, "{line}");
    }

    fn fail(&mut self, line: impl Display) {
        let _ = self.out.flush();
        eprintln!("{line}");
        self.failures += 1;
    }

    /// restic's error messages and its last other lines under `label`.
    fn restic(&mut self, label: &str, out: &Output) {
        for error in &out.errors {
            self.line(format_args!("{label} error: {error}"));
        }
        if out.error_count > out.errors.len() {
            self.line(format_args!(
                "{label}: {} more errors",
                out.error_count - out.errors.len()
            ));
        }
        for line in &out.other {
            self.line(format_args!("{label} restic: {line}"));
        }
    }
}

/// Runs `backup` for `config` with the parent's environment `env`; returns the exit code.
pub fn backup(config: &Config, dirs: &Dirs, env: &[(OsString, OsString)], out: impl Write) -> u8 {
    let started = Instant::now();
    let mut report = Report { out, failures: 0 };
    let spool = match Spool::open(&config.spool) {
        Ok(spool) => spool,
        Err(line) => {
            report.fail(line);
            return 1;
        }
    };
    let ready = Restic::find(dirs, env, &config.password_file).and_then(|restic| {
        restic.check_version()?;
        Ok((first_use(config)?, restic))
    });
    let (first_use, restic) = match ready {
        Ok(ready) => ready,
        Err(line) => {
            report.fail(line);
            return 1;
        }
    };

    let plan = plan::plan(config, dirs);
    for line in plan.skipped.iter().chain(&plan.unreadable) {
        report.line(line);
    }
    for line in &plan.missing {
        report.fail(line);
    }
    let phase = Instant::now();
    let copies = match copy::copy_databases(&spool, &plan.databases, sqlite::QUICK_ABOVE) {
        Ok(copies) => copies,
        Err(line) => {
            report.fail(line);
            return 1;
        }
    };
    for line in &copies.lines {
        report.line(line);
    }
    for line in &copies.failures {
        report.fail(line);
    }
    report.line(format_args!(
        "phase copies {} ms",
        phase.elapsed().as_millis()
    ));

    let named = named(config, &plan, &copies);
    let listed = manifest(&spool, &named, &mut report);
    stale(&spool, &named, &mut report);
    let lists = lists(&spool, &plan, &listed, &mut report);
    if let Some((files_from, excludes)) = &lists {
        let keyed = !first_use
            || match write_key(&config.password_file) {
                Ok(()) => {
                    report.line(format_args!(
                        "password {}: written for the first use",
                        shown(&config.password_file)
                    ));
                    true
                }
                Err(line) => {
                    report.fail(line);
                    false
                }
            };
        if keyed {
            for repository in &config.repositories {
                back_up(
                    &restic,
                    config,
                    repository,
                    files_from,
                    excludes,
                    &mut report,
                );
            }
        }
        for list in [files_from, excludes] {
            match fs::remove_file(list) {
                Err(e) if e.kind() != ErrorKind::NotFound => report.fail(format_args!(
                    "paseka-backup: list: {} cannot be removed: {e}",
                    shown(list)
                )),
                _ => {}
            }
        }
    }
    finish(started, &mut report);
    u8::from(report.failures > 0)
}

/// Whether this is the first use of section 8: no password file, and every repository local
/// without a `config`.
///
/// # Errors
/// The one line of a password file that is missing outside the first use or cannot be opened.
fn first_use(config: &Config) -> Result<bool, String> {
    let file = &config.password_file;
    match File::open(file) {
        Ok(_) => Ok(false),
        Err(e) if e.kind() == ErrorKind::NotFound => {
            if config
                .repositories
                .iter()
                .all(|r| matches!(&r.url, Url::Local(path) if !holds_config(path)))
            {
                Ok(true)
            } else {
                Err(format!(
                    "paseka-backup: password: {} does not exist, and a repository is not a new local one",
                    shown(file)
                ))
            }
        }
        Err(e) => Err(format!(
            "paseka-backup: password: {} cannot be opened: {e}",
            shown(file)
        )),
    }
}

fn holds_config(repository: &Path) -> bool {
    repository.join("config").symlink_metadata().is_ok()
}

/// 32 random bytes in hex into `file`, mode 0600, its directory made 0700.
fn write_key(file: &Path) -> Result<(), String> {
    let fail = |e: std::io::Error| {
        format!(
            "paseka-backup: password: {} cannot be written: {e}",
            shown(file)
        )
    };
    if let Some(dir) = file.parent() {
        DirBuilder::new()
            .recursive(true)
            .mode(0o700)
            .create(dir)
            .map_err(fail)?;
    }
    let mut bytes = [0u8; 32];
    File::open("/dev/urandom")
        .and_then(|mut f| f.read_exact(&mut bytes))
        .map_err(fail)?;
    let hex: String = bytes
        .iter()
        .flat_map(|b| [HEX[usize::from(b >> 4)], HEX[usize::from(b & 15)]])
        .map(char::from)
        .collect();
    File::options()
        .write(true)
        .create_new(true)
        .mode(0o600)
        .open(file)
        .and_then(|mut f| {
            f.write_all(hex.as_bytes())?;
            f.sync_all()
        })
        .map_err(fail)
}

/// The spool files the states of this run name, by spool name: every database copied, reused or
/// failed but not gone, every required `sqlite` state, every `command` state.
fn named(config: &Config, plan: &Plan, copies: &Copies) -> BTreeMap<PathBuf, Named> {
    let mut named = BTreeMap::new();
    for db in &plan.databases {
        if !copies.dropped.contains(&db.spool_name) {
            named.insert(
                db.spool_name.clone(),
                Named {
                    source: db.path.clone(),
                    kind: "sqlite",
                    module: db.module.clone(),
                },
            );
        }
    }
    for state in config.manifests.iter().flat_map(|m| &m.states) {
        let keeps = match state.kind {
            Kind::Sqlite { .. } => !state.optional,
            Kind::Command { .. } => true,
            Kind::Dir { .. } | Kind::File => false,
        };
        if let (true, Some(name)) = (keeps, state.spool_name()) {
            named.entry(PathBuf::from(name)).or_insert_with(|| Named {
                source: state.path.clone(),
                kind: state.kind.name(),
                module: state.module.clone(),
            });
        }
    }
    named
}

/// Writes `manifest.json` of the named spool files that exist when it changes, and returns their
/// paths and its own.
fn manifest(
    spool: &Spool,
    named: &BTreeMap<PathBuf, Named>,
    report: &mut Report<impl Write>,
) -> Vec<PathBuf> {
    let mut listed = Vec::new();
    let mut files = Vec::new();
    for (name, file) in named {
        let path = spool.dir().join(name);
        if path.symlink_metadata().is_ok_and(|m| m.is_file()) {
            files.push(json!({
                "spool": name.to_string_lossy(),
                "source": file.source.to_string_lossy(),
                "kind": file.kind,
                "module": file.module,
            }));
            listed.push(path);
        }
    }
    let path = spool.dir().join(MANIFEST);
    let mut bytes = match serde_json::to_vec_pretty(&json!({ "files": files })) {
        Ok(bytes) => bytes,
        Err(e) => {
            report.fail(format_args!("paseka-backup: manifest: cannot be made: {e}"));
            return listed;
        }
    };
    bytes.push(b'\n');
    let unchanged = fs::read(&path).is_ok_and(|old| old == bytes);
    if unchanged {
        report.line(format_args!(
            "manifest {}: {} files, unchanged",
            shown(&path),
            files.len()
        ));
    } else if let Err(e) = write_atomic(&path, &bytes) {
        report.fail(format_args!(
            "paseka-backup: manifest: {} cannot be written: {e}",
            shown(&path)
        ));
        return listed;
    } else {
        report.line(format_args!(
            "manifest {}: {} files, written",
            shown(&path),
            files.len()
        ));
    }
    listed.push(path);
    listed
}

/// Deletes the spool files and fingerprints no state of this run names, with one line of counts.
fn stale(spool: &Spool, named: &BTreeMap<PathBuf, Named>, report: &mut Report<impl Write>) {
    let mut removed = 0;
    remove_stale(spool.dir(), Path::new(""), named, &mut removed, report);
    let file = spool.dir().join(FINGERPRINTS);
    let (mut store, unreadable) = copy::load(&file);
    let mut entries = 0;
    if unreadable.is_none() {
        let before = store.len();
        store.retain(|key, _| named.contains_key(Path::new(key)));
        entries = before - store.len();
        if entries > 0
            && let Err(e) = copy::save(&file, &store)
        {
            report.fail(format_args!(
                "paseka-backup: stale: {} cannot be written: {e}",
                shown(&file)
            ));
        }
    }
    report.line(format_args!(
        "stale: removed {removed} spool files and {entries} fingerprints"
    ));
}

fn remove_stale(
    dir: &Path,
    relative: &Path,
    named: &BTreeMap<PathBuf, Named>,
    removed: &mut usize,
    report: &mut Report<impl Write>,
) {
    let entries = match fs::read_dir(dir) {
        Ok(entries) => entries,
        Err(e) => {
            report.fail(format_args!(
                "paseka-backup: stale: {} cannot be read: {e}",
                shown(dir)
            ));
            return;
        }
    };
    for entry in entries.filter_map(Result::ok) {
        let name = entry.file_name();
        let path = entry.path();
        let inner = relative.join(&name);
        if relative.as_os_str().is_empty() && OWN.iter().any(|own| name == *own) {
            continue;
        }
        let Ok(kind) = entry.file_type() else {
            continue;
        };
        if kind.is_dir() {
            remove_stale(&path, &inner, named, removed, report);
            if fs::read_dir(&path).is_ok_and(|mut d| d.next().is_none())
                && let Err(e) = fs::remove_dir(&path)
            {
                report.fail(format_args!(
                    "paseka-backup: stale: {} cannot be removed: {e}",
                    shown(&path)
                ));
            }
        } else if !named.contains_key(&inner) {
            match fs::remove_file(&path) {
                Ok(()) => *removed += 1,
                Err(e) => report.fail(format_args!(
                    "paseka-backup: stale: {} cannot be removed: {e}",
                    shown(&path)
                )),
            }
        }
    }
}

/// Writes `.files-from` (the present `dir` and `file` states, then `listed`) and `.excludes`;
/// none when either cannot be written.
fn lists(
    spool: &Spool,
    plan: &Plan,
    listed: &[PathBuf],
    report: &mut Report<impl Write>,
) -> Option<(PathBuf, PathBuf)> {
    let mut files = Vec::new();
    for path in plan.paths.iter().chain(listed) {
        let bytes = path.as_os_str().as_bytes();
        if bytes.contains(&b'\n') || bytes.ends_with(b"\r") {
            report.fail(format_args!(
                "paseka-backup: list: {} ends a line inside its name; restic cannot read it from a list",
                shown(path)
            ));
            continue;
        }
        files.extend_from_slice(bytes);
        files.push(b'\n');
    }
    let mut excludes = String::new();
    for pattern in &plan.excludes {
        if pattern.contains('\n') {
            report.fail(format_args!(
                "paseka-backup: list: exclude {} holds a newline; restic cannot read it from a file",
                crate::escape_controls(pattern)
            ));
            continue;
        }
        excludes.push_str(&exclude_line(pattern));
        excludes.push('\n');
    }
    let files_from = spool.dir().join(FILES_FROM);
    let exclude_file = spool.dir().join(EXCLUDES);
    for (path, bytes) in [
        (&files_from, files.as_slice()),
        (&exclude_file, excludes.as_bytes()),
    ] {
        if let Err(e) = write_atomic(path, bytes) {
            report.fail(format_args!(
                "paseka-backup: list: {} cannot be written: {e}",
                shown(path)
            ));
            let _ = fs::remove_file(&files_from);
            return None;
        }
    }
    Some((files_from, exclude_file))
}

/// `pattern` as one line of restic's `--exclude-file`, which trims blanks at both ends of a line
/// and expands `$NAME` and `${NAME}`, `$$` giving one `$`.
pub fn exclude_line(pattern: &str) -> String {
    let mut line = pattern.replace('$', "$$");
    if let Some(last) = line.chars().last().filter(|c| c.is_whitespace()) {
        line.pop();
        line.push('[');
        line.push(last);
        line.push(']');
    }
    line
}

/// One repository: `restic init` when it is local without a `config`, then `restic backup`.
fn back_up(
    restic: &Restic,
    config: &Config,
    repository: &Repository,
    files_from: &Path,
    excludes: &Path,
    report: &mut Report<impl Write>,
) {
    let name = &repository.name;
    if let Url::Local(path) = &repository.url
        && !holds_config(path)
    {
        let started = Instant::now();
        let mut init = restic.command(Some(&repository.url));
        init.arg("init");
        match restic.run(init) {
            Ok(out) if out.status.is_some_and(|s| s.success()) => report.line(format_args!(
                "init {name}: {} ({} ms)",
                shown(path),
                started.elapsed().as_millis()
            )),
            Ok(out) => {
                report.restic(&format!("init {name}"), &out);
                report.fail(format_args!(
                    "paseka-backup: init: {name}: restic {}",
                    out.status
                        .map_or_else(|| "was not waited for".into(), ended)
                ));
                return;
            }
            Err(e) => {
                report.fail(format_args!(
                    "paseka-backup: init: {name}: restic cannot be run: {e}"
                ));
                return;
            }
        }
    }
    let started = Instant::now();
    let mut command = restic.command(Some(&repository.url));
    command
        .args(["backup", "--json", "--files-from-verbatim"])
        .arg(files_from)
        .arg("--exclude-file")
        .arg(excludes)
        .args(["--tag", NIGHTLY_TAG, "--host", &config.host])
        .args(["--group-by", "host,tags", "--compression", "auto"])
        .args(["--retry-lock", "10m"]);
    let out = match restic.run(command) {
        Ok(out) => out,
        Err(e) => {
            report.fail(format_args!(
                "paseka-backup: backup: {name}: restic cannot be run: {e}"
            ));
            return;
        }
    };
    let label = format!("backup {name}");
    report.restic(&label, &out);
    if let Some(summary) = out.summary_line() {
        report.line(format_args!("{label}: {summary}"));
    }
    report.line(format_args!(
        "phase {label} {} ms",
        started.elapsed().as_millis()
    ));
    let snapshot = out.snapshot_id().map(crate::escape_controls);
    match (out.status.and_then(|s| s.code()), snapshot) {
        (Some(0), Some(_)) => {}
        (Some(0), None) => report.fail(format_args!(
            "paseka-backup: backup: {name}: restic exited 0 without a snapshot in its summary"
        )),
        (Some(3), Some(id)) => report.fail(format_args!(
            "paseka-backup: backup: {name}: restic exited 3, some files could not be read; snapshot {id} still counts"
        )),
        _ => report.fail(format_args!(
            "paseka-backup: backup: {name}: restic {}",
            out.status.map_or_else(|| "was not waited for".into(), ended)
        )),
    }
}

/// The final line: duration, failures, the run's own and its children's block IO, its `VmHWM`.
fn finish(started: Instant, report: &mut Report<impl Write>) {
    let own = io("/proc/thread-self/io");
    let all = io("/proc/self/io");
    let hwm = vm_hwm();
    let (own, children) = match (own, all) {
        (Ok(own), Ok(all)) => (
            format!("read {} B, wrote {} B", own.0, own.1),
            format!(
                "children read {} B, wrote {} B",
                all.0.saturating_sub(own.0),
                all.1.saturating_sub(own.1)
            ),
        ),
        (Err(line), _) | (_, Err(line)) => {
            report.fail(line);
            ("read unknown".into(), "children unknown".into())
        }
    };
    let hwm = hwm.unwrap_or_else(|line| {
        report.fail(line);
        "unknown".into()
    });
    let failures = report.failures;
    report.line(format_args!(
        "done in {:.1} s, {failures} failures, {own}, {children}, VmHWM {hwm}",
        started.elapsed().as_secs_f64()
    ));
    let _ = report.out.flush();
}

/// `read_bytes` and `write_bytes` of a `/proc` io file. A reaped child's IO counts in its parent's
/// `/proc/self/io` and not in `/proc/thread-self/io` of a single thread.
fn io(file: &str) -> Result<(u64, u64), String> {
    let text = fs::read_to_string(file)
        .map_err(|e| format!("paseka-backup: io: {file} cannot be read: {e}"))?;
    let field = |name: &str| {
        text.lines()
            .find_map(|line| line.strip_prefix(name)?.strip_prefix(": ")?.parse().ok())
            .ok_or_else(|| format!("paseka-backup: io: {file} has no {name}"))
    };
    Ok((field("read_bytes")?, field("write_bytes")?))
}

/// `VmHWM` of `/proc/self/status`, as `<n> kB`.
fn vm_hwm() -> Result<String, String> {
    let text = fs::read_to_string("/proc/self/status")
        .map_err(|e| format!("paseka-backup: io: /proc/self/status cannot be read: {e}"))?;
    text.lines()
        .find_map(|line| line.strip_prefix("VmHWM:"))
        .map(|value| value.trim().to_owned())
        .ok_or_else(|| "paseka-backup: io: /proc/self/status has no VmHWM".into())
}
