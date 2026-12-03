//! `paseka-tg connector garmin` against a loopback fake of Garmin's key-for-token exchange,
//! reached through the `connector-loopback-http` test switch: the exit status and the one line
//! of each outcome, and the key in none of them.

#[allow(
    dead_code,
    reason = "the other test crates use other parts of the shared support"
)]
mod support {
    pub(crate) mod process;
    pub(crate) mod scratch;
}

use std::fs;
use std::io::{BufRead, BufReader, Write};
use std::net::TcpListener;
use std::path::PathBuf;
use std::process::{Command, Output};
use std::sync::mpsc::{self, Receiver};
use std::thread;
use std::time::Duration;

use paseka_stash::connectors::{NOT_CONNECTED_EXIT, UNAVAILABLE_EXIT};
use paseka_stash::{Secret, Store};
use support::process::{stderr, stdout};
use support::scratch::Scratch;

const KEY: &str = "synthetic-garmin-key-5d1e";
const TOKEN_PATH: &str = "/personalapitoken-service/personal-api/personal-api-key/token";
const CALL: &str = "the key-for-token exchange at personal.connectapi.garmin.com";

/// A fake that answers one request with `status` and `body`; the receiver gets the request line
/// and its headers, lowercased names.
fn fake(status: &str, body: &'static str) -> (String, Receiver<Vec<String>>) {
    let listener = TcpListener::bind("127.0.0.1:0").expect("bind");
    let url = format!("http://{}", listener.local_addr().expect("addr"));
    let status = status.to_owned();
    let (tx, rx) = mpsc::channel();
    thread::spawn(move || {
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
            "HTTP/1.1 {status}\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
            body.len()
        )
        .expect("answer");
        let _ = tx.send(head);
    });
    (url, rx)
}

/// `paseka.toml` with the stash under `dir`, holding the Garmin key when `key` is set.
fn config(dir: &Scratch, key: bool) -> PathBuf {
    let stash = dir.path("stash");
    if key {
        let secret = Secret {
            name: "GARMIN_API_KEY".to_owned(),
            comment: String::new(),
            value: KEY.to_owned(),
        };
        Store::new(&stash).put(&secret, 1).expect("put");
    }
    let path = dir.path("paseka.toml");
    fs::write(&path, format!("[stash]\ndir = \"{}\"\n", stash.display())).expect("config");
    path
}

fn check(config: &PathBuf, url: &str) -> Output {
    let output = Command::new(env!("CARGO_BIN_EXE_paseka-tg"))
        .args(["connector", "garmin", "--config"])
        .arg(config)
        .env("PASEKA_CONNECTOR_TEST_URL", url)
        .output()
        .expect("run paseka-tg connector");
    for text in [stdout(&output), stderr(&output)] {
        assert!(!text.contains(KEY), "the key is in the output: {text}");
    }
    output
}

#[test]
fn without_the_key_in_the_stash_garmin_is_not_connected_and_nothing_is_called() {
    let dir = Scratch::new("connector-none");
    let (url, rx) = fake("200 OK", "");

    let output = check(&config(&dir, false), &url);

    assert_eq!(
        output.status.code(),
        Some(i32::from(NOT_CONNECTED_EXIT)),
        "{}",
        stderr(&output)
    );
    assert_eq!(
        stdout(&output),
        "not connected: no GARMIN_API_KEY in the stash\n"
    );
    assert_eq!(stderr(&output), "");
    assert!(rx.recv_timeout(Duration::from_millis(200)).is_err());
}

#[test]
fn a_key_garmin_accepts_passes_and_travels_only_in_the_apikey_header() {
    let dir = Scratch::new("connector-ok");
    let (url, rx) = fake("200 OK", "synthetic.token.body");

    let output = check(&config(&dir, true), &url);

    assert_eq!(output.status.code(), Some(0), "{}", stderr(&output));
    assert_eq!(
        stdout(&output),
        format!("connected: {CALL} answered HTTP 200\n")
    );
    assert_eq!(stderr(&output), "");
    let head = rx
        .recv_timeout(Duration::from_secs(5))
        .expect("one request");
    assert_eq!(head[0], format!("POST {TOKEN_PATH} HTTP/1.1"));
    let carrying: Vec<&String> = head.iter().filter(|line| line.contains(KEY)).collect();
    assert_eq!(carrying.len(), 1, "{head:?}");
    assert!(
        carrying[0]
            .to_ascii_lowercase()
            .starts_with("authorization: apikey "),
        "{head:?}"
    );
}

#[test]
fn a_key_garmin_refuses_fails_with_the_status() {
    let dir = Scratch::new("connector-401");
    let (url, _rx) = fake("401 Unauthorized", "");

    let output = check(&config(&dir, true), &url);

    assert_eq!(output.status.code(), Some(1));
    assert_eq!(stdout(&output), "");
    assert_eq!(
        stderr(&output),
        format!("paseka-tg connector: {CALL} answered HTTP 401\n")
    );
}

#[test]
fn an_unreachable_endpoint_is_unavailable_with_the_transport_error() {
    let dir = Scratch::new("connector-down");
    let url = {
        let listener = TcpListener::bind("127.0.0.1:0").expect("bind");
        format!("http://{}", listener.local_addr().expect("addr"))
    };

    let output = check(&config(&dir, true), &url);

    assert_eq!(output.status.code(), Some(i32::from(UNAVAILABLE_EXIT)));
    assert_eq!(stdout(&output), "");
    assert!(
        stderr(&output).starts_with(&format!("paseka-tg connector: {CALL} failed: ")),
        "{}",
        stderr(&output)
    );
}
