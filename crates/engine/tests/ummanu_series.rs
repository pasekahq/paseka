//! `paseka-ummanu register` and `unregister` (ADR-0204 section 2) as the built binary with a
//! scripted hive CLI: the series they make, replace and stop, what the series' script does, and
//! what they say without an address of ummanu or without a hive.

#![allow(missing_docs, clippy::unwrap_used)]

mod fake_gateway;
mod fake_hive;
mod fake_mcp;
mod fake_ummanu;

use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;

use fake_gateway::Scratch;
use fake_hive::{recorded, scripted_hive};
use fake_ummanu::{
    Board, Exited, FakeUmmanu, TOKEN, assert_passed, assert_refused, assert_says, run_to_end,
    save_token, tables,
};
use paseka_engine::ummanu_run;

const BIN: &str = env!("CARGO_BIN_EXE_paseka-ummanu");
/// An address of ummanu where `register` never connects.
const URL: &str = "http://127.0.0.1:9/mcp";

/// A scratch directory with a scripted hive CLI and the config of an engine.
struct World {
    dir: Scratch,
    /// The `[hive_mcp]` table of the scripted CLI.
    hive: String,
    calls: PathBuf,
}

impl World {
    fn new() -> Self {
        let dir = Scratch::new();
        let (cli, calls) = scripted_hive(&dir);
        let hive = hive_table(&cli.argv[0], &cli.config);
        Self { dir, hive, calls }
    }

    /// Writes a config with ummanu at `url`, none when the integration is off, and the table
    /// `hive`.
    fn configure(&self, url: Option<&str>, hive: &str) {
        let engine = format!(
            "[engine]\njournal = \"{}\"\nc6_socket = \"{}\"\n",
            self.dir.path("journal.sqlite3").display(),
            self.dir.path("c6.sock").display()
        );
        let ummanu = url.map_or_else(String::new, |url| tables(&self.dir, url));
        fs::write(self.config(), format!("{engine}{ummanu}{hive}")).unwrap();
    }

    fn config(&self) -> PathBuf {
        self.dir.path("paseka.toml")
    }

    /// The exit status, stdout and stderr of the binary with `args` and the config.
    fn run(&self, args: &[&str]) -> Exited {
        run_to_end(
            Command::new(BIN)
                .env_clear()
                .args(args)
                .arg("--config")
                .arg(self.config()),
        )
    }

    /// The stdout of the binary with `args`, which has to pass.
    fn passed(&self, args: &[&str]) -> String {
        assert_passed(self.run(args))
    }

    /// The one line on stderr of the binary with `args`, which has to exit 2.
    fn refused(&self, args: &[&str]) -> String {
        assert_refused(self.run(args), 2)
    }

    /// The arguments of each call of the hive's CLI so far.
    fn calls(&self) -> Vec<Vec<String>> {
        recorded(&self.calls).0
    }
}

/// The `[hive_mcp]` table of a CLI `command` with the hive's config at `config`.
fn hive_table(command: &str, config: &Path) -> String {
    format!(
        "[hive_mcp]\nhive_command = \"{command}\"\nhive_config = \"{}\"\n",
        config.display()
    )
}

/// The value of the flag `name` in `args`.
fn flag<'a>(args: &'a [String], name: &str) -> &'a str {
    args.iter()
        .find_map(|arg| arg.strip_prefix(name)?.strip_prefix('='))
        .unwrap()
}

#[test]
fn register_makes_one_series_every_ten_minutes_whose_script_is_a_run() {
    let ummanu = FakeUmmanu::start(Board::default());
    let world = World::new();
    world.configure(Some(&ummanu.server.url()), &world.hive);
    save_token(&world.dir, TOKEN);

    let line = world.passed(&["register"]);
    assert_says(&line, &["the hive's series card-1"]);
    assert_eq!(world.passed(&["register"]), line);

    let calls = world.calls();
    assert_eq!(calls.len(), 1, "{calls:?}");
    assert_eq!(calls[0][0], "create");
    for (name, value) in [
        ("--kind", "series_run"),
        ("--cron", "*/10 * * * *"),
        ("--deliver", "local"),
        ("--created-by", "paseka-ummanu"),
        ("--idem", "paseka-ummanu:run:0"),
    ] {
        assert_eq!(flag(&calls[0], name), value);
    }
    let goal = flag(&calls[0], "--goal");
    assert_says(
        goal,
        &[
            "work on the questions",
            "owner's questions",
            "end of sprints",
        ],
    );

    // The hive starts a script without arguments.
    let stdout = assert_passed(run_to_end(
        Command::new(flag(&calls[0], "--script"))
            .env_clear()
            .env("PASEKA_CONFIG", world.config()),
    ));
    assert_says(&stdout, &["questions for the assistant 0"]);
}

#[test]
fn another_schedule_replaces_the_series_and_leaves_the_state_of_a_run_alone() {
    let world = World::new();
    world.configure(Some(URL), &world.hive);
    let state = world.dir.path(ummanu_run::FILE);
    fs::write(&state, "a run writes this").unwrap();
    world.passed(&["register"]);

    let hourly = ["register", "--cron", "0 * * * *"];
    let line = world.passed(&hourly);

    assert_says(&line, &["the hive's series card-2"]);
    assert_eq!(world.passed(&hourly), line);
    let calls = world.calls();
    assert_eq!(calls.len(), 3, "{calls:?}");
    assert_eq!(calls[1], ["stop", "card-1", "--by=paseka-ummanu"]);
    assert_eq!(flag(&calls[2], "--cron"), "0 * * * *");
    assert_eq!(flag(&calls[2], "--idem"), "paseka-ummanu:run:1");
    assert_eq!(fs::read_to_string(&state).unwrap(), "a run writes this");
}

#[test]
fn register_without_an_address_stops_a_kept_series_and_else_prints_nothing() {
    let world = World::new();
    world.configure(Some(URL), &world.hive);
    world.passed(&["register"]);

    world.configure(None, &world.hive);
    let line = world.passed(&["register"]);

    assert_says(&line, &["integration is off", "stopped", "card-1"]);
    assert_eq!(world.calls()[1], ["stop", "card-1", "--by=paseka-ummanu"]);
    world.configure(None, "");
    assert_eq!(world.passed(&["register"]), "");
    fs::write(world.config(), "[stash]\n").unwrap();
    assert_eq!(world.passed(&["register"]), "");
    assert_eq!(world.calls().len(), 2);
}

#[test]
fn without_a_usable_hive_register_names_the_setting() {
    let world = World::new();
    let config = world.dir.path("hive.toml");
    let absent = world.dir.path("absent");
    let (only_command, _) = world.hive.split_once("hive_config").unwrap();
    for (hive, setting) in [
        (String::new(), "hive_mcp.hive_command"),
        (hive_table("hive", &config), "hive_mcp.hive_command"),
        (
            hive_table(absent.to_str().unwrap(), &config),
            "hive_mcp.hive_command",
        ),
        (only_command.to_owned(), "hive_mcp.hive_config"),
    ] {
        world.configure(Some(URL), &hive);
        assert_says(&world.refused(&["register"]), &[setting]);
    }
}

#[test]
fn unregister_stops_the_series_and_says_when_there_is_none() {
    let world = World::new();
    world.configure(Some(URL), &world.hive);
    assert_says(&world.passed(&["unregister"]), &["has no series"]);
    world.passed(&["register"]);

    let line = world.passed(&["unregister"]);

    assert_says(&line, &["stopped", "card-1"]);
    assert_eq!(world.calls()[1], ["stop", "card-1", "--by=paseka-ummanu"]);
    assert_says(&world.passed(&["unregister"]), &["has no series"]);
    assert_eq!(world.calls().len(), 2);
}
