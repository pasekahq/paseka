//! `paseka-inbox doctor`: the post-install checks in a fixed order, one `ok <check>: <observed>`
//! or `FAIL <check>: <observed>, <what to do>` line each; a check that cannot run is a `FAIL`.

use std::ffi::OsStr;
use std::fs;
use std::io::{self, Read};
use std::os::unix::fs::FileTypeExt;
use std::path::Path;
use std::process::{Command, ExitStatus, Stdio};
use std::thread::{self, JoinHandle};
use std::time::{Duration, Instant};

use paseka_contracts::config::Config;
use paseka_contracts::generated::c9;

use crate::config::string;
use crate::status::{gateway_health, io_text};

/// The oldest kernel release, as (major, minor), the deployment runs on.
pub const MIN_KERNEL: (u32, u32) = (6, 2);
/// The oldest systemd version the deployment runs on.
pub const MIN_SYSTEMD: u32 = 253;

/// Bound of `uname` and of each `systemctl` call.
pub const COMMAND_TIMEOUT: Duration = Duration::from_secs(10);
/// Bound of `paseka-tg getme`: above its default connect and read limits, so its own reason
/// comes first.
pub const BOT_TIMEOUT: Duration = Duration::from_secs(35);
/// How often a running command is looked at.
const POLL: Duration = Duration::from_millis(10);

/// The socket keys every deployment names: those `paseka status` probes.
const REQUIRED_SOCKETS: [&str; 3] = ["inbox.socket", "engine.c6_socket", "qb.socket"];
const SYSTEMCTL: &str = "systemctl";

/// The verdict of one check.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Line {
    /// The check passed.
    pub ok: bool,
    /// The line without its newline.
    pub text: String,
}

impl Line {
    fn ok(check: &str, observed: &str) -> Self {
        Self {
            ok: true,
            text: format!("ok {check}: {observed}"),
        }
    }

    fn fail(check: &str, observed: &str, todo: &str) -> Self {
        Self {
            ok: false,
            text: format!("FAIL {check}: {observed}, {todo}"),
        }
    }
}

/// The six checks against the config `flag` names, else the one [`Config::read`] finds:
/// kernel, systemd, units, sockets, qb and bot, in that order.
#[must_use]
pub fn run(flag: Option<&Path>) -> Vec<Line> {
    let config = Config::read(flag).map_err(|e| e.to_string());
    let bot_config = config.as_ref().map_or(flag, |c| Some(c.path.as_path()));
    vec![
        match command(Path::new("uname"), &["-r"], COMMAND_TIMEOUT).and_then(success) {
            Ok(release) => kernel(&release),
            Err(reason) => Line::fail(
                "kernel",
                &format!("uname -r: {reason}"),
                "put uname on PATH",
            ),
        },
        match command(Path::new(SYSTEMCTL), &["--version"], COMMAND_TIMEOUT).and_then(success) {
            Ok(version) => systemd(&version),
            Err(reason) => Line::fail(
                "systemd",
                &format!("systemctl --version: {reason}"),
                "install systemd or put systemctl on PATH",
            ),
        },
        units_check(),
        match &config {
            Ok(config) => sockets(config),
            Err(reason) => Line::fail("sockets", reason, "fix paseka.toml or pass --config"),
        },
        match &config {
            Ok(config) => qb(config),
            Err(reason) => Line::fail("qb", reason, "fix paseka.toml or pass --config"),
        },
        bot(bot_config),
    ]
}

/// The kernel check of a `uname -r` release: at least [`MIN_KERNEL`]; a release without a
/// readable major and minor fails.
#[must_use]
pub fn kernel(release: &str) -> Line {
    let release = release.trim();
    let (major, minor) = MIN_KERNEL;
    let todo = format!("boot a kernel {major}.{minor} or later");
    match kernel_version(release) {
        Some(found) if found >= MIN_KERNEL => Line::ok("kernel", release),
        Some(_) => Line::fail(
            "kernel",
            &format!("{release} is older than {major}.{minor}"),
            &todo,
        ),
        None => Line::fail("kernel", &format!("no version in {release:?}"), &todo),
    }
}

/// `(major, minor)` of a release such as `6.8.0-49-generic`.
fn kernel_version(release: &str) -> Option<(u32, u32)> {
    let mut parts = release.split('.');
    let major = parts.next().filter(|p| all_digits(p))?.parse().ok()?;
    let minor = parts.next()?;
    let digits = &minor[..minor
        .find(|c: char| !c.is_ascii_digit())
        .unwrap_or(minor.len())];
    Some((major, digits.parse().ok()?))
}

/// The systemd check of `systemctl --version`: its first line, with or without the leading
/// `systemd `, starts with a version of at least [`MIN_SYSTEMD`]; any other line fails.
#[must_use]
pub fn systemd(version: &str) -> Line {
    let first = version.lines().next().unwrap_or_default().trim();
    let todo = format!("upgrade systemd to {MIN_SYSTEMD} or later");
    let found = first
        .strip_prefix("systemd ")
        .unwrap_or(first)
        .split_whitespace()
        .next()
        .filter(|word| all_digits(word))
        .and_then(|word| word.parse::<u32>().ok());
    match found {
        Some(found) if found >= MIN_SYSTEMD => Line::ok("systemd", first),
        Some(found) => Line::fail(
            "systemd",
            &format!("{found} is older than {MIN_SYSTEMD}"),
            &todo,
        ),
        None => Line::fail("systemd", &format!("no version in {first:?}"), &todo),
    }
}

fn all_digits(text: &str) -> bool {
    !text.is_empty() && text.bytes().all(|b| b.is_ascii_digit())
}

/// The paseka units a `systemctl list-unit-files --no-legend` listing marks `enabled`.
#[must_use]
pub fn enabled_units(listing: &str) -> Vec<&str> {
    listing
        .lines()
        .filter_map(|line| {
            let mut words = line.split_whitespace();
            match (words.next(), words.next()) {
                (Some(unit), Some("enabled")) if unit.starts_with("paseka") => Some(unit),
                _ => None,
            }
        })
        .collect()
}

/// The units check of the enabled `units` and the `systemctl is-active` lines of them, one per
/// unit in that order: every unit `active`, else a failure naming the others with their state.
#[must_use]
pub fn units(units: &[&str], states: &str) -> Line {
    let todo = "see systemctl --user status UNIT and journalctl --user -u UNIT";
    if units.is_empty() {
        return Line::ok("units", "no paseka user unit is enabled");
    }
    let states: Vec<&str> = states.lines().map(str::trim).collect();
    if states.len() != units.len() {
        return Line::fail(
            "units",
            &format!(
                "systemctl --user is-active gave {} lines for {} units",
                states.len(),
                units.len()
            ),
            todo,
        );
    }
    let inactive: Vec<String> = units
        .iter()
        .zip(&states)
        .filter(|(_, state)| **state != "active")
        .map(|(unit, state)| format!("{unit} ({state})"))
        .collect();
    if inactive.is_empty() {
        Line::ok(
            "units",
            &format!("{} enabled, all active: {}", units.len(), units.join(", ")),
        )
    } else {
        Line::fail(
            "units",
            &format!("enabled but not active: {}", inactive.join(", ")),
            todo,
        )
    }
}

/// Lists the user manager's unit files, then asks `is-active` of the enabled paseka units.
fn units_check() -> Line {
    let todo = "run paseka doctor as the account that runs paseka, with its user manager";
    let listing = match command(
        Path::new(SYSTEMCTL),
        &["--user", "list-unit-files", "--no-legend", "--no-pager"],
        COMMAND_TIMEOUT,
    )
    .and_then(success)
    {
        Ok(listing) => listing,
        Err(reason) => {
            return Line::fail(
                "units",
                &format!("systemctl --user list-unit-files: {reason}"),
                todo,
            );
        }
    };
    let enabled = enabled_units(&listing);
    if enabled.is_empty() {
        return units(&enabled, "");
    }
    let mut args = vec!["--user", "is-active"];
    args.extend(&enabled);
    // `is-active` exits non-zero when a unit is not active; its lines say which.
    match command(Path::new(SYSTEMCTL), &args, COMMAND_TIMEOUT) {
        Ok(done) => units(&enabled, &done.stdout),
        Err(reason) => Line::fail(
            "units",
            &format!("systemctl --user is-active: {reason}"),
            todo,
        ),
    }
}

/// The sockets check: each socket key of C9 the config names, and always those of
/// `paseka status`, is a path to an existing socket.
#[must_use]
pub fn sockets(config: &Config) -> Line {
    let mut found = Vec::new();
    let mut wrong = Vec::new();
    for (key, _) in c9::KEYS.iter().filter(|(key, _)| key.ends_with("socket")) {
        if config.get(key).is_none() && !REQUIRED_SOCKETS.contains(key) {
            continue;
        }
        match string(config, key) {
            Ok(path) => match fs::metadata(&path) {
                Ok(meta) if meta.file_type().is_socket() => found.push(*key),
                Ok(_) => wrong.push(format!("{key} {path} is not a socket")),
                Err(e) => wrong.push(format!("{key} {path}: {}", io_text(&e))),
            },
            Err(reason) => wrong.push(reason),
        }
    }
    if wrong.is_empty() {
        Line::ok("sockets", &format!("{} are sockets", found.join(", ")))
    } else {
        Line::fail(
            "sockets",
            &wrong.join("; "),
            &format!(
                "start the daemon that binds each or fix the key in {}",
                config.path.display()
            ),
        )
    }
}

/// The qb check: the gateway at `qb.socket` answers C4G `health`.
fn qb(config: &Config) -> Line {
    let socket = match string(config, "qb.socket") {
        Ok(socket) => socket,
        Err(reason) => {
            return Line::fail(
                "qb",
                &reason,
                &format!("set it in {}", config.path.display()),
            );
        }
    };
    match gateway_health(Path::new(&socket)) {
        Ok(health) => Line::ok(
            "qb",
            &format!(
                "health {} at {socket} ({})",
                health.status.as_str(),
                health.version
            ),
        ),
        Err(reason) => Line::fail(
            "qb",
            &format!("health at {socket}: {reason}"),
            "start the qb gateway or fix qb.socket",
        ),
    }
}

/// The bot check: `paseka-tg getme` from the directory of this executable, never from `PATH`.
fn bot(config: Option<&Path>) -> Line {
    let tg = match std::env::current_exe() {
        Ok(exe) => exe.with_file_name("paseka-tg"),
        Err(e) => {
            return Line::fail(
                "bot",
                &format!("own executable path: {}", io_text(&e)),
                "run the installed paseka",
            );
        }
    };
    let mut args = vec![OsStr::new("getme")];
    if let Some(path) = config {
        args.extend([OsStr::new("--config"), path.as_os_str()]);
    }
    match command(&tg, &args, BOT_TIMEOUT).and_then(success) {
        Ok(name) => Line::ok("bot", &format!("getMe {}", name.trim())),
        Err(reason) => Line::fail(
            "bot",
            &reason,
            "check the token in telegram.token_file and telegram.base_url",
        ),
    }
}

/// What a finished command left.
struct Done {
    status: ExitStatus,
    stdout: String,
    stderr: String,
}

/// The stdout of a command that exited 0; else its last stderr line, or its exit status.
fn success(done: Done) -> Result<String, String> {
    if done.status.success() {
        return Ok(done.stdout);
    }
    match done
        .stderr
        .lines()
        .rev()
        .map(str::trim)
        .find(|l| !l.is_empty())
    {
        Some(line) => Err(line.to_owned()),
        None => Err(format!("exited with {}", done.status)),
    }
}

/// Runs `program args` without stdin, killing it at `timeout`; the failure is its reason.
fn command<S: AsRef<OsStr>>(program: &Path, args: &[S], timeout: Duration) -> Result<Done, String> {
    let name = program.display();
    let mut child = Command::new(program)
        .args(args)
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .map_err(|e| format!("{name}: {}", io_text(&e)))?;
    let readers = (child.stdout.take(), child.stderr.take());
    let readers = match readers {
        (Some(out), Some(err)) => drain(out).and_then(|out| Ok((out, drain(err)?))),
        _ => Err(io::Error::other("no pipe")),
    };
    let (out, err) = match readers {
        Ok(readers) => readers,
        Err(e) => {
            let _ = child.kill();
            let _ = child.wait();
            return Err(format!("{name}: output: {}", io_text(&e)));
        }
    };
    let deadline = Instant::now() + timeout;
    let status = loop {
        match child.try_wait() {
            Ok(Some(status)) => break status,
            Ok(None) if Instant::now() < deadline => thread::sleep(POLL),
            Ok(None) => {
                let _ = child.kill();
                let _ = child.wait();
                return Err(format!("{name}: no answer within {} s", timeout.as_secs()));
            }
            Err(e) => return Err(format!("{name}: wait: {}", io_text(&e))),
        }
    };
    let text = |reader: JoinHandle<io::Result<Vec<u8>>>| match reader.join() {
        Ok(Ok(bytes)) => Ok(String::from_utf8_lossy(&bytes).into_owned()),
        Ok(Err(e)) => Err(format!("{name}: output: {}", io_text(&e))),
        Err(_) => Err(format!("{name}: output reader panicked")),
    };
    Ok(Done {
        status,
        stdout: text(out)?,
        stderr: text(err)?,
    })
}

/// A thread reading `pipe` to its end.
fn drain(mut pipe: impl Read + Send + 'static) -> io::Result<JoinHandle<io::Result<Vec<u8>>>> {
    thread::Builder::new()
        .name("pipe".to_owned())
        .spawn(move || {
            let mut bytes = Vec::new();
            pipe.read_to_end(&mut bytes).map(|_| bytes)
        })
}
