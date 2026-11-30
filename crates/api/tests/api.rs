//! `paseka-api` against a fake plugin host on a Unix socket (ADR-0130): sessions, the pass-through
//! of `view`, `call` and `toggle`, refusals passed through, and the request checks.

#![allow(clippy::unwrap_used)]

use std::fs;
use std::io::{BufRead as _, BufReader, Write as _};
use std::os::unix::net::UnixListener;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::thread;

use paseka_api::config::Settings;
use paseka_api::host::Socket;
use paseka_api::http::{Request, Response};
use paseka_api::server::Server;
use paseka_api::session::{COOKIE, LOGIN_SECONDS};
use serde_json::{Value, json};

const HOST: &str = "127.0.0.1:8760";
const NOW: u64 = 1_800_000_000;

/// A directory removed on drop.
struct Scratch(PathBuf);

impl Scratch {
    fn new(name: &str) -> Self {
        let dir = std::env::temp_dir().join(format!("paseka-api-t-{name}-{}", std::process::id()));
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

/// The fake host: answers each request with the answer its `op` gets from `answer`, and keeps
/// every request it received.
fn fake_host(path: &Path, answer: fn(&Value) -> Value) -> Arc<Mutex<Vec<Value>>> {
    let listener = UnixListener::bind(path).unwrap();
    let seen = Arc::new(Mutex::new(Vec::new()));
    let kept = Arc::clone(&seen);
    thread::spawn(move || {
        for stream in listener.incoming() {
            let Ok(mut stream) = stream else { continue };
            let mut line = String::new();
            BufReader::new(&stream).read_line(&mut line).unwrap();
            let request: Value = serde_json::from_str(&line).unwrap();
            let reply = answer(&request);
            kept.lock().unwrap().push(request);
            stream.write_all(format!("{reply}\n").as_bytes()).unwrap();
        }
    });
    seen
}

/// The host's canned answers: nutrition is on, `budget` is off.
fn answers(request: &Value) -> Value {
    let plugin = request["plugin"].as_str().unwrap_or_default();
    if plugin == "budget" {
        return json!({"ok": false, "refusal": {"code": "off", "message": "budget is off; its data is kept"}});
    }
    match request["op"].as_str().unwrap_or_default() {
        "plugins" => {
            json!({"ok": true, "result": [{"name": "nutrition", "version": "0.1.0", "class": "product",
            "enabled": true, "title": "Питание", "summary": "КБЖУ", "has_program": true, "tabs": ["web"],
            "settings_count": 5}]})
        }
        "toggle" => json!({"ok": true, "result": {"name": plugin, "enabled": request["enabled"]}}),
        "view" => json!({"ok": true, "result": {"components": [{"type": "stat", "id": "energy",
            "title": "Энергия", "tool": "nutrition_day", "args": {"day": "$day"}}]}}),
        "call" => {
            json!({"ok": true, "result": {"value": null, "target": {"min": 1800, "max": 2200},
            "state": "unknown", "unit": "kcal"}})
        }
        "waiting" => json!({"ok": true, "result": [{"plugin": "nutrition", "id": "w1",
            "question": "Один кусок или два?", "options": ["один", "два"], "created_at": 1_799_990_000}]}),
        _ => json!({"ok": false, "refusal": {"code": "invalid", "message": "unexpected op"}}),
    }
}

struct Bed {
    server: Server,
    clock: Arc<AtomicU64>,
    seen: Arc<Mutex<Vec<Value>>>,
    _dir: Scratch,
}

fn bed(name: &str, host_up: bool) -> Bed {
    bed_with(name, host_up, None)
}

fn bed_with(name: &str, host_up: bool, day_start: Option<&str>) -> Bed {
    let dir = Scratch::new(name);
    let socket = dir.0.join("plugins.sock");
    let seen = if host_up {
        fake_host(&socket, answers)
    } else {
        Arc::new(Mutex::new(Vec::new()))
    };
    let settings = Settings {
        listen: HOST.parse().unwrap(),
        url: format!("http://{HOST}"),
        socket: socket.clone(),
        state: dir.0.join("state"),
        language: "ru",
        timezone: Some("Europe/Belgrade".into()),
        day_start: day_start.map(str::to_owned),
    };
    let clock = Arc::new(AtomicU64::new(NOW));
    let read = Arc::clone(&clock);
    let server = Server::with(
        settings,
        Box::new(Socket::new(&socket)),
        Box::new(move || read.load(Ordering::SeqCst)),
    );
    Bed {
        server,
        clock,
        seen,
        _dir: dir,
    }
}

fn request(method: &str, target: &str, headers: &[(&str, &str)], body: &str) -> Request {
    let (path, query) = target.split_once('?').unwrap_or((target, ""));
    let mut all = vec![("host".to_owned(), HOST.to_owned())];
    if method != "GET" {
        all.push(("content-type".to_owned(), "application/json".to_owned()));
    }
    for (name, value) in headers {
        all.retain(|(n, _)| n.as_str() != *name);
        all.push(((*name).to_owned(), (*value).to_owned()));
    }
    Request {
        method: method.to_owned(),
        path: path.to_owned(),
        query: query.to_owned(),
        headers: all,
        body: body.as_bytes().to_vec(),
    }
}

fn body(response: &Response) -> Value {
    serde_json::from_slice(&response.body).unwrap_or(Value::Null)
}

fn header<'a>(response: &'a Response, name: &str) -> Option<&'a str> {
    response
        .headers
        .iter()
        .find(|(n, _)| n.eq_ignore_ascii_case(name))
        .map(|(_, v)| v.as_str())
}

/// Spends a fresh login link and returns the `Cookie` header of its session.
fn sign_in(bed: &Bed) -> String {
    let token = bed.server.store().issue_login(NOW).unwrap();
    let answer = bed.server.handle(&request(
        "POST",
        "/api/login",
        &[],
        &json!({"token": token}).to_string(),
    ));
    assert_eq!(answer.status, 204, "{:?}", body(&answer));
    let cookie = header(&answer, "Set-Cookie").unwrap();
    for part in ["HttpOnly", "SameSite=Strict", "Path=/"] {
        assert!(cookie.contains(part), "{cookie}");
    }
    cookie.split(';').next().unwrap().to_owned()
}

#[test]
fn no_session_is_401() {
    let bed = bed("nosession", true);
    for target in ["/api/plugins", "/api/home", "/api/settings", "/api/session"] {
        let answer = bed.server.handle(&request("GET", target, &[], ""));
        assert_eq!(answer.status, 401, "{target}");
        assert_eq!(body(&answer)["refusal"]["code"], "session");
    }
    let forged = format!("{COOKIE}={}", "a".repeat(64));
    let answer = bed.server.handle(&request(
        "GET",
        "/api/plugins",
        &[("cookie", forged.as_str())],
        "",
    ));
    assert_eq!(answer.status, 401);
    assert!(
        bed.seen.lock().unwrap().is_empty(),
        "the host was asked without a session"
    );
}

#[test]
fn a_login_link_works_once() {
    let bed = bed("once", true);
    let token = bed.server.store().issue_login(NOW).unwrap();
    let login = json!({"token": token}).to_string();
    let first = bed
        .server
        .handle(&request("POST", "/api/login", &[], &login));
    assert_eq!(first.status, 204);
    let second = bed
        .server
        .handle(&request("POST", "/api/login", &[], &login));
    assert_eq!(second.status, 401);
    assert_eq!(body(&second)["refusal"]["code"], "login_refused");
    assert!(header(&second, "Set-Cookie").is_none());
    let unknown = json!({"token": "b".repeat(64)}).to_string();
    let answer = bed
        .server
        .handle(&request("POST", "/api/login", &[], &unknown));
    assert_eq!(answer.status, 401);
}

#[test]
fn an_expired_login_link_is_refused() {
    let bed = bed("expired", true);
    let token = bed.server.store().issue_login(NOW).unwrap();
    bed.clock.store(NOW + LOGIN_SECONDS, Ordering::SeqCst);
    let answer = bed.server.handle(&request(
        "POST",
        "/api/login",
        &[],
        &json!({"token": token}).to_string(),
    ));
    assert_eq!(answer.status, 401);
    assert_eq!(body(&answer)["refusal"]["code"], "login_expired");
}

#[test]
fn logout_ends_the_session() {
    let bed = bed("logout", true);
    let cookie = sign_in(&bed);
    let ok = bed.server.handle(&request(
        "GET",
        "/api/session",
        &[("cookie", cookie.as_str())],
        "",
    ));
    assert_eq!(ok.status, 200);
    assert_eq!(body(&ok)["language"], "ru");
    assert_eq!(body(&ok)["prompt_check"], false);
    let out = bed.server.handle(&request(
        "POST",
        "/api/logout",
        &[("cookie", cookie.as_str())],
        "{}",
    ));
    assert_eq!(out.status, 204);
    assert!(header(&out, "Set-Cookie").unwrap().contains("Max-Age=0"));
    let after = bed.server.handle(&request(
        "GET",
        "/api/session",
        &[("cookie", cookie.as_str())],
        "",
    ));
    assert_eq!(after.status, 401);
}

#[test]
fn view_call_and_toggle_pass_through_unchanged() {
    let bed = bed("pass", true);
    let cookie = sign_in(&bed);
    let c = [("cookie", cookie.as_str())];

    let view = bed.server.handle(&request(
        "GET",
        "/api/plugins/nutrition/view/web?lang=en",
        &c,
        "",
    ));
    assert_eq!(view.status, 200);
    assert_eq!(body(&view), answers(&json!({"op": "view"}))["result"]);

    let args = json!({"day": "2026-11-30"});
    let call = bed.server.handle(&request(
        "POST",
        "/api/plugins/nutrition/call/nutrition_day",
        &c,
        &args.to_string(),
    ));
    assert_eq!(call.status, 200);
    let result = body(&call);
    assert_eq!(result, answers(&json!({"op": "call"}))["result"]);
    assert!(result["value"].is_null(), "unknown stays null, never 0");

    let toggle = bed.server.handle(&request(
        "POST",
        "/api/plugins/nutrition/toggle",
        &c,
        r#"{"enabled": false}"#,
    ));
    assert_eq!(toggle.status, 200);
    assert_eq!(
        body(&toggle),
        json!({"name": "nutrition", "enabled": false})
    );

    let seen = bed.seen.lock().unwrap().clone();
    assert_eq!(
        seen,
        vec![
            json!({"op": "view", "plugin": "nutrition", "view": "web", "lang": "en"}),
            json!({"op": "call", "plugin": "nutrition", "tool": "nutrition_day", "args": args, "lang": "ru"}),
            json!({"op": "toggle", "plugin": "nutrition", "enabled": false, "lang": "ru"}),
        ]
    );
}

#[test]
fn the_refusal_off_is_passed_through() {
    let bed = bed("off", true);
    let cookie = sign_in(&bed);
    let c = [("cookie", cookie.as_str())];
    for (method, target, payload) in [
        ("GET", "/api/plugins/budget/view/web", ""),
        ("POST", "/api/plugins/budget/call/budget_month", "{}"),
    ] {
        let answer = bed.server.handle(&request(method, target, &c, payload));
        assert_eq!(answer.status, 409, "{target}");
        assert_eq!(
            body(&answer),
            json!({"refusal": {"code": "off", "message": "budget is off; its data is kept"}})
        );
    }
}

#[test]
fn home_shows_waiting_and_says_what_is_not_available() {
    let bed = bed("home", true);
    let cookie = sign_in(&bed);
    let answer = bed.server.handle(&request(
        "GET",
        "/api/home",
        &[("cookie", cookie.as_str())],
        "",
    ));
    assert_eq!(answer.status, 200);
    let home = body(&answer);
    assert_eq!(home["waiting"][0]["id"], "w1");
    // The host's epoch stays; the API adds its wall time in the install's zone.
    assert_eq!(home["waiting"][0]["created_at"], 1_799_990_000);
    let (local, today) = if belgrade() {
        ("2027-01-15 06:13", "2027-01-15")
    } else {
        ("2027-01-15 05:13", "2027-01-15")
    };
    assert_eq!(home["waiting"][0]["created_local"], local);
    assert_eq!(home["today"], today);
    assert!(home["done"].is_null() && home["done_reason"] == "not_available");
    assert!(home["next"].is_null() && home["next_reason"] == "not_available");
}

/// Whether the zone database holds the test's zone; without it the API falls back to UTC.
fn belgrade() -> bool {
    paseka_api::zone::ZONEINFO_DIRS
        .iter()
        .any(|dir| Path::new(dir).join("Europe/Belgrade").is_file())
}

#[test]
fn the_logical_day_is_the_installs_not_the_browsers() {
    // NOW is 2027-01-15 08:00 UTC, 09:00 in Belgrade: before a day start of 10:00 the owner's
    // day is still the 14th, after one of 08:30 it is the 15th.
    for (day_start, today) in [
        (None, "2027-01-15"),
        (Some("10:00"), "2027-01-14"),
        (Some("08:30"), "2027-01-15"),
    ] {
        let bed = bed_with(
            &format!("today{}", day_start.unwrap_or("").replace(':', "")),
            false,
            day_start,
        );
        let cookie = sign_in(&bed);
        let c = [("cookie", cookie.as_str())];
        let settings = body(&bed.server.handle(&request("GET", "/api/settings", &c, "")));
        if belgrade() || day_start.is_none() {
            assert_eq!(settings["today"], today, "day start {day_start:?}");
        }
    }
}

#[test]
fn the_client_converts_no_epoch() {
    // Times are shown as the plugin or the API writes them in the install's zone (ADR-0130
    // section 4); a Date of Unix seconds would show them in the browser's zone.
    for name in ["/app.js", "/views.js"] {
        let (_, asset) = paseka_api::assets::find(name).unwrap();
        let text = String::from_utf8_lossy(asset.bytes);
        for banned in [
            "* 1000",
            "*1000",
            "Date.now",
            "getHours",
            "getTimezoneOffset",
        ] {
            assert!(!text.contains(banned), "{name} holds {banned}");
        }
        for (at, _) in text.match_indices("new Date(") {
            assert!(
                text[at..].starts_with("new Date(day + 'T12:00:00Z')"),
                "{name}: a Date not of a YYYY-MM-DD day at {at}"
            );
        }
    }
}

#[test]
fn a_host_that_is_down_is_unavailable() {
    let bed = bed("down", false);
    let cookie = sign_in(&bed);
    let c = [("cookie", cookie.as_str())];
    let answer = bed.server.handle(&request("GET", "/api/plugins", &c, ""));
    assert_eq!(answer.status, 503);
    assert_eq!(body(&answer)["refusal"]["code"], "unavailable");
    let home = bed.server.handle(&request("GET", "/api/home", &c, ""));
    assert_eq!(home.status, 200);
    assert_eq!(body(&home)["waiting_refusal"]["code"], "unavailable");
    let settings = bed.server.handle(&request("GET", "/api/settings", &c, ""));
    assert_eq!(settings.status, 200);
    assert_eq!(body(&settings)["timezone"], "Europe/Belgrade");
    assert_eq!(body(&settings)["writable"], false);
}

#[test]
fn foreign_hosts_origins_and_bodies_are_refused() {
    let bed = bed("checks", true);
    let cookie = sign_in(&bed);
    let rebound = bed.server.handle(&request(
        "GET",
        "/api/plugins",
        &[("cookie", cookie.as_str()), ("host", "evil.test:8760")],
        "",
    ));
    assert_eq!(rebound.status, 403);
    let cross = bed.server.handle(&request(
        "POST",
        "/api/plugins/nutrition/toggle",
        &[("cookie", cookie.as_str()), ("origin", "http://evil.test")],
        r#"{"enabled": true}"#,
    ));
    assert_eq!(cross.status, 403);
    let form = bed.server.handle(&request(
        "POST",
        "/api/plugins/nutrition/toggle",
        &[("cookie", cookie.as_str()), ("content-type", "text/plain")],
        r#"{"enabled": true}"#,
    ));
    assert_eq!(form.status, 415);
    let same = bed.server.handle(&request(
        "POST",
        "/api/plugins/nutrition/toggle",
        &[
            ("cookie", cookie.as_str()),
            ("origin", "http://127.0.0.1:8760"),
        ],
        r#"{"enabled": true}"#,
    ));
    assert_eq!(same.status, 200);
    let bad_name = bed.server.handle(&request(
        "GET",
        "/api/plugins/..%2f/view/web",
        &[("cookie", cookie.as_str())],
        "",
    ));
    assert_eq!(bad_name.status, 404);
}

#[test]
fn the_client_is_served_with_its_policy() {
    let bed = bed("assets", true);
    let index = bed.server.handle(&request("GET", "/", &[], ""));
    assert_eq!(index.status, 200);
    assert!(String::from_utf8_lossy(&index.body).contains("app.js"));
    assert!(
        header(&index, "Content-Security-Policy")
            .unwrap()
            .contains("default-src 'self'")
    );
    let tag = header(&index, "ETag").unwrap().to_owned();
    let again = bed.server.handle(&request(
        "GET",
        "/index.html",
        &[("if-none-match", tag.as_str())],
        "",
    ));
    assert_eq!(again.status, 304);
    let missing = bed.server.handle(&request("GET", "/nope.js", &[], ""));
    assert_eq!(missing.status, 404);
}

#[test]
fn the_nutrition_tab_is_drawn_only_by_known_renderers() {
    let path = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../plugins/nutrition/views/web.json");
    let text = fs::read_to_string(&path).unwrap();
    let _view: paseka_contracts::generated::c12::View = serde_json::from_str(&text).unwrap();
    let spec: Value = serde_json::from_str(&text).unwrap();
    for component in spec["components"].as_array().unwrap() {
        let kind = component["type"].as_str().unwrap();
        assert!(
            paseka_api::assets::COMPONENTS.contains(&kind),
            "no renderer of {kind}"
        );
    }
}

#[test]
fn the_nutrition_tab_shows_kbzhu_fat_and_carbs_included() {
    let path = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../plugins/nutrition/views/web.json");
    let spec: Value = serde_json::from_str(&fs::read_to_string(&path).unwrap()).unwrap();
    let components = spec["components"].as_array().unwrap();
    let stats: Vec<&str> = components
        .iter()
        .filter(|c| c["type"] == "stat")
        .filter_map(|c| c["metric"].as_str())
        .collect();
    assert_eq!(
        stats[..4],
        ["energy_kcal", "protein_g", "fat_g", "carbs_g"],
        "{stats:?}"
    );
    let metrics = |id: &str| -> Vec<String> {
        let component = components.iter().find(|c| c["id"] == id).unwrap();
        component["metrics"]
            .as_array()
            .unwrap()
            .iter()
            .filter_map(|m| m.as_str().map(str::to_owned))
            .collect()
    };
    for id in ["week", "month"] {
        let have = metrics(id);
        for key in ["energy_kcal", "protein_g", "fat_g", "carbs_g"] {
            assert!(have.iter().any(|m| m == key), "{id} has no {key}: {have:?}");
        }
    }
}
