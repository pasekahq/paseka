//! The plugin host's client operation `connectors` (ADR-0159 section 6): `paseka-plugins serve`
//! runs `paseka-tg connector garmin` beside it, built with the `connector-loopback-http` test
//! switch, against a loopback fake of Garmin's key-for-token exchange; each state, its todo, and
//! the key in no answer.

mod common;

use std::fs;
use std::io::{BufRead, BufReader, Write};
use std::net::TcpListener;
use std::path::Path;
use std::process::{Child, Command, Stdio};
use std::sync::mpsc::{self, Receiver};
use std::thread;
use std::time::{Duration, Instant};

use common::Scratch;
use paseka_contracts::generated::c12::{
    ClientOp, ClientRequest, ConnectorCapability, ConnectorEntry, ConnectorState, Lang,
};
use paseka_core::plugins::client;
use paseka_stash::{Secret, Store};

const KEY: &str = "synthetic-garmin-key-7c2a";
const CALL: &str = "the key-for-token exchange at personal.connectapi.garmin.com";

struct Daemon(Child);

impl Drop for Daemon {
    fn drop(&mut self) {
        let _ = self.0.kill();
        let _ = self.0.wait();
    }
}

/// A fake that answers one connection per status of `statuses`, in order; the receiver gets
/// each request line.
fn fake(statuses: &'static [&'static str]) -> (String, Receiver<String>) {
    let listener = TcpListener::bind("127.0.0.1:0").expect("bind");
    let url = format!("http://{}", listener.local_addr().expect("addr"));
    let (tx, rx) = mpsc::channel();
    thread::spawn(move || {
        for status in statuses {
            let (stream, _) = listener.accept().expect("accept");
            let mut reader = BufReader::new(stream.try_clone().expect("clone"));
            let mut head = Vec::new();
            loop {
                let mut line = String::new();
                reader.read_line(&mut line).expect("read");
                let line = line.trim_end().to_owned();
                if line.is_empty() {
                    break;
                }
                head.push(line);
            }
            let mut stream = stream;
            write!(
                stream,
                "HTTP/1.1 {status}\r\nContent-Length: 0\r\nConnection: close\r\n\r\n"
            )
            .expect("answer");
            let _ = tx.send(head.swap_remove(0));
        }
    });
    (url, rx)
}

/// `paseka-plugins serve` on a config whose stash is `stash`, its checks sent to `url`.
fn serve(dir: &Path, stash: &Path, url: &str) -> (Daemon, std::path::PathBuf) {
    let exe = Path::new(env!("CARGO_BIN_EXE_paseka-plugins"));
    let tg = exe.with_file_name("paseka-tg");
    assert!(
        tg.is_file(),
        "no paseka-tg beside {}; build the workspace with its features \
         (cargo test --workspace --all-features)",
        exe.display()
    );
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

/// The host's `connectors` answer in English, checked to hold no key.
fn connectors(socket: &Path) -> Vec<ConnectorEntry> {
    let request = ClientRequest {
        op: ClientOp::Connectors,
        lang: Some(Lang::En),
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
    assert!(!text.contains(KEY), "the key is in the answer: {text}");
    assert!(answer.ok, "{text}");
    serde_json::from_value(answer.result.expect("result")).expect("ConnectorEntry list")
}

fn garmin(state: ConnectorState, observed: &str, todo: Option<&str>) -> Vec<ConnectorEntry> {
    vec![ConnectorEntry {
        name: "garmin".to_owned(),
        title: "Garmin".to_owned(),
        capabilities: vec![ConnectorCapability::Source],
        secret: "GARMIN_API_KEY".to_owned(),
        state,
        observed: observed.to_owned(),
        todo: todo.map(str::to_owned),
    }]
}

#[test]
fn connectors_gives_each_state_with_its_todo_and_never_the_key() {
    let dir = Scratch::new();
    let stash = dir.0.join("stash");
    let (url, calls) = fake(&["200 OK", "401 Unauthorized", "503 Service Unavailable"]);
    let (_daemon, socket) = serve(&dir.0, &stash, &url);

    assert_eq!(
        connectors(&socket),
        garmin(
            ConnectorState::NotConnected,
            "not connected: no GARMIN_API_KEY in the stash",
            None
        )
    );
    assert!(calls.recv_timeout(Duration::from_millis(200)).is_err());

    let secret = Secret {
        name: "GARMIN_API_KEY".to_owned(),
        comment: String::new(),
        value: KEY.to_owned(),
    };
    Store::new(&stash).put(&secret, 1).expect("put");

    assert_eq!(
        connectors(&socket),
        garmin(
            ConnectorState::Connected,
            &format!("connected: {CALL} answered HTTP 200"),
            None
        )
    );
    assert_eq!(
        connectors(&socket),
        garmin(
            ConnectorState::Failing,
            &format!("paseka-tg connector: {CALL} answered HTTP 401"),
            Some("send the bot /secret with the name GARMIN_API_KEY and a key that works")
        )
    );
    assert_eq!(
        connectors(&socket),
        garmin(
            ConnectorState::Failing,
            &format!("paseka-tg connector: {CALL} answered HTTP 503"),
            Some("check again later: the service is limiting calls, failing or unreachable")
        )
    );
    let requests: Vec<String> = calls.try_iter().collect();
    assert_eq!(requests.len(), 3, "{requests:?}");
    assert!(
        requests
            .iter()
            .all(|r| r.starts_with("POST /personalapitoken-service/")),
        "{requests:?}"
    );
}
