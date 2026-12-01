//! The plugins' host with the real `paseka-plugin-nutrition` and the scripted
//! `paseka-plugin-fake` (ADR-0129): enable migrates, seeds and copies the skills; the agent's and
//! the client's faces give the same totals; off hides the tools, answers `off` and keeps the
//! data; on again shows it; the day starts at `engine.day_start`; `core.day_closed` delivered
//! twice leaves one summary; a `Call` outside `[[uses]]` or to a `write` tool is refused. The
//! evening summary is one inbox event a day with the food block (ADR-0139); enum values carry
//! their labels. The last test runs `paseka-plugins serve` and speaks MCP and the client socket
//! to it.
//! Fictional data only.

#![allow(missing_docs, clippy::unwrap_used, clippy::too_many_lines)]

use std::fs;
use std::io::{Read, Write};
use std::net::{TcpListener, TcpStream};
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::thread;
use std::time::{Duration, Instant};

use paseka_contracts::generated::c12::{
    ClientOp, ClientRequest, Event, Face, RefusalCode, ViewKind,
};
use paseka_core::inbox::{self, Inbox};
use paseka_core::plugins::host::{date_of_days, now};
use paseka_core::plugins::{Host, Settings, client};
use paseka_core::serve;
use serde_json::{Map, Value, json};

const FAKE_TOML: &str = r#"name = "fake"
version = "0.1.0"
contract = "0.1.0"
class = "developer"
default_enabled = false
title_en = "Fake"
summary_en = "The tests' scripted plugin."
program = "paseka-plugin-fake"

[[tool]]
name = "fake_call"
kind = "read"
faces = ["agent", "client"]
description_en = "Relays one call."
input = "schema/tools.json#/any"

[[tool]]
name = "fake_context"
kind = "read"
faces = ["client"]
description_en = "Echoes the request's context."
input = "schema/tools.json#/any"

[[uses]]
plugin = "nutrition"
version = "^0.1"
tools = ["nutrition_day", "nutrition_log"]
required = false
"#;

struct Scratch(PathBuf);

impl Scratch {
    fn new(tag: &str) -> Self {
        let dir = PathBuf::from(format!("/tmp/paseka-plugins-{tag}-{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();
        Self(dir)
    }
}

impl Drop for Scratch {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

fn copy_tree(from: &Path, to: &Path) {
    fs::create_dir_all(to).unwrap();
    for entry in fs::read_dir(from).unwrap() {
        let entry = entry.unwrap();
        let target = to.join(entry.file_name());
        if entry.file_type().unwrap().is_dir() {
            copy_tree(&entry.path(), &target);
        } else {
            fs::copy(entry.path(), &target).unwrap();
        }
    }
}

/// The directory of this build's binaries, holding the nutrition program when the workspace
/// was built.
fn bin_dir() -> PathBuf {
    let dir = Path::new(env!("CARGO_BIN_EXE_paseka-plugin-fake"))
        .parent()
        .unwrap()
        .to_path_buf();
    assert!(
        dir.join("paseka-plugin-nutrition").is_file(),
        "no paseka-plugin-nutrition in {}; build the workspace (cargo test --workspace)",
        dir.display()
    );
    dir
}

/// A scratch install: the nutrition package of this repository and the fake one.
fn install(tag: &str) -> (Scratch, Settings) {
    let scratch = Scratch::new(tag);
    let root = scratch.0.clone();
    let plugins = root.join("plugins");
    copy_tree(
        &Path::new(env!("CARGO_MANIFEST_DIR")).join("../../plugins/nutrition"),
        &plugins.join("nutrition"),
    );
    fs::create_dir_all(plugins.join("fake/schema")).unwrap();
    fs::write(plugins.join("fake/plugin.toml"), FAKE_TOML).unwrap();
    fs::write(
        plugins.join("fake/schema/tools.json"),
        r#"{"any": {"type": "object"}}"#,
    )
    .unwrap();
    let launcher = PathBuf::from(env!("CARGO_BIN_EXE_paseka-plugins"));
    let settings = Settings {
        dir: plugins,
        state: root.join("state"),
        socket: root.join("run/plugins.sock"),
        listen: "127.0.0.1:0".parse().unwrap(),
        env_file: root.join("state/mcp.env"),
        skills_dir: Some(root.join("skills")),
        timezone: None,
        day_start: 120,
        lang: "en",
        launcher,
        bin_dir: bin_dir(),
        hive: None,
        inbox: None,
    };
    (scratch, settings)
}

fn args(value: Value) -> Map<String, Value> {
    match value {
        Value::Object(map) => map,
        _ => Map::new(),
    }
}

fn meal() -> Map<String, Value> {
    args(json!({
        "words": "съел 150 г гречки и куриную грудку 120 г",
        "items": [{"product": "гречка", "amount": 150}, {"product": "куриная грудка", "amount": 120}]
    }))
}

fn energy(day: &Value) -> Value {
    day.pointer("/totals/energy_kcal/value")
        .cloned()
        .unwrap_or(Value::Null)
}

fn count(store: &Path, sql: &str) -> i64 {
    let conn = rusqlite::Connection::open(store.join("store.sqlite")).unwrap();
    conn.query_row(sql, [], |r| r.get(0)).unwrap()
}

#[test]
fn enable_migrates_seeds_and_copies_skills_and_off_keeps_the_data() {
    let (scratch, settings) = install("toggle");
    let host = Host::open(settings).unwrap();
    let names: Vec<String> = host.entries("en").into_iter().map(|e| e.name).collect();
    assert_eq!(names, ["fake", "nutrition"]);
    let off = host
        .call("nutrition", "nutrition_day", Map::new(), Face::Client, "en")
        .unwrap_err();
    assert_eq!(off.code, RefusalCode::Off);

    let entry = host.enable("nutrition", "ru").unwrap();
    assert!(entry.enabled);
    assert_eq!(entry.title, "Питание и КБЖУ");
    assert_eq!(entry.tabs, [ViewKind::Web, ViewKind::Card]);
    let skill = scratch
        .0
        .join("skills/plugin-nutrition/nutrition-logging/SKILL.md");
    assert!(skill.is_file());
    let store = host.store_dir("nutrition");
    assert!(count(&store, "SELECT COUNT(*) FROM product") > 20);
    let tools: Vec<String> = host
        .agent_tools()
        .into_iter()
        .map(|(_, t)| t.name)
        .collect();
    assert!(tools.contains(&"nutrition_log".to_owned()), "{tools:?}");
    assert!(!tools.contains(&"nutrition_close_day".to_owned()));

    let logged = host
        .call("nutrition", "nutrition_log", meal(), Face::Agent, "ru")
        .unwrap();
    assert_eq!(energy(&logged["day"]), json!(658.5));
    let day = host
        .call("nutrition", "nutrition_day", Map::new(), Face::Client, "en")
        .unwrap();
    assert_eq!(energy(&day), energy(&logged["day"]));
    let face = host
        .call(
            "nutrition",
            "nutrition_close_day",
            Map::new(),
            Face::Client,
            "en",
        )
        .unwrap_err();
    assert_eq!(face.code, RefusalCode::Face);

    let bytes = fs::read(store.join("store.sqlite")).unwrap();
    let entry = host.disable("nutrition", "en").unwrap();
    assert!(!entry.enabled);
    assert!(!scratch.0.join("skills/plugin-nutrition").exists());
    assert_eq!(host.agent_tools().len(), 0);
    let off = host
        .call("nutrition", "nutrition_day", Map::new(), Face::Agent, "en")
        .unwrap_err();
    assert_eq!(off.code, RefusalCode::Off);
    assert_eq!(
        host.view("nutrition", ViewKind::Web).unwrap_err().code,
        RefusalCode::Off
    );
    assert_eq!(fs::read(store.join("store.sqlite")).unwrap(), bytes);

    host.enable("nutrition", "en").unwrap();
    let day = host
        .call("nutrition", "nutrition_day", Map::new(), Face::Agent, "en")
        .unwrap();
    assert_eq!(energy(&day), json!(658.5));
    assert_eq!(day["meals"].as_array().map(Vec::len), Some(1));
    let audit: Vec<String> = host
        .audit_lines("nutrition")
        .into_iter()
        .map(|(_, what)| what)
        .collect();
    assert_eq!(
        audit.iter().filter(|w| *w == "seeded").count(),
        1,
        "{audit:?}"
    );
    assert_eq!(
        audit.iter().filter(|w| w.starts_with("enabled")).count(),
        2,
        "{audit:?}"
    );
    assert_eq!(
        audit.iter().filter(|w| w.starts_with("disabled")).count(),
        1,
        "{audit:?}"
    );
    let view = host.view("nutrition", ViewKind::Card).unwrap();
    assert!(view.components.len() <= 4);
}

#[test]
fn the_day_starts_at_engine_day_start() {
    let (_scratch, settings) = install("daystart");
    let host = Host::open(settings).unwrap();
    // 2026-01-15 01:30 UTC with the day starting at 02:00 belongs to 2026-01-14.
    let at = 20_468 * 86_400 + 90 * 60;
    assert_eq!(date_of_days(20_468), "2026-01-15");
    assert_eq!(host.day_of(at), "2026-01-14");
    assert_eq!(host.day_of(at + 1800), "2026-01-15");
    assert_eq!(host.next_boundary(at), at + 1800);
    assert_eq!(host.context(at, "en").day, "2026-01-14");
    assert_eq!(host.context(at, "en").day_start, "02:00");
    host.enable("nutrition", "en").unwrap();
    let logged = host
        .call(
            "nutrition",
            "nutrition_log",
            args(json!({"words": "a late snack", "at": "2026-01-15 01:30",
                        "items": [{"product": "banana", "unit": "piece"}]})),
            Face::Agent,
            "en",
        )
        .unwrap();
    assert_eq!(logged["meal"]["day"], json!("2026-01-14"));
}

#[test]
fn core_day_closed_delivered_twice_leaves_one_summary() {
    let (_scratch, settings) = install("close");
    let host = Host::open(settings).unwrap();
    host.enable("nutrition", "en").unwrap();
    host.call(
        "nutrition",
        "nutrition_log",
        args(json!({"words": "oats", "at": "2026-01-14 08:00", "items": [{"product": "oats"}]})),
        Face::Agent,
        "en",
    )
    .unwrap();
    let event = Event {
        id: "9001".to_owned(),
        name: "core.day_closed".to_owned(),
        emitter: "core".to_owned(),
        day: Some("2026-01-14".to_owned()),
        at: 1_768_400_000,
        payload: args(json!({"day": "2026-01-14"})),
    };
    let first = host
        .deliver("nutrition", "nutrition_close_day", event.clone())
        .unwrap();
    assert_eq!(energy(&first), json!(189.5));
    let second = host
        .deliver("nutrition", "nutrition_close_day", event)
        .unwrap();
    assert_eq!(second["repeated"], json!(true));
    let store = host.store_dir("nutrition");
    assert_eq!(count(&store, "SELECT COUNT(*) FROM day_summary"), 1);

    // Through the outbox: one delivery to the listener, then nothing due.
    let t = now();
    host.emit(
        "core",
        "core.day_closed",
        Some("2026-01-13"),
        &json!({"day": "2026-01-13"}).to_string(),
        t,
    )
    .unwrap();
    assert_eq!(host.deliver_due(t), 1);
    assert_eq!(host.deliver_due(t), 0);
    assert_eq!(count(&store, "SELECT COUNT(*) FROM day_summary"), 2);
}

/// The packet of the inbox event `id` in the store of `root` and the number of its events.
fn inbox_event(root: &Path, id: &str) -> (Option<Value>, i64) {
    let conn = rusqlite::Connection::open(root.join("events.sqlite3")).unwrap();
    let packet: Option<Vec<u8>> = conn
        .query_row("SELECT packet FROM events WHERE id = ?1", [id], |r| {
            r.get(0)
        })
        .ok();
    let n: i64 = conn
        .query_row("SELECT COUNT(*) FROM events", [], |r| r.get(0))
        .unwrap();
    (packet.map(|p| serde_json::from_slice(&p).unwrap()), n)
}

#[test]
fn the_evening_summary_is_one_inbox_event_a_day_with_the_food_block() {
    let (scratch, mut settings) = install("evening");
    let inbox_root = scratch.0.join("inbox");
    let inbox_socket = scratch.0.join("run/inbox.sock");
    fs::create_dir_all(scratch.0.join("run")).unwrap();
    let store = Inbox::open(&inbox_root).unwrap();
    let listener = serve::bind(&inbox_socket).unwrap();
    let uid = inbox::own_uid().unwrap();
    thread::spawn(move || {
        let mut server = serve::Server::new(store, uid, Duration::from_secs(5));
        server.run(&listener)
    });
    settings.inbox = Some((inbox_root.clone(), inbox_socket));
    let host = Host::open(settings).unwrap();

    // The nutrition plugin has no evening summary of its own any more: no `summary_time`
    // setting, no `evening-summary` schedule; its block is the `[evening]` of the core's.
    let package = host.package("nutrition").unwrap();
    assert!(
        !package
            .manifest
            .schedule
            .as_deref()
            .unwrap_or_default()
            .iter()
            .any(|s| s.id == "evening-summary")
    );
    assert_eq!(
        package.manifest.evening.as_ref().map(|e| e.tool.as_str()),
        Some("nutrition_day")
    );
    let keys: Vec<String> = host
        .settings_of("nutrition", "ru")
        .unwrap()
        .into_iter()
        .map(|s| s.key)
        .collect();
    assert!(keys.contains(&"ask_time".to_owned()), "{keys:?}");
    assert!(!keys.contains(&"summary_time".to_owned()), "{keys:?}");

    // The core's own setting: empty (off) by default, HH:MM or empty.
    let core = host.core_settings("ru");
    assert_eq!(core.len(), 1);
    assert_eq!(core[0].key, "summary_time");
    assert_eq!(core[0].value, "");
    assert_eq!(host.summary_at(now()), None);
    assert!(
        core[0].label.starts_with("Вечерняя сводка в"),
        "{}",
        core[0].label
    );
    assert_eq!(
        host.set_core_setting("summary_time", "25:00", "en")
            .unwrap_err()
            .code,
        RefusalCode::Invalid
    );
    assert_eq!(
        host.set_core_setting("other", "10:00", "en")
            .unwrap_err()
            .code,
        RefusalCode::NotFound
    );
    assert_eq!(
        host.set_core_setting("summary_time", "21:45", "en")
            .unwrap()
            .value,
        "21:45"
    );

    // No plugin on: nothing to send, so no summary that day.
    let t = now();
    let at = host.summary_at(t).unwrap();
    let day = host.day_of(at);
    assert_eq!(host.evening(at - 60), Some(at));
    assert_eq!(
        host.evening(at + 60),
        Some(host.summary_at(host.next_boundary(t) + 60).unwrap())
    );
    assert_eq!(
        inbox_event(&inbox_root, &format!("core:evening:{day}")).1,
        0
    );

    // A new day on the host (its record cleared) with nutrition on and a meal.
    let host2_settings = host.settings().clone();
    drop(host);
    let registry = rusqlite::Connection::open(host2_settings.state.join("host.sqlite")).unwrap();
    registry
        .execute("DELETE FROM core_state WHERE key = 'last_summary_day'", [])
        .unwrap();
    let host = Host::open(host2_settings).unwrap();
    host.enable("nutrition", "en").unwrap();
    host.call("nutrition", "nutrition_log", meal(), Face::Agent, "en")
        .unwrap();
    let today = host
        .call(
            "nutrition",
            "nutrition_day",
            args(json!({"day": day})),
            Face::Client,
            "en",
        )
        .unwrap();
    assert_eq!(host.evening(at - 60), Some(at));
    assert_eq!(
        inbox_event(&inbox_root, &format!("core:evening:{day}")).1,
        0
    );

    // At its time: one event of kind `evening_summary` with the food block.
    let next = host.evening(at + 60).unwrap();
    assert!(next > at + 86_000, "{next} {at}");
    let (packet, n) = inbox_event(&inbox_root, &format!("core:evening:{day}"));
    assert_eq!(n, 1);
    let packet = packet.unwrap();
    assert_eq!(packet["kind"], json!("evening_summary"));
    let payload: Value = serde_json::from_str(packet["payload"].as_str().unwrap()).unwrap();
    assert_eq!(payload["day"], json!(day));
    let blocks = payload["blocks"].as_array().unwrap();
    assert_eq!(blocks.len(), 1, "{payload}");
    assert_eq!(blocks[0]["plugin"], json!("nutrition"));
    assert_eq!(blocks[0]["title"], json!("Nutrition and macros"));
    assert_eq!(
        blocks[0]["text"],
        json!("Food today: the totals against your targets.")
    );
    assert_eq!(energy(&blocks[0]["result"]), energy(&today));
    assert_ne!(energy(&today), Value::Null);

    // Once a day: later the same day, and after a restart, nothing more is sent.
    host.evening(at + 120);
    let settings = host.settings().clone();
    drop(host);
    let host = Host::open(settings).unwrap();
    host.evening(at + 180);
    assert_eq!(
        inbox_event(&inbox_root, &format!("core:evening:{day}")).1,
        1
    );

    // Empty turns it off.
    host.set_core_setting("summary_time", "", "en").unwrap();
    assert_eq!(host.evening(at + 240), None);
}

#[test]
fn enum_values_carry_labels_in_the_asked_language() {
    let (_scratch, settings) = install("labels");
    let host = Host::open(settings).unwrap();
    let mode = |lang: &str| {
        host.settings_of("nutrition", lang)
            .unwrap()
            .into_iter()
            .find(|s| s.key == "energy_target_mode")
            .unwrap()
    };
    let ru = mode("ru");
    assert_eq!(ru.options, Some(vec!["fixed".to_owned()]));
    assert_eq!(
        ru.option_labels,
        Some(vec!["Фиксированный диапазон".to_owned()])
    );
    assert_eq!(
        mode("en").option_labels,
        Some(vec!["Fixed range".to_owned()])
    );
}

#[test]
fn calls_between_plugins_are_relayed_only_for_used_read_tools() {
    let (_scratch, settings) = install("relay");
    let host = Host::open(settings).unwrap();
    host.enable("nutrition", "en").unwrap();
    host.enable("fake", "en").unwrap();
    let relay = |tool: &str| {
        host.call(
            "fake",
            "fake_call",
            args(json!({"tool": tool, "args": {}})),
            Face::Client,
            "en",
        )
        .unwrap()
    };
    let read = relay("nutrition_day");
    assert_eq!(read["ok"], json!(true), "{read}");
    assert!(read["result"]["day"].is_string(), "{read}");
    let write = relay("nutrition_log");
    assert_eq!(write["ok"], json!(false));
    assert_eq!(write["refusal"]["code"], json!("not_allowed"));
    let unlisted = relay("nutrition_find");
    assert_eq!(unlisted["refusal"]["code"], json!("not_allowed"));
    let context = host
        .call("fake", "fake_context", Map::new(), Face::Client, "en")
        .unwrap();
    assert_eq!(context["face"], json!("client"));
    assert_eq!(context["context"]["day_start"], json!("02:00"));
    host.disable("nutrition", "en").unwrap();
    let off = relay("nutrition_day");
    assert_eq!(off["refusal"]["code"], json!("off"));
    assert_eq!(off["refusal"]["message"], json!("unavailable: off"));
}

// ---------------------------------------------------------------------------------------------
// The daemon over its two sockets.

struct Daemon(Child);

impl Drop for Daemon {
    fn drop(&mut self) {
        let _ = self.0.kill();
        let _ = self.0.wait();
    }
}

fn free_port() -> u16 {
    TcpListener::bind("127.0.0.1:0")
        .unwrap()
        .local_addr()
        .unwrap()
        .port()
}

struct Http {
    status: u16,
    session: Option<String>,
    body: Value,
}

fn post(port: u16, token: &str, session: Option<&str>, body: &Value) -> Http {
    let mut stream = TcpStream::connect(("127.0.0.1", port)).unwrap();
    let body = body.to_string();
    let mut head = format!(
        "POST /mcp HTTP/1.1\r\nHost: 127.0.0.1:{port}\r\nAuthorization: Bearer {token}\r\nContent-Type: application/json\r\nAccept: application/json, text/event-stream\r\nContent-Length: {}\r\n",
        body.len()
    );
    if let Some(id) = session {
        head.push_str("Mcp-Session-Id: ");
        head.push_str(id);
        head.push_str("\r\n");
    }
    head.push_str("\r\n");
    stream.write_all(head.as_bytes()).unwrap();
    stream.write_all(body.as_bytes()).unwrap();
    let mut raw = Vec::new();
    stream.read_to_end(&mut raw).unwrap();
    let text = String::from_utf8(raw).unwrap();
    let (head, body) = text.split_once("\r\n\r\n").unwrap();
    let status = head.split(' ').nth(1).and_then(|s| s.parse().ok()).unwrap();
    let session = head.split("\r\n").find_map(|line| {
        let (name, value) = line.split_once(':')?;
        name.eq_ignore_ascii_case("mcp-session-id")
            .then(|| value.trim().to_owned())
    });
    Http {
        status,
        session,
        body: serde_json::from_str(body).unwrap_or(Value::Null),
    }
}

fn rpc(port: u16, token: &str, session: &str, id: u64, method: &str, params: &Value) -> Value {
    let answer = post(
        port,
        token,
        Some(session),
        &json!({"jsonrpc": "2.0", "id": id, "method": method, "params": params}),
    );
    assert_eq!(answer.status, 200, "{}", answer.body);
    answer.body["result"].clone()
}

fn tool_names(port: u16, token: &str, session: &str) -> Vec<String> {
    rpc(port, token, session, 2, "tools/list", &json!({}))["tools"]
        .as_array()
        .unwrap()
        .iter()
        .filter_map(|t| t["name"].as_str().map(str::to_owned))
        .collect()
}

fn request(op: ClientOp, plugin: Option<&str>) -> ClientRequest {
    ClientRequest {
        op,
        lang: None,
        plugin: plugin.map(str::to_owned),
        enabled: None,
        view: None,
        tool: None,
        args: None,
        key: None,
        value: None,
        valid_from: None,
        id: None,
        text: None,
    }
}

fn cli(config: &Path, args: &[&str]) -> String {
    let out = Command::new(env!("CARGO_BIN_EXE_paseka-plugins"))
        .args(args)
        .arg("--config")
        .arg(config)
        .env_remove("PASEKA_CONFIG")
        .output()
        .unwrap();
    assert!(
        out.status.success(),
        "{args:?}: {}",
        String::from_utf8_lossy(&out.stderr)
    );
    String::from_utf8(out.stdout).unwrap()
}

#[test]
fn the_daemon_serves_the_same_totals_over_mcp_and_the_client_socket() {
    let (scratch, settings) = install("daemon");
    let port = free_port();
    let config = scratch.0.join("paseka.toml");
    fs::write(
        &config,
        format!(
            "[engine]\nday_start = \"02:00\"\nskills_dir = \"{}\"\n\n[plugins]\ndir = \"{}\"\nstate = \"{}\"\nsocket = \"{}\"\nlisten = \"127.0.0.1:{port}\"\nenv_file = \"{}\"\n",
            scratch.0.join("skills").display(),
            settings.dir.display(),
            settings.state.display(),
            settings.socket.display(),
            settings.env_file.display(),
        ),
    )
    .unwrap();
    let child = Command::new(env!("CARGO_BIN_EXE_paseka-plugins"))
        .arg("serve")
        .arg("--config")
        .arg(&config)
        .stdin(Stdio::null())
        .spawn()
        .unwrap();
    let _daemon = Daemon(child);
    let until = Instant::now() + Duration::from_secs(20);
    while std::os::unix::net::UnixStream::connect(&settings.socket).is_err() {
        assert!(Instant::now() < until, "the daemon did not start");
        thread::sleep(Duration::from_millis(50));
    }
    let token = fs::read_to_string(&settings.env_file)
        .unwrap()
        .trim()
        .strip_prefix("Authorization=Bearer ")
        .unwrap()
        .to_owned();

    let on = cli(&config, &["enable", "nutrition"]);
    assert!(on.starts_with("nutrition 0.1.0 on"), "{on}");

    let init = post(
        port,
        &token,
        None,
        &json!({"jsonrpc": "2.0", "id": 1, "method": "initialize",
                "params": {"protocolVersion": "2025-06-18", "capabilities": {},
                           "clientInfo": {"name": "test", "version": "0"}}}),
    );
    assert_eq!(init.status, 200, "{}", init.body);
    let session = init.session.unwrap();
    let denied = post(
        port,
        "wrong",
        Some(&session),
        &json!({"jsonrpc": "2.0", "id": 9, "method": "ping"}),
    );
    assert_eq!(denied.status, 401);
    let names = tool_names(port, &token, &session);
    assert!(names.contains(&"nutrition_log".to_owned()), "{names:?}");
    assert!(!names.iter().any(|n| n.starts_with("fake_")), "{names:?}");

    let called = rpc(
        port,
        &token,
        &session,
        3,
        "tools/call",
        &json!({"name": "nutrition_log", "arguments": Value::Object(meal())}),
    );
    assert_eq!(called["isError"], json!(false), "{called}");
    let mcp_day = called["structuredContent"]["day"].clone();
    assert_eq!(energy(&mcp_day), json!(658.5));

    let mut day = request(ClientOp::Call, Some("nutrition"));
    day.tool = Some("nutrition_day".to_owned());
    let answer = client::send(&settings.socket, &day).unwrap();
    assert!(answer.ok, "{:?}", answer.refusal);
    let socket_day = answer.result.unwrap();
    assert_eq!(energy(&socket_day), energy(&mcp_day));
    assert_eq!(socket_day["stats"], mcp_day["stats"]);

    let mut view = request(ClientOp::View, Some("nutrition"));
    view.view = Some(ViewKind::Web);
    let answer = client::send(&settings.socket, &view).unwrap();
    assert!(
        answer.result.unwrap()["components"]
            .as_array()
            .is_some_and(|c| !c.is_empty())
    );
    let mut set = request(ClientOp::SettingsSet, Some("nutrition"));
    set.key = Some("protein_g_min".to_owned());
    set.value = Some("100".to_owned());
    let answer = client::send(&settings.socket, &set).unwrap();
    assert_eq!(answer.result.unwrap()["value"], json!("100"));
    let answer = client::send(&settings.socket, &request(ClientOp::Waiting, None)).unwrap();
    assert_eq!(answer.result, Some(json!([])));
    let answer = client::send(
        &settings.socket,
        &request(ClientOp::Prompts, Some("nutrition")),
    )
    .unwrap();
    assert_eq!(answer.result.unwrap().as_array().map(Vec::len), Some(2));
    let answer = client::send(&settings.socket, &day).unwrap();
    assert_eq!(
        answer.result.unwrap()["stats"]["protein_g"]["target"]["min"],
        json!(100.0)
    );

    let off = cli(&config, &["disable", "nutrition"]);
    assert!(off.starts_with("nutrition 0.1.0 off"), "{off}");
    assert!(!tool_names(port, &token, &session).contains(&"nutrition_log".to_owned()));
    let answer = client::send(&settings.socket, &day).unwrap();
    assert!(!answer.ok);
    assert_eq!(answer.refusal.unwrap().code, RefusalCode::Off);

    cli(&config, &["enable", "nutrition"]);
    let answer = client::send(&settings.socket, &day).unwrap();
    assert_eq!(energy(&answer.result.unwrap()), json!(658.5));
    let listed = cli(&config, &["list"]);
    assert!(
        listed.lines().any(|l| l.starts_with("nutrition 0.1.0 on")),
        "{listed}"
    );
    assert!(
        listed.lines().any(|l| l.starts_with("fake 0.1.0 off")),
        "{listed}"
    );
}

/// A stand-in for the hive's CLI: it appends its arguments to `$HIVE_CONFIG.log`, answers
/// `create --json` with a new card id and `stop` with one line.
const FAKE_HIVE: &str = r#"#!/bin/sh
printf '%s\n' "$*" >> "$HIVE_CONFIG.log"
case "$1" in
create) n=$(wc -l < "$HIVE_CONFIG.log"); printf '{"id": "h_%08d", "created": true}\n' "$n" ;;
stop) echo "$2 stopped" ;;
esac
"#;

/// The fake hive's log once a line containing every one of `needles` is in it.
fn hive_line(log: &Path, needles: &[&str]) -> String {
    let until = Instant::now() + Duration::from_secs(20);
    loop {
        let text = fs::read_to_string(log).unwrap_or_default();
        if let Some(line) = text
            .lines()
            .find(|line| needles.iter().all(|n| line.contains(n)))
        {
            return line.to_owned();
        }
        assert!(
            Instant::now() < until,
            "no hive call with {needles:?} in:\n{text}"
        );
        thread::sleep(Duration::from_millis(50));
    }
}

fn hive_calls(log: &Path) -> usize {
    fs::read_to_string(log).unwrap_or_default().lines().count()
}

#[test]
fn the_schedules_become_hive_series_and_the_agent_sets_the_targets() {
    let (scratch, settings) = install("series");
    let port = free_port();
    let hive = scratch.0.join("hive.sh");
    fs::write(&hive, FAKE_HIVE).unwrap();
    let hive_config = scratch.0.join("hive.toml");
    let log = scratch.0.join("hive.toml.log");
    let config = scratch.0.join("paseka.toml");
    fs::write(
        &config,
        format!(
            "[engine]\nday_start = \"02:00\"\nskills_dir = \"{}\"\n\n[plugins]\ndir = \"{}\"\nstate = \"{}\"\nsocket = \"{}\"\nlisten = \"127.0.0.1:{port}\"\nenv_file = \"{}\"\n\n[hive_mcp]\nhive_command = \"/bin/sh {}\"\nhive_config = \"{}\"\n",
            scratch.0.join("skills").display(),
            settings.dir.display(),
            settings.state.display(),
            settings.socket.display(),
            settings.env_file.display(),
            hive.display(),
            hive_config.display(),
        ),
    )
    .unwrap();
    let child = Command::new(env!("CARGO_BIN_EXE_paseka-plugins"))
        .arg("serve")
        .arg("--config")
        .arg(&config)
        .stdin(Stdio::null())
        .spawn()
        .unwrap();
    let _daemon = Daemon(child);
    let until = Instant::now() + Duration::from_secs(20);
    while std::os::unix::net::UnixStream::connect(&settings.socket).is_err() {
        assert!(Instant::now() < until, "the daemon did not start");
        thread::sleep(Duration::from_millis(50));
    }
    let token = fs::read_to_string(&settings.env_file)
        .unwrap()
        .trim()
        .strip_prefix("Authorization=Bearer ")
        .unwrap()
        .to_owned();

    // On, with both times empty (the defaults): no series.
    cli(&config, &["enable", "nutrition"]);
    thread::sleep(Duration::from_millis(500));
    assert_eq!(hive_calls(&log), 0, "{:?}", fs::read_to_string(&log));

    // The owner sets the ask time on the web: one daily reminder series at that time.
    let mut set = request(ClientOp::SettingsSet, Some("nutrition"));
    set.key = Some("ask_time".to_owned());
    set.value = Some("13:00".to_owned());
    assert!(client::send(&settings.socket, &set).unwrap().ok);
    let ask = hive_line(&log, &["create", "--cron=0 13 * * *"]);
    for want in [
        "--kind=series_run",
        "--source=plugin:nutrition",
        "--reminder=What did you eat since the last meal you told me about?",
    ] {
        assert!(ask.contains(want), "{want} not in {ask}");
    }

    // The agent sets the targets the owner named in the chat. The evening summary is the core's
    // (ADR-0139), not a schedule of the plugin: nutrition has no `summary_time` to set.
    let init = post(
        port,
        &token,
        None,
        &json!({"jsonrpc": "2.0", "id": 1, "method": "initialize",
                "params": {"protocolVersion": "2025-06-18", "capabilities": {},
                           "clientInfo": {"name": "test", "version": "0"}}}),
    );
    let session = init.session.unwrap();
    assert!(tool_names(port, &token, &session).contains(&"plugin_settings".to_owned()));
    let set = rpc(
        port,
        &token,
        &session,
        3,
        "tools/call",
        &json!({"name": "plugin_settings", "arguments": {"plugin": "nutrition", "set": {
            "energy_kcal_range": "2000-2200", "protein_g_min": 140}}}),
    );
    assert_eq!(set["isError"], json!(false), "{set}");
    let summary = rpc(
        port,
        &token,
        &session,
        6,
        "tools/call",
        &json!({"name": "plugin_settings", "arguments": {"plugin": "nutrition", "set": {
            "summary_time": "21:30"}}}),
    );
    assert_eq!(summary["isError"], json!(true), "{summary}");
    // A wrong value is refused and stores nothing, not even the valid one beside it.
    let wrong = rpc(
        port,
        &token,
        &session,
        4,
        "tools/call",
        &json!({"name": "plugin_settings", "arguments": {"plugin": "nutrition", "set": {
            "fibre_g_min": 30, "protein_g_min": "a lot"}}}),
    );
    assert_eq!(wrong["isError"], json!(true), "{wrong}");
    // The web reads the same targets through the client socket.
    let mut day = request(ClientOp::Call, Some("nutrition"));
    day.tool = Some("nutrition_day".to_owned());
    let stats = client::send(&settings.socket, &day)
        .unwrap()
        .result
        .unwrap()["stats"]
        .clone();
    assert_eq!(
        stats["energy_kcal"]["target"]["min"],
        json!(2000.0),
        "{stats}"
    );
    assert_eq!(
        stats["energy_kcal"]["target"]["max"],
        json!(2200.0),
        "{stats}"
    );
    assert_eq!(stats["protein_g"]["target"]["min"], json!(140.0), "{stats}");
    assert_eq!(stats["fibre_g"]["target"]["min"], json!(25.0), "{stats}");

    // A changed time stops the old series and makes a new one.
    let card = format!("h_{:08}", 1);
    rpc(
        port,
        &token,
        &session,
        5,
        "tools/call",
        &json!({"name": "plugin_settings", "arguments": {"plugin": "nutrition", "set": {"ask_time": "07:15"}}}),
    );
    hive_line(&log, &["stop", card.as_str()]);
    hive_line(&log, &["create", "--cron=15 7 * * *"]);

    // Off stops every series of the plugin; nothing new is made while it is off.
    cli(&config, &["disable", "nutrition"]);
    let calls = {
        let until = Instant::now() + Duration::from_secs(20);
        loop {
            let text = fs::read_to_string(&log).unwrap_or_default();
            if text.lines().filter(|l| l.starts_with("stop")).count() == 2 {
                break text.lines().count();
            }
            assert!(Instant::now() < until, "not every series stopped:\n{text}");
            thread::sleep(Duration::from_millis(50));
        }
    };
    thread::sleep(Duration::from_millis(500));
    assert_eq!(hive_calls(&log), calls);
}

/// The finances package of this repository with its real program (ADR-0144, evals
/// `plugin.finances.toggle` and `.rights`): enable seeds the categories in the owner's language
/// and copies the skill, a record from the agent's face reads the same on the client's, a record
/// without its currency is a question on Home, off answers `off` and keeps the store byte for
/// byte, on again shows the record.
#[test]
fn the_finances_package_is_a_plugin_of_the_host() {
    let (scratch, settings) = install("finances");
    copy_tree(
        &Path::new(env!("CARGO_MANIFEST_DIR")).join("../../plugins/finances"),
        &settings.dir.join("finances"),
    );
    assert!(
        settings.bin_dir.join("paseka-plugin-finances").is_file(),
        "no paseka-plugin-finances in {}; build the workspace (cargo test --workspace)",
        settings.bin_dir.display()
    );
    let host = Host::open(settings).unwrap();
    let entry = host.enable("finances", "ru").unwrap();
    assert!(entry.enabled);
    assert_eq!(entry.title, "Финансы");
    assert!(
        scratch
            .0
            .join("skills/plugin-finances/finances-logging/SKILL.md")
            .is_file()
    );
    let logged = host
        .call(
            "finances",
            "finances_log",
            args(
                json!({"words": "такси 12 евро", "amount": "12", "currency": "EUR",
                        "category": "такси"}),
            ),
            Face::Agent,
            "ru",
        )
        .unwrap();
    assert_eq!(logged["logged"]["category"], json!("транспорт"));
    let month = host
        .call("finances", "finances_month", Map::new(), Face::Client, "ru")
        .unwrap();
    assert_eq!(month["expenses"]["value"], json!(12));
    assert_eq!(month["expenses"]["unit"], json!("EUR"));
    assert_eq!(month["records"].as_array().map(Vec::len), Some(1));

    let asked = host
        .call(
            "finances",
            "finances_log",
            args(json!({"words": "обед 9", "amount": "9", "category": "еда вне дома"})),
            Face::Agent,
            "ru",
        )
        .unwrap();
    assert_eq!(asked["logged"], Value::Null);
    let waiting: Vec<_> = host
        .waiting("ru")
        .into_iter()
        .filter(|w| w.plugin == "finances")
        .collect();
    assert_eq!(waiting.len(), 1);
    assert_eq!(waiting[0].options[0], "9 EUR");
    let view = host.view("finances", ViewKind::Web).unwrap();
    assert!(
        view.components
            .iter()
            .any(|c| c.tool.as_deref() == Some("finances_period"))
    );

    let store = host.store_dir("finances");
    let bytes = fs::read(store.join("store.sqlite")).unwrap();
    host.disable("finances", "en").unwrap();
    assert!(!scratch.0.join("skills/plugin-finances").exists());
    let off = host
        .call("finances", "finances_month", Map::new(), Face::Agent, "en")
        .unwrap_err();
    assert_eq!(off.code, RefusalCode::Off);
    assert_eq!(fs::read(store.join("store.sqlite")).unwrap(), bytes);
    host.enable("finances", "en").unwrap();
    let month = host
        .call("finances", "finances_month", Map::new(), Face::Agent, "en")
        .unwrap();
    assert_eq!(month["records"].as_array().map(Vec::len), Some(1));
}
