//! `paseka-backup init` (ADR-0118 sections 2, 8 and 16): the password file and the replicas' age
//! key when they are absent, then each repository probed with `restic cat config` and created with
//! `restic init` unless the probe exits 0, and the failure line of an R2 entry that cannot be read
//! (ADR-0163).

use std::ffi::OsString;
use std::fs::{DirBuilder, File};
use std::io::{ErrorKind, Read, Write};
use std::os::unix::fs::{DirBuilderExt, OpenOptionsExt};
use std::path::Path;
use std::time::Instant;

use crate::config::{Config, R2, Repository};
use crate::restic::{RETRY_LOCK, Restic, ended, sftp_options, url_arg};
use crate::run::Report;
use crate::{Dirs, age, shown};

const HEX: &[u8; 16] = b"0123456789abcdef";

/// Runs `init` for `config` with the parent's environment `env`; returns the exit code.
pub fn init(config: &Config, dirs: &Dirs, env: &[(OsString, OsString)], out: impl Write) -> u8 {
    let mut report = Report::new(out);
    let restic = match Restic::find(dirs, env, &config.password_file).and_then(|restic| {
        restic.check_version()?;
        Ok(restic)
    }) {
        Ok(restic) => restic,
        Err(line) => {
            report.fail(line);
            return 1;
        }
    };
    let file = &config.password_file;
    let written = match file.symlink_metadata() {
        Ok(_) => Ok(()),
        Err(e) if e.kind() == ErrorKind::NotFound => write_key(file).map(|()| {
            report.line(format_args!("password {}: written", shown(file)));
        }),
        Err(e) => Err(format!(
            "paseka-backup: password: {} cannot be read: {e}",
            shown(file)
        )),
    };
    if let Err(line) = written {
        report.fail(line);
        return 1;
    }
    let age_key = config.age_key();
    let written = match age_key.symlink_metadata() {
        Ok(_) => Ok(()),
        Err(e) if e.kind() == ErrorKind::NotFound => age::write_key(&age_key).map(|()| {
            report.line(format_args!("age key {}: written", shown(&age_key)));
        }),
        Err(e) => Err(format!(
            "paseka-backup: age key: {} cannot be read: {e}",
            shown(&age_key)
        )),
    };
    if let Err(line) = written {
        report.fail(line);
        return 1;
    }
    for repository in &config.repositories {
        one(&restic, config, repository, &mut report);
    }
    if let R2::Failed(line) = &config.r2 {
        report.fail(line);
    }
    report.flush();
    u8::from(report.failures() > 0)
}

/// One repository: one line saying it exists or was created, or one failure line.
fn one(restic: &Restic, config: &Config, repository: &Repository, report: &mut Report<impl Write>) {
    let name = &repository.name;
    let url = &repository.url;
    let started = Instant::now();
    match exists(restic, repository) {
        Ok(true) => {
            report.line(format_args!("init {name}: {url} exists"));
            return;
        }
        Ok(false) => {}
        Err(problem) => {
            report.fail(format_args!("paseka-backup: init: {name}: {problem}"));
            return;
        }
    }
    let mut source = None;
    if let Some(from) = repository.copy_from.as_deref() {
        let Some(found) = config.repositories.iter().find(|r| r.name == from) else {
            report.fail(format_args!(
                "paseka-backup: init: {name}: copy_from names no repository {from}"
            ));
            return;
        };
        source = Some(found);
    }
    match create(restic, config, repository, source, report) {
        Ok(()) => report.line(format_args!(
            "init {name}: {url} created ({} ms)",
            started.elapsed().as_millis()
        )),
        Err(problem) => report.fail(format_args!("paseka-backup: init: {name}: {problem}")),
    }
}

/// Whether `restic cat config` of `repository` exits 0.
///
/// # Errors
/// How the call failed, as [`Restic::run`] says it.
pub(crate) fn exists(restic: &Restic, repository: &Repository) -> Result<bool, String> {
    let mut probe = restic.command(Some(repository));
    probe.args(["cat", "config"]).args(RETRY_LOCK);
    restic.run(probe).map(|out| out.status.success())
}

/// `restic init` of `repository`, with the chunker parameters of `source` when given so that its
/// copies deduplicate; a failed call's restic lines go to `report` under `init <name>`.
///
/// # Errors
/// How it failed, `restic exited <n>` or as [`Restic::run`] says it.
pub(crate) fn create(
    restic: &Restic,
    config: &Config,
    repository: &Repository,
    source: Option<&Repository>,
    report: &mut Report<impl Write>,
) -> Result<(), String> {
    let mut command = restic.command(Some(repository));
    command.arg("init");
    if let Some(source) = source {
        sftp_options(&mut command, source);
        command
            .arg("--from-repo")
            .arg(url_arg(&source.url))
            .arg("--from-password-file")
            .arg(&config.password_file)
            .arg("--copy-chunker-params");
    }
    let out = restic.run(command)?;
    if out.status.success() {
        return Ok(());
    }
    report.restic(&format!("init {}", repository.name), &out);
    Err(format!("restic {}", ended(out.status)))
}

/// `bytes` in lowercase hex.
pub(crate) fn hex(bytes: &[u8]) -> String {
    bytes
        .iter()
        .flat_map(|b| [HEX[usize::from(b >> 4)], HEX[usize::from(b & 15)]])
        .map(char::from)
        .collect()
}

/// 32 random bytes in hex into `file`, mode 0600, its directory made 0700.
///
/// # Errors
/// The one line of a directory or file that cannot be made or written.
pub(crate) fn write_key(file: &Path) -> Result<(), String> {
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
    let hex = hex(&bytes);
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
