//! `paseka-tg connector NAME` for every connector of the registry against a loopback fake of its
//! check, reached through the `connector-loopback-http` test switch: the exit status and the one
//! line of each outcome, the request it sends with its `Accept` and `User-Agent`, and the key in
//! none of the outputs.

#[allow(
    dead_code,
    reason = "the other test crates use other parts of the shared support"
)]
mod support {
    pub(crate) mod process;
    pub(crate) mod scratch;
}

use std::fs;
use std::io::{BufRead, BufReader, Read, Write};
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

/// One connector's check as the fake sees it.
struct Case {
    name: &'static str,
    secret: &'static str,
    key: &'static str,
    call: &'static str,
    request_line: &'static str,
    /// The start of the lowercased header line that carries the key.
    carrier: &'static str,
    body: &'static str,
    /// The lowercased `Accept` header line.
    accept: &'static str,
}

const CASES: [Case; 5] = [
    Case {
        name: "garmin",
        secret: "GARMIN_API_KEY",
        key: "garmin-garmin-1111",
        call: "the key-for-token exchange at personal.connectapi.garmin.com",
        request_line: "POST /personalapitoken-service/personal-api/personal-api-key/token HTTP/1.1",
        carrier: "authorization: apikey ",
        body: "",
        accept: "accept: */*",
    },
    Case {
        name: "exa",
        secret: "EXA_API_KEY",
        key: "exa-exa-exa-1111",
        call: "the contents call of one page at api.exa.ai",
        request_line: "POST /contents HTTP/1.1",
        carrier: "x-api-key: ",
        body: r#"{"urls":["https://exa.ai"]}"#,
        accept: "accept: */*",
    },
    Case {
        name: "groq",
        secret: "GROQ_API_KEY",
        key: "groq-groq-groq-1111",
        call: "the model list at api.groq.com",
        request_line: "GET /openai/v1/models HTTP/1.1",
        carrier: "authorization: bearer ",
        body: "",
        accept: "accept: */*",
    },
    Case {
        name: "github",
        secret: "GITHUB_TOKEN",
        key: "github-github-0000",
        call: "the signed-in user at api.github.com",
        request_line: "GET /user HTTP/1.1",
        carrier: "authorization: bearer ",
        body: "",
        accept: "accept: application/vnd.github+json",
    },
    Case {
        name: "cloudflare",
        secret: "CLOUDFLARE_API_TOKEN",
        key: "cloudflare-cloudflare-0000",
        call: "the token verification at api.cloudflare.com",
        request_line: "GET /client/v4/user/tokens/verify HTTP/1.1",
        carrier: "authorization: bearer ",
        body: "",
        accept: "accept: application/json",
    },
];

/// What the fake received: the request line, its headers with their names as sent, and the body.
struct Received {
    head: Vec<String>,
    body: String,
}

/// A fake that answers one request with `status` and `body`.
fn fake(status: &str, body: &'static str) -> (String, Receiver<Received>) {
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
        let length = head
            .iter()
            .find_map(|line| {
                let (name, value) = line.split_once(':')?;
                name.eq_ignore_ascii_case("content-length")
                    .then(|| value.trim().parse::<usize>().expect("length"))
            })
            .unwrap_or(0);
        let mut sent = vec![0; length];
        reader.read_exact(&mut sent).expect("body");
        let mut stream = stream;
        write!(
            stream,
            "HTTP/1.1 {status}\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
            body.len()
        )
        .expect("answer");
        let _ = tx.send(Received {
            head,
            body: String::from_utf8(sent).expect("UTF-8 body"),
        });
    });
    (url, rx)
}

/// `paseka.toml` with the stash under `dir`, holding the case's key when `key` is set.
fn config(dir: &Scratch, case: &Case, key: bool) -> PathBuf {
    let stash = dir.path("stash");
    if key {
        let secret = Secret {
            name: case.secret.to_owned(),
            comment: String::new(),
            value: case.key.to_owned(),
        };
        Store::new(&stash).put(&secret, 1).expect("put");
    }
    let path = dir.path("paseka.toml");
    fs::write(&path, format!("[stash]\ndir = \"{}\"\n", stash.display())).expect("config");
    path
}

fn check(case: &Case, config: &PathBuf, url: &str) -> Output {
    let output = Command::new(env!("CARGO_BIN_EXE_paseka-tg"))
        .args(["connector", case.name, "--config"])
        .arg(config)
        .env("PASEKA_CONNECTOR_TEST_URL", url)
        .output()
        .expect("run paseka-tg connector");
    for text in [stdout(&output), stderr(&output)] {
        assert!(!text.contains(case.key), "the key is in the output: {text}");
    }
    output
}

#[test]
fn without_its_key_in_the_stash_a_connector_is_not_connected_and_nothing_is_called() {
    for case in &CASES {
        let dir = Scratch::new(&format!("connector-none-{}", case.name));
        let (url, rx) = fake("200 OK", "");

        let output = check(case, &config(&dir, case, false), &url);

        assert_eq!(
            output.status.code(),
            Some(i32::from(NOT_CONNECTED_EXIT)),
            "{}",
            stderr(&output)
        );
        assert_eq!(
            stdout(&output),
            format!("not connected: no {} in the stash\n", case.secret)
        );
        assert_eq!(stderr(&output), "");
        assert!(rx.recv_timeout(Duration::from_millis(200)).is_err());
    }
}

#[test]
fn a_key_the_service_accepts_passes_and_travels_only_in_the_check_header() {
    for case in &CASES {
        let dir = Scratch::new(&format!("connector-ok-{}", case.name));
        let (url, rx) = fake("200 OK", "synthetic.answer.body");

        let output = check(case, &config(&dir, case, true), &url);

        assert_eq!(output.status.code(), Some(0), "{}", stderr(&output));
        assert_eq!(
            stdout(&output),
            format!("connected: {} answered HTTP 200\n", case.call)
        );
        assert_eq!(stderr(&output), "");
        let received = rx
            .recv_timeout(Duration::from_secs(5))
            .expect("one request");
        let head = &received.head;
        assert_eq!(head[0], case.request_line);
        let carrying: Vec<&String> = head.iter().filter(|line| line.contains(case.key)).collect();
        assert_eq!(carrying.len(), 1, "{head:?}");
        assert!(
            carrying[0].to_ascii_lowercase().starts_with(case.carrier),
            "{head:?}"
        );
        assert_eq!(received.body, case.body, "{}", case.name);
        let lower: Vec<String> = head.iter().map(|line| line.to_ascii_lowercase()).collect();
        assert!(lower.iter().any(|line| line == case.accept), "{head:?}");
        assert!(
            lower
                .iter()
                .any(|line| line.starts_with("user-agent: paseka-tg/")),
            "{head:?}"
        );
        if !case.body.is_empty() {
            assert!(
                head.iter()
                    .any(|line| line.eq_ignore_ascii_case("content-type: application/json")),
                "{head:?}"
            );
        }
    }
}

#[test]
fn a_key_the_service_refuses_fails_with_the_status() {
    for case in &CASES {
        let dir = Scratch::new(&format!("connector-401-{}", case.name));
        let (url, _rx) = fake("401 Unauthorized", "");

        let output = check(case, &config(&dir, case, true), &url);

        assert_eq!(output.status.code(), Some(1));
        assert_eq!(stdout(&output), "");
        assert_eq!(
            stderr(&output),
            format!("paseka-tg connector: {} answered HTTP 401\n", case.call)
        );
    }
}

#[test]
fn an_unreachable_endpoint_is_unavailable_with_the_transport_error() {
    let case = &CASES[0];
    let dir = Scratch::new("connector-down");
    let url = {
        let listener = TcpListener::bind("127.0.0.1:0").expect("bind");
        format!("http://{}", listener.local_addr().expect("addr"))
    };

    let output = check(case, &config(&dir, case, true), &url);

    assert_eq!(output.status.code(), Some(i32::from(UNAVAILABLE_EXIT)));
    assert_eq!(stdout(&output), "");
    assert!(
        stderr(&output).starts_with(&format!("paseka-tg connector: {} failed: ", case.call)),
        "{}",
        stderr(&output)
    );
}
