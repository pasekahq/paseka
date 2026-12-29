//! Saving `CLOUDFLARE_API_TOKEN` through the /secret form sets up the R2 backup target (ADR-0163)
//! against a loopback fake of Cloudflare's three calls, reached through the
//! `connector-loopback-http` test switch: the bucket made with the host's name, the stash entry
//! `CLOUDFLARE_R2_BACKUP` with the derived keys, the refusals with their line and no entry, the
//! bucket of an earlier entry kept over a save, a refusal and another account's token, the token
//! saved in every case, no value in any answer, event or log line, and `/secret_delete` of
//! the token removing both entries.

#![allow(clippy::unwrap_used)]

#[allow(
    dead_code,
    reason = "the other test crates use other parts of the shared support"
)]
mod support {
    pub(crate) mod fake_bot_api;
    pub(crate) mod fake_c6;
    pub(crate) mod process;
    pub(crate) mod scratch;
    pub(crate) mod stash_flow;
}

use std::io::{BufRead, BufReader, Read, Write};
use std::net::TcpListener;
use std::process::Child;
use std::sync::{Arc, Mutex};
use std::thread;

use paseka_stash::form::seal;
use paseka_stash::{Secret, Store};
use serde_json::{Value, json};
use support::fake_bot_api::FakeBotApi;
use support::fake_c6::FakeC6;
use support::process::{finish, sigterm, stderr};
use support::scratch::Scratch;
use support::stash_flow::{
    bot_api, command, engine_answering_silently, form, form_query, sent, spawn_with, submitted,
    write_config,
};

/// The synthetic Cloudflare token.
const CF: &str = "cloudflare-cloudflare-0000";
/// The SHA-256 hex of [`CF`], computed apart from the product.
const CF_SHA256: &str = concat!(
    "5e054f5383484734e93c8f3e35054e40",
    "0639bc3e47122c4c42c0f10ea0ebbcd3"
);
/// The id the fake's verification gives the token.
const CF_ID: &str = "synthid0000";
/// The synthetic token an account owns.
const CF_ACCOUNT_TOKEN: &str = "cfat_cloudflare-account-0000";
/// The SHA-256 hex of [`CF_ACCOUNT_TOKEN`], computed apart from the product.
const CF_ACCOUNT_SHA256: &str = concat!(
    "26a3367684297802a5b0ffd812a560b0",
    "cce8ae2da054fd3d2e1ada4b048b0ea5"
);
const ACCOUNT: &str = "0123456789abcdef0123456789abcdef";

/// One request the fake received.
#[derive(Debug, Clone)]
struct Request {
    line: String,
    authorization: Option<String>,
    body: String,
}

/// A fake of the verification, the account list with `accounts` and the bucket call answering
/// `bucket` with an empty JSON object.
fn cloudflare(accounts: Value, bucket: &'static str) -> (String, Arc<Mutex<Vec<Request>>>) {
    let listener = TcpListener::bind("127.0.0.1:0").expect("bind");
    let url = format!("http://{}", listener.local_addr().expect("addr"));
    let seen = Arc::new(Mutex::new(Vec::new()));
    let log = Arc::clone(&seen);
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
            let header = |name: &str| {
                head.iter().find_map(|line| {
                    let (key, value) = line.split_once(':')?;
                    key.eq_ignore_ascii_case(name)
                        .then(|| value.trim().to_owned())
                })
            };
            let length = header("content-length").map_or(0, |v| v.parse().expect("length"));
            let mut body = vec![0; length];
            reader.read_exact(&mut body).expect("body");
            let line = head[0].clone();
            // As recorded: an account's token is invalid at the user path and valid at its
            // account's.
            let account_token = header("authorization")
                .is_some_and(|a| a.starts_with(&format!("Bearer {CF_ACCOUNT_TOKEN}")));
            let valid = json!({"success": true, "result": {"id": CF_ID, "status": "active"}});
            let invalid = json!({"success": false, "errors": [{"code": 1000, "message": "Invalid API Token"}], "result": null});
            let (status, answer) = if line.starts_with("GET /client/v4/user/tokens/verify ") {
                if account_token {
                    ("401 Unauthorized", invalid)
                } else {
                    ("200 OK", valid)
                }
            } else if line.starts_with(&format!("GET /client/v4/accounts/{ACCOUNT}/tokens/verify "))
            {
                if account_token {
                    ("200 OK", valid)
                } else {
                    ("401 Unauthorized", invalid)
                }
            } else if line.starts_with("GET /client/v4/accounts?") {
                ("200 OK", json!({"success": true, "result": accounts}))
            } else if line.starts_with(&format!("POST /client/v4/accounts/{ACCOUNT}/r2/buckets ")) {
                (bucket, json!({}))
            } else {
                ("404 Not Found", json!({}))
            };
            log.lock().unwrap().push(Request {
                line,
                authorization: header("authorization"),
                body: String::from_utf8(body).expect("UTF-8"),
            });
            let answer = answer.to_string();
            let mut stream = stream;
            write!(
                stream,
                "HTTP/1.1 {status}\r\nContent-Type: application/json\r\nContent-Length: {}\r\n\
                 Connection: close\r\n\r\n{answer}",
                answer.len()
            )
            .expect("answer");
        }
    });
    (url, seen)
}

fn one_account() -> Value {
    json!([{"id": ACCOUNT, "name": "Example account"}])
}

/// The bucket of this machine, derived here apart from the product.
fn bucket() -> String {
    let host = std::fs::read_to_string("/proc/sys/kernel/hostname").unwrap();
    let mapped: String = host
        .trim()
        .to_lowercase()
        .chars()
        .map(|c| match c {
            'a'..='z' | '0'..='9' | '-' => c,
            _ => '-',
        })
        .collect();
    let name: String = format!("paseka-{mapped}").chars().take(63).collect();
    name.trim_end_matches('-').to_owned()
}

/// A running `paseka-tg` that saved the token through the form.
struct Saved {
    dir: Scratch,
    fake: FakeBotApi,
    engine: FakeC6,
    child: Child,
    answer: String,
    event: String,
}

impl Saved {
    fn store(&self) -> Store {
        Store::new(self.dir.path("stash"))
    }

    /// Stops `paseka-tg`, checks that no value reached any answer, engine call or log line, and
    /// returns the log.
    fn finish(self) -> String {
        sigterm(&self.child);
        let output = finish(self.child);
        let log = stderr(&output);
        assert_eq!(output.status.code(), Some(0), "{log}");
        let mut seen = vec![log.clone()];
        seen.extend(
            self.fake
                .calls("sendMessage")
                .iter()
                .map(|r| r.json().to_string()),
        );
        seen.extend(self.engine.calls().iter().map(|(_, body)| body.to_string()));
        for text in &seen {
            for value in [CF, CF_SHA256, CF_ACCOUNT_TOKEN, CF_ACCOUNT_SHA256] {
                assert!(!text.contains(value), "{text}");
            }
        }
        log
    }
}

/// `paseka-tg` with the fake Cloudflare at `url`, the token saved through the form, the answer
/// and the engine's event read; `replies` answers and `turns` engine turns are scripted.
fn save(tag: &str, url: &str, replies: i64, turns: u64) -> Saved {
    save_token(tag, url, replies, turns, CF)
}

/// [`save`] with the token `token`.
fn save_token(tag: &str, url: &str, replies: i64, turns: u64, token: &str) -> Saved {
    save_over(tag, url, (replies, turns), token, None)
}

/// [`save_token`], with `script` its answers and turns, over a stash that holds the entry `earlier`.
fn save_over(
    tag: &str,
    url: &str,
    (replies, turns): (i64, u64),
    token: &str,
    earlier: Option<&Value>,
) -> Saved {
    let fake = bot_api(replies);
    let dir = Scratch::new(tag);
    if let Some(earlier) = earlier {
        let entry = Secret {
            name: "CLOUDFLARE_R2_BACKUP".to_owned(),
            comment: String::new(),
            value: earlier.to_string(),
        };
        Store::new(dir.path("stash")).put(&entry, 1).unwrap();
    }
    let config = write_config(&dir, &fake, "en");
    let engine = engine_answering_silently(&dir, turns);
    fake.queue_updates(&[command(1, "/secret")]);
    let child = spawn_with(&config, &[("PASEKA_CONNECTOR_TEST_URL", url)]);
    let query = form_query(&sent(&fake, 1)[0]);
    let payload = seal(&query["t"], &query["k"], "CLOUDFLARE_API_TOKEN", "", token).unwrap();
    fake.queue_updates(&[form(2, &payload)]);
    let answer = sent(&fake, 2)[1]["text"].as_str().unwrap().to_owned();
    let event = submitted(&engine, 1)[0]["prompt"]
        .as_str()
        .unwrap()
        .to_owned();
    let saved = Saved {
        dir,
        fake,
        engine,
        child,
        answer,
        event,
    };
    assert_eq!(
        saved
            .store()
            .get("CLOUDFLARE_API_TOKEN")
            .unwrap()
            .as_deref(),
        Some(token)
    );
    assert!(
        saved.answer.contains("«CLOUDFLARE_API_TOKEN» saved"),
        "{}",
        saved.answer
    );
    saved
}

/// The stash entry as JSON.
fn entry(saved: &Saved) -> Option<Value> {
    let value = saved.store().get("CLOUDFLARE_R2_BACKUP").unwrap()?;
    Some(serde_json::from_str(&value).unwrap())
}

#[test]
fn one_account_gets_the_hosts_bucket_and_the_entry_with_the_derived_keys_until_the_token_is_deleted()
 {
    let (url, seen) = cloudflare(one_account(), "200 OK");
    let saved = save("r2-one", &url, 3, 2);
    let bucket = bucket();
    let line = format!("R2 backups: bucket {bucket} ready");
    assert!(
        saved.answer.ends_with(&format!("\n{line}")),
        "{}",
        saved.answer
    );
    assert!(saved.event.contains(&line), "{}", saved.event);

    let requests = seen.lock().unwrap().clone();
    let lines: Vec<&str> = requests.iter().map(|r| r.line.as_str()).collect();
    assert_eq!(
        lines,
        [
            "GET /client/v4/user/tokens/verify HTTP/1.1".to_owned(),
            "GET /client/v4/accounts?per_page=50 HTTP/1.1".to_owned(),
            format!("POST /client/v4/accounts/{ACCOUNT}/r2/buckets HTTP/1.1"),
        ]
    );
    for request in &requests {
        assert_eq!(
            request.authorization.as_deref(),
            Some(&*format!("Bearer {CF}"))
        );
    }
    let body: Value = serde_json::from_str(&requests[2].body).unwrap();
    assert_eq!(body, json!({ "name": bucket }));

    assert_eq!(
        entry(&saved),
        Some(json!({
            "endpoint": format!("https://{ACCOUNT}.r2.cloudflarestorage.com"),
            "bucket": bucket,
            "access_key_id": CF_ID,
            "secret_access_key": CF_SHA256,
        }))
    );
    let listed = saved.store().list().unwrap();
    assert_eq!(
        listed[1].comment,
        "R2 backup target, set up from CLOUDFLARE_API_TOKEN"
    );

    saved
        .fake
        .queue_updates(&[command(3, "/secret_delete CLOUDFLARE_API_TOKEN")]);
    let deleted = sent(&saved.fake, 3);
    assert!(
        deleted[2]["text"].as_str().unwrap().contains("deleted"),
        "{}",
        deleted[2]
    );
    submitted(&saved.engine, 2);
    assert_eq!(saved.store().list().unwrap(), []);
    let log = saved.finish();
    assert!(log.contains("secret CLOUDFLARE_R2_BACKUP deleted"), "{log}");
}

#[test]
fn a_token_reaching_two_accounts_is_refused_naming_both_with_no_bucket_call_and_no_entry() {
    let accounts = json!([
        {"id": ACCOUNT, "name": "Example one"},
        {"id": "fedcba9876543210fedcba9876543210", "name": "Example two"},
    ]);
    let (url, seen) = cloudflare(accounts, "200 OK");
    let saved = save("r2-two", &url, 2, 1);
    let line = "R2 backups not set up: the token reaches several accounts (Example one, Example \
                two); limit the token to one account";
    assert!(
        saved.answer.ends_with(&format!("\n{line}")),
        "{}",
        saved.answer
    );
    assert!(saved.event.contains(line), "{}", saved.event);
    assert_eq!(seen.lock().unwrap().len(), 2);
    assert_eq!(entry(&saved), None);
    saved.finish();
}

#[test]
fn a_403_on_the_bucket_call_names_the_missing_permission_and_leaves_no_entry() {
    let (url, _seen) = cloudflare(one_account(), "403 Forbidden");
    let saved = save("r2-403", &url, 2, 1);
    let line = "R2 backups not set up: the token lacks Account -> Workers R2 Storage -> Edit";
    assert!(
        saved.answer.ends_with(&format!("\n{line}")),
        "{}",
        saved.answer
    );
    assert!(saved.event.contains(line), "{}", saved.event);
    assert_eq!(entry(&saved), None);
    saved.finish();
}

#[test]
fn a_bucket_that_already_exists_counts_as_ready() {
    let (url, _seen) = cloudflare(one_account(), "409 Conflict");
    let saved = save("r2-409", &url, 2, 1);
    assert!(
        saved
            .answer
            .ends_with(&format!("\nR2 backups: bucket {} ready", bucket())),
        "{}",
        saved.answer
    );
    assert_eq!(entry(&saved).unwrap()["access_key_id"], json!(CF_ID));
    saved.finish();
}

#[test]
fn an_account_token_verifies_at_its_account_and_gets_the_bucket_and_the_entry() {
    let (url, seen) = cloudflare(one_account(), "200 OK");
    let saved = save_token("r2-account", &url, 2, 1, CF_ACCOUNT_TOKEN);
    let bucket = bucket();
    let line = format!("R2 backups: bucket {bucket} ready");
    assert!(
        saved.answer.ends_with(&format!("\n{line}")),
        "{}",
        saved.answer
    );
    let lines: Vec<String> = seen
        .lock()
        .unwrap()
        .iter()
        .map(|r| r.line.clone())
        .collect();
    assert_eq!(
        lines,
        [
            "GET /client/v4/accounts?per_page=50 HTTP/1.1".to_owned(),
            format!("GET /client/v4/accounts/{ACCOUNT}/tokens/verify HTTP/1.1"),
            format!("POST /client/v4/accounts/{ACCOUNT}/r2/buckets HTTP/1.1"),
        ]
    );
    assert_eq!(
        entry(&saved),
        Some(json!({
            "endpoint": format!("https://{ACCOUNT}.r2.cloudflarestorage.com"),
            "bucket": bucket,
            "access_key_id": CF_ID,
            "secret_access_key": CF_ACCOUNT_SHA256,
        }))
    );
    saved.finish();
}

/// The entry of an earlier token in the account `account`, its bucket named after another host.
fn earlier_entry(account: &str) -> Value {
    json!({
        "endpoint": format!("https://{account}.r2.cloudflarestorage.com"),
        "bucket": "paseka-old-host",
        "access_key_id": "synthid1111",
        "secret_access_key": "earlier-secret-0000",
    })
}

#[test]
fn a_later_token_keeps_the_bucket_of_the_entry_whatever_the_hostname_is() {
    let (url, seen) = cloudflare(one_account(), "409 Conflict");
    let earlier = earlier_entry(ACCOUNT);
    let saved = save_over("r2-keep", &url, (2, 1), CF, Some(&earlier));
    assert!(
        saved
            .answer
            .ends_with("\nR2 backups: bucket paseka-old-host ready"),
        "{}",
        saved.answer
    );
    let body: Value = serde_json::from_str(&seen.lock().unwrap()[2].body).unwrap();
    assert_eq!(body, json!({ "name": "paseka-old-host" }));
    assert_eq!(
        entry(&saved),
        Some(json!({
            "endpoint": format!("https://{ACCOUNT}.r2.cloudflarestorage.com"),
            "bucket": "paseka-old-host",
            "access_key_id": CF_ID,
            "secret_access_key": CF_SHA256,
        }))
    );
    saved.finish();
}

#[test]
fn a_failed_setup_leaves_the_entry_of_the_earlier_token_and_says_so() {
    let (url, _seen) = cloudflare(one_account(), "403 Forbidden");
    let earlier = earlier_entry(ACCOUNT);
    let saved = save_over("r2-kept", &url, (2, 1), CF, Some(&earlier));
    let line = "R2 backups not set up: the token lacks Account -> Workers R2 Storage -> Edit; the \
                earlier target, bucket paseka-old-host, stays";
    assert!(
        saved.answer.ends_with(&format!("\n{line}")),
        "{}",
        saved.answer
    );
    assert!(saved.event.contains(line), "{}", saved.event);
    assert_eq!(entry(&saved), Some(earlier));
    saved.finish();
}

#[test]
fn a_token_of_another_account_makes_no_bucket_there_and_leaves_the_entry() {
    let (url, seen) = cloudflare(one_account(), "200 OK");
    let earlier = earlier_entry("fedcba9876543210fedcba9876543210");
    let saved = save_over("r2-other", &url, (2, 1), CF, Some(&earlier));
    let line = "R2 backups not set up: the bucket paseka-old-host is in another Cloudflare account \
                than this token;";
    assert!(saved.answer.contains(line), "{}", saved.answer);
    assert_eq!(seen.lock().unwrap().len(), 2, "no bucket call");
    assert_eq!(entry(&saved), Some(earlier));
    saved.finish();
}

#[test]
fn an_entry_that_cannot_be_read_stops_the_setup_instead_of_moving_to_the_hostname_s_bucket() {
    let (url, seen) = cloudflare(one_account(), "200 OK");
    let mut earlier = earlier_entry(ACCOUNT);
    earlier["endpoint"] = json!(format!("https://{ACCOUNT}.r2.cloudflarestorage.com/"));
    let saved = save_over("r2-unread", &url, (2, 1), CF, Some(&earlier));
    let line = "R2 backups not set up: the stash entry CLOUDFLARE_R2_BACKUP cannot be read (endpoint \
                must be https://<host> without a trailing /);";
    assert!(saved.answer.contains(line), "{}", saved.answer);
    assert!(
        saved
            .answer
            .ends_with("; the earlier target, bucket paseka-old-host, stays"),
        "{}",
        saved.answer
    );
    assert_eq!(seen.lock().unwrap().len(), 0, "no call");
    assert_eq!(entry(&saved), Some(earlier));
    saved.finish();
}
