//! The `google` connector of `paseka-tg` against a loopback fake of its token endpoint, reached
//! through the `connector-loopback-http` test switch: `connector google` refreshes the stored grant
//! and keeps the granted scopes the answer names, and `connector-grant google` exchanges a consent
//! code from stdin into that grant; each outcome's exit status and line, the form fields sent, and
//! no client secret, refresh token or code in any output.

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
use std::io::Write as _;
use std::path::PathBuf;
use std::process::{Command, Output, Stdio};
use std::time::Duration;

use paseka_stash::connectors::{NOT_CONNECTED_EXIT, UNGRANTED_EXIT};
use paseka_stash::{Secret, Store};
use serde_json::{Value, json};
use support::fake_service::{Received, fake};
use support::process::{stderr, stdout};
use support::scratch::Scratch;

const CLIENT: &str = r#"{"web": {"client_id": "google-id-0000.apps.googleusercontent.com", "client_secret": "google-secret-0000", "redirect_uris": []}}"#;
const REFRESH: &str = "google-refresh-0000";
const CODE: &str = "4/code-code-0000";
const REDIRECT: &str = "http://127.0.0.1:8760/api/connectors/google/callback";
const GMAIL: &str = "https://www.googleapis.com/auth/gmail.modify";
const CALENDAR: &str = "https://www.googleapis.com/auth/calendar";
const REFRESH_CALL: &str = "the token refresh at oauth2.googleapis.com";
const EXCHANGE_CALL: &str = "the code exchange at oauth2.googleapis.com";

/// A stash under `dir` with `client` and the grant of `scopes`, and its config.
struct Bed {
    dir: Scratch,
    config: PathBuf,
}

impl Bed {
    fn new(tag: &str, client: Option<&str>, scopes: Option<&[&str]>) -> Self {
        let dir = Scratch::new(&format!("google-{tag}"));
        let config = dir.path("paseka.toml");
        let stash = dir.path("stash");
        fs::create_dir_all(&stash).expect("stash dir");
        fs::write(&config, format!("[stash]\ndir = \"{}\"\n", stash.display())).expect("config");
        let bed = Self { dir, config };
        if let Some(client) = client {
            bed.put("GOOGLE_OAUTH_CLIENT", client);
        }
        if let Some(scopes) = scopes {
            bed.put(
                "GOOGLE_OAUTH_TOKEN",
                &json!({"refresh_token": REFRESH, "scopes": scopes}).to_string(),
            );
        }
        bed
    }

    fn store(&self) -> Store {
        Store::new(self.dir.path("stash"))
    }

    fn put(&self, name: &str, value: &str) {
        let secret = Secret {
            name: name.to_owned(),
            comment: String::new(),
            value: value.to_owned(),
        };
        self.store().put(&secret, 1).expect("put");
    }

    /// The stored grant, none without one.
    fn grant(&self) -> Option<Value> {
        let value = self.store().get("GOOGLE_OAUTH_TOKEN").expect("stash")?;
        Some(serde_json::from_str(&value).expect("grant JSON"))
    }

    /// `paseka-tg ARGS google` against `url` with `input` on stdin, checked to print no secret.
    fn run(&self, sub: &str, url: &str, input: Option<&str>) -> Output {
        let mut child = Command::new(env!("CARGO_BIN_EXE_paseka-tg"))
            .args([sub, "google", "--config"])
            .arg(&self.config)
            .env("PASEKA_CONNECTOR_TEST_URL", url)
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()
            .expect("run paseka-tg");
        let mut stdin = child.stdin.take().expect("stdin");
        stdin
            .write_all(input.unwrap_or_default().as_bytes())
            .expect("input");
        drop(stdin);
        let output = child.wait_with_output().expect("wait");
        for text in [stdout(&output), stderr(&output)] {
            for secret in ["google-secret-0000", REFRESH, "code-code-0000"] {
                assert!(!text.contains(secret), "a secret is in the output: {text}");
            }
        }
        output
    }
}

/// The form fields of a request body, decoded.
fn form(body: &str) -> Vec<(String, String)> {
    body.split('&')
        .map(|pair| {
            let (name, value) = pair.split_once('=').expect("name=value");
            (name.to_owned(), decode(value))
        })
        .collect()
}

fn decode(text: &str) -> String {
    let bytes = text.as_bytes();
    let mut out = Vec::new();
    let mut at = 0;
    while at < bytes.len() {
        if bytes[at] == b'%' {
            let hex = std::str::from_utf8(&bytes[at + 1..at + 3]).expect("hex");
            out.push(u8::from_str_radix(hex, 16).expect("hex"));
            at += 3;
        } else {
            out.push(bytes[at]);
            at += 1;
        }
    }
    String::from_utf8(out).expect("UTF-8")
}

/// The one request the fake received, checked to be a form POST of the token endpoint.
fn token_request(received: &std::sync::mpsc::Receiver<Received>) -> Vec<(String, String)> {
    let received = received
        .recv_timeout(Duration::from_secs(5))
        .expect("one request");
    assert_eq!(received.head[0], "POST /token HTTP/1.1");
    assert!(
        received.head.iter().any(
            |line| line.eq_ignore_ascii_case("content-type: application/x-www-form-urlencoded")
        ),
        "{:?}",
        received.head
    );
    for secret in ["google-secret-0000", REFRESH, "code-code-0000"] {
        assert!(
            !received.head.iter().any(|line| line.contains(secret)),
            "{:?}",
            received.head
        );
    }
    form(&received.body)
}

fn pairs(want: &[(&str, &str)]) -> Vec<(String, String)> {
    want.iter()
        .map(|(n, v)| ((*n).to_owned(), (*v).to_owned()))
        .collect()
}

#[test]
fn a_refresh_that_passes_is_connected_and_keeps_the_scopes_it_names() {
    let bed = Bed::new("refresh-ok", Some(CLIENT), Some(&[GMAIL]));
    let answer = json!({"access_token": "access-0000", "expires_in": 3599,
        "scope": format!("{CALENDAR} {GMAIL}"), "token_type": "Bearer"});
    let (url, rx) = fake("200 OK", &answer.to_string());

    let output = bed.run("connector", &url, None);

    assert_eq!(output.status.code(), Some(0), "{}", stderr(&output));
    assert_eq!(
        stdout(&output),
        format!("connected: {REFRESH_CALL} answered HTTP 200, granted: gmail, calendar\n")
    );
    assert_eq!(
        token_request(&rx),
        pairs(&[
            ("grant_type", "refresh_token"),
            ("client_id", "google-id-0000.apps.googleusercontent.com"),
            ("client_secret", "google-secret-0000"),
            ("refresh_token", REFRESH),
        ])
    );
    assert_eq!(
        bed.grant(),
        Some(json!({"refresh_token": REFRESH, "scopes": [CALENDAR, GMAIL]}))
    );
}

#[test]
fn without_a_client_or_a_grant_google_is_not_connected_and_nothing_is_called() {
    for (tag, client, line) in [
        (
            "no-client",
            None,
            "not connected: no GOOGLE_OAUTH_CLIENT in the stash, send the bot /secret \
             GOOGLE_OAUTH_CLIENT with the JSON of a Web application OAuth client from Google \
             Cloud Console\n",
        ),
        (
            "no-grant",
            Some(CLIENT),
            "not connected: no GOOGLE_OAUTH_TOKEN in the stash, tick a service on Settings -> \
             Connectors and allow it on Google's screen\n",
        ),
    ] {
        let bed = Bed::new(tag, client, None);
        let (url, rx) = fake("200 OK", "{}");

        let output = bed.run("connector", &url, None);

        assert_eq!(
            output.status.code(),
            Some(i32::from(NOT_CONNECTED_EXIT)),
            "{tag}"
        );
        assert_eq!(stdout(&output), line);
        assert_eq!(stderr(&output), "");
        assert!(rx.recv_timeout(Duration::from_millis(200)).is_err());
    }
}

#[test]
fn a_refused_grant_asks_to_consent_again_and_a_refused_client_fails() {
    for (status, body, code, line) in [
        (
            "400 Bad Request",
            r#"{"error": "invalid_grant", "error_description": "Token has been expired or revoked."}"#,
            i32::from(UNGRANTED_EXIT),
            format!("{REFRESH_CALL} answered HTTP 400 invalid_grant"),
        ),
        (
            "401 Unauthorized",
            r#"{"error": "invalid_grant"}"#,
            i32::from(UNGRANTED_EXIT),
            format!("{REFRESH_CALL} answered HTTP 401 invalid_grant"),
        ),
        (
            "401 Unauthorized",
            r#"{"error": "invalid_client", "error_description": "The OAuth client was not found."}"#,
            1,
            format!("{REFRESH_CALL} answered HTTP 401 invalid_client"),
        ),
        (
            "503 Service Unavailable",
            "",
            5,
            format!("{REFRESH_CALL} answered HTTP 503"),
        ),
    ] {
        let bed = Bed::new("refused", Some(CLIENT), Some(&[GMAIL]));
        let (url, _rx) = fake(status, body);

        let output = bed.run("connector", &url, None);

        assert_eq!(output.status.code(), Some(code), "{status} {body}");
        assert_eq!(stdout(&output), "");
        assert_eq!(stderr(&output), format!("paseka-tg connector: {line}\n"));
        assert_eq!(
            bed.grant(),
            Some(json!({"refresh_token": REFRESH, "scopes": [GMAIL]}))
        );
    }
}

#[test]
fn a_malformed_client_fails_with_what_is_wrong_and_calls_nothing() {
    for (client, fault) in [
        (
            "google-secret-0000",
            "is not JSON: send the file Google Cloud Console downloads",
        ),
        (
            r#"{"web": {"client_secret": "google-secret-0000"}}"#,
            "has no web.client_id",
        ),
    ] {
        let bed = Bed::new("malformed", Some(client), Some(&[GMAIL]));
        let (url, rx) = fake("200 OK", "{}");

        let output = bed.run("connector", &url, None);

        assert_eq!(output.status.code(), Some(1));
        assert_eq!(
            stderr(&output),
            format!("paseka-tg connector: GOOGLE_OAUTH_CLIENT {fault}\n")
        );
        assert!(rx.recv_timeout(Duration::from_millis(200)).is_err());
    }
}

fn grant_input() -> String {
    json!({"code": CODE, "redirect_uri": REDIRECT}).to_string()
}

#[test]
fn an_exchanged_code_stores_the_refresh_token_and_the_granted_scopes() {
    let bed = Bed::new("exchange-ok", Some(CLIENT), None);
    let answer = json!({"access_token": "access-0000", "expires_in": 3599,
        "refresh_token": REFRESH, "scope": GMAIL, "token_type": "Bearer"});
    let (url, rx) = fake("200 OK", &answer.to_string());

    let output = bed.run("connector-grant", &url, Some(&grant_input()));

    assert_eq!(output.status.code(), Some(0), "{}", stderr(&output));
    assert_eq!(stdout(&output), "granted: gmail\n");
    assert_eq!(
        token_request(&rx),
        pairs(&[
            ("grant_type", "authorization_code"),
            ("code", CODE),
            ("client_id", "google-id-0000.apps.googleusercontent.com"),
            ("client_secret", "google-secret-0000"),
            ("redirect_uri", REDIRECT),
        ])
    );
    assert_eq!(
        bed.grant(),
        Some(json!({"refresh_token": REFRESH, "scopes": [GMAIL]}))
    );
}

#[test]
fn a_failed_exchange_stores_nothing() {
    for (status, body, code, line) in [
        (
            "400 Bad Request",
            r#"{"error": "invalid_grant", "error_description": "Bad Request"}"#,
            1,
            format!("{EXCHANGE_CALL} answered HTTP 400 invalid_grant"),
        ),
        (
            "200 OK",
            r#"{"access_token": "access-0000", "scope": "x"}"#,
            1,
            format!(
                "{EXCHANGE_CALL} answered HTTP 200 without a refresh token and the granted scopes"
            ),
        ),
        (
            "500 Internal Server Error",
            "",
            5,
            format!("{EXCHANGE_CALL} answered HTTP 500"),
        ),
    ] {
        let bed = Bed::new("exchange-failed", Some(CLIENT), None);
        let (url, _rx) = fake(status, body);

        let output = bed.run("connector-grant", &url, Some(&grant_input()));

        assert_eq!(output.status.code(), Some(code), "{status}");
        assert_eq!(
            stderr(&output),
            format!("paseka-tg connector-grant: {line}\n")
        );
        assert_eq!(bed.grant(), None);
    }
}

#[test]
fn an_exchange_without_input_or_for_a_header_connector_is_a_usage_error() {
    let bed = Bed::new("exchange-usage", Some(CLIENT), None);
    let (url, rx) = fake("200 OK", "{}");

    let output = bed.run("connector-grant", &url, Some(r#"{"redirect_uri": "x"}"#));
    assert_eq!(output.status.code(), Some(2));
    assert_eq!(
        stderr(&output),
        "paseka-tg connector-grant: stdin lacks a code or a redirect_uri\n"
    );

    let garmin = Command::new(env!("CARGO_BIN_EXE_paseka-tg"))
        .args(["connector-grant", "garmin", "--config"])
        .arg(&bed.config)
        .stdin(Stdio::null())
        .output()
        .expect("run paseka-tg");
    assert_eq!(garmin.status.code(), Some(2));
    assert!(rx.recv_timeout(Duration::from_millis(200)).is_err());
}
