//! `paseka-ummanu run` as its built binary, copied beside a scripted `paseka-inbox`, between a fake
//! ummanu server, a scripted gateway and a real `serve`. A test crate uses it with
//! `mod c6_wire; mod fake_gateway; mod fake_hive; mod fake_mcp; mod fake_ummanu; mod ummanu_world;`.

#![allow(dead_code, reason = "each test crate uses its own part of the helpers")]

use std::collections::BTreeSet;
use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;

use paseka_engine::ummanu::session_key;
use paseka_engine::ummanu_run::FILE;
use serde_json::Value;

use crate::c6_wire::{self, Engine, start, status};
use crate::fake_gateway::{Answer, FakeGateway, Scratch, text_step, turns, until};
use crate::fake_hive::{executable, recorded};
use crate::fake_ummanu::{
    Board, Exited, FakeUmmanu, TOKEN, assert_passed, assert_refused, question, run_to_end,
    save_token, sprint, tables,
};

/// The built binary, beside which a real `paseka-inbox` may lie: only for a board without a
/// question for the owner.
pub(crate) const BIN: &str = env!("CARGO_BIN_EXE_paseka-ummanu");

/// A fake ummanu, a scripted gateway and the config of an engine between them, not started.
pub(crate) struct World {
    pub(crate) ummanu: FakeUmmanu,
    pub(crate) gateway: FakeGateway,
    pub(crate) dir: Scratch,
    pub(crate) config: PathBuf,
    /// A copy of [`BIN`] with a scripted `paseka-inbox` beside it, which takes every event.
    pub(crate) program: PathBuf,
}

/// A world with `questions` on the board and `script` for the gateway.
pub(crate) fn world(questions: Vec<Value>, script: Vec<Answer>) -> World {
    let ummanu = FakeUmmanu::start(Board {
        sprints: vec![sprint(4, "open")],
        questions,
        ..Board::default()
    });
    let gateway = FakeGateway::start(script);
    let dir = Scratch::new();
    save_token(&dir, TOKEN);
    let config = configured(
        &dir,
        gateway.socket(),
        &dir.path("c6.sock"),
        &ummanu.server.url(),
    );
    let bin = dir.path("bin");
    fs::create_dir(&bin).unwrap();
    let program = bin.join("paseka-ummanu");
    fs::copy(BIN, &program).unwrap();
    fs::write(dir.path("events"), "").unwrap();
    let world = World {
        ummanu,
        gateway,
        dir,
        config,
        program,
    };
    world.script_inbox("exit 0");
    world
}

/// The settings of an engine at `engine` with a garden, whose ummanu is at `url`.
pub(crate) fn configured(dir: &Scratch, gateway: &Path, engine: &Path, url: &str) -> PathBuf {
    let path = c6_wire::config(&dir.0, gateway, engine);
    let base = fs::read_to_string(&path).unwrap();
    let more = tables(dir, url);
    let garden = dir.path("garden.sock");
    fs::write(
        &path,
        format!(
            "{base}main_channel = \"telegram\"\n{more}[garden]\nsocket = \"{}\"\n",
            garden.display()
        ),
    )
    .unwrap();
    path
}

/// The exit status, stdout and stderr of a run of `program` with the config at `path`.
fn run(program: &Path, path: &Path) -> Exited {
    run_to_end(
        Command::new(program)
            .args(["run", "--config", path.to_str().unwrap()])
            .env_clear(),
    )
}

/// The one line on stdout of a run of `program` with the config at `path`, which has to pass.
#[track_caller]
pub(crate) fn passed(program: &Path, path: &Path) -> String {
    let stdout = assert_passed(run(program, path));
    assert_eq!(stdout.lines().count(), 1, "{stdout}");
    stdout
}

/// The one line, on stdout and on stderr, of a run of `program` with the config at `path`, which
/// has to exit `code`.
#[track_caller]
pub(crate) fn failed(program: &Path, path: &Path, code: i32) -> String {
    let (exited, stdout, stderr) = run(program, path);
    assert_eq!(stdout, stderr);
    assert_refused((exited, String::new(), stderr), code)
}

impl World {
    pub(crate) fn engine(&self) -> Engine {
        start(&self.dir.0, &self.config)
    }

    /// The line of a run that has to pass.
    #[track_caller]
    pub(crate) fn passed(&self) -> String {
        passed(&self.program, &self.config)
    }

    /// The line of a run that has to exit `code`.
    #[track_caller]
    pub(crate) fn failed(&self, code: i32) -> String {
        failed(&self.program, &self.config, code)
    }

    /// Runs once and waits for the end of the turn of each of `sprints`; how many turns the
    /// gateway has seen then.
    pub(crate) fn run_and_wait(&self, engine: &Engine, sprints: &[Option<&str>]) -> usize {
        self.passed();
        for sprint in sprints {
            finished(engine, &session_key(*sprint));
        }
        turns(&self.gateway).len()
    }

    /// The bytes of the state file of the turns; none without one.
    pub(crate) fn state(&self) -> Option<Vec<u8>> {
        fs::read(self.dir.path(FILE)).ok()
    }

    /// Moves every start of the state file of the turns `seconds` into the past.
    pub(crate) fn age(&self, seconds: i64) {
        self.age_file(FILE, ("questions", "last_at"), seconds);
    }

    /// Moves the time `name` of each of the `entries` of the state file `file` `seconds` into the
    /// past.
    pub(crate) fn age_file(&self, file: &str, (entries, name): (&str, &str), seconds: i64) {
        let path = self.dir.path(file);
        let mut state: Value = serde_json::from_slice(&fs::read(&path).unwrap()).unwrap();
        for entry in state[entries].as_array_mut().unwrap() {
            entry[name] = (entry[name].as_i64().unwrap() - seconds).into();
        }
        fs::write(path, state.to_string()).unwrap();
    }

    /// Changes the first question of the board.
    pub(crate) fn change(&self, name: &str, value: Value) {
        self.ummanu.board.lock().unwrap().questions[0][name] = value;
    }

    /// Changes the first sprint of the board.
    pub(crate) fn change_sprint(&self, name: &str, value: Value) {
        self.ummanu.board.lock().unwrap().sprints[0][name] = value;
    }

    /// The `paseka-inbox` beside the copy.
    pub(crate) fn inbox(&self) -> PathBuf {
        self.program.with_file_name("paseka-inbox")
    }

    /// Makes [`World::inbox`] a script that records its arguments and its stdin, then does `then`.
    pub(crate) fn script_inbox(&self, then: &str) {
        let events = self.dir.path("events");
        let body = format!(
            "#!/bin/sh\n{{ printf '%s|' \"$@\"; echo; cat; echo; }} >> '{}'\n{then}\n",
            events.display()
        );
        executable(&self.inbox(), &body);
    }

    /// The arguments of each run of the scripted inbox so far, and the event each was given.
    pub(crate) fn events(&self) -> (Vec<Vec<String>>, Vec<Value>) {
        let (arguments, events) = recorded(&self.dir.path("events"));
        let events = events
            .iter()
            .map(|event| serde_json::from_slice(event.as_bytes()).unwrap())
            .collect();
        (arguments, events)
    }

    /// How many cards the runs have read.
    pub(crate) fn cards_read(&self) -> usize {
        let seen = self.ummanu.server.seen();
        seen.iter()
            .filter(|s| s.body["params"]["name"] == "read_card")
            .count()
    }
}

/// Asserts that the payload of `event` has the fields of the contract's example of its kind.
#[track_caller]
pub(crate) fn assert_fields_of_the_contract(event: &Value) {
    let kind = event["kind"].as_str().unwrap();
    let fixture = Path::new(env!("CARGO_MANIFEST_DIR")).join(format!(
        "../../contracts/fixtures/c1/valid/root.{kind}.json"
    ));
    let fixture: Value = serde_json::from_slice(&fs::read(fixture).unwrap()).unwrap();
    let wanted: Value =
        serde_json::from_slice(fixture["payload"].as_str().unwrap().as_bytes()).unwrap();
    let fields = |payload: &Value| -> BTreeSet<String> {
        payload.as_object().unwrap().keys().cloned().collect()
    };
    assert_eq!(fields(&event["payload"]), fields(&wanted));
}

/// Waits until the session `key` has run a turn and runs none.
pub(crate) fn finished(engine: &Engine, key: &str) {
    until("the end of the session's turn", || {
        let status = status(&engine.socket, key, None);
        (!status.running && status.last_turn.is_some()).then_some(())
    });
}

/// The decision `shop-1` of the sprint `sprint:4`.
pub(crate) fn decision() -> Value {
    question("shop-1", "decision", Some("sprint:4"))
}

/// `n` answers without a tool call.
pub(crate) fn replies(n: usize) -> Vec<Answer> {
    (0..n).map(|_| text_step("Settled.")).collect()
}
