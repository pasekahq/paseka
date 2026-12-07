//! restic as a child process (ADR-0118 sections 6 and 8): found with `$HOME/.local/bin` first on
//! `PATH`, 0.16.0 or newer, its password only as the file `RESTIC_PASSWORD_FILE` names, the S3
//! keys of the R2 target only in the environment of that repository's commands (ADR-0163).

use std::collections::{BTreeMap, VecDeque};
use std::ffi::{OsStr, OsString};
use std::os::unix::fs::PermissionsExt;
use std::os::unix::process::ExitStatusExt;
use std::path::{Path, PathBuf};
use std::process::{Command, ExitStatus, Stdio};

use serde_json::{Map, Value};

use crate::child::{self, KEEP, Lines, Stderr, printable};
use crate::config::{Repository, Url};
use crate::{Dirs, escape_controls, shown};

/// The oldest restic with `--retry-lock` and `backup --group-by`.
pub const MIN_VERSION: (u64, u64, u64) = (0, 16, 0);

/// How long a command waits for a lock it cannot take, such as the weekly prune's exclusive one.
pub(crate) const RETRY_LOCK: [&str; 2] = ["--retry-lock", "10m"];

/// The fields of restic's backup summary printed per repository (ADR-0118 section 11).
pub const SUMMARY_FIELDS: [&str; 11] = [
    "files_new",
    "files_changed",
    "files_unmodified",
    "dirs_new",
    "dirs_changed",
    "data_added",
    "data_added_packed",
    "total_files_processed",
    "total_bytes_processed",
    "total_duration",
    "snapshot_id",
];

/// The most paths outside the run's list that bytes are counted under; any later one counts
/// under [`OTHER`] (ADR-0176 section 3).
const STRAYS: usize = 64;
/// The path the bytes are counted under once 64 paths outside the run's list are counted.
pub const OTHER: &str = "other";

/// The parent's variables that would give restic another password or repository.
const DROPPED: [&str; 4] = [
    "RESTIC_PASSWORD",
    "RESTIC_PASSWORD_COMMAND",
    "RESTIC_REPOSITORY",
    "RESTIC_REPOSITORY_FILE",
];

/// The restic program of a run and the environment of its children.
#[derive(Debug)]
pub struct Restic {
    program: PathBuf,
    env: Vec<(OsString, OsString)>,
}

/// What one restic call printed and how it ended.
#[derive(Debug, Default)]
pub struct Output {
    /// Its exit status.
    pub status: ExitStatus,
    /// The last JSON message of type `summary`.
    pub summary: Option<Map<String, Value>>,
    /// The first 20 JSON messages of type `error`.
    pub errors: Vec<String>,
    /// How many error messages it printed in all.
    pub error_count: usize,
    /// The last 20 lines that are not JSON.
    pub other: VecDeque<String>,
    /// The bytes `verbose_status` messages added, per deepest path of the run's list that holds
    /// the item, else per the item's own path (ADR-0176 section 3); empty without the list.
    pub added: BTreeMap<String, u64>,
    /// The run's list the bytes are counted under.
    roots: Vec<String>,
    /// How many paths outside `roots` are in `added`.
    strays: usize,
}

impl Restic {
    /// Finds restic as `find_program` does and builds its children's environment from
    /// `parent`: `PATH` with `$HOME/.local/bin` first, `RESTIC_PASSWORD_FILE`,
    /// `RESTIC_CACHE_DIR`, and none of `DROPPED`.
    ///
    /// # Errors
    /// The one line `paseka-backup: restic: ...` when no executable restic is found.
    pub fn find(
        dirs: &Dirs,
        parent: &[(OsString, OsString)],
        password_file: &Path,
    ) -> Result<Self, String> {
        let (program, path) = find_program(dirs, parent, "restic")?;
        let mut env: Vec<(OsString, OsString)> = parent
            .iter()
            .filter(|(k, _)| {
                !DROPPED.iter().any(|d| k == d)
                    && k != "PATH"
                    && k != "RESTIC_PASSWORD_FILE"
                    && k != "RESTIC_CACHE_DIR"
            })
            .cloned()
            .collect();
        env.push(("PATH".into(), path));
        env.push(("RESTIC_PASSWORD_FILE".into(), password_file.into()));
        env.push((
            "RESTIC_CACHE_DIR".into(),
            dirs.cache.join("paseka-backup/restic").into(),
        ));
        Ok(Self { program, env })
    }

    /// Requires restic [`MIN_VERSION`] or newer by `restic version`, which opens no repository,
    /// and returns the version.
    ///
    /// # Errors
    /// The one line `paseka-backup: restic: ...` of a failed call, an unreadable or an older
    /// version.
    pub fn check_version(&self) -> Result<(u64, u64, u64), String> {
        let fail =
            |reason: String| format!("paseka-backup: restic: {} {reason}", shown(&self.program));
        let out = self
            .command(None)
            .arg("version")
            .stderr(Stdio::null())
            .output()
            .map_err(|e| fail(format!("cannot be run: {e}")))?;
        if !out.status.success() {
            return Err(fail(format!("version {}", ended(out.status))));
        }
        let text = String::from_utf8_lossy(&out.stdout);
        let first = text.lines().next().unwrap_or_default();
        let version = parse_version(first).ok_or_else(|| {
            fail(format!(
                "version cannot be read from \"{}\"",
                printable(first.as_bytes())
            ))
        })?;
        if version < MIN_VERSION {
            return Err(fail(format!(
                "is version {}, older than {}",
                dotted(version),
                dotted(MIN_VERSION)
            )));
        }
        Ok(version)
    }

    /// `program` with the children's environment, found on its `PATH`, and stdin `/dev/null`.
    pub fn child(&self, program: impl AsRef<OsStr>) -> Command {
        let mut command = Command::new(program);
        command
            .env_clear()
            .envs(self.env.iter().map(|(k, v)| (k, v)));
        command.stdin(Stdio::null());
        command
    }

    /// restic as [`Restic::child`], with `--repo` and the sftp options of `repository` when given,
    /// and the S3 keys of an `s3:` one in its environment only.
    pub fn command(&self, repository: Option<&Repository>) -> Command {
        let mut command = self.child(&self.program);
        if let Some(repository) = repository {
            command.arg("--repo").arg(url_arg(&repository.url));
            sftp_options(&mut command, repository);
            if let Url::S3 { keys, .. } = &repository.url {
                command
                    .env("AWS_ACCESS_KEY_ID", &keys.access_key_id)
                    .env("AWS_SECRET_ACCESS_KEY", &keys.secret_access_key);
            }
        }
        command
    }

    /// Runs `command` with its stdout and stderr in one pipe and sorts what it prints.
    ///
    /// # Errors
    /// `restic cannot be run: <reason>` when the pipe or the child cannot be made or the child
    /// cannot be waited for, `restic output cannot be read: <reason>` when the pipe fails; the
    /// child is killed and reaped then.
    pub fn run(&self, command: Command) -> Result<Output, String> {
        Self::run_into(command, Output::default())
    }

    /// [`Restic::run`] of a `backup --verbose=2`, its `verbose_status` messages summed per path of
    /// `roots`, the run's list, in [`Output::added`].
    ///
    /// # Errors
    /// As [`Restic::run`].
    pub fn run_attributed(&self, command: Command, roots: &[PathBuf]) -> Result<Output, String> {
        let roots = roots
            .iter()
            .map(|root| root.to_string_lossy().into_owned())
            .collect();
        Self::run_into(
            command,
            Output {
                roots,
                ..Output::default()
            },
        )
    }

    fn run_into(command: Command, mut out: Output) -> Result<Output, String> {
        let mut lines = Lines::default();
        let ended = child::run(command, &Stderr::Merged, None, |block| {
            lines.feed(block, |line| out.take(&String::from_utf8_lossy(line)));
            true
        })
        .map_err(|e| format!("restic cannot be run: {e}"))?;
        if let Some(e) = ended.unread {
            return Err(format!("restic output cannot be read: {e}"));
        }
        lines.finish(|line| out.take(&String::from_utf8_lossy(line)));
        out.status = ended.status;
        Ok(out)
    }
}

impl Output {
    fn take(&mut self, line: &str) {
        let line = line.trim_end_matches(['\n', '\r']);
        if line.is_empty() {
            return;
        }
        let Ok(Value::Object(message)) = serde_json::from_str::<Value>(line) else {
            if self.other.len() == KEEP {
                self.other.pop_front();
            }
            self.other.push_back(printable(line.as_bytes()));
            return;
        };
        match message.get("message_type").and_then(Value::as_str) {
            Some("summary") => self.summary = Some(message),
            Some("error") => {
                self.error_count += 1;
                if self.errors.len() < KEEP {
                    self.errors.push(printable(line.as_bytes()));
                }
            }
            Some("verbose_status") if !self.roots.is_empty() => self.attribute(&message),
            _ => {}
        }
    }

    /// Adds the `data_size_in_repo` of one `verbose_status` message under its path.
    fn attribute(&mut self, message: &Map<String, Value>) {
        let Some(bytes) = message
            .get("data_size_in_repo")
            .and_then(Value::as_u64)
            .filter(|bytes| *bytes > 0)
        else {
            return;
        };
        let Some(item) = message.get("item").and_then(Value::as_str) else {
            return;
        };
        let item = match item.strip_suffix('/') {
            Some(dir) if !dir.is_empty() => dir,
            _ => item,
        };
        let root = self
            .roots
            .iter()
            .filter(|root| holds(root, item))
            .max_by_key(|root| root.len());
        let key = match root {
            Some(root) => root.clone(),
            None if self.added.contains_key(item) => item.to_owned(),
            None if self.strays < STRAYS => {
                self.strays += 1;
                item.to_owned()
            }
            None => OTHER.to_owned(),
        };
        let sum = self.added.entry(key).or_default();
        *sum = sum.saturating_add(bytes);
    }

    /// The paths of [`Output::added`] that added most, largest first, at most `n`.
    pub fn most_added(&self, n: usize) -> Vec<(String, u64)> {
        let mut paths: Vec<(String, u64)> = self
            .added
            .iter()
            .map(|(path, bytes)| (path.clone(), *bytes))
            .collect();
        paths.sort_by(|a, b| b.1.cmp(&a.1).then_with(|| a.0.cmp(&b.0)));
        paths.truncate(n);
        paths
    }

    /// The summary's integer `field`.
    pub fn summary_u64(&self, field: &str) -> Option<u64> {
        self.summary.as_ref()?.get(field)?.as_u64()
    }

    /// `files_new=<n> ... snapshot_id=<id>` of the summary.
    pub fn summary_line(&self) -> Option<String> {
        let summary = self.summary.as_ref()?;
        let fields: Vec<String> = SUMMARY_FIELDS
            .iter()
            .map(|field| match summary.get(*field) {
                Some(Value::String(text)) => format!("{field}={}", escape_controls(text)),
                Some(value) => format!("{field}={value}"),
                None => format!("{field}=none"),
            })
            .collect();
        Some(fields.join(" "))
    }

    /// The summary's `snapshot_id`.
    pub fn snapshot_id(&self) -> Option<&str> {
        self.summary.as_ref()?.get("snapshot_id")?.as_str()
    }
}

/// Whether `item` is `root` or under it.
fn holds(root: &str, item: &str) -> bool {
    item.strip_prefix(root)
        .is_some_and(|rest| rest.is_empty() || rest.starts_with('/') || root.ends_with('/'))
}

/// The executable `name` in `$HOME/.local/bin`, then on the parent's `PATH`, and the children's
/// `PATH` with `$HOME/.local/bin` first.
///
/// # Errors
/// The one line `paseka-backup: <name>: not found ...`.
pub(crate) fn find_program(
    dirs: &Dirs,
    parent: &[(OsString, OsString)],
    name: &str,
) -> Result<(PathBuf, OsString), String> {
    let local_bin = dirs.home.join(".local/bin");
    let parent_path = parent
        .iter()
        .find(|(k, _)| k == "PATH")
        .map(|(_, v)| v.clone())
        .unwrap_or_default();
    let mut search = vec![local_bin.clone()];
    search.extend(std::env::split_paths(&parent_path).filter(|p| p.is_absolute()));
    let program = search
        .iter()
        .map(|dir| dir.join(name))
        .find(|p| {
            p.metadata()
                .is_ok_and(|m| m.is_file() && m.permissions().mode() & 0o111 != 0)
        })
        .ok_or_else(|| {
            format!(
                "paseka-backup: {name}: not found in {} or on PATH",
                shown(&local_bin)
            )
        })?;
    let mut path = local_bin.into_os_string();
    if !parent_path.is_empty() {
        path.push(":");
        path.push(&parent_path);
    }
    Ok((program, path))
}

/// `exited <n>` or `was killed by signal <n>`.
pub fn ended(status: ExitStatus) -> String {
    match (status.code(), status.signal()) {
        (Some(code), _) => format!("exited {code}"),
        (None, Some(signal)) => format!("was killed by signal {signal}"),
        (None, None) => format!("ended {status}"),
    }
}

/// Adds `-o sftp.command=ssh ...` of an `sftp:` repository (ADR-0118 section 8), nothing for
/// another; a bare host is an alias whose user and address come from ssh's config.
pub fn sftp_options(command: &mut Command, repository: &Repository) {
    let Url::Sftp { target, .. } = &repository.url else {
        return;
    };
    let mut ssh = OsString::from("sftp.command=ssh ");
    ssh.push(target);
    if let Some(key) = &repository.ssh_key {
        ssh.push(" -i ");
        ssh.push(key);
        ssh.push(" -o IdentitiesOnly=yes");
    }
    ssh.push(
        " -o BatchMode=yes -o ConnectTimeout=15 -o ServerAliveInterval=60 \
         -o StrictHostKeyChecking=accept-new -s sftp",
    );
    command.arg("-o").arg(ssh);
}

/// The url as restic's `--repo` takes it.
pub fn url_arg(url: &Url) -> &OsStr {
    match url {
        Url::Local(path) => path.as_os_str(),
        Url::Sftp { url: text, .. } | Url::Rclone(text) | Url::S3 { url: text, .. } => {
            OsStr::new(text)
        }
    }
}

/// `x.y.z` from the first line of `restic version`, `restic 0.16.4 compiled with ...`.
fn parse_version(line: &str) -> Option<(u64, u64, u64)> {
    let mut words = line.split_whitespace();
    if words.next()? != "restic" {
        return None;
    }
    parse_dotted(words.next()?.trim_start_matches('v'))
}

/// `(x, y, z)` of a version `x.y.z`, each part's leading digits.
pub(crate) fn parse_dotted(version: &str) -> Option<(u64, u64, u64)> {
    let mut parts = version.splitn(3, '.').map(|part| {
        let digits: String = part.chars().take_while(char::is_ascii_digit).collect();
        digits.parse::<u64>().ok()
    });
    Some((parts.next()??, parts.next()??, parts.next()??))
}

fn dotted((major, minor, patch): (u64, u64, u64)) -> String {
    format!("{major}.{minor}.{patch}")
}
