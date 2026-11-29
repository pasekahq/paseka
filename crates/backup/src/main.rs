//! `paseka-backup`: one backup of paseka's modules over restic (ADR-0118).

use std::io::Write;
use std::process::ExitCode;

use paseka_backup::{Dirs, config, plan};

const HELP: &str = "\
paseka-backup: one backup of paseka's modules over restic.

  paseka-backup plan   what a backup would do, without running anything

Config: $XDG_CONFIG_HOME/paseka/backup.toml and the module manifests
$XDG_CONFIG_HOME/paseka/backup.d/*.toml. Exit 1: a config error or a missing
required state, one stderr line each; exit 2: usage.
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
        ["plan"] => {
            let config = match load() {
                Ok(config) => config,
                Err(line) => {
                    eprintln!("paseka-backup: config: {line}");
                    return ExitCode::from(1);
                }
            };
            let plan = plan::plan(&config.0, &config.1);
            for line in &plan.lines {
                let _ = writeln!(stdout, "{line}");
            }
            let _ = stdout.flush();
            for line in &plan.missing {
                eprintln!("{line}");
            }
            if plan.missing.is_empty() {
                ExitCode::SUCCESS
            } else {
                ExitCode::from(1)
            }
        }
        _ => {
            eprint!("{HELP}");
            ExitCode::from(2)
        }
    }
}

/// The checked configuration and the directories it was read against.
fn load() -> Result<(config::Config, Dirs), String> {
    let dirs = Dirs::from_env(|name| std::env::var_os(name))?;
    config::refuse_backup_env(&dirs)?;
    let config = config::load(&dirs).map_err(|e| e.to_string())?;
    Ok((config, dirs))
}
