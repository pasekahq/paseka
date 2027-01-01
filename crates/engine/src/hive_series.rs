//! The hive series that runs a program of this package (ADR-0189 section 11, ADR-0204 section 2):
//! made and stopped through the hive's CLI, and kept in a state file of the program.

use std::ffi::OsString;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::time::{Duration, Instant};

use serde_json::Value;

use crate::child;
use crate::config::{Config, Setting};

/// The hive's CLI, split on white space; its first word is an absolute path.
pub const HIVE_COMMAND: Setting = Setting {
    key: "hive_mcp.hive_command",
    env: "PASEKA_HIVE_MCP_HIVE_COMMAND",
};
/// The hive's config file the CLI reads.
pub const HIVE_CONFIG: Setting = Setting {
    key: "hive_mcp.hive_config",
    env: "PASEKA_HIVE_MCP_HIVE_CONFIG",
};
/// Variables of the environment the hive's CLI keeps; everything else is cleared.
const KEPT_ENV: [&str; 4] = ["PATH", "HOME", "LANG", "XDG_RUNTIME_DIR"];
/// The longest one run of the hive's CLI may take before it is killed.
const CLI_TIMEOUT: Duration = Duration::from_secs(60);

/// The flags of a program that has a series.
#[derive(Debug, Default)]
pub struct Flags {
    /// The path of `--config`.
    pub config: Option<PathBuf>,
    /// The expression of `--cron`.
    pub cron: Option<String>,
}

impl Flags {
    /// The flags `args`, each at most once and `--cron` only when `takes_cron`; none for a usage
    /// error.
    pub fn read(args: &[OsString], takes_cron: bool) -> Option<Self> {
        let mut flags = Self::default();
        let mut rest = args;
        while let [flag, value, tail @ ..] = rest {
            match flag.to_str()? {
                "--config" if flags.config.is_none() => flags.config = Some(PathBuf::from(value)),
                "--cron" if takes_cron && flags.cron.is_none() => {
                    flags.cron = Some(value.to_str()?.to_owned());
                }
                _ => return None,
            }
            rest = tail;
        }
        rest.is_empty().then_some(flags)
    }
}

/// The hive's CLI as `hive_mcp.hive_command` and `hive_mcp.hive_config` name it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct HiveCli {
    /// The command split on white space.
    pub argv: Vec<String>,
    /// The hive's config file, given to the CLI as `HIVE_CONFIG`.
    pub config: PathBuf,
}

impl HiveCli {
    /// The hive's CLI of `config`.
    ///
    /// # Errors
    /// Either setting is unset or invalid, or the command does not start with an absolute path.
    pub fn read(config: &Config, env: &dyn Fn(&str) -> Option<OsString>) -> Result<Self, String> {
        let command = config
            .text(HIVE_COMMAND, env)
            .map_err(|e| e.to_string())?
            .ok_or_else(|| {
                format!(
                    "{} is unset: the run's series needs the hive",
                    HIVE_COMMAND.key
                )
            })?;
        let argv: Vec<String> = command.split_whitespace().map(str::to_owned).collect();
        if !argv.first().is_some_and(|p| p.starts_with('/')) {
            return Err(format!(
                "{} must start with an absolute path",
                HIVE_COMMAND.key
            ));
        }
        let config = config.path(HIVE_CONFIG, env).map_err(|e| e.to_string())?;
        Ok(Self { argv, config })
    }

    /// Runs the CLI with `args` (argv, never a shell, a cleared environment, at most
    /// [`CLI_TIMEOUT`]) and answers its stdout.
    fn run(&self, args: &[String]) -> Result<String, String> {
        let verb = args.first().map_or("", String::as_str);
        let (program, rest) = self
            .argv
            .split_first()
            .ok_or_else(|| format!("{} is empty", HIVE_COMMAND.key))?;
        let mut command = Command::new(program);
        command
            .args(rest)
            .args(args)
            .env_clear()
            .env("HIVE_CONFIG", &self.config);
        for key in KEPT_ENV {
            if let Some(value) = std::env::var_os(key) {
                command.env(key, value);
            }
        }
        let ended = child::run(&mut command, Vec::new(), Instant::now() + CLI_TIMEOUT)
            .map_err(|e| format!("the hive's CLI {verb}: {e}"))?
            .ok_or_else(|| {
                let secs = CLI_TIMEOUT.as_secs();
                format!("the hive's CLI {verb} ran over {secs} s")
            })?;
        if ended.status.success() {
            return Ok(ended.stdout);
        }
        Err(format!("the hive's CLI {verb} {}", ended.failure()))
    }
}

/// What a program keeps of its series.
#[derive(Debug, Clone, Default)]
pub(crate) struct Registered {
    /// The card id of the series.
    pub(crate) card: Option<String>,
    /// How many series were stopped; it names the next series' idempotency key.
    pub(crate) stopped: u64,
    /// The schedule of the series, none when it was kept without one.
    pub(crate) cron: Option<String>,
}

impl Registered {
    /// The series in the members `series`, `stopped` and `cron` of `state`, the JSON of the file
    /// at `path`.
    pub(crate) fn read(state: &Value, path: &Path) -> Result<Self, String> {
        let card = match state.get("series") {
            None | Some(Value::Null) => None,
            Some(Value::String(card)) => Some(card.clone()),
            Some(_) => return Err(format!("{}: series is not a card id", path.display())),
        };
        let stopped = state
            .get("stopped")
            .and_then(Value::as_u64)
            .ok_or_else(|| format!("{}: stopped is not a count", path.display()))?;
        Ok(Self {
            card,
            stopped,
            cron: state.get("cron").and_then(Value::as_str).map(str::to_owned),
        })
    }
}

/// The state file that keeps the series of a program.
pub(crate) trait Keeper {
    /// The series the file holds; the default without a file.
    fn load(&self) -> Result<Registered, String>;
    /// Replaces the series in the file and leaves the rest of it.
    fn keep(&self, registered: &Registered) -> Result<(), String>;
}

/// The card of a program's series.
#[derive(Debug)]
pub(crate) struct Series {
    /// The actor that makes and stops it, which also begins its idempotency key.
    pub(crate) actor: &'static str,
    pub(crate) title: &'static str,
    pub(crate) goal: &'static str,
    pub(crate) source: &'static str,
    /// Seconds the hive lets one run take.
    pub(crate) script_timeout: u64,
}

impl Series {
    /// The hive's series that runs `script` without an argument on `cron`, made through `cli`
    /// unless `keeper` holds one on that schedule; its card id. One on another schedule is stopped
    /// first and replaced. The idempotency key names the series stopped before, so a repeated
    /// `create` after a lost store answers the same card.
    pub(crate) fn register(
        &self,
        cli: &HiveCli,
        keeper: &dyn Keeper,
        script: &Path,
        cron: &str,
    ) -> Result<String, String> {
        let mut registered = keeper.load()?;
        if let Some(card) = &registered.card {
            if registered.cron.as_deref() == Some(cron) {
                return Ok(card.clone());
            }
            self.unregister(cli, keeper)?;
            registered = keeper.load()?;
        }
        let args = [
            "create".to_owned(),
            format!("--title={}", self.title),
            format!("--goal={}", self.goal),
            "--step=1".to_owned(),
            format!("--source={}", self.source),
            format!("--created-by={}", self.actor),
            "--kind=series_run".to_owned(),
            format!("--cron={cron}"),
            format!("--script={}", script.display()),
            format!("--script-timeout={}", self.script_timeout),
            "--deliver=local".to_owned(),
            format!("--idem={}:run:{}", self.actor, registered.stopped),
            "--json".to_owned(),
        ];
        let out = cli.run(&args)?;
        let card = serde_json::from_slice::<Value>(out.trim().as_bytes())
            .ok()
            .and_then(|answer| answer.get("id")?.as_str().map(str::to_owned))
            .filter(|id| !id.is_empty())
            .ok_or_else(|| "the hive's CLI create answered no card id".to_owned())?;
        registered.card = Some(card.clone());
        registered.cron = Some(cron.to_owned());
        keeper.keep(&registered)?;
        Ok(card)
    }

    /// Stops the series `keeper` holds through `cli` and forgets it; the stopped card, none when
    /// no series is kept. A card the hive does not know counts as stopped.
    pub(crate) fn unregister(
        &self,
        cli: &HiveCli,
        keeper: &dyn Keeper,
    ) -> Result<Option<String>, String> {
        let mut registered = keeper.load()?;
        let Some(card) = registered.card.take() else {
            return Ok(None);
        };
        let stop = [
            "stop".to_owned(),
            card.clone(),
            format!("--by={}", self.actor),
        ];
        match cli.run(&stop) {
            Ok(_) => {}
            Err(e) if e.contains("unknown card") => {}
            Err(e) => return Err(e),
        }
        registered.stopped += 1;
        registered.cron = None;
        keeper.keep(&registered)?;
        Ok(Some(card))
    }
}
