//! `paseka-backup plan` and step 5 of a run (ADR-0118 sections 2 and 6): what a run backs up,
//! from metadata and the first 16 bytes of files under `scan_sqlite`. It opens no database, runs
//! nothing and writes nothing.

use std::fs::{self, File};
use std::io::{ErrorKind, Read};
use std::os::unix::ffi::OsStrExt;
use std::path::{Path, PathBuf};

use crate::config::{
    Budget, CORE_MANIFEST, Check, Config, CopyMethod, Kind, R2, R2_NAME, State, Url,
};
use crate::pattern::{escape, excludes};
use crate::replicate::{OFF, shadow_dir, target};
use crate::{Dirs, escape_controls, shown};
use paseka_stash::r2;

/// The first bytes of every SQLite database.
const SQLITE_HEADER: &[u8; 16] = b"SQLite format 3\0";
/// The live database and the files beside it, which never go to restic.
const LIVE_SUFFIXES: [&str; 4] = ["", "-wal", "-shm", "-journal"];
/// The drop-in of `paseka-backup-replicate.service` that names the directories outside its own
/// writable ones; `plan` prefixes each of its lines with it.
pub const REPLICATE_DROPIN: &str = "paseka-backup-replicate.service.d/20-paths.conf";

/// The plan's output.
#[derive(Debug, Default, Clone, PartialEq, Eq)]
pub struct Plan {
    /// The stdout lines.
    pub lines: Vec<String>,
    /// One failure line per required state that is missing, per state that is there and cannot be
    /// used, per file or directory the scan of a
    /// tree cannot read and for an R2 entry that cannot be read; the run would exit 1.
    pub failures: Vec<String>,
    /// One line per optional state that is absent and per command skipped by its `requires`,
    /// also in `lines`.
    pub skipped: Vec<String>,
    /// The spool name a database found at each file or directory the scan of a tree cannot read
    /// would have, or that its databases would have under it; the run keeps their copies.
    pub unread: Vec<PathBuf>,
    /// The present `dir` and `file` states at their resolved paths, which restic reads directly.
    pub paths: Vec<PathBuf>,
    /// The databases a run copies, each once, in the order of the plan.
    pub databases: Vec<Database>,
    /// The command states due this run, in the order of the plan.
    pub commands: Vec<CommandState>,
    /// restic's exclude patterns: each present `dir` state's under its tree, each copied
    /// database's live files and each replicated database's with its shadow directory.
    pub excludes: Vec<String>,
}

/// A command state a run writes into the spool.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CommandState {
    /// Run without a shell.
    pub argv: Vec<String>,
    /// `<module>/<name>`.
    pub spool_name: PathBuf,
    /// A longer output fails the state.
    pub max_mb: u64,
    /// Seconds before it is killed.
    pub timeout_s: u64,
}

/// A database a run copies into the spool.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Database {
    /// The module of its state.
    pub module: String,
    /// The live database.
    pub path: PathBuf,
    /// `<module>/<name>`, or `<module>/.found/<path without its leading />` for a found one.
    pub spool_name: PathBuf,
    /// The check of its pages copy.
    pub check: Check,
    /// Copied as rows (ADR-0118 section 7.5) instead of pages.
    pub rows: bool,
    /// A declared state that is not optional; gone at copy time it is a missing state.
    pub required: bool,
}

/// Why a declared state cannot be backed up.
enum Unusable {
    /// Nothing is at its path, which an optional state may leave so.
    Absent,
    /// Something is there, or may be, and cannot be used: a failure, optional or not.
    Present(String),
}

impl std::fmt::Display for Unusable {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Absent => f.write_str("it does not exist"),
            Self::Present(reason) => f.write_str(reason),
        }
    }
}

/// What is at `path` itself; only "not found" is an absent one.
fn at(path: &Path) -> Result<fs::Metadata, Unusable> {
    path.symlink_metadata().map_err(|e| {
        if e.kind() == ErrorKind::NotFound {
            Unusable::Absent
        } else {
            Unusable::Present(format!("it cannot be read: {e}"))
        }
    })
}

/// Where a `dir` state's tree is, or why it cannot be used.
fn resolve_dir(path: &Path, follow: bool) -> Result<PathBuf, Unusable> {
    let meta = at(path)?;
    if meta.is_dir() {
        return Ok(path.to_owned());
    }
    if follow && meta.file_type().is_symlink() {
        let resolved = path.canonicalize().map_err(|e| {
            Unusable::Present(format!("the target of its link cannot be read: {e}"))
        })?;
        if resolved.is_dir() {
            return Ok(resolved);
        }
    }
    Err(Unusable::Present("not a directory".to_owned()))
}

/// Moves the root of each `dir` state inside a followed link under the link's target, where the
/// tree that holds it is walked and given to restic, so that its excludes match there.
fn follow_holders(states: &[&State], roots: &mut [Option<Result<PathBuf, Unusable>>]) {
    let links: Vec<(&Path, PathBuf)> = states
        .iter()
        .zip(roots.iter())
        .filter_map(|(state, root)| match root {
            Some(Ok(root)) if *root != state.path => Some((state.path.as_path(), root.clone())),
            _ => None,
        })
        .collect();
    for (state, root) in states.iter().zip(roots) {
        if let Some(Ok(root)) = root
            && *root == state.path
            && let Some(moved) = links.iter().find_map(|(link, target)| {
                let rel = state.path.strip_prefix(link).ok()?;
                Some(target.join(rel))
            })
        {
            *root = moved;
        }
    }
}

/// Whether a `file` or `sqlite` state can be used, or why not.
fn present(state: &State) -> Result<(), Unusable> {
    let unusable = |reason: &str| Err(Unusable::Present(reason.to_owned()));
    match &state.kind {
        Kind::File => {
            let meta = at(&state.path)?;
            if meta.is_file() || meta.file_type().is_symlink() {
                Ok(())
            } else {
                unusable("not a file")
            }
        }
        Kind::Sqlite { .. } => {
            at(&state.path)?;
            if state.path.is_file() {
                Ok(())
            } else {
                unusable("not a regular file")
            }
        }
        Kind::Dir { .. } | Kind::Command { .. } => Ok(()),
    }
}

/// The plan of `config`.
pub fn plan(config: &Config, dirs: &Dirs) -> Plan {
    let mut planner = Planner {
        config,
        plan: Plan::default(),
        patterns: Vec::new(),
        declared: Vec::new(),
        written: Vec::new(),
        replicate_written: Vec::new(),
    };
    planner
        .plan
        .failures
        .extend(config.core_failures.iter().cloned());
    let out = &mut planner.plan.lines;
    out.push(if config.present {
        format!("config {}", shown(&config.file))
    } else {
        format!("config {}: absent, the defaults", shown(&config.file))
    });
    for manifest in &config.manifests {
        out.push(format!("manifest {}", manifest.file));
    }
    out.push(format!("spool {}", shown(&config.spool)));

    let states: Vec<&State> = config.manifests.iter().flat_map(|m| &m.states).collect();
    let core: Vec<bool> = config
        .manifests
        .iter()
        .flat_map(|m| m.states.iter().map(|_| m.file == CORE_MANIFEST))
        .collect();
    let mut roots: Vec<Option<Result<PathBuf, Unusable>>> = states
        .iter()
        .map(|s| match &s.kind {
            Kind::Dir { follow, .. } => Some(resolve_dir(&s.path, *follow)),
            _ => None,
        })
        .collect();
    follow_holders(&states, &mut roots);
    for (state, root) in states.iter().zip(&roots) {
        if let (Kind::Dir { exclude, .. }, Some(Ok(root))) = (&state.kind, root) {
            let prefix = escape(root);
            planner
                .patterns
                .extend(exclude.iter().map(|p| format!("{prefix}/{p}")));
        }
        if let Kind::Sqlite { .. } = state.kind {
            // A missing database keeps its own path; its state reports it.
            let resolved = fs::canonicalize(&state.path).unwrap_or_else(|_| state.path.clone());
            planner.declared.push(resolved);
        }
    }
    planner.unscanned(&states, &roots, &core);
    let replicated = planner.replicated_excludes();
    for (state, root) in states.into_iter().zip(roots) {
        planner.state(state, root);
    }
    planner.replicated(replicated);
    planner.rest(dirs);
    planner.plan
}

/// The plan as it is built.
struct Planner<'a> {
    config: &'a Config,
    plan: Plan,
    /// Every present `dir` state's excludes, prefixed with its tree.
    patterns: Vec<String>,
    /// The resolved paths of the `sqlite` states and of the databases found so far, which a scan
    /// does not find again.
    declared: Vec<PathBuf>,
    /// The directories a run writes into.
    written: Vec<PathBuf>,
    /// The directories Litestream writes into: each replicated database's and the `file`
    /// replicas' directory.
    replicate_written: Vec<PathBuf>,
}

impl Planner<'_> {
    /// Keeps the walks of the trees out of each present `dir` state of the core's manifest
    /// without `scan_sqlite`, the hive's data (ADR-0118 section 4.4), unless a tree that is
    /// scanned lies in it.
    fn unscanned(
        &mut self,
        states: &[&State],
        roots: &[Option<Result<PathBuf, Unusable>>],
        core: &[bool],
    ) {
        let scanned: Vec<&PathBuf> = states
            .iter()
            .zip(roots)
            .filter_map(|(state, root)| match (&state.kind, root) {
                (
                    Kind::Dir {
                        scan_sqlite: true, ..
                    },
                    Some(Ok(root)),
                ) => Some(root),
                _ => None,
            })
            .collect();
        for ((state, root), core) in states.iter().zip(roots).zip(core) {
            if let (
                true,
                Kind::Dir {
                    scan_sqlite: false, ..
                },
                Some(Ok(root)),
            ) = (*core, &state.kind, root)
                && !scanned.iter().any(|s| s.starts_with(root))
            {
                self.patterns.push(escape(root));
            }
        }
    }

    /// The exclude patterns of each replicated database, which also keep the walks of the trees
    /// away from it and its shadow directory.
    fn replicated_excludes(&mut self) -> Vec<Vec<String>> {
        let mut all = Vec::new();
        for db in &self.config.replication.databases {
            let resolved = fs::canonicalize(&db.path).ok().filter(|r| *r != db.path);
            let mut patterns = Vec::new();
            for path in std::iter::once(&db.path).chain(&resolved) {
                patterns.extend(LIVE_SUFFIXES.iter().map(|s| format!("{}{s}", escape(path))));
                patterns.push(escape(&shadow_dir(path)));
            }
            self.declared
                .push(resolved.unwrap_or_else(|| db.path.clone()));
            self.patterns.extend(patterns.iter().cloned());
            all.push(patterns);
        }
        all
    }

    /// After the states: the off line, or the replicated databases and the age key's line, which
    /// says whether the key exists.
    fn replicated(&mut self, patterns: Vec<Vec<String>>) {
        let config = self.config;
        let r = &config.replication;
        if !r.enabled {
            self.plan.lines.push(OFF.to_owned());
            return;
        }
        if !r.databases.is_empty() {
            self.replicas(patterns);
        }
        let key = config.age_key();
        self.plan.lines.push(if key.exists() {
            format!("age key {}", shown(&key))
        } else {
            format!(
                "age key {}: it does not exist; paseka-backup init writes it",
                shown(&key)
            )
        });
    }

    /// Each replicated database with its replica and excludes, and the directory of `file`
    /// replicas, which restic reads so that they leave the host with it; each one's directory
    /// and that one join the directories Litestream writes.
    fn replicas(&mut self, patterns: Vec<Vec<String>>) {
        let config = self.config;
        let r = &config.replication;
        self.plan.lines.push(format!(
            "replication by Litestream: sync every {}, snapshot every {}, kept {}",
            r.sync_interval, r.snapshot_interval, r.retention
        ));
        for (db, patterns) in r.databases.iter().zip(patterns) {
            self.replicate_written
                .extend(db.path.parent().map(Path::to_path_buf));
            self.plan.lines.push(format!(
                "replicated {} {} -> {}",
                db.module,
                shown(&db.path),
                target(config, db)
            ));
            for pattern in patterns {
                self.plan
                    .lines
                    .push(format!("  exclude {}", escape_controls(&pattern)));
                self.plan.excludes.push(pattern);
            }
        }
        if !matches!(config.r2, R2::Added { .. }) {
            self.replicate_written.push(r.dir.clone());
            if r.dir.is_dir() {
                self.plan
                    .lines
                    .push(format!("replica dir {} -> restic", shown(&r.dir)));
                self.plan.paths.push(r.dir.clone());
            } else {
                self.plan.lines.push(format!(
                    "replica dir {}: it does not exist yet, restic gets it once Litestream writes it",
                    shown(&r.dir)
                ));
            }
        }
    }

    /// A database to copy, after its plan line: the excludes of its live files at its path and
    /// at its resolved path, indented by `indent`, and the directory the unit writes it in.
    fn database(&mut self, db: Database, indent: &str) {
        let mut live = vec![db.path.clone()];
        live.extend(fs::canonicalize(&db.path).ok().filter(|r| *r != db.path));
        for path in &live {
            for suffix in LIVE_SUFFIXES {
                let pattern = format!("{}{suffix}", escape(path));
                self.plan
                    .lines
                    .push(format!("{indent}exclude {}", escape_controls(&pattern)));
                self.plan.excludes.push(pattern);
            }
        }
        self.written.extend(db.path.parent().map(Path::to_path_buf));
        self.plan.databases.push(db);
    }

    /// One state; `root` is the resolved tree of a `dir` state.
    fn state(&mut self, state: &State, root: Option<Result<PathBuf, Unusable>>) {
        let what = format!(
            "{} {} {}",
            state.kind.name(),
            state.module,
            shown(&state.path)
        );
        let status = match root {
            Some(root) => root.map(Some),
            None => present(state).map(|()| None),
        };
        let root = match status {
            Ok(root) => root,
            Err(reason @ Unusable::Absent) if state.optional => {
                let line = format!("skipped {what}: {reason}");
                self.plan.lines.push(line.clone());
                self.plan.skipped.push(line);
                return;
            }
            Err(reason) => {
                self.plan
                    .failures
                    .push(format!("paseka-backup: plan: missing {what}: {reason}"));
                return;
            }
        };
        match &state.kind {
            Kind::Dir {
                exclude,
                scan_sqlite,
                ..
            } => {
                if let Some(root) = root {
                    self.dir(state, &what, &root, exclude, *scan_sqlite);
                    self.plan.paths.push(root);
                }
            }
            Kind::File => {
                self.plan.lines.push(what);
                self.plan.paths.push(state.path.clone());
            }
            Kind::Sqlite {
                replicate: true, ..
            } => {}
            Kind::Sqlite { copy, check, .. } => {
                let spool_name = PathBuf::from(state.spool_name().unwrap_or_default());
                let rows = *copy == CopyMethod::Rows;
                let how = if rows {
                    "rows".to_owned()
                } else {
                    format!("check {}", check.name())
                };
                self.plan.lines.push(format!(
                    "{what} -> {} ({how})",
                    shown(&self.config.spool.join(&spool_name)),
                ));
                self.database(
                    Database {
                        module: state.module.clone(),
                        path: state.path.clone(),
                        spool_name,
                        check: *check,
                        rows,
                        required: !state.optional,
                    },
                    "  ",
                );
            }
            Kind::Command {
                argv,
                name,
                max_mb,
                requires,
                timeout_s,
            } => {
                if let Some(r) = requires.as_ref().filter(|r| r.symlink_metadata().is_err()) {
                    let line = format!("skipped {what}: {} does not exist", shown(r));
                    self.plan.lines.push(line.clone());
                    self.plan.skipped.push(line);
                    return;
                }
                let spool_name = Path::new(&state.module).join(name);
                self.plan.lines.push(format!(
                    "{what} -> {} (at most {max_mb} MiB, timeout {timeout_s} s): {}",
                    shown(&self.config.spool.join(&spool_name)),
                    shown_argv(argv)
                ));
                self.plan.commands.push(CommandState {
                    argv: argv.clone(),
                    spool_name,
                    max_mb: *max_mb,
                    timeout_s: *timeout_s,
                });
            }
        }
    }

    /// A present `dir` state: its tree, excludes and, under `scan_sqlite`, the databases found.
    fn dir(&mut self, state: &State, what: &str, root: &Path, exclude: &[String], scan: bool) {
        let out = &mut self.plan.lines;
        if root == state.path {
            out.push(what.to_owned());
        } else {
            out.push(format!("{what} -> {}", shown(root)));
        }
        let prefix = escape(root);
        for p in exclude {
            let pattern = format!("{prefix}/{p}");
            out.push(format!("  exclude {}", escape_controls(&pattern)));
            self.plan.excludes.push(pattern);
        }
        if !scan {
            return;
        }
        let mut found = Vec::new();
        let mut unreadable = Vec::new();
        walk(
            root,
            &self.patterns,
            &self.declared,
            &mut found,
            &mut unreadable,
        );
        for (path, e) in unreadable {
            self.plan.failures.push(format!(
                "paseka-backup: plan: {} cannot be read: {e}",
                shown(&path)
            ));
            self.plan.unread.push(found_name(&state.module, &path));
        }
        // A tree nested in another tree finds the same databases; each is copied once.
        self.declared
            .extend(found.iter().map(|(_, resolved)| resolved.clone()));
        for (db, _) in found {
            let spool_name = found_name(&state.module, &db);
            self.plan.lines.push(format!(
                "  sqlite found {} -> {} (check auto)",
                shown(&db),
                shown(&self.config.spool.join(&spool_name))
            ));
            self.database(
                Database {
                    module: state.module.clone(),
                    path: db,
                    spool_name,
                    check: Check::Auto,
                    rows: false,
                    required: false,
                },
                "    ",
            );
        }
    }

    /// The preparation commands, repositories, retention and drop-in lines.
    fn rest(&mut self, dirs: &Dirs) {
        let config = self.config;
        let out = &mut self.plan.lines;
        for pre in config.manifests.iter().flat_map(|m| &m.pre) {
            out.push(format!(
                "pre {} (timeout {} s, {})",
                shown_argv(&pre.argv),
                pre.timeout_s,
                if pre.fatal { "fatal" } else { "warn" }
            ));
        }
        for repository in &config.repositories {
            let key = repository
                .ssh_key
                .as_ref()
                .map(|k| format!(" (ssh key {})", shown(k)))
                .unwrap_or_default();
            let copy = repository
                .copy_from
                .as_ref()
                .map(|source| format!(" (copy from {source})"))
                .unwrap_or_default();
            let from = if matches!(repository.url, Url::S3 { .. }) {
                format!(" (from the stash entry {})", r2::ENTRY)
            } else {
                String::new()
            };
            out.push(format!(
                "repository {} {}{key}{copy}{from}",
                repository.name, repository.url
            ));
            match &repository.url {
                Url::Local(path) => self.written.push(path.clone()),
                Url::Rclone(_) => self.written.push(dirs.config.join("rclone")),
                Url::Sftp { .. } | Url::S3 { .. } => {}
            }
        }
        match &config.r2 {
            R2::Absent | R2::Added { .. } => {}
            R2::NotSetUp => out.push(r2_not_set_up()),
            R2::Failed(line) => self.plan.failures.push(line.clone()),
        }
        let r = &config.retention;
        let tags = if r.keep_tags.is_empty() {
            "none".to_owned()
        } else {
            r.keep_tags.join(" ")
        };
        out.push(format!(
            "retention daily {}, weekly {}, monthly {}, keep tags {tags}, prune on {}",
            r.keep_daily, r.keep_weekly, r.keep_monthly, r.prune_weekday
        ));
        if config.budget.is_set() {
            out.push(budget_line(&config.budget));
        }
        self.written.push(config.spool.clone());
        for dir in read_write_paths(&self.written, dirs) {
            out.push(dropin_line(&dir));
        }
        for dir in read_write_paths(&self.replicate_written, dirs) {
            out.push(format!("{REPLICATE_DROPIN} {}", dropin_line(&dir)));
        }
    }
}

/// `budget: added at most <n> MiB packed, at most <n> new files, at most <d>; ...` with where a
/// night over it is reported (ADR-0176 section 1).
fn budget_line(budget: &Budget) -> String {
    let mut limits = Vec::new();
    if let Some(mib) = budget.max_added_packed {
        limits.push(format!("added at most {mib} MiB packed"));
    }
    if let Some(files) = budget.max_files_new {
        limits.push(format!("at most {files} new files"));
    }
    if let Some(duration) = &budget.max_duration {
        limits.push(format!("at most {duration}"));
    }
    let to = match &budget.inbox {
        Some(Ok(inbox)) => format!("is a warning to the owner inbox {}", shown(&inbox.socket)),
        Some(Err(reason)) => format!("fails the run: the owner inbox cannot be reached: {reason}"),
        None => "fails the run: no paseka.toml was read".to_owned(),
    };
    format!("budget: {}; a night over it {to}", limits.join(", "))
}

/// `argv` as text for one output line.
pub(crate) fn shown_argv(argv: &[String]) -> String {
    argv.iter()
        .map(|a| escape_controls(a))
        .collect::<Vec<_>>()
        .join(" ")
}

/// `<module>/.found/<path without its leading />`, the spool name of a database found at `path`.
fn found_name(module: &str, path: &Path) -> PathBuf {
    let inner = path.strip_prefix("/").unwrap_or(path);
    Path::new(module).join(".found").join(inner)
}

/// Databases under `dir` outside `patterns` whose resolved path is not in `declared`, in byte
/// order of names, each with its resolved path; in `unreadable` each directory or entry it
/// cannot read, with the error.
fn walk(
    dir: &Path,
    patterns: &[String],
    declared: &[PathBuf],
    found: &mut Vec<(PathBuf, PathBuf)>,
    unreadable: &mut Vec<(PathBuf, std::io::Error)>,
) {
    let mut entries = match fs::read_dir(dir).and_then(Iterator::collect::<Result<Vec<_>, _>>) {
        Ok(entries) => entries,
        Err(e) => {
            unreadable.push((dir.to_owned(), e));
            return;
        }
    };
    entries.sort_by(|a, b| a.file_name().as_bytes().cmp(b.file_name().as_bytes()));
    for entry in entries {
        let path = entry.path();
        if patterns.iter().any(|p| excludes(p, &path)) {
            continue;
        }
        let kind = match entry.file_type() {
            Ok(kind) => kind,
            Err(e) => {
                unreadable.push((path, e));
                continue;
            }
        };
        if kind.is_dir() {
            walk(&path, patterns, declared, found, unreadable);
        } else if kind.is_file() {
            match is_database(&path).and_then(|db| db.then(|| fs::canonicalize(&path)).transpose())
            {
                Ok(Some(resolved)) if !declared.contains(&resolved) => {
                    found.push((path, resolved));
                }
                Ok(_) => {}
                Err(e) => unreadable.push((path, e)),
            }
        }
    }
}

/// Whether the file starts with the SQLite header; reads at most its 16 bytes.
fn is_database(path: &Path) -> std::io::Result<bool> {
    let mut head = Vec::with_capacity(SQLITE_HEADER.len());
    File::open(path)?
        .take(SQLITE_HEADER.len() as u64)
        .read_to_end(&mut head)?;
    Ok(head == SQLITE_HEADER)
}

/// The directories of `written` the units cannot write: outside their own writable directories
/// (ADR-0118 sections 12 and 16), each once, an inner one dropped for the one holding it.
fn read_write_paths(written: &[PathBuf], dirs: &Dirs) -> Vec<PathBuf> {
    let writable = [
        dirs.data(),
        dirs.state.join("paseka"),
        dirs.cache.join("paseka-backup"),
    ];
    let mut out: Vec<PathBuf> = Vec::new();
    for dir in written {
        if writable.iter().any(|w| dir.starts_with(w)) || out.iter().any(|d| dir.starts_with(d)) {
            continue;
        }
        out.retain(|d| !d.starts_with(dir));
        out.push(dir.clone());
    }
    out
}

/// `ReadWritePaths=-<dir>` for a unit's drop-in `20-paths.conf`, `%` doubled
/// and the word quoted when it holds a blank, a quote or a backslash.
fn dropin_line(dir: &Path) -> String {
    let word = format!("-{}", shown(dir).replace('%', "%%"));
    if word.contains(|c: char| c.is_whitespace() || c == '"' || c == '\\') {
        format!(
            "ReadWritePaths=\"{}\"",
            word.replace('\\', "\\\\").replace('"', "\\\"")
        )
    } else {
        format!("ReadWritePaths={word}")
    }
}

/// The line of an R2 target whose stash holds the token without the entry.
pub fn r2_not_set_up() -> String {
    format!(
        "{R2_NAME}: not set up: the stash holds {} without {}; the bot's answer to /secret {} \
         said why, and saving the token again retries",
        r2::TOKEN,
        r2::ENTRY,
        r2::TOKEN
    )
}
