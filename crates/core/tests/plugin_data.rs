//! The core data types through the plugin host (ADR-0160 sections 1 to 3, ADR-0167 sections 5
//! and 8), with fixture packages run by the scripted `paseka-plugin-fake`: the connector `watch`
//! writes `workout` and `steps_day`, the plugin `moves` reads both with no `[[uses]]` and no
//! `[[on]]`, and `rogue` sends `data.workout` without writing it. Fictional data only.

#![allow(missing_docs, clippy::unwrap_used)]

mod common;

use std::fs;
use std::path::{Path, PathBuf};

use common::Scratch;
use paseka_contracts::generated::c12::{DataType, Face};
use paseka_core::plugins::host::now;
use paseka_core::plugins::{Host, Settings};
use serde_json::{Map, Value, json};

fn head(name: &str, class: &str) -> String {
    format!(
        "name = \"{name}\"\nversion = \"0.1.0\"\ncontract = \"0.2.0\"\nclass = \"{class}\"\n\
         default_enabled = false\ntitle_en = \"{name}\"\nsummary_en = \"A test package.\"\n\
         program = \"paseka-plugin-fake\"\n"
    )
}

fn tool(name: &str, kind: &str) -> String {
    format!(
        "\n[[tool]]\nname = \"{name}\"\nkind = \"{kind}\"\nfaces = [\"client\"]\n\
         description_en = \"A tool.\"\ninput = \"schema/tools.json#/any\"\n"
    )
}

fn writes(ty: &str, replay: &str) -> String {
    format!("\n[[writes]]\ntype = \"{ty}\"\nreplay = \"{replay}\"\n")
}

fn reads(ty: &str, tool: &str) -> String {
    format!("\n[[reads]]\ntype = \"{ty}\"\ntool = \"{tool}\"\n")
}

/// The writer of both types; its replay keeps its request.
fn watch() -> String {
    head("watch", "connector")
        + &tool("fake_data", "write")
        + &tool("fake_keep", "write")
        + &writes("steps_day", "fake_keep")
        + &writes("workout", "fake_keep")
}

/// The reader of both types; its tool keeps each event.
fn moves() -> String {
    head("moves", "product")
        + &tool("fake_keep", "write")
        + &reads("workout", "fake_keep")
        + &reads("steps_day", "fake_keep")
}

fn write_package(dir: &Path, name: &str, toml: &str) {
    let package = dir.join(name);
    fs::create_dir_all(package.join("schema")).unwrap();
    fs::write(package.join("plugin.toml"), toml).unwrap();
    fs::write(
        package.join("schema/tools.json"),
        r#"{"any": {"type": "object"}}"#,
    )
    .unwrap();
}

/// A host over the packages `(name, plugin.toml)` in a scratch install.
fn host(scratch: &Scratch, packages: &[(&str, String)]) -> Host {
    let root = &scratch.0;
    let dir = root.join("plugins");
    for (name, toml) in packages {
        write_package(&dir, name, toml);
    }
    let fake = PathBuf::from(env!("CARGO_BIN_EXE_paseka-plugin-fake"));
    let settings = Settings {
        dir,
        state: root.join("state"),
        socket: root.join("plugins.sock"),
        listen: "127.0.0.1:0".parse().unwrap(),
        env_file: root.join("state/mcp.env"),
        skills_dir: None,
        timezone: None,
        day_start: 0,
        lang: "en",
        launcher: PathBuf::from(env!("CARGO_BIN_EXE_paseka-plugins")),
        config: root.join("paseka.toml"),
        bin_dir: fake.parent().unwrap().to_path_buf(),
        hive: None,
        inbox: None,
        stash: None,
    };
    Host::open(settings).unwrap()
}

/// The lines `fake_keep` kept in `plugin`'s store.
fn kept(scratch: &Scratch, plugin: &str) -> Vec<Value> {
    match fs::read_to_string(scratch.0.join("state").join(plugin).join("kept")) {
        Ok(text) => text
            .lines()
            .map(|l| serde_json::from_str(l).unwrap())
            .collect(),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Vec::new(),
        Err(e) => panic!("{e}"),
    }
}

fn run(id: &str) -> Value {
    json!({
        "source_ref": format!("watch:activity:{id}"), "sport": "trail_running",
        "source_type": "trail_running", "title": "Morning loop",
        "start": "2026-01-14T07:05:00+03:00", "start_local": "2026-01-14 07:05",
        "day": "2026-01-14", "duration_s": 3120, "distance_m": 8240
    })
}

fn steps(day: &str) -> Value {
    json!({"source_ref": format!("watch:steps:{day}"), "day": day, "steps": 8412})
}

/// `plugin` answers `fake_data` with `events`.
fn send(host: &Host, plugin: &str, events: &Value) {
    let mut args = Map::new();
    args.insert("events".to_owned(), events.clone());
    host.call(plugin, "fake_data", args, Face::Client, "en")
        .unwrap();
}

fn audit(host: &Host, plugin: &str) -> Vec<String> {
    host.audit_lines(plugin)
        .into_iter()
        .map(|(_, what)| what)
        .collect()
}

#[test]
fn a_writers_records_reach_its_reader_with_no_uses_and_again_on_a_resend() {
    let scratch = Scratch::new();
    let host = host(&scratch, &[("watch", watch()), ("moves", moves())]);
    host.enable("watch", "en").unwrap();
    host.enable("moves", "en").unwrap();
    let batch = json!([
        {"name": "data.workout", "day": "2026-01-14", "payload": {"records": [run("1"), run("2")]}},
        {"name": "data.steps_day", "payload": {"records": [steps("2026-01-14")]}}
    ]);
    send(&host, "watch", &batch);
    assert_eq!(host.deliver_due(now() + 1), 2);
    let taken = kept(&scratch, "moves");
    assert_eq!(taken.len(), 2, "{taken:?}");
    assert_eq!(taken[0]["face"], json!("host"));
    assert_eq!(taken[0]["event"]["name"], json!("data.workout"));
    assert_eq!(taken[0]["event"]["emitter"], json!("watch"));
    assert_eq!(taken[0]["event"]["day"], json!("2026-01-14"));
    assert_eq!(
        taken[0]["event"]["payload"],
        json!({"records": [run("1"), run("2")]})
    );
    assert_eq!(taken[1]["event"]["name"], json!("data.steps_day"));
    assert_eq!(
        taken[1]["event"]["payload"],
        json!({"records": [steps("2026-01-14")]})
    );
    // The same record again is a new delivery: the reader's idempotency is its own.
    send(
        &host,
        "watch",
        &json!([{"name": "data.workout", "payload": {"records": [run("1")]}}]),
    );
    assert_eq!(host.deliver_due(now() + 1), 1);
    let taken = kept(&scratch, "moves");
    assert_eq!(taken.len(), 3);
    assert_eq!(taken[2]["event"]["payload"], json!({"records": [run("1")]}));
    assert_ne!(taken[2]["event"]["id"], taken[0]["event"]["id"]);
    // Off, the reader gets nothing.
    host.disable("moves", "en").unwrap();
    send(
        &host,
        "watch",
        &json!([{"name": "data.workout", "payload": {"records": [run("3")]}}]),
    );
    assert_eq!(host.deliver_due(now() + 1), 0);
    assert_eq!(kept(&scratch, "moves").len(), 3);
}

#[test]
fn a_data_event_of_a_package_that_does_not_write_its_type_is_dropped() {
    let scratch = Scratch::new();
    let rogue = head("rogue", "product") + &tool("fake_data", "write");
    let host = host(
        &scratch,
        &[("watch", watch()), ("moves", moves()), ("rogue", rogue)],
    );
    for name in ["watch", "moves", "rogue"] {
        host.enable(name, "en").unwrap();
    }
    let rogue_run = json!({"name": "data.workout", "payload": {"records": [
        {"source_ref": "rogue:activity:1", "sport": "running", "source_type": "running",
         "start": "2026-01-14T07:05:00Z", "start_local": "2026-01-14 07:05",
         "day": "2026-01-14", "duration_s": 60}
    ]}});
    send(&host, "rogue", &json!([rogue_run]));
    // A type C12 does not define is dropped the same way.
    send(
        &host,
        "watch",
        &json!([{"name": "data.sleep", "payload": {"records": [steps("2026-01-14")]}}]),
    );
    assert_eq!(host.deliver_due(now() + 1), 0);
    assert_eq!(kept(&scratch, "moves"), Vec::<Value>::new());
    assert!(
        audit(&host, "rogue")
            .contains(&"dropped event data.workout: rogue does not write workout".to_owned()),
        "{:?}",
        audit(&host, "rogue")
    );
    assert!(
        audit(&host, "watch")
            .contains(&"dropped event data.sleep: C12 defines no such data type".to_owned()),
        "{:?}",
        audit(&host, "watch")
    );
}

#[test]
fn an_invalid_record_is_dropped_by_its_source_ref_and_the_rest_is_delivered() {
    let scratch = Scratch::new();
    let host = host(&scratch, &[("watch", watch()), ("moves", moves())]);
    host.enable("watch", "en").unwrap();
    host.enable("moves", "en").unwrap();
    let mut local = run("2");
    local["start"] = json!("2026-01-14T07:05:00");
    local["title"] = json!("Private words");
    let mut nameless = run("3");
    nameless.as_object_mut().unwrap().remove("source_ref");
    let records = json!([run("1"), local, nameless, run("4")]);
    send(
        &host,
        "watch",
        &json!([{"name": "data.workout", "payload": {"records": records}}]),
    );
    assert_eq!(host.deliver_due(now() + 1), 1);
    let taken = kept(&scratch, "moves");
    assert_eq!(
        taken[0]["event"]["payload"],
        json!({"records": [run("1"), run("4")]})
    );
    let lines = audit(&host, "watch");
    let dropped: Vec<&String> = lines.iter().filter(|l| l.starts_with("dropped")).collect();
    assert_eq!(
        dropped,
        [
            "dropped a workout record \"watch:activity:2\" of watch: start is not RFC 3339 with its offset",
            "dropped a workout record without source_ref of watch: missing field `source_ref`",
        ],
        "{lines:?}"
    );
    assert!(!lines.iter().any(|l| l.contains("Private")));
    // A batch of 101 records is no `data.workout` payload.
    let many: Vec<Value> = (0..101).map(|i| run(&i.to_string())).collect();
    send(
        &host,
        "watch",
        &json!([{"name": "data.workout", "payload": {"records": many}}]),
    );
    assert_eq!(host.deliver_due(now() + 1), 0);
    assert!(
        audit(&host, "watch").contains(
            &"dropped event data.workout: its payload is not 1 to 100 records".to_owned()
        )
    );
}

#[test]
fn turning_a_reader_or_a_writer_on_calls_the_writers_replay() {
    let scratch = Scratch::new();
    let broken = head("broken", "connector")
        + &tool("fake_refuse", "write")
        + &writes("workout", "fake_refuse");
    let host = host(
        &scratch,
        &[("watch", watch()), ("moves", moves()), ("broken", broken)],
    );
    // No reader yet: no replay.
    host.enable("watch", "en").unwrap();
    assert_eq!(kept(&scratch, "watch"), Vec::<Value>::new());
    host.enable("broken", "en").unwrap();
    // The reader on: each enabled writer's replay per type it reads; the failing one is an audit
    // line and the reader is on.
    let entry = host.enable("moves", "en").unwrap();
    assert!(entry.enabled);
    let replays = kept(&scratch, "watch");
    let asked: Vec<(&Value, &Value)> = replays.iter().map(|r| (&r["face"], &r["args"])).collect();
    assert_eq!(
        asked,
        [
            (&json!("host"), &json!({"type": "workout"})),
            (&json!("host"), &json!({"type": "steps_day"})),
        ]
    );
    assert!(
        audit(&host, "broken")
            .contains(&"replay of workout for moves failed: the fake refuses".to_owned()),
        "{:?}",
        audit(&host, "broken")
    );
    // The writer on while its reader is: its own replay, per type it writes.
    host.disable("watch", "en").unwrap();
    host.enable("watch", "en").unwrap();
    let replays = kept(&scratch, "watch");
    let asked: Vec<&Value> = replays[2..].iter().map(|r| &r["args"]).collect();
    assert_eq!(
        asked,
        [&json!({"type": "steps_day"}), &json!({"type": "workout"})]
    );
}

fn connector() -> String {
    head("bad", "connector") + &tool("fake_keep", "read")
}

fn product() -> String {
    head("bad", "product") + &tool("fake_keep", "read")
}

/// Each `(plugin.toml, needle)` of `cases` as the package `bad` in `dir`: refused at install and
/// at enable with a line holding the needle.
fn assert_refused(host: &Host, dir: &Path, cases: &[(String, &str)]) {
    for (toml, needle) in cases {
        write_package(dir, "bad", toml);
        let refused = host.package("bad").unwrap_err();
        assert!(
            refused.message.contains(needle),
            "{needle}: {}",
            refused.message
        );
        assert!(host.enable("bad", "en").is_err());
    }
}

#[test]
fn the_host_refuses_a_connector_that_breaks_its_class() {
    let scratch = Scratch::new();
    let cases: Vec<(String, &str)> = vec![
        (
            connector() + &writes("workout", "fake_keep") + "\n[evening]\ntool = \"fake_keep\"\n",
            "a connector has no [evening]",
        ),
        (
            connector() + &writes("workout", "fake_keep") + "\n[goals]\ntool = \"fake_keep\"\n",
            "a connector has no [goals]",
        ),
        (
            connector()
                + &writes("workout", "fake_keep")
                + "\n[[uses]]\nplugin = \"moves\"\nversion = \"^0.1\"\nrequired = false\n",
            "a connector has no [[uses]]",
        ),
        (
            connector() + &writes("workout", "fake_keep") + &reads("steps_day", "fake_keep"),
            "a connector has no [[reads]]",
        ),
        (
            connector(),
            "a connector writes at least one data type in [[writes]]",
        ),
    ];
    let host = host(&scratch, &[]);
    let dir = scratch.0.join("plugins");
    assert_refused(&host, &dir, &cases);
    // A tab view in a connector.
    write_package(
        &dir,
        "bad",
        &(connector() + &writes("workout", "fake_keep")),
    );
    host.package("bad").unwrap();
    fs::create_dir_all(dir.join("bad/views")).unwrap();
    fs::write(dir.join("bad/views/web.json"), "{}").unwrap();
    let refused = host.package("bad").unwrap_err();
    assert!(
        refused
            .message
            .contains("a connector has no tab view views/web.json"),
        "{}",
        refused.message
    );
}

#[test]
fn the_host_refuses_a_package_that_breaks_the_reads_and_writes_rules() {
    let scratch = Scratch::new();
    let cases: Vec<(String, &str)> = vec![
        (
            connector() + &writes("sleep", "fake_keep"),
            "unknown variant `sleep`",
        ),
        (
            product() + &reads("sleep", "fake_keep"),
            "unknown variant `sleep`",
        ),
        (
            product() + &reads("workout", "fake_keep") + &reads("workout", "fake_keep"),
            "[[reads]] workout twice",
        ),
        (
            connector() + &writes("weight", "fake_keep") + &writes("weight", "fake_keep"),
            "[[writes]] weight twice",
        ),
        (
            connector() + &writes("workout", "fake_replay"),
            "[[writes]] workout replay fake_replay is not a tool of the plugin",
        ),
        (
            product() + &reads("weight", "fake_take"),
            "[[reads]] weight tool fake_take is not a tool of the plugin",
        ),
        (
            product() + "\n[[reads]]\ntype = \"workout\"\n",
            "[[reads]] workout names no tool: workout is a delivered type",
        ),
        (
            connector() + "\n[[writes]]\ntype = \"weight\"\n",
            "[[writes]] weight names no replay: a connector replays each type it writes",
        ),
        (
            product() + "\n[[writes]]\ntype = \"steps_day\"\n",
            "[[writes]] steps_day names no replay: steps_day is a delivered type",
        ),
        (
            product() + "\n[[on]]\nevent = \"data.workout\"\ntool = \"fake_keep\"\n",
            "[[on]] data.workout: the namespace data is the host's",
        ),
        (
            product()
                + "\n[[event]]\nname = \"data.weight\"\npayload = \"schema/tools.json#/any\"\n\
                   description_en = \"A weight.\"\n",
            "[[event]] data.weight: the namespace data is the host's",
        ),
        (
            connector() + "\n[[provides]]\ntype = \"workout\"\nreplay = \"fake_keep\"\n",
            "unknown field `provides`",
        ),
        (
            product() + "\n[[consumes]]\ntype = \"workout\"\ntool = \"fake_keep\"\n",
            "unknown field `consumes`",
        ),
    ];
    assert_refused(&host(&scratch, &[]), &scratch.0.join("plugins"), &cases);
}

#[test]
fn a_product_may_write_a_stored_type_and_read_it_without_a_tool() {
    let scratch = Scratch::new();
    let scale = head("scale", "product")
        + &tool("fake_keep", "write")
        + "\n[[reads]]\ntype = \"weight\"\n\n[[writes]]\ntype = \"weight\"\n";
    let host = host(&scratch, &[("scale", scale)]);
    let entry = host.enable("scale", "en").unwrap();
    assert_eq!(
        (entry.reads, entry.writes),
        (vec![DataType::Weight], vec![DataType::Weight])
    );
}

/// The writer `garmin` of steps, workouts and weight, and `scale`, a reader of weight alone that
/// names no tool.
#[test]
fn a_writers_run_lists_its_types_that_an_enabled_package_reads() {
    let scratch = Scratch::new();
    let garmin = head("garmin", "connector")
        + &tool("fake_context", "read")
        + &tool("fake_keep", "write")
        + &writes("steps_day", "fake_keep")
        + &writes("workout", "fake_keep")
        + &writes("weight", "fake_keep");
    let scale = head("scale", "product")
        + &tool("fake_context", "read")
        + "\n[[reads]]\ntype = \"weight\"\n";
    let host = host(&scratch, &[("garmin", garmin), ("scale", scale)]);
    let subscribed = |plugin: &str| {
        host.call(plugin, "fake_context", Map::new(), Face::Client, "en")
            .unwrap()["subscribed"]
            .clone()
    };
    host.enable("garmin", "en").unwrap();
    assert_eq!(subscribed("garmin"), json!([]));
    host.enable("scale", "en").unwrap();
    assert_eq!(subscribed("garmin"), json!(["weight"]));
    // A package that writes no type is told nothing.
    assert_eq!(subscribed("scale"), Value::Null);
    host.disable("scale", "en").unwrap();
    assert_eq!(subscribed("garmin"), json!([]));
}
