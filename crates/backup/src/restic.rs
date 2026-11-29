//! restic as a child process (ADR-0118 sections 6 and 8): found with `$HOME/.local/bin` first on
//! `PATH`, 0.16.0 or newer, its password only as the file `RESTIC_PASSWORD_FILE` names.

use std::collections::VecDeque;
use std::ffi::{OsStr, OsString};
use std::io::{BufRead, BufReader};
use std::os::unix::fs::PermissionsExt;
use std::os::unix::process::ExitStatusExt;
use std::path::{Path, PathBuf};
use std::process::{Command, ExitStatus, Stdio};

use serde_json::{Map, Value};

use crate::config::Url;
use crate::{Dirs, escape_controls, shown};

/// The oldest restic with `--retry-lock` and `backup --group-by`.
pub const MIN_VERSION: (u64, u64, u64) = (0, 16, 0);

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

/// The parent's variables that would give restic another password or repository.
const DROPPED: [&str; 4] = [
    "RESTIC_PASSWORD",
    "RESTIC_PASSWORD_COMMAND",
    "RESTIC_REPOSITORY",
    "RESTIC_REPOSITORY_FILE",
];

/// How many of restic's error messages, and of its last other lines, a run keeps.
const KEEP: usize = 20;
/// The longest kept line, in characters.
const LINE_MAX: usize = 500;

/// The restic program of a run and the environment of its children.
#[derive(Debug)]
pub struct Restic {
    program: PathBuf,
    env: Vec<(OsString, OsString)>,
}

/// What one restic call printed and how it ended.
#[derive(Debug, Default)]
pub struct Output {
    /// Its exit status; none when it could not be waited for.
    pub status: Option<ExitStatus>,
    /// The last JSON message of type `summary`.
    pub summary: Option<Map<String, Value>>,
    /// The first 20 JSON messages of type `error`.
    pub errors: Vec<String>,
    /// How many error messages it printed in all.
    pub error_count: usize,
    /// The last 20 lines that are not JSON.
    pub other: VecDeque<String>,
}

impl Restic {
    /// Finds restic in `$HOME/.local/bin`, then on the parent's `PATH`, and builds its children's
    /// environment from `parent`: `PATH` with `$HOME/.local/bin` first, `RESTIC_PASSWORD_FILE`,
    /// `RESTIC_CACHE_DIR`, and none of [`DROPPED`].
    ///
    /// # Errors
    /// The one line `paseka-backup: restic: ...` when no executable restic is found.
    pub fn find(
        dirs: &Dirs,
        parent: &[(OsString, OsString)],
        password_file: &Path,
    ) -> Result<Self, String> {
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
            .map(|dir| dir.join("restic"))
            .find(|p| {
                p.metadata()
                    .is_ok_and(|m| m.is_file() && m.permissions().mode() & 0o111 != 0)
            })
            .ok_or_else(|| {
                format!(
                    "paseka-backup: restic: not found in {} or on PATH",
                    shown(&local_bin)
                )
            })?;
        let mut path = local_bin.into_os_string();
        if !parent_path.is_empty() {
            path.push(":");
            path.push(&parent_path);
        }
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

    /// Requires restic [`MIN_VERSION`] or newer by `restic version`, which opens no repository.
    ///
    /// # Errors
    /// The one line `paseka-backup: restic: ...` of a failed call, an unreadable or an older
    /// version.
    pub fn check_version(&self) -> Result<(), String> {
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
                clip(&escape_controls(first))
            ))
        })?;
        if version < MIN_VERSION {
            return Err(fail(format!(
                "is version {}, older than {}",
                dotted(version),
                dotted(MIN_VERSION)
            )));
        }
        Ok(())
    }

    /// restic with the children's environment and stdin `/dev/null`, `--repo` when given.
    pub fn command(&self, repository: Option<&Url>) -> Command {
        let mut command = Command::new(&self.program);
        command
            .env_clear()
            .envs(self.env.iter().map(|(k, v)| (k, v)));
        command.stdin(Stdio::null());
        if let Some(url) = repository {
            command.arg("--repo").arg(url_arg(url));
        }
        command
    }

    /// Runs `command` with its stdout and stderr in one pipe and sorts what it prints.
    ///
    /// # Errors
    /// The pipe or the child cannot be made.
    pub fn run(&self, mut command: Command) -> std::io::Result<Output> {
        let (reader, writer) = std::io::pipe()?;
        command.stdout(writer.try_clone()?).stderr(writer);
        let mut child = command.spawn()?;
        drop(command);
        let mut out = Output::default();
        let mut reader = BufReader::new(reader);
        let mut line = Vec::new();
        loop {
            line.clear();
            match reader.read_until(b'\n', &mut line) {
                Ok(0) | Err(_) => break,
                Ok(_) => out.take(&String::from_utf8_lossy(&line)),
            }
        }
        out.status = child.wait().ok();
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
            self.other.push_back(clip(&escape_controls(line)));
            return;
        };
        match message.get("message_type").and_then(Value::as_str) {
            Some("summary") => self.summary = Some(message),
            Some("error") => {
                self.error_count += 1;
                if self.errors.len() < KEEP {
                    self.errors.push(clip(&escape_controls(line)));
                }
            }
            _ => {}
        }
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

/// `exited <n>` or `was killed by signal <n>`.
pub fn ended(status: ExitStatus) -> String {
    match (status.code(), status.signal()) {
        (Some(code), _) => format!("exited {code}"),
        (None, Some(signal)) => format!("was killed by signal {signal}"),
        (None, None) => format!("ended {status}"),
    }
}

/// The url as restic's `--repo` takes it.
fn url_arg(url: &Url) -> &OsStr {
    match url {
        Url::Local(path) => path.as_os_str(),
        Url::Sftp(text) | Url::Rclone(text) => OsStr::new(text),
    }
}

/// `x.y.z` from the first line of `restic version`, `restic 0.16.4 compiled with ...`.
fn parse_version(line: &str) -> Option<(u64, u64, u64)> {
    let mut words = line.split_whitespace();
    if words.next()? != "restic" {
        return None;
    }
    let version = words.next()?.trim_start_matches('v');
    let mut parts = version.splitn(3, '.').map(|part| {
        let digits: String = part.chars().take_while(char::is_ascii_digit).collect();
        digits.parse::<u64>().ok()
    });
    Some((parts.next()??, parts.next()??, parts.next()??))
}

fn dotted((major, minor, patch): (u64, u64, u64)) -> String {
    format!("{major}.{minor}.{patch}")
}

fn clip(line: &str) -> String {
    line.chars().take(LINE_MAX).collect()
}
