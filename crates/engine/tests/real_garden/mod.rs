//! The `paseka-garden` daemon of this build for the engine's tests, and what a test needs to tell
//! a fact only the assistant concluded. A test crate uses it with
//! `mod fake_gateway; mod real_garden;`.

#![allow(dead_code, reason = "each test crate uses its own part of the module")]

use std::fs;
use std::io::{BufRead, BufReader, Write};
use std::os::unix::fs::OpenOptionsExt;
use std::path::PathBuf;
use std::process::{Child, Command, Stdio};

use paseka_engine::garden::Client;
use paseka_engine::night::client;
use paseka_engine::policy::Origin;
use paseka_engine::prompt::garden::recall;
use paseka_engine::tools::{Context, GardenPropose, GardenSearch, Interrupt, Registry};
use paseka_engine::wire::c7;
use serde_json::{Value, json};

use crate::fake_gateway::Scratch;

/// The words that mark a fact only the assistant concluded.
pub(crate) const MARK: &str = "the assistant's own conclusion, not confirmed by the owner";

/// The statements of a fact `first` stated by a source of that kind: the observations of the owner,
/// of agents, of others and of unknown sources.
pub(crate) fn statements(first: c7::SourceKind, counts: [u64; 4]) -> c7::FactStatements {
    let [owner, agents, other, unknown] = counts;
    c7::FactStatements {
        first: Some(first),
        owner,
        agents,
        other,
        unknown,
    }
}

/// `fact` as an agent stated it first, with the observations of [`statements`].
pub(crate) fn concluded(fact: c7::Fact, counts: [u64; 4]) -> c7::Fact {
    c7::Fact {
        source_kind: Some(c7::SourceKind::Agent),
        statements: Some(statements(c7::SourceKind::Agent, counts)),
        ..fact
    }
}

/// The `paseka-garden` binary of this build: in the target directory that holds this test.
fn garden_binary() -> PathBuf {
    let exe = std::env::current_exe().unwrap();
    exe.ancestors()
        .map(|dir| dir.join("paseka-garden"))
        .find(|path| path.is_file())
        .unwrap_or_else(|| {
            panic!(
                "no paseka-garden above {}; build the workspace (cargo test --workspace)",
                exe.display()
            )
        })
}

/// `paseka-garden serve` on a fresh store in a scratch directory, killed on drop.
pub(crate) struct Garden(Child);

impl Garden {
    /// Started in `dir` with the tables `tables` in its config, each ending with a blank line.
    pub(crate) fn start(dir: &Scratch, tables: &str) -> Self {
        let key = dir.path("producer.key");
        fs::OpenOptions::new()
            .write(true)
            .create_new(true)
            .mode(0o600)
            .open(&key)
            .unwrap()
            .write_all(&[0x5a; 32])
            .unwrap();
        let config = dir.path("garden.toml");
        fs::write(
            &config,
            format!(
                "[garden]\nstore = \"{}\"\nsocket = \"{}\"\nproducer_key_file = \"{}\"\n\n\
                 {tables}[inbox]\nsocket = \"{}\"\n",
                dir.path("garden.sqlite3").display(),
                dir.path("garden.sock").display(),
                key.display(),
                dir.path("inbox.sock").display(),
            ),
        )
        .unwrap();
        let mut child = Command::new(garden_binary())
            .args(["serve", "--config"])
            .arg(&config)
            .stdout(Stdio::piped())
            .stderr(Stdio::null())
            .spawn()
            .unwrap();
        let mut line = String::new();
        BufReader::new(child.stdout.take().unwrap())
            .read_line(&mut line)
            .unwrap();
        assert!(line.starts_with("paseka-garden ready /"), "{line:?}");
        Self(child)
    }
}

/// Hands `record` of the garden in `dir` to the night's path: the edge accepts its fact, and the
/// judge finds that it supersedes the fact `old`, or gives no verdict; the id of the new fact.
pub(crate) fn processed(dir: &Scratch, record: &str, old: Option<&str>) -> String {
    let night = client::Garden::new(dir.path("garden.sock"));
    let decided = night
        .seedbed_done(&c7::SeedbedDoneRequest {
            items: vec![c7::SeedbedDoneItem {
                r#ref: record.into(),
                candidates: None,
            }],
        })
        .unwrap();
    let fact = decided.items[0].outcomes[0].fact_id.clone().unwrap();
    // A fact with nothing to compare it with enters at the take and is not listed.
    let waiting = night
        .reconcile_take(&c7::ReconcileTakeRequest {
            limit: None,
            after: None,
            hint: None,
        })
        .unwrap()
        .items;
    if waiting.is_empty() {
        assert_eq!(old, None, "{fact} has no hint");
        return fact;
    }
    let verdicts = old.map(|hint| c7::ReconcileVerdict {
        hint: hint.into(),
        relation: c7::ReconcileRelation::Supersedes,
        note: None,
    });
    let judged = night
        .reconcile_done(&c7::ReconcileDoneRequest {
            judge: "scripted".into(),
            items: vec![c7::ReconcileJudged {
                fact_id: fact.clone(),
                verdicts: verdicts.into_iter().collect(),
            }],
            stats: None,
        })
        .unwrap();
    for outcome in &judged.items[0].outcomes {
        assert_eq!(outcome.applied, c7::ReconcileApplied::Superseded);
    }
    fact
}

/// The facts the garden in `dir` finds for `q` now, private ones included.
pub(crate) fn found_facts(dir: &Scratch, q: &str) -> Vec<c7::Fact> {
    Client::new(dir.path("garden.sock"))
        .search(&c7::SearchRequest {
            q: q.to_owned(),
            k: Some(10),
            as_of: None,
            private: Some(true),
            no_miss: Some(true),
            view: None,
        })
        .unwrap()
        .facts
}

/// The recall of an owner turn that says `prompt` over the garden in `dir`, which finds something.
pub(crate) fn recalled(dir: &Scratch, prompt: &str) -> String {
    recall(&Client::new(dir.path("garden.sock")), prompt)
        .unwrap()
        .expect("a recalled fact")
}

/// The proposals waiting in the digest of the garden in `dir`.
pub(crate) fn digested(dir: &Scratch) -> Vec<c7::ProposeRequest> {
    let store = rusqlite::Connection::open(dir.path("garden.sqlite3")).unwrap();
    let mut st = store
        .prepare("SELECT candidate FROM edge_proposal WHERE status = 'queued' ORDER BY id")
        .unwrap();
    st.query_map([], |r| r.get::<_, String>(0))
        .unwrap()
        .map(|candidate| serde_json::from_slice(candidate.unwrap().as_bytes()).unwrap())
        .collect()
}

/// An answer of stage d with `relation` between each fact that takes something back and its hint
/// worded `refuted`, and no other verdict.
pub(crate) fn verdicts_on(prompt: &str, refuted: &str, relation: &str) -> String {
    let lines: Vec<Value> = prompt
        .lines()
        .map(|l| serde_json::from_str(l).unwrap())
        .collect();
    let worded_so = |hint: &Value| {
        lines
            .iter()
            .any(|l| l["earlier"]["ref"] == *hint && l["earlier"]["text"] == refuted)
    };
    let items: Vec<Value> = lines
        .iter()
        .filter_map(|l| l.get("new"))
        .map(|new| {
            let verdicts: Vec<Value> = new["hints"]
                .as_array()
                .unwrap()
                .iter()
                .filter(|&hint| new["takes_back"] == true && worded_so(hint))
                .map(|hint| json!({"hint": hint, "relation": relation}))
                .collect();
            json!({"ref": new["ref"], "verdicts": verdicts})
        })
        .collect();
    json!({ "items": items }).to_string()
}

impl Drop for Garden {
    fn drop(&mut self) {
        let _ = self.0.kill();
        let _ = self.0.wait();
    }
}

/// The answer of `garden_propose` or `garden_search`, called as `name` with `input` in a turn of
/// the owner over the daemon started in `dir`.
pub(crate) fn owner_turn_call(dir: &Scratch, name: &str, input: Value) -> Value {
    let client = Client::new(dir.path("garden.sock"));
    let mut registry = Registry::new();
    registry
        .register(Box::new(GardenPropose::new(
            client.clone(),
            Origin::TopLevelOwner,
        )))
        .unwrap();
    registry
        .register(Box::new(GardenSearch::new(client)))
        .unwrap();
    let Value::Object(input) = input else {
        panic!("not an object: {input}")
    };
    let interrupt = Interrupt::new();
    let out = registry.execute(
        name,
        &input,
        Context {
            cwd: &dir.0,
            interrupt: &interrupt,
        },
    );
    assert!(!out.is_error, "{}", out.content);
    serde_json::from_str(&out.content).unwrap()
}
