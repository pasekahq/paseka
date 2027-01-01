//! `backup.toml`, the module manifests under `backup.d` and the core's built-in manifest
//! (ADR-0118 sections 3 and 4). Every refusal is one [`Error`] naming its file and line.

use std::fmt;
use std::io::ErrorKind;
use std::os::unix::ffi::OsStrExt;
use std::path::{Component, Path, PathBuf};

use paseka_contracts::config::{Config as PasekaToml, Error as TomlError, Value as TomlValue};
use paseka_stash::r2;
use paseka_toml_subset::{Entry, Table, Value};

use crate::day::WEEKDAYS;
use crate::pattern::escape;
use crate::{Dirs, escape_controls, shown};

/// The label of the core's manifest in output and errors.
pub const CORE_MANIFEST: &str = "the core's built-in manifest";

/// The tag of every nightly snapshot; `keep_tags` may not name it.
pub const NIGHTLY_TAG: &str = "nightly";

const KINDS: &str = "dir, file, sqlite, command";
const COMMON_KEYS: [&str; 4] = ["module", "path", "kind", "optional"];
const BACKUP_KEYS: [&str; 4] = ["host", "password_file", "spool", "core"];
const REPOSITORY_KEYS: [&str; 4] = ["name", "url", "ssh_key", "copy_from"];
const RETENTION_KEYS: [&str; 5] = [
    "keep_daily",
    "keep_weekly",
    "keep_monthly",
    "keep_tags",
    "prune_weekday",
];
const REPLICATION_KEYS: [&str; 6] = [
    "enabled",
    "sync_interval",
    "snapshot_interval",
    "retention",
    "lag_alert",
    "dir",
];
const BUDGET_KEYS: [&str; 3] = ["max_added_packed", "max_files_new", "max_duration"];
const PRE_KEYS: [&str; 3] = ["argv", "timeout_s", "fatal"];
const BACKUP_TABLES: &str =
    "backup.toml holds [backup], [[repository]], [retention], [replication] and [budget]";
const MANIFEST_TABLES: &str = "a manifest holds [[state]] and [[pre]]";
/// The modules of the core's manifest, refused under `backup.d` while `core = true`.
const CORE_MODULES: [&str; 2] = ["paseka", "qb"];
/// The keys of qb's `gateway.toml` that name a file of qb's state (ADR-0115 section 4).
const GATEWAY_KEYS: [&str; 7] = [
    "qbd_bearer_file",
    "spend_file",
    "audit_file",
    "credentials",
    "file",
    "token_file",
    "grace_file",
];
/// The root key of the hive's `hive.toml` (ADR-0158) naming its store, which the core's manifest
/// backs up as a rows copy (ADR-0118 section 4.4).
const HIVE_STORE: &str = "db";
/// The root keys of `hive.toml` naming the hive's data directories: its card workspaces, its result
/// files and its steward's output.
const HIVE_DIRS: [&str; 3] = ["workspaces", "results_dir", "steward_dir"];
/// The root key of `hive.toml` naming the rotation's log, whose directory holds it and its state.
const HIVE_LOG: &str = "rotation_log";
/// The build output under the card workspaces, which the hive's rotation removes too.
const WORKSPACE_EXCLUDES: [&str; 5] = [
    "**/target",
    "**/node_modules",
    "**/venv",
    "**/.venv",
    "**/__pycache__",
];
/// The module of the hive's states in the core's manifest.
const HIVE_MODULE: &str = "hive";
/// The keys of `paseka.toml` naming the core's WAL databases Litestream replicates, each the
/// replica's name in module `paseka`.
const CORE_REPLICATED: [&str; 3] = ["memory.archive", "engine.journal", "garden.store"];
/// Litestream expands `$` in its config from its environment, so a replicated path cannot hold it.
const NO_DOLLAR: &str = "Litestream expands $ in its config";

/// A refusal: `<file> line <n>: <reason>`, or `<file>: <reason>` when no line applies.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Error {
    /// The file as shown.
    pub file: String,
    /// Its line, from 1.
    pub line: Option<usize>,
    /// One line without the file or line.
    pub reason: String,
}

impl fmt::Display for Error {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self.line {
            Some(line) => write!(f, "{} line {line}: {}", self.file, self.reason),
            None => write!(f, "{}: {}", self.file, self.reason),
        }
    }
}

/// The decoded configuration: `backup.toml` with its defaults and every manifest in order.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Config {
    /// `backup.toml`, read or absent.
    pub file: PathBuf,
    /// Whether `backup.toml` exists.
    pub present: bool,
    /// restic's `--host`.
    pub host: String,
    /// The one password file of every repository.
    pub password_file: PathBuf,
    /// The spool of copies and command outputs.
    pub spool: PathBuf,
    /// Whether the core's manifest is included.
    pub core: bool,
    /// The repositories in order, at least one.
    pub repositories: Vec<Repository>,
    /// What to keep.
    pub retention: Retention,
    /// The core's manifest first when `core`, then `backup.d/*.toml` in byte order of their names.
    pub manifests: Vec<Manifest>,
    /// What the stash gave for the repository `r2`.
    pub r2: R2,
    /// `[replication]` and the databases Litestream replicates instead of the spool.
    pub replication: Replication,
    /// One failure line per value of the hive's `hive.toml` the core's manifest cannot take, whose
    /// state it leaves out; `plan` and a run report them (ADR-0118 section 4.4).
    pub core_failures: Vec<String>,
    /// `[budget]`: what a night may cost before the owner is warned (ADR-0176).
    pub budget: Budget,
}

/// `[budget]` (ADR-0176): every limit optional, none set without the table.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Budget {
    /// `max_added_packed`: MiB one `restic backup` may add.
    pub max_added_packed: Option<u64>,
    /// `max_files_new`: new files one `restic backup` may add.
    pub max_files_new: Option<u64>,
    /// `max_duration`: the run's longest time, as written.
    pub max_duration: Option<String>,
    /// Where a warning goes, from `paseka.toml`, or why it cannot go there; set only while a
    /// limit is.
    pub inbox: Option<Result<Inbox, String>>,
}

impl Budget {
    /// Whether any limit is set.
    pub fn is_set(&self) -> bool {
        self.max_added_packed.is_some()
            || self.max_files_new.is_some()
            || self.max_duration.is_some()
    }
}

/// The owner inbox of `paseka.toml`: `inbox.root`, which holds `producer.key`, and
/// `inbox.socket`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Inbox {
    /// `inbox.root`.
    pub root: PathBuf,
    /// `inbox.socket`.
    pub socket: PathBuf,
}

/// `[replication]` with the replicated databases (ADR-0118 section 16).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Replication {
    /// Off: no database is replicated; every one goes into the spool and restic.
    pub enabled: bool,
    /// Litestream's `sync-interval`.
    pub sync_interval: String,
    /// Litestream's `snapshot-interval`.
    pub snapshot_interval: String,
    /// Litestream's `retention`.
    pub retention: String,
    /// The lag of a replica above which `replica-watch` counts a check as bad.
    pub lag_alert: String,
    /// The directory of the `file` replicas when the stash holds no R2 target.
    pub dir: PathBuf,
    /// While `enabled`: the core's databases of `paseka.toml` when `core`, then each `sqlite`
    /// state with `replicate = true`; else none.
    pub databases: Vec<Replicated>,
}

/// A database Litestream replicates; the nightly run neither copies it nor gives restic its files.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Replicated {
    /// The module of its state, `paseka` for the core's.
    pub module: String,
    /// Its replica's name under the module.
    pub name: String,
    /// The live database, absolute and normalised.
    pub path: PathBuf,
}

/// The R2 target of the stash (ADR-0163).
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum R2 {
    /// The stash holds neither the entry nor the Cloudflare token.
    Absent,
    /// The entry gave the last repository, [`R2_NAME`], and the bucket of the replicas.
    Added {
        /// `https://<account_id>.r2.cloudflarestorage.com`.
        endpoint: String,
        /// The bucket.
        bucket: String,
        /// The entry's S3 keys, which Litestream gets in its environment only.
        keys: S3Keys,
    },
    /// The stash holds the token without the entry: the setup of /secret failed.
    NotSetUp,
    /// The failure line of an entry or a stash that cannot be read.
    Failed(String),
}

/// The file name of the replicas' age identity.
pub const AGE_KEY: &str = "age-identity";

/// The name of the repository of the R2 target, refused in `backup.toml`.
pub const R2_NAME: &str = "r2";

/// One `[[repository]]`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Repository {
    /// Unique `[A-Za-z0-9_-]+`.
    pub name: String,
    /// Where it is.
    pub url: Url,
    /// The ssh key of an `sftp:` url.
    pub ssh_key: Option<PathBuf>,
    /// The earlier repository whose new snapshot this one copies.
    pub copy_from: Option<String>,
    /// The line of its `url` in `backup.toml`; none for the default repository.
    pub line: Option<usize>,
}

/// A repository url of one of the three accepted backends.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Url {
    /// A local directory, `~` expanded and normalised.
    Local(PathBuf),
    /// `sftp:user@host:/path` or `sftp:host:/path` as written.
    Sftp {
        /// The url as written.
        url: String,
        /// Its `user@host` or host, ssh's destination.
        target: String,
    },
    /// `rclone:remote:path` as written.
    Rclone(String),
    /// `s3:<endpoint>/<bucket>` of the R2 target, with the keys restic gets in its environment.
    S3 {
        /// The url.
        url: String,
        /// Its keys.
        keys: S3Keys,
    },
}

/// The S3 keys of a repository: restic's `AWS_ACCESS_KEY_ID` and `AWS_SECRET_ACCESS_KEY`.
#[derive(Clone, PartialEq, Eq)]
pub struct S3Keys {
    /// `AWS_ACCESS_KEY_ID`.
    pub access_key_id: String,
    /// `AWS_SECRET_ACCESS_KEY`.
    pub secret_access_key: String,
}

impl fmt::Debug for S3Keys {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("S3Keys").finish_non_exhaustive()
    }
}

impl fmt::Display for Url {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Url::Local(path) => f.write_str(&shown(path)),
            Url::Sftp { url, .. } | Url::Rclone(url) | Url::S3 { url, .. } => f.write_str(url),
        }
    }
}

/// `[retention]`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Retention {
    /// `--keep-daily`.
    pub keep_daily: u64,
    /// `--keep-weekly`.
    pub keep_weekly: u64,
    /// `--keep-monthly`.
    pub keep_monthly: u64,
    /// A snapshot carrying one of these is never forgotten.
    pub keep_tags: Vec<String>,
    /// `mon` to `sun`: the day of `--prune` and the sampled data check.
    pub prune_weekday: String,
}

/// One manifest: the core's or a file under `backup.d`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Manifest {
    /// The file as shown, or [`CORE_MANIFEST`].
    pub file: String,
    /// Its states in order.
    pub states: Vec<State>,
    /// Its preparation commands in order.
    pub pre: Vec<Pre>,
}

/// One `[[state]]`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct State {
    /// `[a-z][a-z0-9-]{0,31}`.
    pub module: String,
    /// Absolute and normalised; the label of a `command`.
    pub path: PathBuf,
    /// A missing path is skipped instead of failing the run.
    pub optional: bool,
    /// What it is, with the keys of its kind.
    pub kind: Kind,
    /// The line of its `[[state]]` header; none in the core's manifest.
    pub line: Option<usize>,
}

/// The kind of a state and its own keys.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Kind {
    /// A directory tree.
    Dir {
        /// restic patterns relative to the path.
        exclude: Vec<String>,
        /// A symbolic link at the path itself is resolved.
        follow: bool,
        /// Databases under the tree are copied as `sqlite` states.
        scan_sqlite: bool,
    },
    /// One file.
    File,
    /// A database copied into the spool.
    Sqlite {
        /// How it is copied.
        copy: CopyMethod,
        /// The check of a pages copy.
        check: Check,
        /// The copy's file name in the module's spool directory, and the replica's name.
        name: String,
        /// Litestream replicates it instead of the spool.
        replicate: bool,
    },
    /// A command whose stdout is the state.
    Command {
        /// Run without a shell.
        argv: Vec<String>,
        /// The output's file name in the module's spool directory.
        name: String,
        /// A longer output fails the state.
        max_mb: u64,
        /// The command is skipped while this path does not exist.
        requires: Option<PathBuf>,
        /// Seconds before the command is killed.
        timeout_s: u64,
    },
}

impl Kind {
    /// `dir`, `file`, `sqlite` or `command`.
    pub fn name(&self) -> &'static str {
        match self {
            Kind::Dir { .. } => "dir",
            Kind::File => "file",
            Kind::Sqlite { .. } => "sqlite",
            Kind::Command { .. } => "command",
        }
    }
}

/// How a database goes into the spool (ADR-0118 sections 7.1 and 7.5).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CopyMethod {
    /// Its pages through the online backup API, checked by `check`.
    Pages,
    /// Its schema and rows as SQL text in the order of each table, `<name>.sql` in the spool;
    /// `restore` builds the database from it and checks that.
    Rows,
}

impl CopyMethod {
    /// As written in a manifest.
    pub fn name(self) -> &'static str {
        match self {
            CopyMethod::Pages => "pages",
            CopyMethod::Rows => "rows",
        }
    }
}

/// The check of a database copy.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Check {
    /// By the copy's size (ADR-0118 section 7.1): `integrity_check` up to 1 GiB, `quick_check` up
    /// to 2 GiB, the light check above.
    Auto,
    /// `integrity_check`.
    Integrity,
    /// `quick_check`.
    Quick,
    /// No check of the copy: the online backup API's copy alone, for a database whose check
    /// cannot finish in a night (ADR-0118 section 7.1, amended 2026-12-04). `restore` still runs
    /// `integrity_check` on it.
    None,
}

impl Check {
    /// As written in a manifest.
    pub fn name(self) -> &'static str {
        match self {
            Check::Auto => "auto",
            Check::Integrity => "integrity",
            Check::Quick => "quick",
            Check::None => "none",
        }
    }
}

impl State {
    /// `<module>/<name>` of a `sqlite` or `command` state, its place in the spool;
    /// `<module>/<name>.sql` of a rows copy.
    pub fn spool_name(&self) -> Option<String> {
        match &self.kind {
            Kind::Sqlite {
                copy: CopyMethod::Rows,
                name,
                ..
            } => Some(format!("{}/{name}.sql", self.module)),
            Kind::Sqlite { name, .. } | Kind::Command { name, .. } => {
                Some(format!("{}/{name}", self.module))
            }
            Kind::Dir { .. } | Kind::File => None,
        }
    }
}

/// One `[[pre]]`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Pre {
    /// Run without a shell.
    pub argv: Vec<String>,
    /// Seconds before it is killed.
    pub timeout_s: u64,
    /// Its failure fails the run.
    pub fatal: bool,
}

/// The refusal of `backup.env` while it exists (ADR-0118 section 3).
///
/// # Errors
/// The line to print when `backup.env` exists.
pub fn refuse_backup_env(dirs: &Dirs) -> Result<(), String> {
    let env = dirs.backup_env();
    if env.symlink_metadata().is_ok() {
        return Err(format!(
            "{} is the format of ADR-0115; write its values into backup.toml (ADR-0118) and remove it",
            shown(&env)
        ));
    }
    Ok(())
}

/// Reads and checks `backup.toml`, the core's manifest and every manifest under `backup.d`.
///
/// # Errors
/// The first refusal.
pub fn load(dirs: &Dirs) -> Result<Config, Error> {
    let file = dirs.backup_toml();
    let (mut config, given) = match read(&file)? {
        Some(text) => decode_backup(&file, &text, dirs)?,
        None => (defaults(file, dirs), Given::default()),
    };
    if config.core {
        let (manifest, failures) = core_manifest(dirs)?;
        config.manifests.push(manifest);
        config.core_failures = failures;
    }
    for path in manifest_files(&dirs.manifest_dir())? {
        let text = read(&path)?.ok_or_else(|| Error {
            file: shown(&path),
            line: None,
            reason: "it does not exist".into(),
        })?;
        config
            .manifests
            .push(decode_manifest(&path, &text, dirs, config.core)?);
    }
    if config.core {
        settle_hive(&mut config, dirs);
    }
    check_across(&config, &given)?;
    let paseka_toml = load_paseka_toml(&dirs.paseka_toml);
    if config.replication.enabled {
        match &paseka_toml {
            Ok(toml) => replicated(&mut config, toml.as_ref())?,
            Err(e) => return Err(toml_refusal(&dirs.paseka_toml, e)),
        }
        if !config.replication.databases.is_empty() {
            own(
                &config,
                "replication dir",
                &config.replication.dir,
                given.replica_dir,
            )?;
        }
    } else {
        clear_replicate(&mut config.manifests);
    }
    if config.budget.is_set() {
        config.budget.inbox = Some(inbox(dirs, &paseka_toml));
    }
    config.r2 = match r2_target(dirs, &paseka_toml) {
        Ok(Some(target)) => {
            config
                .repositories
                .push(r2_repository(&target, &config.repositories));
            R2::Added {
                keys: S3Keys {
                    access_key_id: target.access_key_id.clone(),
                    secret_access_key: target.secret_access_key.clone(),
                },
                endpoint: target.endpoint,
                bucket: target.bucket,
            }
        }
        Ok(None) => R2::Absent,
        Err(None) => R2::NotSetUp,
        Err(Some(reason)) => R2::Failed(format!(
            "paseka-backup: r2: stash entry {}: {reason}; the repository {R2_NAME} is left out",
            r2::ENTRY
        )),
    };
    Ok(config)
}

/// The target of the stash's entry; `Err(None)` when the stash holds the token without it,
/// `Err(Some(reason))` when the stash or the entry cannot be read.
fn r2_target(
    dirs: &Dirs,
    paseka_toml: &Result<Option<PasekaToml>, TomlError>,
) -> Result<Option<r2::Target>, Option<String>> {
    let store = paseka_stash::Store::new(stash_dir(dirs, paseka_toml)?);
    match store.get(r2::ENTRY) {
        Ok(Some(value)) => r2::Target::parse(&value).map(Some).map_err(Some),
        Ok(None) => match store.list() {
            Ok(entries) if entries.iter().any(|e| e.name == r2::TOKEN) => Err(None),
            Ok(_) => Ok(None),
            Err(e) => Err(Some(e.to_string())),
        },
        Err(e) => Err(Some(e.to_string())),
    }
}

/// The owner inbox of `paseka.toml`, or why a budget warning cannot reach it.
fn inbox(
    dirs: &Dirs,
    paseka_toml: &Result<Option<PasekaToml>, TomlError>,
) -> Result<Inbox, String> {
    let file = shown(&dirs.paseka_toml);
    let toml = match paseka_toml {
        Ok(Some(toml)) => toml,
        Ok(None) => return Err(format!("{file} does not exist")),
        Err(e) => return Err(e.to_string()),
    };
    let path = |key: &str| match toml.get(key).map(|e| &e.value) {
        Some(TomlValue::String(text)) if Path::new(text).is_absolute() => Ok(PathBuf::from(text)),
        Some(TomlValue::String(_)) => Err(format!("{file}: {key} must be an absolute path")),
        Some(_) => Err(format!("{file}: {key} must be a string")),
        None => Err(format!("{file} names no {key}")),
    };
    Ok(Inbox {
        root: path("inbox.root")?,
        socket: path("inbox.socket")?,
    })
}

/// The stash directory of `paseka.toml`.
///
/// # Errors
/// `paseka.toml` cannot be read or its `stash.dir` is no string.
pub(crate) fn stash(dirs: &Dirs) -> Result<PathBuf, String> {
    stash_dir(dirs, &load_paseka_toml(&dirs.paseka_toml)).map_err(Option::unwrap_or_default)
}

/// The stash of `paseka.toml`: its `stash.dir`, else the default under the state home, also
/// while `paseka.toml` does not exist.
fn stash_dir(
    dirs: &Dirs,
    paseka_toml: &Result<Option<PasekaToml>, TomlError>,
) -> Result<PathBuf, Option<String>> {
    let default = dirs.state.join(paseka_stash::STATE_SUBDIR);
    let toml = paseka_toml.as_ref().map_err(|e| Some(e.to_string()))?;
    match toml
        .as_ref()
        .and_then(|toml| toml.get("stash.dir"))
        .map(|e| &e.value)
    {
        None => Ok(default),
        Some(TomlValue::String(dir)) => Ok(PathBuf::from(dir)),
        Some(_) => Err(Some(format!(
            "{}: stash.dir must be a string",
            shown(&dirs.paseka_toml)
        ))),
    }
}

/// `paseka.toml` decoded, none when it does not exist.
fn load_paseka_toml(path: &Path) -> Result<Option<PasekaToml>, TomlError> {
    match PasekaToml::load(path) {
        Ok(toml) => Ok(Some(toml)),
        Err(TomlError::Read(_, e)) if e.kind() == ErrorKind::NotFound => Ok(None),
        Err(e) => Err(e),
    }
}

/// The config refusal of a `paseka.toml` that cannot be decoded while replication needs it.
fn toml_refusal(path: &Path, e: &TomlError) -> Error {
    let text = e.to_string();
    let line = match e {
        TomlError::Line { line, .. } => Some(*line),
        TomlError::NoPath | TomlError::Read(..) => None,
    };
    let prefix = match line {
        Some(n) => format!("config {} line {n}: ", path.display()),
        None => format!("config {}: ", path.display()),
    };
    Error {
        file: shown(path),
        line,
        reason: text.strip_prefix(&prefix).unwrap_or(&text).to_owned(),
    }
}

/// The repository `r2` of `target`, a copy of the first of `repositories`.
fn r2_repository(target: &r2::Target, repositories: &[Repository]) -> Repository {
    Repository {
        name: R2_NAME.to_owned(),
        url: Url::S3 {
            url: target.url(),
            keys: S3Keys {
                access_key_id: target.access_key_id.clone(),
                secret_access_key: target.secret_access_key.clone(),
            },
        },
        ssh_key: None,
        copy_from: repositories.first().map(|r| r.name.clone()),
        line: None,
    }
}

/// The lines of `backup.toml` that gave a path its value, for the checks across files.
#[derive(Default)]
struct Given {
    password_file: Option<usize>,
    spool: Option<usize>,
    replica_dir: Option<usize>,
}

fn defaults(file: PathBuf, dirs: &Dirs) -> Config {
    Config {
        file,
        present: false,
        host: "paseka".into(),
        password_file: dirs.data().join("password"),
        spool: dirs.cache.join("paseka-backup/spool"),
        core: true,
        repositories: Vec::new(),
        retention: Retention {
            keep_daily: 7,
            keep_weekly: 4,
            keep_monthly: 6,
            keep_tags: Vec::new(),
            prune_weekday: "sun".into(),
        },
        manifests: Vec::new(),
        r2: R2::Absent,
        core_failures: Vec::new(),
        budget: Budget::default(),
        replication: Replication {
            enabled: false,
            sync_interval: "1m".into(),
            snapshot_interval: "168h".into(),
            retention: "504h".into(),
            lag_alert: "20m".into(),
            dir: dirs.data().join("replica"),
            databases: Vec::new(),
        },
    }
    .with_default_repository(dirs)
}

impl Config {
    /// The age identity of the replicas, beside the password file.
    pub fn age_key(&self) -> PathBuf {
        self.password_file.with_file_name(AGE_KEY)
    }

    fn with_default_repository(mut self, dirs: &Dirs) -> Self {
        if self.repositories.is_empty() {
            self.repositories.push(Repository {
                name: "local".into(),
                url: Url::Local(dirs.data().join("repo")),
                ssh_key: None,
                copy_from: None,
                line: None,
            });
        }
        self
    }
}

/// The text of `path`, or none when it does not exist.
fn read(path: &Path) -> Result<Option<String>, Error> {
    match std::fs::read(path) {
        Ok(bytes) => String::from_utf8(bytes).map(Some).map_err(|_| Error {
            file: shown(path),
            line: None,
            reason: "is not UTF-8".into(),
        }),
        Err(e) if e.kind() == ErrorKind::NotFound => Ok(None),
        Err(e) => Err(Error {
            file: shown(path),
            line: None,
            reason: e.to_string(),
        }),
    }
}

/// `*.toml` under `dir` in byte order of their names; none when `dir` does not exist.
fn manifest_files(dir: &Path) -> Result<Vec<PathBuf>, Error> {
    let fail = |e: std::io::Error| Error {
        file: shown(dir),
        line: None,
        reason: e.to_string(),
    };
    let entries = match std::fs::read_dir(dir) {
        Ok(entries) => entries,
        Err(e) if e.kind() == ErrorKind::NotFound => return Ok(Vec::new()),
        Err(e) => return Err(fail(e)),
    };
    let mut names = Vec::new();
    for entry in entries {
        let name = entry.map_err(fail)?.file_name();
        if name.as_bytes().ends_with(b".toml") {
            names.push(name);
        }
    }
    names.sort_by(|a, b| a.as_bytes().cmp(b.as_bytes()));
    Ok(names.into_iter().map(|n| dir.join(n)).collect())
}

/// One file's decoding context: its name for errors and the home for `~`.
struct Ctx<'a> {
    file: String,
    home: &'a Path,
}

impl Ctx<'_> {
    fn err<T>(&self, line: usize, reason: impl Into<String>) -> Result<T, Error> {
        Err(Error {
            file: self.file.clone(),
            line: Some(line),
            reason: reason.into(),
        })
    }

    fn parse(&self, text: &str) -> Result<paseka_toml_subset::Document, Error> {
        paseka_toml_subset::parse(text).or_else(|e| self.err(e.line, e.reason))
    }

    /// Refuses top-level keys: every value of these files lives in a table.
    fn no_root_keys(&self, root: &[Entry], tables: &str) -> Result<(), Error> {
        match root.first() {
            Some(first) => self.err(
                first.line,
                format!("unknown keys at the top: {}; {tables}", keys_of(root)),
            ),
            None => Ok(()),
        }
    }

    /// Refuses a key outside `allowed` with `unknown keys <what>: ...; the keys are ...`.
    fn known_keys(&self, table: &Table, what: &str, allowed: &[&str]) -> Result<(), Error> {
        let unknown: Vec<&Entry> = table
            .entries
            .iter()
            .filter(|e| !allowed.contains(&e.key.as_str()))
            .collect();
        match unknown.first() {
            Some(first) => self.err(
                first.line,
                format!(
                    "unknown keys {what}: {}; the keys are {}",
                    unknown
                        .iter()
                        .map(|e| e.key.as_str())
                        .collect::<Vec<_>>()
                        .join(", "),
                    allowed.join(", ")
                ),
            ),
            None => Ok(()),
        }
    }

    fn string<'t>(&self, table: &'t Table, key: &str) -> Result<Option<(&'t str, usize)>, Error> {
        match get(table, key) {
            None => Ok(None),
            Some(Entry {
                value: Value::Str(s),
                line,
                ..
            }) => Ok(Some((s, *line))),
            Some(e) => self.err(e.line, format!("{key} must be a string")),
        }
    }

    fn required_string<'t>(&self, table: &'t Table, key: &str) -> Result<(&'t str, usize), Error> {
        match self.string(table, key)? {
            Some(found) => Ok(found),
            None => self.err(table.line, format!("{key} is required")),
        }
    }

    fn int(&self, table: &Table, key: &str, min: u64) -> Result<Option<u64>, Error> {
        match get(table, key) {
            None => Ok(None),
            Some(Entry {
                value: Value::Int(n),
                line,
                ..
            }) => {
                if *n < min {
                    self.err(*line, format!("{key} must be at least {min}"))
                } else {
                    Ok(Some(*n))
                }
            }
            Some(e) => self.err(e.line, format!("{key} must be an integer")),
        }
    }

    fn boolean(&self, table: &Table, key: &str) -> Result<Option<bool>, Error> {
        match get(table, key) {
            None => Ok(None),
            Some(Entry {
                value: Value::Bool(b),
                ..
            }) => Ok(Some(*b)),
            Some(e) => self.err(e.line, format!("{key} must be a bool")),
        }
    }

    fn strings<'t>(
        &self,
        table: &'t Table,
        key: &str,
    ) -> Result<Option<(&'t [String], usize)>, Error> {
        match get(table, key) {
            None => Ok(None),
            Some(Entry {
                value: Value::Strs(items),
                line,
                ..
            }) => Ok(Some((items, *line))),
            Some(e) => self.err(e.line, format!("{key} must be an array of strings")),
        }
    }

    /// A non-empty array of non-empty strings: an `argv`.
    fn argv(&self, table: &Table) -> Result<Vec<String>, Error> {
        match self.strings(table, "argv")? {
            None => self.err(table.line, "argv is required"),
            Some(([], line)) => self.err(line, "argv must not be empty"),
            Some((items, line)) if items.iter().any(String::is_empty) => {
                self.err(line, "argv must hold no empty string")
            }
            Some((items, _)) => Ok(items.to_vec()),
        }
    }

    /// `~` expanded, absolute, without newline or NUL, normalised.
    fn path(&self, key: &str, value: &str, line: usize) -> Result<PathBuf, Error> {
        if value.contains(['\n', '\0']) {
            return self.err(line, format!("{key} must not hold a newline or NUL"));
        }
        let path = if value == "~" {
            self.home.to_owned()
        } else if let Some(rest) = value.strip_prefix("~/") {
            self.home.join(rest)
        } else if value.starts_with('/') {
            PathBuf::from(value)
        } else {
            return self.err(line, format!("{key} must be absolute or start with ~/"));
        };
        Ok(normalise(&path))
    }

    fn optional_path(&self, table: &Table, key: &str) -> Result<Option<(PathBuf, usize)>, Error> {
        match self.string(table, key)? {
            Some((value, line)) => Ok(Some((self.path(key, value, line)?, line))),
            None => Ok(None),
        }
    }
}

fn get<'t>(table: &'t Table, key: &str) -> Option<&'t Entry> {
    table.entries.iter().find(|e| e.key == key)
}

fn keys_of(entries: &[Entry]) -> String {
    entries
        .iter()
        .map(|e| e.key.as_str())
        .collect::<Vec<_>>()
        .join(", ")
}

/// `.` and empty components removed, `..` taken lexically.
fn normalise(path: &Path) -> PathBuf {
    let mut out = PathBuf::from("/");
    for part in path.components() {
        match part {
            Component::Normal(name) => out.push(name),
            Component::ParentDir => {
                out.pop();
            }
            Component::RootDir | Component::CurDir | Component::Prefix(_) => {}
        }
    }
    out
}

fn is_word(text: &str, extra: &[char]) -> bool {
    !text.is_empty()
        && text
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || extra.contains(&c))
}

fn decode_backup(file: &Path, text: &str, dirs: &Dirs) -> Result<(Config, Given), Error> {
    let cx = Ctx {
        file: shown(file),
        home: &dirs.home,
    };
    let doc = cx.parse(text)?;
    cx.no_root_keys(&doc.root, BACKUP_TABLES)?;
    let mut config = defaults(file.to_owned(), dirs);
    config.present = true;
    config.repositories.clear();
    let mut given = Given::default();
    for table in &doc.tables {
        match (table.name.as_str(), table.array) {
            ("backup", false) => decode_backup_table(&cx, table, &mut config, &mut given)?,
            ("repository", true) => {
                let repository = decode_repository(&cx, table, &config.repositories)?;
                config.repositories.push(repository);
            }
            ("retention", false) => config.retention = decode_retention(&cx, table)?,
            ("replication", false) => {
                decode_replication(&cx, table, &mut config.replication, &mut given)?;
            }
            ("budget", false) => config.budget = decode_budget(&cx, table)?,
            ("backup" | "retention" | "replication" | "budget", true) => {
                return cx.err(
                    table.line,
                    format!("[{0}] is a table, not [[{0}]]", table.name),
                );
            }
            ("repository", false) => {
                return cx.err(
                    table.line,
                    "[[repository]] is an array of tables, not [repository]",
                );
            }
            ("state" | "pre", _) => {
                return cx.err(
                    table.line,
                    format!(
                        "{} belongs in a manifest under backup.d",
                        header(&table.name, table.array)
                    ),
                );
            }
            (name, array) => {
                return cx.err(
                    table.line,
                    format!("unknown table {}; {BACKUP_TABLES}", header(name, array)),
                );
            }
        }
    }
    Ok((config.with_default_repository(dirs), given))
}

fn header(name: &str, array: bool) -> String {
    if array {
        format!("[[{name}]]")
    } else {
        format!("[{name}]")
    }
}

fn decode_backup_table(
    cx: &Ctx<'_>,
    table: &Table,
    config: &mut Config,
    given: &mut Given,
) -> Result<(), Error> {
    cx.known_keys(table, "in [backup]", &BACKUP_KEYS)?;
    if let Some((host, line)) = cx.string(table, "host")? {
        if !is_word(host, &['.', '_', '-']) {
            return cx.err(line, "host must match [A-Za-z0-9._-]+");
        }
        host.clone_into(&mut config.host);
    }
    if let Some((path, line)) = cx.optional_path(table, "password_file")? {
        config.password_file = path;
        given.password_file = Some(line);
    }
    if let Some((path, line)) = cx.optional_path(table, "spool")? {
        config.spool = path;
        given.spool = Some(line);
    }
    if let Some(core) = cx.boolean(table, "core")? {
        config.core = core;
    }
    Ok(())
}

fn decode_repository(
    cx: &Ctx<'_>,
    table: &Table,
    earlier: &[Repository],
) -> Result<Repository, Error> {
    cx.known_keys(table, "in [[repository]]", &REPOSITORY_KEYS)?;
    let (name, line) = cx.required_string(table, "name")?;
    if !is_word(name, &['_', '-']) {
        return cx.err(line, "name must match [A-Za-z0-9_-]+");
    }
    if name == R2_NAME {
        return cx.err(
            line,
            format!(
                "repository name {R2_NAME} is taken by the R2 target of the stash entry {}",
                r2::ENTRY
            ),
        );
    }
    if earlier.iter().any(|r| r.name == name) {
        return cx.err(line, format!("repository name {name} is given twice"));
    }
    let (url, url_line) = cx.required_string(table, "url")?;
    let url = decode_url(cx, url, url_line)?;
    let ssh_key = match cx.string(table, "ssh_key")? {
        None => None,
        Some(_) if !matches!(url, Url::Sftp { .. }) => {
            return cx.err(
                get(table, "ssh_key").map_or(table.line, |e| e.line),
                "ssh_key is only for an sftp: url",
            );
        }
        Some((key, line)) => {
            let path = cx.path("ssh_key", key, line)?;
            if path
                .as_os_str()
                .as_bytes()
                .iter()
                .any(u8::is_ascii_whitespace)
            {
                return cx.err(line, "ssh_key must not hold whitespace");
            }
            Some(path)
        }
    };
    let copy_from = match cx.string(table, "copy_from")? {
        None => None,
        Some((source, line)) => {
            let Some(found) = earlier
                .iter()
                .find(|r| r.name == source && r.copy_from.is_none())
            else {
                return cx.err(
                    line,
                    "copy_from must name an earlier repository without copy_from",
                );
            };
            if matches!(url, Url::Sftp { .. }) && matches!(found.url, Url::Sftp { .. }) {
                return cx.err(
                    line,
                    "copy_from between two sftp: repositories is refused: restic has one sftp.command for both ends",
                );
            }
            Some(source.to_owned())
        }
    };
    Ok(Repository {
        name: name.to_owned(),
        url,
        ssh_key,
        copy_from,
        line: Some(url_line),
    })
}

fn decode_url(cx: &Ctx<'_>, url: &str, line: usize) -> Result<Url, Error> {
    if url.is_empty() || url.chars().any(char::is_whitespace) {
        return cx.err(line, "url must be non-empty without whitespace");
    }
    if url.starts_with('/') || url.starts_with("~/") {
        return Ok(Url::Local(cx.path("url", url, line)?));
    }
    if let Some(rest) = url.strip_prefix("sftp:") {
        let target = rest.split_once(':').and_then(|(target, path)| {
            let (user, host) = target.split_once('@').unwrap_or(("", target));
            let named = |part: &str| !part.is_empty() && !part.starts_with('-');
            ((named(user) || !target.contains('@'))
                && named(host)
                && !host.contains(['@', '/'])
                && !user.contains('/')
                && path.starts_with('/'))
            .then_some(target)
        });
        return match target {
            Some(target) => Ok(Url::Sftp {
                url: url.to_owned(),
                target: target.to_owned(),
            }),
            None => cx.err(
                line,
                "an sftp url is sftp:user@host:/path or sftp:host:/path",
            ),
        };
    }
    if let Some(rest) = url.strip_prefix("rclone:") {
        return match rest.split_once(':') {
            Some((remote, _)) if !remote.is_empty() && !remote.contains('/') => {
                Ok(Url::Rclone(url.to_owned()))
            }
            _ => cx.err(line, "an rclone url is rclone:remote:path"),
        };
    }
    cx.err(
        line,
        "url must be an absolute path, ~/path, sftp:[user@]host:/path or rclone:remote:path",
    )
}

fn decode_retention(cx: &Ctx<'_>, table: &Table) -> Result<Retention, Error> {
    cx.known_keys(table, "in [retention]", &RETENTION_KEYS)?;
    let mut retention = Retention {
        keep_daily: cx.int(table, "keep_daily", 0)?.unwrap_or(7),
        keep_weekly: cx.int(table, "keep_weekly", 0)?.unwrap_or(4),
        keep_monthly: cx.int(table, "keep_monthly", 0)?.unwrap_or(6),
        keep_tags: Vec::new(),
        prune_weekday: "sun".into(),
    };
    if let Some((tags, line)) = cx.strings(table, "keep_tags")? {
        for tag in tags {
            if !is_word(tag, &['.', '_', '-']) {
                return cx.err(
                    line,
                    format!(
                        "keep_tags entry {} must match [A-Za-z0-9._-]+",
                        escape_controls(tag)
                    ),
                );
            }
            if tag == NIGHTLY_TAG {
                return cx.err(line, "keep_tags must not hold nightly");
            }
        }
        retention.keep_tags = tags.to_vec();
    }
    if let Some((day, line)) = cx.string(table, "prune_weekday")? {
        if !WEEKDAYS.contains(&day) {
            return cx.err(
                line,
                format!("prune_weekday must be one of {}", WEEKDAYS.join(", ")),
            );
        }
        day.clone_into(&mut retention.prune_weekday);
    }
    if retention.keep_daily == 0 && retention.keep_weekly == 0 && retention.keep_monthly == 0 {
        return cx.err(table.line, "at least one keep_* must be above 0");
    }
    Ok(retention)
}

fn decode_replication(
    cx: &Ctx<'_>,
    table: &Table,
    replication: &mut Replication,
    given: &mut Given,
) -> Result<(), Error> {
    cx.known_keys(table, "in [replication]", &REPLICATION_KEYS)?;
    if let Some(enabled) = cx.boolean(table, "enabled")? {
        replication.enabled = enabled;
    }
    for (key, value) in [
        ("sync_interval", &mut replication.sync_interval),
        ("snapshot_interval", &mut replication.snapshot_interval),
        ("retention", &mut replication.retention),
        ("lag_alert", &mut replication.lag_alert),
    ] {
        if let Some((text, line)) = cx.string(table, key)? {
            if !is_duration(text) {
                return cx.err(
                    line,
                    format!("{key} must be a whole number above 0 of s, m or h, such as 1m"),
                );
            }
            text.clone_into(value);
        }
    }
    if let Some((path, line)) = cx.optional_path(table, "dir")? {
        if path.as_os_str().as_bytes().contains(&b'$') {
            return cx.err(line, format!("dir must not hold $: {NO_DOLLAR}"));
        }
        replication.dir = path;
        given.replica_dir = Some(line);
    }
    Ok(())
}

fn decode_budget(cx: &Ctx<'_>, table: &Table) -> Result<Budget, Error> {
    cx.known_keys(table, "in [budget]", &BUDGET_KEYS)?;
    let mut budget = Budget {
        max_added_packed: cx.int(table, "max_added_packed", 1)?,
        max_files_new: cx.int(table, "max_files_new", 1)?,
        ..Budget::default()
    };
    if let Some((text, line)) = cx.string(table, "max_duration")? {
        if !is_duration(text) {
            return cx.err(
                line,
                "max_duration must be a whole number above 0 of s, m or h, such as 30m",
            );
        }
        budget.max_duration = Some(text.to_owned());
    }
    Ok(budget)
}

/// `<n>s`, `<n>m` or `<n>h` with `n` above 0: one unit of Go's durations, which Litestream reads.
fn is_duration(text: &str) -> bool {
    duration_seconds(text).is_some()
}

/// The seconds of a duration of `is_duration`; none for any other text.
pub fn duration_seconds(text: &str) -> Option<u64> {
    let unit = match text.as_bytes().last()? {
        b's' => 1,
        b'm' => 60,
        b'h' => 3600,
        _ => return None,
    };
    let number = &text[..text.len() - 1];
    if number.is_empty()
        || number.starts_with('0')
        || number.len() > 9
        || !number.bytes().all(|b| b.is_ascii_digit())
    {
        return None;
    }
    number.parse::<u64>().ok().map(|n| n * unit)
}

fn decode_manifest(file: &Path, text: &str, dirs: &Dirs, core: bool) -> Result<Manifest, Error> {
    let cx = Ctx {
        file: shown(file),
        home: &dirs.home,
    };
    let doc = cx.parse(text)?;
    cx.no_root_keys(&doc.root, MANIFEST_TABLES)?;
    let mut manifest = Manifest {
        file: cx.file.clone(),
        states: Vec::new(),
        pre: Vec::new(),
    };
    for table in &doc.tables {
        match (table.name.as_str(), table.array) {
            ("state", true) => manifest.states.push(decode_state(&cx, table, core)?),
            ("pre", true) => manifest.pre.push(decode_pre(&cx, table)?),
            ("state" | "pre", false) => {
                return cx.err(
                    table.line,
                    format!("[[{0}]] is an array of tables, not [{0}]", table.name),
                );
            }
            (name, array) => {
                return cx.err(
                    table.line,
                    format!("unknown table {}; {MANIFEST_TABLES}", header(name, array)),
                );
            }
        }
    }
    Ok(manifest)
}

fn decode_pre(cx: &Ctx<'_>, table: &Table) -> Result<Pre, Error> {
    cx.known_keys(table, "in [[pre]]", &PRE_KEYS)?;
    Ok(Pre {
        argv: cx.argv(table)?,
        timeout_s: cx.int(table, "timeout_s", 1)?.unwrap_or(600),
        fatal: cx.boolean(table, "fatal")?.unwrap_or(false),
    })
}

fn kind_keys(kind: &str) -> &'static [&'static str] {
    match kind {
        "dir" => &["exclude", "follow", "scan_sqlite"],
        "sqlite" => &["copy", "check", "name", "replicate"],
        "command" => &["argv", "name", "max_mb", "requires", "timeout_s"],
        _ => &[],
    }
}

fn decode_state(cx: &Ctx<'_>, table: &Table, core: bool) -> Result<State, Error> {
    let (kind, kind_line) = cx.required_string(table, "kind")?;
    if !["dir", "file", "sqlite", "command"].contains(&kind) {
        return cx.err(kind_line, format!("kind must be one of {KINDS}"));
    }
    let allowed: Vec<&str> = COMMON_KEYS.iter().chain(kind_keys(kind)).copied().collect();
    cx.known_keys(table, &format!("for kind={kind}"), &allowed)?;
    let (module, line) = cx.required_string(table, "module")?;
    if !is_module(module) {
        return cx.err(line, "module must match [a-z][a-z0-9-]{0,31}");
    }
    if core && CORE_MODULES.contains(&module) {
        return cx.err(
            line,
            format!(
                "module {module} belongs to the core's built-in manifest; set core = false in [backup] of backup.toml to name its states here"
            ),
        );
    }
    let (path, path_line) = cx.required_string(table, "path")?;
    let path = cx.path("path", path, path_line)?;
    let optional = cx.boolean(table, "optional")?.unwrap_or(false);
    let kind = match kind {
        "dir" => decode_dir(cx, table, &path, path_line)?,
        "file" => Kind::File,
        "sqlite" => decode_sqlite(cx, table, &path)?,
        _ => decode_command(cx, table)?,
    };
    Ok(State {
        module: module.to_owned(),
        path,
        optional,
        kind,
        line: Some(table.line),
    })
}

fn is_module(name: &str) -> bool {
    let mut chars = name.chars();
    chars.next().is_some_and(|c| c.is_ascii_lowercase())
        && name.len() <= 32
        && chars.all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || c == '-')
}

/// The refusal of a `dir` state that would back up the whole home.
fn holds_home(path: &Path, home: &Path) -> Option<String> {
    home.starts_with(path).then(|| {
        format!(
            "dir {} holds the home; name the directories to back up",
            shown(path)
        )
    })
}

fn decode_dir(cx: &Ctx<'_>, table: &Table, path: &Path, line: usize) -> Result<Kind, Error> {
    if let Some(reason) = holds_home(path, cx.home) {
        return cx.err(line, reason);
    }
    let exclude = match cx.strings(table, "exclude")? {
        None => Vec::new(),
        Some((patterns, line)) => {
            for pattern in patterns {
                let reason = if pattern.is_empty() {
                    Some("exclude must hold no empty pattern".to_owned())
                } else if pattern.starts_with('/') {
                    Some(format!(
                        "exclude {} must be relative to path",
                        escape_controls(pattern)
                    ))
                } else if pattern.split('/').any(|part| part == "..") {
                    Some(format!(
                        "exclude {} must not hold a .. component",
                        escape_controls(pattern)
                    ))
                } else {
                    None
                };
                if let Some(reason) = reason {
                    return cx.err(line, reason);
                }
            }
            patterns.to_vec()
        }
    };
    Ok(Kind::Dir {
        exclude,
        follow: cx.boolean(table, "follow")?.unwrap_or(false),
        scan_sqlite: cx.boolean(table, "scan_sqlite")?.unwrap_or(false),
    })
}

fn plain_name(cx: &Ctx<'_>, name: &str, line: usize) -> Result<String, Error> {
    if name.is_empty()
        || name.contains('/')
        || name.starts_with('.')
        || name.contains(char::is_control)
    {
        return cx.err(
            line,
            "name must be a plain file name: no /, not starting with .",
        );
    }
    Ok(name.to_owned())
}

fn decode_sqlite(cx: &Ctx<'_>, table: &Table, path: &Path) -> Result<Kind, Error> {
    let copy = match cx.string(table, "copy")? {
        None | Some(("pages", _)) => CopyMethod::Pages,
        Some(("rows", _)) => CopyMethod::Rows,
        Some((_, line)) => return cx.err(line, "copy must be one of pages, rows"),
    };
    if let (CopyMethod::Rows, Some(entry)) = (copy, get(table, "check")) {
        return cx.err(
            entry.line,
            "check is for copy = \"pages\"; restore checks the database it builds from a rows copy",
        );
    }
    let check = match cx.string(table, "check")? {
        None | Some(("auto", _)) => Check::Auto,
        Some(("integrity", _)) => Check::Integrity,
        Some(("quick", _)) => Check::Quick,
        Some(("none", _)) => Check::None,
        Some((_, line)) => {
            return cx.err(line, "check must be one of auto, integrity, quick, none");
        }
    };
    let name = if let Some((name, line)) = cx.string(table, "name")? {
        plain_name(cx, name, line)?
    } else {
        let base = path
            .file_name()
            .map(|n| n.to_string_lossy().into_owned())
            .unwrap_or_default();
        let line = get(table, "path").map_or(table.line, |e| e.line);
        plain_name(cx, &base, line)?
    };
    let replicate = cx.boolean(table, "replicate")?.unwrap_or(false);
    if replicate && (path.as_os_str().as_bytes().contains(&b'$') || name.contains('$')) {
        let line = get(table, "replicate").map_or(table.line, |e| e.line);
        return cx.err(
            line,
            format!("a replicated database's path and name must not hold $: {NO_DOLLAR}"),
        );
    }
    Ok(Kind::Sqlite {
        copy,
        check,
        name,
        replicate,
    })
}

fn decode_command(cx: &Ctx<'_>, table: &Table) -> Result<Kind, Error> {
    let argv = cx.argv(table)?;
    let (name, line) = cx.required_string(table, "name")?;
    let name = plain_name(cx, name, line)?;
    let Some(max_mb) = cx.int(table, "max_mb", 1)? else {
        return cx.err(table.line, "max_mb is required");
    };
    Ok(Kind::Command {
        argv,
        name,
        max_mb,
        requires: cx.optional_path(table, "requires")?.map(|(p, _)| p),
        timeout_s: cx.int(table, "timeout_s", 1)?.unwrap_or(1800),
    })
}

/// The core's manifest (ADR-0118 section 4.4): paseka's three directories, `$HOME/.config/qb` and the
/// directory of each file qb's `gateway.toml` names, every one optional with `follow` and `scan_sqlite`, a
/// directory held by another dropped; then the hive's states of `hive.toml`, with the failure
/// lines of the values it cannot take.
fn core_manifest(dirs: &Dirs) -> Result<(Manifest, Vec<String>), Error> {
    let mut paths: Vec<(&str, PathBuf)> = vec![
        ("paseka", dirs.state.join("paseka")),
        ("paseka", dirs.config.join("paseka")),
        ("paseka", dirs.home.join(".local/share/paseka")),
        ("qb", dirs.qb()),
    ];
    let gateway = dirs.qb().join("gateway.toml");
    if let Some(text) = read(&gateway)? {
        let cx = Ctx {
            file: shown(&gateway),
            home: &dirs.home,
        };
        for (n, line) in text.lines().enumerate() {
            if let Some(dir) = gateway_dir(&cx, n + 1, line)? {
                paths.push(("qb", dir));
            }
        }
    }
    let mut states: Vec<State> = Vec::new();
    for (module, path) in paths {
        if states.iter().any(|s| path.starts_with(&s.path)) {
            continue;
        }
        states.retain(|s| !s.path.starts_with(&path));
        states.push(State {
            module: module.to_owned(),
            path,
            optional: true,
            kind: Kind::Dir {
                exclude: Vec::new(),
                follow: true,
                scan_sqlite: true,
            },
            line: None,
        });
    }
    let (hive, failures) = hive_states(dirs);
    for state in hive {
        add_hive(&mut states, state);
    }
    Ok((
        Manifest {
            file: CORE_MANIFEST.to_owned(),
            states,
            pre: Vec::new(),
        },
        failures,
    ))
}

/// The hive's states of `$XDG_CONFIG_HOME/paseka/hive.toml`, none while it does not exist: its
/// store as a rows copy, then its data directories without `scan_sqlite`, the card workspaces
/// without their build output; each optional. A value that is not one absolute path in quotes,
/// or a directory that holds the home, leaves its state out with a failure line.
fn hive_states(dirs: &Dirs) -> (Vec<State>, Vec<String>) {
    let file = dirs.config.join("paseka/hive.toml");
    let fail = |line: Option<usize>, reason: String| {
        let at = line.map(|n| format!(" line {n}")).unwrap_or_default();
        format!("paseka-backup: plan: {}{at}: {reason}", shown(&file))
    };
    let text = match std::fs::read(&file).map(String::from_utf8) {
        Ok(Ok(text)) => text,
        Ok(Err(_)) => {
            return (
                Vec::new(),
                vec![fail(None, "is not UTF-8; the hive is not backed up".into())],
            );
        }
        Err(e) if e.kind() == ErrorKind::NotFound => return (Vec::new(), Vec::new()),
        Err(e) => {
            return (
                Vec::new(),
                vec![fail(
                    None,
                    format!("cannot be read: {e}; the hive is not backed up"),
                )],
            );
        }
    };
    let mut keys = vec![HIVE_STORE];
    keys.extend(HIVE_DIRS);
    keys.push(HIVE_LOG);
    let mut states = Vec::new();
    let mut failures = Vec::new();
    for (key, line, value) in root_values(&text, &keys) {
        let Some(path) = toml_path(value) else {
            failures.push(fail(
                Some(line),
                format!(
                    "{key} must be one absolute path in quotes; the hive's {key} is not backed up"
                ),
            ));
            continue;
        };
        if key == HIVE_STORE {
            let name = path
                .file_name()
                .map(|n| n.to_string_lossy().into_owned())
                .filter(|n| !n.starts_with('.') && !n.contains(char::is_control))
                .unwrap_or_else(|| "hive.db".to_owned());
            states.push(State {
                module: HIVE_MODULE.to_owned(),
                path,
                optional: true,
                kind: Kind::Sqlite {
                    copy: CopyMethod::Rows,
                    check: Check::Auto,
                    name,
                    replicate: false,
                },
                line: None,
            });
            continue;
        }
        let dir = if key == HIVE_LOG {
            path.parent()
                .map_or_else(|| PathBuf::from("/"), Path::to_path_buf)
        } else {
            path
        };
        if let Some(reason) = holds_home(&dir, &dirs.home) {
            failures.push(fail(
                Some(line),
                format!("{key}: {reason}; it is not backed up"),
            ));
            continue;
        }
        let exclude = if key == "workspaces" {
            WORKSPACE_EXCLUDES.iter().map(|p| (*p).to_owned()).collect()
        } else {
            Vec::new()
        };
        states.push(State {
            module: HIVE_MODULE.to_owned(),
            path: dir,
            optional: true,
            kind: Kind::Dir {
                exclude,
                follow: false,
                scan_sqlite: false,
            },
            line: None,
        });
    }
    (states, failures)
}

/// Adds a hive state to the core's `states`. A directory at the path of another state gives that
/// state its excludes instead; between the hive's own directories one held by another gives the
/// holder its excludes under its path. A hive directory inside or around one of paseka's or
/// qb's stays a state of its own, which a scan does not walk (`plan`).
fn add_hive(states: &mut Vec<State>, state: State) {
    let Kind::Dir { exclude: own, .. } = &state.kind else {
        if !states.iter().any(|s| s.path == state.path) {
            states.push(state);
        }
        return;
    };
    let hive_dir = |s: &State| s.module == HIVE_MODULE && matches!(s.kind, Kind::Dir { .. });
    let holder = states.iter_mut().position(|s| {
        matches!(s.kind, Kind::Dir { .. })
            && (s.path == state.path || (hive_dir(s) && state.path.starts_with(&s.path)))
    });
    if let Some(i) = holder {
        let rel = state
            .path
            .strip_prefix(&states[i].path)
            .unwrap_or(Path::new(""));
        let moved: Vec<String> = own.iter().map(|p| under_rel(rel, p)).collect();
        if let Kind::Dir { exclude, .. } = &mut states[i].kind {
            exclude.extend(moved);
        }
        return;
    }
    let mut exclude = own.clone();
    states.retain(|s| {
        if hive_dir(s) && s.path.starts_with(&state.path) {
            if let (Kind::Dir { exclude: inner, .. }, Ok(rel)) =
                (&s.kind, s.path.strip_prefix(&state.path))
            {
                exclude.extend(inner.iter().map(|p| under_rel(rel, p)));
            }
            return false;
        }
        true
    });
    let mut state = state;
    if let Kind::Dir { exclude: own, .. } = &mut state.kind {
        *own = exclude;
    }
    states.push(state);
}

/// The pattern `pattern` of a directory, relative to a directory `rel` above it.
fn under_rel(rel: &Path, pattern: &str) -> String {
    if rel.as_os_str().is_empty() {
        pattern.to_owned()
    } else {
        format!("{}/{pattern}", escape(rel))
    }
}

/// Drops from the core's manifest, the first of the manifests, each hive state whose path or
/// spool name a manifest under `backup.d` also names, so that a manifest written for the hive
/// before the core's manifest held it keeps working; and, with a failure line, each hive
/// directory that holds the spool, the password file, the age key or a local repository, which
/// the core's own directories never do, so that `hive.toml` cannot get the config refused.
fn settle_hive(config: &mut Config, dirs: &Dirs) {
    let mut held: Vec<(String, PathBuf)> = vec![
        ("spool".into(), config.spool.clone()),
        ("password_file".into(), config.password_file.clone()),
        ("age key".into(), config.age_key()),
    ];
    for repository in &config.repositories {
        if let Url::Local(path) = &repository.url {
            held.push((format!("repository {}", repository.name), path.clone()));
        }
    }
    let Some((core, rest)) = config.manifests.split_first_mut() else {
        return;
    };
    let named: Vec<(&Path, Option<String>)> = rest
        .iter()
        .flat_map(|m| &m.states)
        .map(|s| (s.path.as_path(), s.spool_name()))
        .collect();
    let file = dirs.config.join("paseka/hive.toml");
    let failures = &mut config.core_failures;
    core.states.retain(|state| {
        if state.module != HIVE_MODULE {
            return true;
        }
        let spool_name = state.spool_name();
        if named
            .iter()
            .any(|(path, name)| *path == state.path || (name.is_some() && *name == spool_name))
        {
            return false;
        }
        let holds = held
            .iter()
            .find(|(_, path)| matches!(state.kind, Kind::Dir { .. }) && path.starts_with(&state.path));
        if let Some((key, path)) = holds {
            failures.push(format!(
                "paseka-backup: plan: {}: the hive's directory {} holds the {key} {}; it is not backed up",
                shown(&file),
                shown(&state.path),
                shown(path)
            ));
            return false;
        }
        true
    });
}

/// The values of `keys` among the root keys of the TOML text `text`, each with its line and its
/// raw value, the first of each key: the lines before the first table header, outside multi-line
/// strings.
fn root_values<'t>(text: &'t str, keys: &[&'static str]) -> Vec<(&'static str, usize, &'t str)> {
    let mut found: Vec<(&'static str, usize, &'t str)> = Vec::new();
    let mut open: Option<&str> = None;
    for (n, line) in text.lines().enumerate() {
        if let Some(delim) = open {
            if line.matches(delim).count() % 2 == 1 {
                open = None;
            }
            continue;
        }
        let trimmed = line.trim_start();
        if trimmed.starts_with('[') {
            break;
        }
        if let Some((key, value)) = trimmed.split_once('=')
            && let Some(key) = keys.iter().find(|k| **k == key.trim())
            && !found.iter().any(|(k, _, _)| k == key)
        {
            found.push((key, n + 1, value.trim()));
        }
        open = ["\"\"\"", "'''"]
            .into_iter()
            .find(|delim| line.matches(delim).count() % 2 == 1);
    }
    found
}

/// The path of a TOML string `value` followed by nothing but a comment: a basic string without
/// escapes or a literal string, absolute and without control characters, normalised.
fn toml_path(value: &str) -> Option<PathBuf> {
    let quote = value.chars().next().filter(|c| matches!(c, '"' | '\''))?;
    let rest = &value[1..];
    if rest.starts_with(quote) {
        return None;
    }
    let (path, after) = rest.split_once(quote)?;
    let after = after.trim_start();
    let plain = (quote == '\'' || !path.contains('\\'))
        && path.starts_with('/')
        && !path.contains(char::is_control);
    (plain && (after.is_empty() || after.starts_with('#'))).then(|| normalise(Path::new(path)))
}

/// The directory of the file one line of `gateway.toml` names under [`GATEWAY_KEYS`], if any.
fn gateway_dir(cx: &Ctx<'_>, n: usize, line: &str) -> Result<Option<PathBuf>, Error> {
    let Some((key, value)) = line.split_once('=') else {
        return Ok(None);
    };
    let key = key.trim();
    if !GATEWAY_KEYS.contains(&key) {
        return Ok(None);
    }
    let quoted = value.trim_start().strip_prefix('"').and_then(|rest| {
        let (path, after) = rest.split_once('"')?;
        let after = after.trim_start();
        (after.is_empty() || after.starts_with('#')).then_some(path)
    });
    let Some(file) =
        quoted.filter(|p| p.starts_with('/') && !p.contains('\\') && !p.contains(char::is_control))
    else {
        return cx.err(
            n,
            format!("{key} must be one absolute path in double quotes"),
        );
    };
    let dir = normalise(Path::new(file))
        .parent()
        .map_or_else(|| PathBuf::from("/"), Path::to_path_buf);
    if let Some(reason) = holds_home(&dir, cx.home) {
        return cx.err(n, format!("{key} names {file}: {reason}"));
    }
    Ok(Some(dir))
}

/// The checks across files: a path or spool name twice, and the backup's own files under a
/// backed-up `dir` state.
fn check_across(config: &Config, given: &Given) -> Result<(), Error> {
    let mut paths: Vec<(&Path, &Manifest, &State)> = Vec::new();
    let mut spool_names: Vec<String> = Vec::new();
    for manifest in &config.manifests {
        for state in &manifest.states {
            let at = |reason: String| Error {
                file: manifest.file.clone(),
                line: state.line,
                reason,
            };
            if let Some((_, first, other)) = paths.iter().find(|(p, _, _)| *p == state.path) {
                return Err(at(format!(
                    "duplicate state path {}, also in {}",
                    shown(&state.path),
                    place(first, other)
                )));
            }
            paths.push((&state.path, manifest, state));
            if let Some(name) = state.spool_name() {
                if spool_names.contains(&name) {
                    return Err(at(format!("duplicate spool name {name}")));
                }
                spool_names.push(name);
            }
        }
    }
    let own = |key: &str, path: &Path, line: Option<usize>| own(config, key, path, line);
    own("password_file", &config.password_file, given.password_file)?;
    own("age key", &config.age_key(), given.password_file)?;
    if config.spool.starts_with("/tmp") || config.spool.starts_with("/var/tmp") {
        return Err(Error {
            file: shown(&config.file),
            line: given.spool,
            reason: format!(
                "spool {} must not be under /tmp or /var/tmp: the unit's PrivateTmp= hides them between runs",
                shown(&config.spool)
            ),
        });
    }
    own("spool", &config.spool, given.spool)?;
    for repository in &config.repositories {
        if let Url::Local(path) = &repository.url {
            own(
                &format!("repository {}", repository.name),
                path,
                repository.line,
            )?;
        }
    }
    Ok(())
}

/// Refuses the backup's own file or directory `path` of `key` under a backed-up `dir` state: at
/// `line` of `backup.toml`, or, for a default no line gave, at the line of that `dir` state.
fn own(config: &Config, key: &str, path: &Path, line: Option<usize>) -> Result<(), Error> {
    let under = config.manifests.iter().find_map(|manifest| {
        manifest
            .states
            .iter()
            .find(|s| matches!(s.kind, Kind::Dir { .. }) && path.starts_with(&s.path))
            .map(|state| (manifest, state))
    });
    match (under, line) {
        (Some((manifest, state)), Some(line)) => Err(Error {
            file: shown(&config.file),
            line: Some(line),
            reason: format!(
                "{key} {} lies under the dir state {} of {}",
                shown(path),
                shown(&state.path),
                place(manifest, state)
            ),
        }),
        (Some((manifest, state)), None) => Err(Error {
            file: manifest.file.clone(),
            line: state.line,
            reason: format!(
                "the default {key} {} lies under the dir state {}",
                shown(path),
                shown(&state.path)
            ),
        }),
        (None, _) => Ok(()),
    }
}

/// Sets `replicate` of every `sqlite` state to false: with replication off, such a state is
/// copied into the spool like any other.
fn clear_replicate(manifests: &mut [Manifest]) {
    for state in manifests.iter_mut().flat_map(|m| &mut m.states) {
        if let Kind::Sqlite { replicate, .. } = &mut state.kind {
            *replicate = false;
        }
    }
}

/// Fills `config.replication.databases`: the core's of `paseka.toml` when `core`, then each
/// `sqlite` state with `replicate = true`; one database twice is refused.
fn replicated(config: &mut Config, paseka_toml: Option<&PasekaToml>) -> Result<(), Error> {
    let mut databases: Vec<(Replicated, Error)> = Vec::new();
    if let (true, Some(toml)) = (config.core, paseka_toml) {
        let file = shown(&toml.path);
        for key in CORE_REPLICATED {
            let Some(entry) = toml.get(key) else {
                continue;
            };
            let at = |reason: String| Error {
                file: file.clone(),
                line: Some(entry.line),
                reason,
            };
            let TomlValue::String(value) = &entry.value else {
                return Err(at(format!("{key} must be a string")));
            };
            if !value.starts_with('/') {
                return Err(at(format!(
                    "{key} must be an absolute path to be replicated"
                )));
            }
            if value.contains('$') {
                return Err(at(format!(
                    "{key} must not hold $ to be replicated: {NO_DOLLAR}"
                )));
            }
            let db = Replicated {
                module: CORE_MODULES[0].to_owned(),
                name: key.to_owned(),
                path: normalise(Path::new(value)),
            };
            databases.push((db, at(String::new())));
        }
    }
    for manifest in &config.manifests {
        for state in &manifest.states {
            if let Kind::Sqlite {
                name,
                replicate: true,
                ..
            } = &state.kind
            {
                let db = Replicated {
                    module: state.module.clone(),
                    name: name.clone(),
                    path: state.path.clone(),
                };
                let at = Error {
                    file: manifest.file.clone(),
                    line: state.line,
                    reason: String::new(),
                };
                databases.push((db, at));
            }
        }
    }
    for (n, (db, at)) in databases.iter().enumerate() {
        if let Some((first, first_at)) = databases[..n].iter().find(|(d, _)| d.path == db.path) {
            let mut refusal = at.clone();
            refusal.reason = format!(
                "the database {} is replicated twice, also as {}/{} of {}",
                shown(&db.path),
                first.module,
                first.name,
                match first_at.line {
                    Some(line) => format!("{} line {line}", first_at.file),
                    None => first_at.file.clone(),
                }
            );
            return Err(refusal);
        }
    }
    config.replication.databases = databases.into_iter().map(|(db, _)| db).collect();
    Ok(())
}

fn place(manifest: &Manifest, state: &State) -> String {
    match state.line {
        Some(line) => format!("{} line {line}", manifest.file),
        None => manifest.file.clone(),
    }
}
