//! `paseka-backup`: one backup of paseka's modules over restic (ADR-0118).

use std::ffi::OsString;
use std::io::Write;
use std::process::ExitCode;

use paseka_backup::day::Day;
use paseka_backup::{Dirs, config, init, plan, run};

const HELP: &str = "\
paseka-backup: one backup of paseka's modules over restic.

  paseka-backup backup   the run: the copies of the databases into the spool,
                         then restic backup into each repository, forget and check
  paseka-backup plan     what a backup would do, without running anything
  paseka-backup init     the password file when it is absent and each missing
                         repository

Config: $XDG_CONFIG_HOME/paseka/backup.toml and the module manifests
$XDG_CONFIG_HOME/paseka/backup.d/*.toml. Exit 1: a config error, a missing
required state or a failed step, one stderr line each; exit 2: usage.
";

fn main() -> ExitCode {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let words: Vec<&str> = args.iter().map(String::as_str).collect();
    let mut stdout = std::io::stdout().lock();
    match words.as_slice() {
        ["-h" | "--help" | "help"] => {
            let _ = stdout.write_all(HELP.as_bytes());
            ExitCode::SUCCESS
        }
        ["-V" | "--version"] => {
            let _ = writeln!(stdout, "paseka-backup {}", paseka_contracts::BUILD_VERSION);
            ExitCode::SUCCESS
        }
        ["plan"] => run(|config, dirs| {
            let plan = plan::plan(config, dirs);
            for line in &plan.lines {
                let _ = writeln!(stdout, "{line}");
            }
            let _ = stdout.flush();
            for line in &plan.missing {
                eprintln!("{line}");
            }
            u8::from(!plan.missing.is_empty())
        }),
        ["backup"] => run(|config, dirs| match Day::today() {
            Ok(today) => run::backup(config, dirs, &parent_env(), today, &mut stdout),
            Err(line) => {
                eprintln!("{line}");
                1
            }
        }),
        ["init"] => run(|config, dirs| init::init(config, dirs, &parent_env(), &mut stdout)),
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
