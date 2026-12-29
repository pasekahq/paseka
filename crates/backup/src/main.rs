//! `paseka-backup`: one backup of paseka's modules over restic (ADR-0118).

use std::ffi::OsString;
use std::io::Write;
use std::process::ExitCode;

use paseka_backup::day::Day;
use std::path::Path;

use paseka_backup::{
    Dirs, bucket, config, init, litestream, plan, replica, replicate, restore, run,
};

const HELP: &str = "\
paseka-backup: one backup of paseka's modules over restic.

  paseka-backup backup   the run: the copies of the databases into the spool,
                         then restic backup into each repository, forget and check
  paseka-backup plan     what a backup would do, without running anything
  paseka-backup init     the password file and the replicas' age key when they
                         are absent, and each missing repository
  paseka-backup litestream-config
                         the Litestream config of the replicated databases, its
                         keys only as ${LITESTREAM_...} references
  paseka-backup replicate
                         litestream replicate of the replicated databases, each
                         in WAL mode, its keys in its environment only
  paseka-backup replica-restore DB OUTPUT [TIME]
                         litestream restore of the replicated DB into the absent
                         OUTPUT at the RFC 3339 TIME, by default the latest
                         position, then integrity_check of OUTPUT
  paseka-backup replica-watch
                         the lag of each replica and the replicate unit's state;
                         the second bad check in a row exits 1, once per episode
  paseka-backup replica-check
                         each replica's latest position restored under the cache
                         directory, checked by size and removed, after the spool lock
  paseka-backup r2-bucket BUCKET
                         the R2 target of the stash goes on in BUCKET, such as the
                         one of the host this one replaces
  paseka-backup snapshots [REPO]
                         restic snapshots of REPO, by default the first repository
  paseka-backup restore REPO TARGET [SNAPSHOT]
                         SNAPSHOT, by default the latest nightly one of the host,
                         into the absent or empty TARGET, each database copy moved
                         to its source path under TARGET and checked
  paseka-backup restore-test REPO PATH DEST
                         the absolute file PATH alone from the latest snapshot into
                         the absent or empty DEST, compared with the live PATH by sha256

Config: $XDG_CONFIG_HOME/paseka/backup.toml and the module manifests
$XDG_CONFIG_HOME/paseka/backup.d/*.toml. Exit 1: a config error, a missing
required state or a failed step, one stderr line each; exit 2: usage.
";

fn main() -> ExitCode {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let words: Vec<&str> = args.iter().map(String::as_str).collect();
    let mut stdout = std::io::stdout().lock();
    match words.as_slice() {
        ["-h" | "--help" | "help"] => ExitCode::from(print(&mut stdout, HELP)),
        ["-V" | "--version"] => ExitCode::from(print(
            &mut stdout,
            &format!("paseka-backup {}\n", paseka_contracts::BUILD_VERSION),
        )),
        ["plan"] => run(|config, dirs| {
            let plan = plan::plan(config, dirs);
            let mut text = plan.lines.join("\n");
            text.push('\n');
            let written = print(&mut stdout, &text);
            for line in &plan.failures {
                eprintln!("{line}");
            }
            written.max(u8::from(!plan.failures.is_empty()))
        }),
        ["backup"] => run(|config, dirs| match Day::today() {
            Ok(today) => run::backup(config, dirs, &parent_env(), today, &mut stdout),
            Err(line) => {
                eprintln!("{line}");
                1
            }
        }),
        ["litestream-config"] => run(|config, _| match replicate::litestream_config(config) {
            Ok(text) => print(&mut stdout, &text),
            Err(line) => {
                eprintln!("{line}");
                1
            }
        }),
        ["replicate"] => {
            run(|config, dirs| litestream::replicate(config, dirs, &parent_env(), &mut stdout))
        }
        ["replica-restore", db, output, time @ ..] if time.len() <= 1 => run(|config, dirs| {
            litestream::replica_restore(
                config,
                dirs,
                &parent_env(),
                Path::new(db),
                Path::new(output),
                time.first().copied(),
                &mut stdout,
            )
        }),
        ["replica-watch"] => {
            run(|config, dirs| replica::replica_watch(config, dirs, &parent_env(), &mut stdout))
        }
        ["replica-check"] => {
            run(|config, dirs| replica::replica_check(config, dirs, &parent_env(), &mut stdout))
        }
        ["r2-bucket", name] => run(|_, dirs| bucket::set(dirs, name, &mut stdout)),
        ["init"] => run(|config, dirs| init::init(config, dirs, &parent_env(), &mut stdout)),
        ["snapshots", repo @ ..] if repo.len() <= 1 => run(|config, dirs| {
            restore::snapshots(
                config,
                dirs,
                &parent_env(),
                repo.first().copied(),
                &mut stdout,
            )
        }),
        ["restore", repo, target, snapshot @ ..] if snapshot.len() <= 1 => run(|config, dirs| {
            restore::restore(
                config,
                dirs,
                &parent_env(),
                repo,
                Path::new(target),
                snapshot.first().copied(),
                &mut stdout,
            )
        }),
        ["restore-test", repo, path, dest] => run(|config, dirs| {
            restore::restore_test(
                config,
                dirs,
                &parent_env(),
                repo,
                Path::new(path),
                Path::new(dest),
                &mut stdout,
            )
        }),
        _ => {
            eprint!("{HELP}");
            ExitCode::from(2)
        }
    }
}

/// `command` on the checked configuration and the directories it was read against, or exit 1
/// with the config's one line.
fn run(command: impl FnOnce(&config::Config, &Dirs) -> u8) -> ExitCode {
    match load() {
        Ok((config, dirs)) => ExitCode::from(command(&config, &dirs)),
        Err(line) => {
            eprintln!("paseka-backup: config: {line}");
            ExitCode::from(1)
        }
    }
}

/// Writes `text` to stdout: 0, or 1 with one stderr line when the write fails.
fn print(stdout: &mut impl Write, text: &str) -> u8 {
    match stdout
        .write_all(text.as_bytes())
        .and_then(|()| stdout.flush())
    {
        Ok(()) => 0,
        Err(e) => {
            eprintln!("{}", paseka_backup::unwritten(&e));
            1
        }
    }
}

fn parent_env() -> Vec<(OsString, OsString)> {
    std::env::vars_os().collect()
}

/// The checked configuration and the directories it was read against.
fn load() -> Result<(config::Config, Dirs), String> {
    let dirs = Dirs::from_env(|name| std::env::var_os(name))?;
    config::refuse_backup_env(&dirs)?;
    let config = config::load(&dirs).map_err(|e| e.to_string())?;
    Ok((config, dirs))
}
