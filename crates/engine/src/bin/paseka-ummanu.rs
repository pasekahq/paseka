//! `paseka-ummanu`: the connection to ummanu, whose product owner the assistant can be (ADR-0204).
//! `check` asks ummanu's server for the products and the open sprints and prints one line: their
//! numbers on stdout, or on stderr the reason it could not and what to do. With no argument, as
//! the hive's series starts it, or with `run`, it gives the questions that wait for the owner and the
//! ends and stalls of sprints to the owner inbox, has the engine work on the questions that wait for
//! the assistant and prints one line on stdout, a failed run also on stderr, so the card's report
//! says why it failed. `register` makes that series through the hive's CLI, or stops it while the
//! integration is off, and `unregister` stops it; `--version` prints the build identity.

#![forbid(unsafe_code)]
#![cfg_attr(not(test), warn(clippy::disallowed_methods))]

use std::ffi::OsString;
use std::io::Write as _;
use std::path::{Path, PathBuf};
use std::process::ExitCode;

use paseka_engine::config::{self, Config};
use paseka_engine::hive_series::{Flags, HIVE_COMMAND, HiveCli};
use paseka_engine::ummanu::{self, Settings};
use paseka_engine::ummanu_run;

const USAGE: &str = "usage: paseka-ummanu --version | paseka-ummanu check [--config PATH] | \
paseka-ummanu [run] [--config PATH] | paseka-ummanu register [--config PATH] [--cron EXPR] | \
paseka-ummanu unregister [--config PATH]\n";
const EXIT_FAILURE: u8 = 1;
/// A usage error or a refused config.
const EXIT_USAGE: u8 = 2;

/// What the command line asks for.
enum Command {
    Version,
    Check,
    Run,
    Register(String),
    Unregister,
}

/// The exit status and the reason of a failed command.
type Failure = (u8, String);
/// What a command prints, none for nothing.
type Outcome = Result<Option<String>, Failure>;

fn main() -> ExitCode {
    let args: Vec<OsString> = std::env::args_os().skip(1).collect();
    let Some((command, path)) = parse(&args) else {
        let _ = std::io::stderr().write_all(USAGE.as_bytes());
        return ExitCode::from(EXIT_USAGE);
    };
    let config = || Config::read(path.as_deref(), &env).map_err(|e| refused(&e));
    let (verb, outcome) = match command {
        Command::Version => (
            "--version",
            Ok(Some(format!(
                "paseka-ummanu {}",
                paseka_contracts::BUILD_VERSION
            ))),
        ),
        Command::Check => ("check", config().and_then(|config| check(&config))),
        Command::Run => (
            "run",
            config().and_then(|config| run(&config, path.as_deref())),
        ),
        Command::Register(cron) => (
            "register",
            config().and_then(|config| register(&config, &cron)),
        ),
        Command::Unregister => (
            "unregister",
            config().and_then(|config| unregister(&config)),
        ),
    };
    match outcome {
        Ok(Some(line)) => {
            let written = writeln!(std::io::stdout(), "{line}");
            ExitCode::from(if written.is_ok() { 0 } else { EXIT_FAILURE })
        }
        Ok(None) => ExitCode::SUCCESS,
        Err((code, reason)) => {
            let line = format!("paseka-ummanu {verb}: {reason}");
            // The hive makes the card's report from stdout.
            if verb == "run" {
                let _ = writeln!(std::io::stdout(), "{line}");
            }
            let _ = writeln!(std::io::stderr(), "{line}");
            ExitCode::from(code)
        }
    }
}

/// The command of `args` and its `--config`; none for a usage error.
fn parse(args: &[OsString]) -> Option<(Command, Option<PathBuf>)> {
    if let [flag] = args
        && flag == "--version"
    {
        return Some((Command::Version, None));
    }
    let (verb, rest) = match args.first().and_then(|a| a.to_str()) {
        Some(verb @ ("check" | "run" | "register" | "unregister")) => (verb, &args[1..]),
        _ => ("run", args),
    };
    let flags = Flags::read(rest, verb == "register")?;
    let command = match verb {
        "check" => Command::Check,
        "register" => Command::Register(
            flags
                .cron
                .unwrap_or_else(|| ummanu_run::DEFAULT_CRON.to_owned()),
        ),
        "unregister" => Command::Unregister,
        _ => Command::Run,
    };
    Some((command, flags.config))
}

/// The variable `name` of the environment.
fn env(name: &str) -> Option<OsString> {
    std::env::var_os(name)
}

/// The exit status and the reason of a refused config.
fn refused(error: &config::Error) -> Failure {
    (EXIT_USAGE, error.to_string())
}

/// The exit status and the reason of a command that could not do its work.
fn failed(reason: String) -> Failure {
    (EXIT_FAILURE, reason)
}

fn check(config: &Config) -> Outcome {
    let settings = Settings::read(config, &env)
        .map_err(|e| refused(&e))?
        .ok_or_else(|| failed(ummanu::not_set_up()))?;
    ummanu::check(&settings).map(Some).map_err(failed)
}

/// One run with the settings of `config`, read from the file `path` of `--config`.
fn run(config: &Config, path: Option<&Path>) -> Outcome {
    let Some(settings) = ummanu_run::Settings::read(config, &env).map_err(|e| refused(&e))? else {
        return Ok(Some(
            "the ummanu integration is off: ummanu.url is unset".to_owned(),
        ));
    };
    ummanu_run::run(&settings, path).map(Some).map_err(failed)
}

/// Makes the run's series on `cron` with this binary as its script; while the integration is off it
/// stops a kept one instead.
fn register(config: &Config, cron: &str) -> Outcome {
    if Settings::read(config, &env)
        .map_err(|e| refused(&e))?
        .is_none()
    {
        // Only an engine with a journal had a place to keep a series.
        if matches!(
            config.path(config::JOURNAL, &env),
            Err(config::Error::Missing(_))
        ) {
            return Ok(None);
        }
        return Ok(stop(config)?.map(|card| {
            format!(
                "the ummanu integration is off: stopped the run over ummanu's questions, the \
                 hive's series {card}"
            )
        }));
    }
    let dir = dir(config)?;
    let cli = hive(config)?;
    let script = std::env::current_exe().map_err(|e| failed(format!("this binary: {e}")))?;
    let card = ummanu_run::register(&cli, &dir, &script, cron).map_err(failed)?;
    Ok(Some(format!(
        "the run over ummanu's questions is the hive's series {card}"
    )))
}

fn unregister(config: &Config) -> Outcome {
    Ok(Some(stop(config)?.map_or_else(
        || "the run over ummanu's questions has no series".to_owned(),
        |card| format!("stopped the run over ummanu's questions, the hive's series {card}"),
    )))
}

/// Stops the run's series; its card, none when no series is kept, which needs no hive.
fn stop(config: &Config) -> Outcome {
    let dir = dir(config)?;
    if !ummanu_run::has_series(&dir).map_err(failed)? {
        return Ok(None);
    }
    ummanu_run::unregister(&hive(config)?, &dir).map_err(failed)
}

/// The directory of `engine.journal`, which keeps the run's series.
fn dir(config: &Config) -> Result<PathBuf, Failure> {
    let journal = config
        .path(config::JOURNAL, &env)
        .map_err(|e| refused(&e))?;
    Ok(journal
        .parent()
        .map_or_else(PathBuf::new, Path::to_path_buf))
}

/// The hive's CLI of `config`, which has to be there.
fn hive(config: &Config) -> Result<HiveCli, Failure> {
    let cli = HiveCli::read(config, &env).map_err(|reason| (EXIT_USAGE, reason))?;
    if let Some(program) = cli.argv.first().filter(|path| !Path::new(path).is_file()) {
        let reason = format!("{}: there is no program {program}", HIVE_COMMAND.key);
        return Err((EXIT_USAGE, reason));
    }
    Ok(cli)
}
