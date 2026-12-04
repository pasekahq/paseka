//! `paseka-tg connector NAME` for every connector of the registry against a loopback fake of its
//! check, reached through the `connector-loopback-http` test switch: the exit status and the one
//! line of each outcome, the request it sends with its `Accept` and `User-Agent`, and the key in
//! none of the outputs.

#[allow(
    dead_code,
    reason = "the other test crates use other parts of the shared support"
)]
mod support {
    pub(crate) mod fake_service;
    pub(crate) mod process;
    pub(crate) mod scratch;
}

use std::fs;
use std::io::{BufRead, BufReader, Write};
use std::net::TcpListener;
use std::path::PathBuf;
use std::process::{Command, Output};
use std::sync::{Arc, Mutex};
use std::thread;
use std::time::Duration;

use paseka_stash::connectors::{NOT_CONNECTED_EXIT, UNAVAILABLE_EXIT};
use paseka_stash::{Secret, Store};
use support::fake_service::fake;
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
        // A user's token: the prefix keeps it on the user path, the header check's own.
        key: "cfut_cloudflare-cloudflare-0000",
        call: "the token verification at api.cloudflare.com",
        request_line: "GET /client/v4/user/tokens/verify HTTP/1.1",
        carrier: "authorization: bearer ",
        body: "",
        accept: "accept: application/json",
    },
];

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

/// The account id of the recorded Cloudflare answers, made synthetic.
const CF_ACCOUNT: &str = "0123456789abcdef0123456789abcdef";
/// Cloudflare's answer to a token the path does not accept, as recorded for an account's token
/// at the user path.
const CF_INVALID: &str = r#"{"success":false,"errors":[{"code":1000,"message":"Invalid API Token"}],"messages":[],"result":null}"#;
/// Cloudflare's answer to a token it accepts, as recorded, its id made synthetic.
const CF_VALID: &str = r#"{"result":{"id":"synthid0000","status":"active"},"success":true,"errors":[],"messages":[{"code":10000,"message":"This API Token is valid and active","type":null}]}"#;

/// The recorded account list of one account, its id and name made synthetic.
fn cf_accounts() -> String {
    format!(
        r#"{{"result":[{{"id":"{CF_ACCOUNT}","name":"Example account","type":"standard","settings":{{"enforce_twofactor":false}},"created_on":"2025-01-01T00:00:00.000000Z"}}],"result_info":{{"page":1,"per_page":50,"total_pages":1,"count":1,"total_count":1}},"success":true,"errors":[],"messages":[]}}"#
    )
}

/// A fake Cloudflare that answers every request by its request line: the user path with
/// `user`, the account list with one account and that account's verification with `account`,
/// each a status and the recorded body; it records the request lines.
fn cloudflare(
    user: (&'static str, &'static str),
    account: (&'static str, &'static str),
) -> (String, Arc<Mutex<Vec<String>>>) {
    let listener = TcpListener::bind("127.0.0.1:0").expect("bind");
    let url = format!("http://{}", listener.local_addr().expect("addr"));
    let seen = Arc::new(Mutex::new(Vec::new()));
    let log = Arc::clone(&seen);
    let accounts = cf_accounts();
    thread::spawn(move || {
        for stream in listener.incoming() {
            let stream = stream.expect("accept");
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
            let line = head[0].clone();
            let (status, body) = if line.starts_with("GET /client/v4/user/tokens/verify ") {
                (user.0, user.1.to_owned())
            } else if line.starts_with("GET /client/v4/accounts?per_page=50 ") {
                ("200 OK", accounts.clone())
            } else if line.starts_with(&format!(
                "GET /client/v4/accounts/{CF_ACCOUNT}/tokens/verify "
            )) {
                (account.0, account.1.to_owned())
            } else {
                ("404 Not Found", "{}".to_owned())
            };
            log.lock().expect("lock").push(line);
            let mut stream = stream;
            write!(
                stream,
                "HTTP/1.1 {status}\r\nContent-Type: application/json\r\nContent-Length: {}\r\n\
                 Connection: close\r\n\r\n{body}",
                body.len()
            )
            .expect("answer");
        }
    });
    (url, seen)
}

/// The cloudflare case with the token `key`.
fn cloudflare_case(key: &'static str) -> Case {
    Case { key, ..CASES[4] }
}

const USER_VERIFY: &str = "GET /client/v4/user/tokens/verify HTTP/1.1";
const ACCOUNTS: &str = "GET /client/v4/accounts?per_page=50 HTTP/1.1";

fn account_verify() -> String {
    format!("GET /client/v4/accounts/{CF_ACCOUNT}/tokens/verify HTTP/1.1")
}

#[test]
fn an_account_token_verifies_at_its_account_and_never_at_the_user_path() {
    let case = cloudflare_case("cfat_cloudflare-account-0000");
    let dir = Scratch::new("connector-cf-account");
    let (url, seen) = cloudflare(("401 Unauthorized", CF_INVALID), ("200 OK", CF_VALID));

    let output = check(&case, &config(&dir, &case, true), &url);

    assert_eq!(output.status.code(), Some(0), "{}", stderr(&output));
    assert_eq!(
        stdout(&output),
        "connected: the token verification at api.cloudflare.com answered HTTP 200\n"
    );
    assert_eq!(
        *seen.lock().expect("lock"),
        [ACCOUNTS.to_owned(), account_verify()]
    );
}

#[test]
fn an_account_token_its_account_refuses_fails_with_that_status() {
    let case = cloudflare_case("cfat_cloudflare-account-1111");
    let dir = Scratch::new("connector-cf-account-401");
    let (url, seen) = cloudflare(("200 OK", CF_VALID), ("401 Unauthorized", CF_INVALID));

    let output = check(&case, &config(&dir, &case, true), &url);

    assert_eq!(output.status.code(), Some(1));
    assert_eq!(
        stderr(&output),
        "paseka-tg connector: the token verification at api.cloudflare.com answered HTTP 401\n"
    );
    assert_eq!(
        *seen.lock().expect("lock"),
        [ACCOUNTS.to_owned(), account_verify()]
    );
}

#[test]
fn a_user_token_the_user_path_refuses_is_not_tried_at_an_account() {
    let case = cloudflare_case("cfut_cloudflare-user-1111");
    let dir = Scratch::new("connector-cf-user-401");
    let (url, seen) = cloudflare(("401 Unauthorized", CF_INVALID), ("200 OK", CF_VALID));

    let output = check(&case, &config(&dir, &case, true), &url);

    assert_eq!(output.status.code(), Some(1));
    assert_eq!(*seen.lock().expect("lock"), [USER_VERIFY.to_owned()]);
}

#[test]
fn a_token_without_a_prefix_refused_as_a_user_token_passes_as_an_account_token() {
    let case = cloudflare_case("cloudflare-old-0000");
    let dir = Scratch::new("connector-cf-old");
    let (url, seen) = cloudflare(("401 Unauthorized", CF_INVALID), ("200 OK", CF_VALID));

    let output = check(&case, &config(&dir, &case, true), &url);

    assert_eq!(output.status.code(), Some(0), "{}", stderr(&output));
    assert_eq!(
        stdout(&output),
        "connected: the token verification at api.cloudflare.com answered HTTP 200\n"
    );
    assert_eq!(
        *seen.lock().expect("lock"),
        [
            USER_VERIFY.to_owned(),
            ACCOUNTS.to_owned(),
            account_verify()
        ]
    );
}

#[test]
fn a_token_without_a_prefix_the_user_path_accepts_stops_there() {
    let case = cloudflare_case("cloudflare-old-1111");
    let dir = Scratch::new("connector-cf-old-user");
    let (url, seen) = cloudflare(("200 OK", CF_VALID), ("401 Unauthorized", CF_INVALID));

    let output = check(&case, &config(&dir, &case, true), &url);

    assert_eq!(output.status.code(), Some(0), "{}", stderr(&output));
    assert_eq!(*seen.lock().expect("lock"), [USER_VERIFY.to_owned()]);
}

#[test]
fn a_token_without_a_prefix_refused_at_both_paths_fails() {
    let case = cloudflare_case("cloudflare-old-2222");
    let dir = Scratch::new("connector-cf-old-401");
    let (url, seen) = cloudflare(
        ("401 Unauthorized", CF_INVALID),
        ("401 Unauthorized", CF_INVALID),
    );

    let output = check(&case, &config(&dir, &case, true), &url);

    assert_eq!(output.status.code(), Some(1));
    assert_eq!(
        stderr(&output),
        "paseka-tg connector: the token verification at api.cloudflare.com answered HTTP 401\n"
    );
    assert_eq!(
        *seen.lock().expect("lock"),
        [
            USER_VERIFY.to_owned(),
            ACCOUNTS.to_owned(),
            account_verify()
        ]
    );
}
