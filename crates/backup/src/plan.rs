//! `paseka-backup plan` (ADR-0118 sections 2 and 6 step 5): what a run would back up, from
//! metadata and the first 16 bytes of files under `scan_sqlite`. It opens no database, runs
//! nothing and writes nothing.

use std::fs::{self, File};
use std::io::Read;
use std::os::unix::ffi::OsStrExt;
use std::path::{Path, PathBuf};

use crate::config::{Config, Kind, State, Url};
use crate::pattern::{escape, excludes};
use crate::{Dirs, escape_controls, shown};

/// The first bytes of every SQLite database.
const SQLITE_HEADER: &[u8; 16] = b"SQLite format 3\0";
/// The live database and the files beside it, which never go to restic.
const LIVE_SUFFIXES: [&str; 4] = ["", "-wal", "-shm", "-journal"];

/// The plan's output.
#[derive(Debug, Default, Clone, PartialEq, Eq)]
pub struct Plan {
    /// The stdout lines.
    pub lines: Vec<String>,
    /// One failure line per required state that is missing; the run would exit 1.
    pub missing: Vec<String>,
}

/// Where a `dir` state's tree is, or why it is not there.
fn resolve_dir(path: &Path, follow: bool) -> Result<PathBuf, &'static str> {
    let meta = path.symlink_metadata().map_err(|_| "it does not exist")?;
    if meta.is_dir() {
        return Ok(path.to_owned());
    }
    if follow
        && meta.file_type().is_symlink()
        && let Ok(resolved) = path.canonicalize()
        && resolved.is_dir()
    {
        return Ok(resolved);
    }
    Err("not a directory")
}

/// Whether a `file` or `sqlite` state is there, or why not.
fn present(state: &State) -> Result<(), &'static str> {
    match &state.kind {
        Kind::File => match state.path.symlink_metadata() {
            Err(_) => Err("it does not exist"),
            Ok(m) if m.is_file() || m.file_type().is_symlink() => Ok(()),
            Ok(_) => Err("not a file"),
        },
        Kind::Sqlite { .. } => match (state.path.symlink_metadata(), state.path.is_file()) {
            (Err(_), _) => Err("it does not exist"),
            (Ok(_), true) => Ok(()),
            (Ok(_), false) => Err("not a regular file"),
        },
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
    };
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
    let roots: Vec<Option<Result<PathBuf, &str>>> = states
        .iter()
        .map(|s| match &s.kind {
            Kind::Dir { follow, .. } => Some(resolve_dir(&s.path, *follow)),
            _ => None,
        })
        .collect();
    for (state, root) in states.iter().zip(&roots) {
        if let (Kind::Dir { exclude, .. }, Some(Ok(root))) = (&state.kind, root) {
            let prefix = escape(root);
            planner
                .patterns
                .extend(exclude.iter().map(|p| format!("{prefix}/{p}")));
        }
        if let Kind::Sqlite { .. } = state.kind {
            planner.declared.push(state.path.clone());
        }
    }
    for (state, root) in states.into_iter().zip(roots) {
        planner.state(state, root);
    }
    planner.rest(dirs);
    planner.plan
}

/// The plan as it is built.
struct Planner<'a> {
    config: &'a Config,
    plan: Plan,
    /// Every present `dir` state's excludes, prefixed with its tree.
    patterns: Vec<String>,
    /// The paths of the `sqlite` states, which a scan does not find again.
    declared: Vec<PathBuf>,
    /// The directories a run writes into.
    written: Vec<PathBuf>,
}

impl Planner<'_> {
    fn spool_path(&self, module: &str, name: &Path) -> PathBuf {
        self.config.spool.join(module).join(name)
    }

    /// One state; `root` is the resolved tree of a `dir` state.
    fn state(&mut self, state: &State, root: Option<Result<PathBuf, &str>>) {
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
            Err(reason) if state.optional => {
                self.plan.lines.push(format!("skipped {what}: {reason}"));
                return;
            }
            Err(reason) => {
                self.plan
                    .missing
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
                }
            }
            Kind::File => self.plan.lines.push(what),
            Kind::Sqlite { check, name } => {
                let copy = self.spool_path(&state.module, Path::new(name));
                self.plan.lines.push(format!(
                    "{what} -> {} (check {})",
                    shown(&copy),
                    check.name()
                ));
                live_excludes(&state.path, "  ", &mut self.plan.lines);
                self.written
                    .extend(state.path.parent().map(Path::to_path_buf));
            }
            Kind::Command {
                argv,
                name,
                max_mb,
                requires,
                timeout_s,
            } => {
                let line = match requires {
                    Some(r) if r.symlink_metadata().is_err() => {
                        format!("skipped {what}: {} does not exist", shown(r))
                    }
                    _ => format!(
                        "{what} -> {} (at most {max_mb} MiB, timeout {timeout_s} s): {}",
                        shown(&self.spool_path(&state.module, Path::new(name))),
                        shown_argv(argv)
                    ),
                };
                self.plan.lines.push(line);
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
            out.push(format!(
                "  exclude {}",
                escape_controls(&format!("{prefix}/{p}"))
            ));
        }
        if !scan {
            return;
        }
        let mut found = Vec::new();
        walk(root, &self.patterns, &self.declared, &mut found, out);
        for db in found {
            let inner = db.strip_prefix("/").unwrap_or(&db);
            let copy = self.spool_path(&state.module, &Path::new(".found").join(inner));
            let out = &mut self.plan.lines;
            out.push(format!(
                "  sqlite found {} -> {} (check auto)",
                shown(&db),
                shown(&copy)
            ));
            live_excludes(&db, "    ", out);
            self.written.extend(db.parent().map(Path::to_path_buf));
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
            out.push(format!(
                "repository {} {}{key}{copy}",
                repository.name, repository.url
            ));
            match &repository.url {
                Url::Local(path) => self.written.push(path.clone()),
                Url::Rclone(_) => self.written.push(dirs.config.join("rclone")),
                Url::Sftp(_) => {}
            }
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
        self.written.push(config.spool.clone());
        for dir in read_write_paths(&self.written, dirs) {
            out.push(dropin_line(&dir));
        }
    }
}

fn live_excludes(db: &Path, indent: &str, out: &mut Vec<String>) {
    for suffix in LIVE_SUFFIXES {
        out.push(format!(
            "{indent}exclude {}{suffix}",
            escape_controls(&escape(db))
        ));
    }
}

fn shown_argv(argv: &[String]) -> String {
    argv.iter()
        .map(|a| escape_controls(a))
        .collect::<Vec<_>>()
        .join(" ")
}

/// Databases under `dir` outside `patterns` and `declared`, in byte order of names.
fn walk(
    dir: &Path,
    patterns: &[String],
    declared: &[PathBuf],
    found: &mut Vec<PathBuf>,
    out: &mut Vec<String>,
) {
    let entries = match fs::read_dir(dir) {
        Ok(entries) => entries,
        Err(e) => {
            out.push(format!("  unreadable {}: {e}", shown(dir)));
            return;
        }
    };
    let mut entries: Vec<_> = entries.filter_map(Result::ok).collect();
    entries.sort_by(|a, b| a.file_name().as_bytes().cmp(b.file_name().as_bytes()));
    for entry in entries {
        let path = entry.path();
        if patterns.iter().any(|p| excludes(p, &path)) {
            continue;
        }
        let Ok(kind) = entry.file_type() else {
            continue;
        };
        if kind.is_dir() {
            walk(&path, patterns, declared, found, out);
        } else if kind.is_file() && !declared.contains(&path) {
            match is_database(&path) {
                Ok(true) => found.push(path),
                Ok(false) => {}
                Err(e) => out.push(format!("  unreadable {}: {e}", shown(&path))),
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

/// The directories of `written` the unit cannot write: outside its own writable directories
/// (ADR-0118 section 12), each once, an inner one dropped for the one holding it.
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

/// `ReadWritePaths=-<dir>` for the drop-in `paseka-backup.service.d/20-paths.conf`, `%` doubled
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
