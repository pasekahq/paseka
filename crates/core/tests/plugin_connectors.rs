//! The plugin host's client operation `connectors` (ADR-0159 section 6): `paseka-plugins serve`
//! runs `paseka-tg connector NAME` for each connector beside it, built with the
//! `connector-loopback-http` test switch, against a loopback fake of the checks; each state, its
//! todo, the guide in the request's language, and no key in any answer.

mod common;

use std::fs;
use std::path::Path;
use std::process::{Child, Command, Stdio};
use std::thread;
use std::time::{Duration, Instant};

use common::Scratch;
use common::checks::{Checks, KEYS, put_keys, tg_beside};
use paseka_contracts::generated::c12::{
    ClientOp, ClientRequest, ConnectorCapability, ConnectorEntry, ConnectorGuideStep,
    ConnectorState, Lang,
};
use paseka_core::plugins::client;

struct Daemon(Child);

impl Drop for Daemon {
    fn drop(&mut self) {
        let _ = self.0.kill();
        let _ = self.0.wait();
    }
}

/// `paseka-plugins serve` on a config whose stash is `stash`, its checks sent to `url`.
fn serve(dir: &Path, stash: &Path, url: &str) -> (Daemon, std::path::PathBuf) {
    let exe = Path::new(env!("CARGO_BIN_EXE_paseka-plugins"));
    tg_beside(exe);
    let socket = dir.join("plugins.sock");
    let config = dir.join("paseka.toml");
    let plugins = dir.join("plugins");
    fs::create_dir_all(&plugins).expect("plugins dir");
    fs::write(
        &config,
        format!(
            "[plugins]\ndir = \"{}\"\nstate = \"{}\"\nsocket = \"{}\"\nlisten = \"127.0.0.1:0\"\n\n\
             [stash]\ndir = \"{}\"\n",
            plugins.display(),
            dir.join("state").display(),
            socket.display(),
            stash.display(),
        ),
    )
    .expect("config");
    let child = Command::new(exe)
        .args(["serve", "--config"])
        .arg(&config)
        .env("PASEKA_CONNECTOR_TEST_URL", url)
        .env_remove("PASEKA_CONFIG")
        .stdin(Stdio::null())
        .spawn()
        .expect("spawn paseka-plugins");
    let daemon = Daemon(child);
    let until = Instant::now() + Duration::from_secs(20);
    while std::os::unix::net::UnixStream::connect(&socket).is_err() {
        assert!(Instant::now() < until, "the host did not start");
        thread::sleep(Duration::from_millis(50));
    }
    (daemon, socket)
}

/// The host's `connectors` answer in `lang`, checked to hold no key.
fn connectors_in(socket: &Path, lang: Lang) -> Vec<ConnectorEntry> {
    let request = ClientRequest {
        op: ClientOp::Connectors,
        lang: Some(lang),
        plugin: None,
        enabled: None,
        view: None,
        tool: None,
        args: None,
        key: None,
        value: None,
        valid_from: None,
        id: None,
        text: None,
        offer_id: None,
        used: None,
    };
    let answer = client::send(socket, &request).expect("answer");
    let text = serde_json::to_string(&answer).expect("encode");
    for (_, key) in KEYS {
        assert!(!text.contains(key), "a key is in the answer: {text}");
    }
    assert!(answer.ok, "{text}");
    serde_json::from_value(answer.result.expect("result")).expect("ConnectorEntry list")
}

/// The host's `connectors` answer in English with each guide checked and taken out, so that the
/// rest compares whole.
fn connectors(socket: &Path) -> Vec<ConnectorEntry> {
    let mut entries = connectors_in(socket, Lang::En);
    for entry in &mut entries {
        let guide = entry.guide.take();
        match GUIDES.iter().find(|(name, ..)| *name == entry.name) {
            Some(want) => checked_guide(&guide.expect("a guide"), want),
            None => assert_eq!(guide, None, "{}", entry.name),
        }
    }
    entries
}

/// Each connector with a guide, its secret and the links its guide opens, in order.
const GUIDES: [(&str, &str, &[&str]); 2] = [
    (
        "github",
        "GITHUB_TOKEN",
        &[
            "https://github.com/settings/personal-access-tokens/new",
            "https://github.com/settings/tokens/new",
        ],
    ),
    (
        "cloudflare",
        "CLOUDFLARE_API_TOKEN",
        &["https://dash.cloudflare.com/profile/api-tokens"],
    ),
];

/// Checks that `steps` open the links of `want` in its order and that the last one names
/// `/secret` with its secret.
fn checked_guide(steps: &[ConnectorGuideStep], want: &(&str, &str, &[&str])) {
    let (name, secret, want) = *want;
    let links: Vec<&str> = steps
        .iter()
        .flat_map(|step| step.links.iter().flatten())
        .map(String::as_str)
        .collect();
    assert_eq!(links, want, "{name}: {steps:?}");
    let last = &steps.last().expect("a step").text;
    assert!(last.contains(&format!("/secret {secret}")), "{last}");
}

/// What each check calls, in registry order.
const CALLS: [&str; 5] = [
    "the key-for-token exchange at personal.connectapi.garmin.com",
    "the contents call of one page at api.exa.ai",
    "the model list at api.groq.com",
    "the signed-in user at api.github.com",
    "the token verification at api.cloudflare.com",
];

/// One entry per connector in registry order, each in `state` with the line and todo `line`
/// gives for its index.
fn entries(
    state: ConnectorState,
    line: impl Fn(usize) -> (String, Option<String>),
) -> Vec<ConnectorEntry> {
    [
        ("garmin", "Garmin", ConnectorCapability::Source),
        ("exa", "Exa", ConnectorCapability::Tools),
        ("groq", "Groq", ConnectorCapability::Service),
        ("github", "GitHub", ConnectorCapability::Tools),
        ("cloudflare", "Cloudflare", ConnectorCapability::Tools),
    ]
    .into_iter()
    .enumerate()
    .map(|(i, (name, title, capability))| {
        let (observed, todo) = line(i);
        ConnectorEntry {
            name: name.to_owned(),
            title: title.to_owned(),
            capabilities: vec![capability],
            secret: KEYS[i].0.to_owned(),
            state,
            observed,
            todo,
            guide: None,
        }
    })
    .collect()
}

#[test]
fn connectors_gives_each_state_with_its_todo_and_never_the_key() {
    let dir = Scratch::new();
    let stash = dir.0.join("stash");
    let checks = Checks::start();
    let (_daemon, socket) = serve(&dir.0, &stash, &checks.url);

    assert_eq!(
        connectors(&socket),
        entries(ConnectorState::NotConnected, |i| (
            format!("not connected: no {} in the stash", KEYS[i].0),
            None
        ))
    );
    assert!(
        checks
            .requests
            .recv_timeout(Duration::from_millis(200))
            .is_err()
    );

    put_keys(&stash, &KEYS.map(|(name, _)| name));

    assert_eq!(
        connectors(&socket),
        entries(ConnectorState::Connected, |i| (
            format!("connected: {} answered HTTP 200", CALLS[i]),
            None
        ))
    );
    checks.answer("401 Unauthorized");
    assert_eq!(
        connectors(&socket),
        entries(ConnectorState::Failing, |i| (
            format!("paseka-tg connector: {} answered HTTP 401", CALLS[i]),
            Some(format!(
                "send the bot /secret with the name {} and a key that works",
                KEYS[i].0
            ))
        ))
    );
    checks.answer("503 Service Unavailable");
    assert_eq!(
        connectors(&socket),
        entries(ConnectorState::Failing, |i| (
            format!("paseka-tg connector: {} answered HTTP 503", CALLS[i]),
            Some(
                "check again later: the service is limiting calls, failing or unreachable"
                    .to_owned()
            )
        ))
    );
    let mut requests: Vec<String> = checks.requests.try_iter().collect();
    requests.sort();
    let mut want: Vec<String> = [
        "GET /client/v4/user/tokens/verify HTTP/1.1",
        "GET /openai/v1/models HTTP/1.1",
        "GET /user HTTP/1.1",
        "POST /contents HTTP/1.1",
        "POST /personalapitoken-service/personal-api/personal-api-key/token HTTP/1.1",
    ]
    .iter()
    .flat_map(|line| [line.to_string(), line.to_string(), line.to_string()])
    .collect();
    want.sort();
    assert_eq!(requests, want);
}

#[test]
fn connectors_gives_each_guide_in_the_request_language_with_the_same_links_per_step() {
    let dir = Scratch::new();
    let stash = dir.0.join("stash");
    let checks = Checks::start();
    let (_daemon, socket) = serve(&dir.0, &stash, &checks.url);

    let en = connectors_in(&socket, Lang::En);
    let ru = connectors_in(&socket, Lang::Ru);

    let guide = |entries: &[ConnectorEntry], name: &str| {
        entries
            .iter()
            .find(|entry| entry.name == name)
            .expect("in the answer")
            .guide
            .clone()
    };
    for name in ["garmin", "exa", "groq"] {
        assert_eq!(guide(&en, name), None, "{name}");
        assert_eq!(guide(&ru, name), None, "{name}");
    }
    for want in &GUIDES {
        let name = want.0;
        let en = guide(&en, name).expect("an English guide");
        let ru = guide(&ru, name).expect("a Russian guide");
        checked_guide(&en, want);
        checked_guide(&ru, want);
        assert_eq!(en.len(), ru.len(), "{name}");
        for (en, ru) in en.iter().zip(&ru) {
            assert_eq!(en.links, ru.links, "{name}");
            assert!(en.text.is_ascii(), "{}", en.text);
            assert!(
                ru.text
                    .chars()
                    .any(|c| ('\u{0400}'..='\u{04ff}').contains(&c)),
                "{}",
                ru.text
            );
        }
    }
}
