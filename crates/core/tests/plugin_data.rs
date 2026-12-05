//! The core data types through the plugin host (ADR-0160 sections 1 to 3, ADR-0167 sections 5,
//! 6 and 8), with fixture packages run by the scripted `paseka-plugin-fake`: the connector `watch`
//! writes `workout` and `steps_day`, the plugin `moves` reads both with no `[[uses]]` and no
//! `[[on]]`, `rogue` sends `data.workout` without writing it, `kitchen` writes `meal` into the
//! data layer, `diary` reads it with `data_query` and `coach` with a tool. Fictional data only.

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

/// The writer of meals: `fake_keep` is its replay, `fake_call` asks the host.
fn kitchen() -> String {
    head("kitchen", "product")
        + &tool("fake_data", "write")
        + &tool("fake_keep", "write")
        + &tool("fake_call", "read")
        + &writes("meal", "fake_keep")
}

/// A reader of meals with no tool, which also reads workouts.
fn diary() -> String {
    head("diary", "product")
        + &tool("fake_call", "read")
        + &tool("fake_keep", "write")
        + "\n[[reads]]\ntype = \"meal\"\n"
        + &reads("workout", "fake_keep")
}

/// A reader of meals whose tool keeps each change event.
fn coach() -> String {
    head("coach", "product") + &tool("fake_keep", "write") + &reads("meal", "fake_keep")
}

fn meal(id: u32, at_local: &str, kcal: f64) -> Value {
    json!({
        "source_ref": format!("kitchen:meal:{id}"),
        "at": format!("{}:00+03:00", at_local.replace(' ', "T")),
        "at_local": at_local, "day": &at_local[..10],
        "energy_kcal": kcal, "protein_g": 31.5, "fat_g": 12, "carbs_g": 60.2, "estimate": false
    })
}

/// `kitchen` sends `records` as one `data.meal` event.
fn send_meals(host: &Host, records: &[Value]) {
    send(
        host,
        "kitchen",
        &json!([{"name": "data.meal", "payload": {"records": records}}]),
    );
}

/// The `CallResult` of `plugin`'s `data_query` with `args`.
fn query(host: &Host, plugin: &str, args: &Value) -> Value {
    let mut call = Map::new();
    call.insert("tool".to_owned(), json!("data_query"));
    call.insert("args".to_owned(), args.clone());
    host.call(plugin, "fake_call", call, Face::Client, "en")
        .unwrap()
}

fn january(extra: &Value) -> Value {
    let mut args = json!({"type": "meal", "from": "2026-01-01", "to": "2026-01-31", "limit": 50});
    args.as_object_mut()
        .unwrap()
        .extend(extra.as_object().unwrap().clone());
    args
}

#[test]
fn a_writers_meals_are_filed_once_and_a_reader_queries_them_with_their_paths() {
    let scratch = Scratch::new();
    let host = host(&scratch, &[("kitchen", kitchen()), ("diary", diary())]);
    host.enable("kitchen", "en").unwrap();
    host.enable("diary", "en").unwrap();
    let records = [
        meal(1, "2026-01-14 08:05", 410.0),
        meal(2, "2026-01-14 13:20", 640.5),
    ];
    send_meals(&host, &records);
    assert_eq!(host.deliver_due(now() + 1), 1);
    let answer = query(&host, "diary", &january(&json!({})));
    assert_eq!(answer["ok"], json!(true), "{answer}");
    let page = &answer["result"];
    assert_eq!(page.get("next"), None);
    let shown = page["records"].as_array().unwrap();
    assert_eq!(shown.len(), 2);
    assert_eq!(shown[1]["type"], json!("meal"));
    assert_eq!(shown[1]["at_local"], json!("2026-01-14 13:20"));
    assert_eq!(shown[1]["day"], json!("2026-01-14"));
    assert_eq!(shown[1]["revision"], json!(1));
    assert_eq!(shown[1]["value"]["energy_kcal"], json!(640.5));
    assert_eq!(shown[1]["value"]["estimate"], json!(false));
    let path = &shown[1]["sources"][0];
    assert_eq!(path["source_ref"], json!("kitchen:meal:2"));
    assert_eq!(path["writer"], json!("kitchen"));
    assert_eq!(path["source"], json!("kitchen"));
    assert_eq!(path["removed"], json!(false));
    assert_eq!(path["delivered"], records[1]);
    // The same event again changes nothing.
    send_meals(&host, &records);
    assert_eq!(host.deliver_due(now() + 1), 1);
    let again = query(&host, "diary", &january(&json!({})));
    let ids = |page: &Value| -> Vec<(Value, Value)> {
        page["result"]["records"]
            .as_array()
            .unwrap()
            .iter()
            .map(|r| (r["id"].clone(), r["revision"].clone()))
            .collect()
    };
    assert_eq!(ids(&again), ids(&answer));
    assert_eq!(ids(&again).len(), 2);
}

#[test]
fn a_deleted_meal_is_hidden_unless_the_query_asks_for_deleted_records() {
    let scratch = Scratch::new();
    let host = host(&scratch, &[("kitchen", kitchen()), ("diary", diary())]);
    host.enable("kitchen", "en").unwrap();
    host.enable("diary", "en").unwrap();
    send_meals(
        &host,
        &[
            meal(1, "2026-01-14 08:05", 410.0),
            meal(2, "2026-01-14 13:20", 640.5),
        ],
    );
    let mut gone = meal(2, "2026-01-14 13:20", 640.5);
    gone["deleted"] = json!(true);
    send_meals(&host, &[gone]);
    assert_eq!(host.deliver_due(now() + 1), 2);
    let live = query(&host, "diary", &january(&json!({})));
    let refs = |answer: &Value| -> Vec<Value> {
        answer["result"]["records"]
            .as_array()
            .unwrap()
            .iter()
            .map(|r| r["sources"][0]["source_ref"].clone())
            .collect()
    };
    assert_eq!(refs(&live), [json!("kitchen:meal:1")]);
    let all = query(&host, "diary", &january(&json!({"deleted": true})));
    assert_eq!(
        refs(&all),
        [json!("kitchen:meal:1"), json!("kitchen:meal:2")]
    );
    let deleted = &all["result"]["records"][1];
    assert_eq!(deleted["deleted"], json!(true));
    assert_eq!(deleted["sources"][0]["removed"], json!(true));
}

#[test]
fn a_reader_with_a_tool_gets_the_cores_change_event_and_one_without_gets_none() {
    let scratch = Scratch::new();
    let host = host(
        &scratch,
        &[
            ("kitchen", kitchen()),
            ("diary", diary()),
            ("coach", coach()),
        ],
    );
    for name in ["kitchen", "diary", "coach"] {
        host.enable(name, "en").unwrap();
    }
    let records = [
        meal(1, "2026-01-14 08:05", 410.0),
        meal(2, "2026-01-14 13:20", 640.5),
    ];
    send_meals(&host, &records);
    // The writer's event goes to the layer only; its filing writes the change event.
    assert_eq!(host.deliver_due(now() + 1), 1);
    assert_eq!(kept(&scratch, "coach"), Vec::<Value>::new());
    assert_eq!(host.deliver_due(now() + 1), 1);
    let taken = kept(&scratch, "coach");
    assert_eq!(taken.len(), 1, "{taken:?}");
    let event = &taken[0]["event"];
    assert_eq!(taken[0]["face"], json!("host"));
    assert_eq!(event["name"], json!("data.meal"));
    assert_eq!(event["emitter"], json!("core"));
    let changed = event["payload"]["records"].as_array().unwrap();
    assert_eq!(changed.len(), 2);
    assert_eq!(changed[0]["sources"][0]["delivered"], records[0]);
    assert_eq!(changed[1]["value"]["energy_kcal"], json!(640.5));
    assert_eq!(kept(&scratch, "diary"), Vec::<Value>::new());
    // A redelivery changes nothing and tells nobody; a revised meal is one change.
    send_meals(
        &host,
        &[records[0].clone(), meal(2, "2026-01-14 13:20", 700.0)],
    );
    host.deliver_due(now() + 1);
    host.deliver_due(now() + 1);
    let taken = kept(&scratch, "coach");
    assert_eq!(taken.len(), 2, "{taken:?}");
    let revised = taken[1]["event"]["payload"]["records"].as_array().unwrap();
    assert_eq!(revised.len(), 1);
    assert_eq!(revised[0]["revision"], json!(2));
    assert_eq!(revised[0]["value"]["energy_kcal"], json!(700.0));
}

#[test]
fn data_query_is_refused_to_a_non_reader_for_a_delivered_type_and_outside_its_limits() {
    let scratch = Scratch::new();
    let host = host(&scratch, &[("kitchen", kitchen()), ("diary", diary())]);
    host.enable("kitchen", "en").unwrap();
    host.enable("diary", "en").unwrap();
    let refused = |plugin: &str, args: &Value| -> (Value, String) {
        let answer = query(&host, plugin, args);
        assert_eq!(answer["ok"], json!(false), "{answer}");
        let message = answer["refusal"]["message"].as_str().unwrap().to_owned();
        assert!(!message.contains('\n'), "{message}");
        (answer["refusal"]["code"].clone(), message)
    };
    assert_eq!(
        refused("kitchen", &january(&json!({}))),
        (
            json!("not_allowed"),
            "data_query: kitchen does not read meal".to_owned()
        )
    );
    let (code, message) = refused("diary", &january(&json!({"type": "workout"})));
    assert_eq!(code, json!("invalid"));
    assert!(message.contains("workout is delivered"), "{message}");
    for limit in [0, 501] {
        let (code, message) = refused("diary", &january(&json!({"limit": limit})));
        assert_eq!(code, json!("invalid"));
        assert!(message.contains("limit is 1 to 500"), "{message}");
    }
    assert_eq!(
        query(&host, "diary", &january(&json!({"limit": 500})))["ok"],
        json!(true)
    );
}

#[test]
fn data_query_pages_with_next() {
    let scratch = Scratch::new();
    let host = host(&scratch, &[("kitchen", kitchen()), ("diary", diary())]);
    host.enable("kitchen", "en").unwrap();
    host.enable("diary", "en").unwrap();
    send_meals(
        &host,
        &[
            meal(1, "2026-01-14 08:05", 410.0),
            meal(2, "2026-01-14 13:20", 640.5),
            meal(3, "2026-01-15 19:00", 520.0),
        ],
    );
    host.deliver_due(now() + 1);
    let first = query(&host, "diary", &january(&json!({"limit": 2})));
    let ids = |answer: &Value| -> Vec<Value> {
        answer["result"]["records"]
            .as_array()
            .unwrap()
            .iter()
            .map(|r| r["id"].clone())
            .collect()
    };
    let shown = ids(&first);
    assert_eq!(shown.len(), 2);
    let next = first["result"]["next"].clone();
    assert_eq!(next, shown[1]);
    let second = query(
        &host,
        "diary",
        &january(&json!({"limit": 2, "after": next})),
    );
    assert_eq!(ids(&second).len(), 1);
    assert_eq!(second["result"].get("next"), None);
    assert_ne!(ids(&second)[0], shown[1]);
    let by_id = query(
        &host,
        "diary",
        &json!({"type": "meal", "ids": [shown[1].clone()], "limit": 5}),
    );
    assert_eq!(ids(&by_id), [shown[1].clone()]);
    let one_day = query(
        &host,
        "diary",
        &json!({"type": "meal", "from": "2026-01-15", "to": "2026-01-15", "limit": 5}),
    );
    assert_eq!(one_day["result"]["records"][0]["day"], json!("2026-01-15"));
    assert_eq!(ids(&one_day).len(), 1);
}

/// The `args` of each replay `kitchen` was asked for.
fn replays(scratch: &Scratch) -> Vec<Value> {
    kept(scratch, "kitchen")
        .into_iter()
        .map(|line| line["args"].clone())
        .collect()
}

#[test]
fn a_writers_first_run_replays_its_meals_once() {
    let scratch = Scratch::new();
    let host = host(&scratch, &[("kitchen", kitchen())]);
    host.enable("kitchen", "en").unwrap();
    assert_eq!(replays(&scratch), [json!({"type": "meal"})]);
    assert_eq!(kept(&scratch, "kitchen")[0]["face"], json!("host"));
    send_meals(&host, &[meal(1, "2026-01-14 08:05", 410.0)]);
    host.disable("kitchen", "en").unwrap();
    host.enable("kitchen", "en").unwrap();
    assert_eq!(replays(&scratch).len(), 1);
    assert!(audit(&host, "kitchen").contains(&"replay of meal for core".to_owned()));
}

#[test]
fn the_first_reader_of_meals_calls_the_writers_replay_and_a_second_does_not() {
    let scratch = Scratch::new();
    let host = host(
        &scratch,
        &[
            ("kitchen", kitchen()),
            ("diary", diary()),
            ("coach", coach()),
        ],
    );
    host.enable("kitchen", "en").unwrap();
    let first_run = replays(&scratch).len();
    host.enable("diary", "en").unwrap();
    assert_eq!(replays(&scratch).len(), first_run + 1);
    assert_eq!(replays(&scratch)[first_run], json!({"type": "meal"}));
    host.enable("coach", "en").unwrap();
    assert_eq!(replays(&scratch).len(), first_run + 1);
    assert!(audit(&host, "kitchen").contains(&"replay of meal for diary".to_owned()));
}

#[test]
fn a_meal_the_hosts_checks_refuse_is_not_filed() {
    let scratch = Scratch::new();
    let host = host(&scratch, &[("kitchen", kitchen()), ("diary", diary())]);
    host.enable("kitchen", "en").unwrap();
    host.enable("diary", "en").unwrap();
    let mut negative = meal(2, "2026-01-14 13:20", -5.0);
    negative["protein_g"] = json!(10);
    let mut fine = meal(3, "2026-01-14 19:00", 300.0);
    fine["fat_g"] = json!(12.25);
    let mut leap = meal(4, "2026-02-28 09:00", 300.0);
    leap["at"] = json!("2026-02-30T09:00:00+03:00");
    send_meals(
        &host,
        &[meal(1, "2026-01-14 08:05", 410.0), negative, fine, leap],
    );
    assert_eq!(host.deliver_due(now() + 1), 1);
    let all = query(&host, "diary", &january(&json!({"deleted": true})));
    let refs: Vec<&Value> = all["result"]["records"]
        .as_array()
        .unwrap()
        .iter()
        .map(|r| &r["sources"][0]["source_ref"])
        .collect();
    assert_eq!(refs, [&json!("kitchen:meal:1")]);
    let lines = audit(&host, "kitchen");
    let dropped: Vec<&String> = lines.iter().filter(|l| l.starts_with("dropped")).collect();
    assert_eq!(
        dropped,
        [
            "dropped a meal record \"kitchen:meal:2\" of kitchen: energy_kcal is not a number of at least 0 with one decimal",
            "dropped a meal record \"kitchen:meal:3\" of kitchen: fat_g is not a number of at least 0 with one decimal",
            "dropped a meal record \"kitchen:meal:4\" of kitchen: at is not RFC 3339 with seconds and its offset",
        ],
        "{lines:?}"
    );
}

#[test]
fn a_package_tool_may_not_take_the_hosts_name() {
    let scratch = Scratch::new();
    let host = host(&scratch, &[]);
    let dir = scratch.0.join("plugins");
    assert_refused(
        &host,
        &dir,
        &[(
            product() + &tool("data_query", "read"),
            "tool data_query is the host's own tool",
        )],
    );
}
