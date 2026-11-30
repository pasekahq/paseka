//! Stash level 1 in `paseka-tg` (ADR-0128) against the fake Bot API: `/secret` answers with a
//! one-time form button, the form's `web_app_data` stores the secret and the engine gets only a
//! system event with its name and comment, never the value, a reused payload is refused,
//! `/secrets` lists names and comments and `/secret_delete` deletes one.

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
}

use std::collections::HashMap;
use std::fs;
use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};

use paseka_stash::Store;
use paseka_stash::form::seal;
use serde_json::{Value, json};
use support::fake_bot_api::{FakeBotApi, ok};
use support::fake_c6::{FakeC6, end, ok as c6_ok, page, start, text};
use support::process::{finish, sigterm, stderr};
use support::scratch::Scratch;

const TOKEN: &str = "123456:SECRET-TOKEN-OF-THE-TEST-BOT";
const OWNER: i64 = 42;
const CHAT: i64 = 1001;
const FORM_URL: &str = "https://example.invalid/stash/";
const VALUE: &str = "synthetic-stash-value-7f3a\nsecond line";

/// `paseka.toml` pointing at `fake`, with the stash under the scratch directory and the install
/// language `language`, none for an empty one.
fn write_config(dir: &Scratch, fake: &FakeBotApi, language: &str) -> PathBuf {
    let language = if language.is_empty() {
        String::new()
    } else {
        format!("language = \"{language}\"\n")
    };
    let token = dir.path("token");
    fs::write(&token, format!("{TOKEN}\n")).expect("token");
    fs::set_permissions(&token, fs::Permissions::from_mode(0o600)).expect("chmod");
    let text = format!(
        "[engine]\n{language}c6_socket = \"{socket}\"\n\n[telegram]\n\
         token_file = \"{token}\"\nowner_ids = \"{OWNER}\"\nattachments_dir = \"{inbox}\"\n\
         base_url = \"{base}\"\nfile_base_url = \"{files}\"\npoll_timeout = 1\nread_timeout = 2\n\
         coalesce_quiet = 0\n\n[stash]\ndir = \"{stash}\"\nform_url = \"{FORM_URL}\"\n",
        socket = dir.socket("c6").display(),
        token = token.display(),
        inbox = dir.path("inbox").display(),
        base = fake.base_url(),
        files = fake.file_base_url(),
        stash = dir.path("stash").display(),
    );
    let path = dir.path("paseka.toml");
    fs::write(&path, text).expect("config");
    path
}

fn spawn(config: &Path) -> Child {
    Command::new(env!("CARGO_BIN_EXE_paseka-tg"))
        .arg("--config")
        .arg(config)
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .expect("spawn paseka-tg")
}

/// The fake with the bot account and `replies` message ids for `sendMessage`.
fn bot_api(replies: i64) -> FakeBotApi {
    let fake = FakeBotApi::start();
    fake.script(
        "getMe",
        ok(json!({ "id": 7, "is_bot": true, "username": "test_bot" })),
    );
    for n in 0..replies {
        fake.script("sendMessage", ok(json!({ "message_id": 500 + n })));
    }
    fake
}

/// The engine accepting `count` turns, each answered `NO_REPLY`, as the assistant may answer a
/// system event.
fn engine_answering_silently(dir: &Scratch, count: u64) -> FakeC6 {
    let engine = FakeC6::start(&dir.socket("c6"));
    for n in 0..count {
        let turn = format!("t-{n}");
        engine.script(
            "submit_turn",
            c6_ok(json!({ "accepted": true, "turn": turn, "position": 0, "queue_depth": 0 })),
        );
        engine.script(
            "turn_events",
            page(
                &turn,
                "ended",
                &[
                    start(),
                    text(2, "final", "NO_REPLY"),
                    end(3, "completed", None),
                ],
            ),
        );
    }
    engine
}

/// The prompts of the engine's `submit_turn` calls, once `count` arrived.
fn submitted(engine: &FakeC6, count: usize) -> Vec<Value> {
    let until = std::time::Instant::now() + std::time::Duration::from_secs(10);
    loop {
        let bodies: Vec<Value> = engine
            .calls()
            .into_iter()
            .filter(|(m, _)| m == "submit_turn")
            .map(|(_, body)| body)
            .collect();
        if bodies.len() >= count {
            return bodies;
        }
        assert!(std::time::Instant::now() < until, "{:?}", engine.methods());
        std::thread::sleep(std::time::Duration::from_millis(10));
    }
}

fn owner_message(id: i64, fields: &Value) -> Value {
    let mut message = json!({
        "message_id": id,
        "date": 1_790_000_000,
        "chat": { "id": CHAT, "type": "private" },
        "from": { "id": OWNER, "is_bot": false, "first_name": "Owner" },
    });
    for (key, value) in fields.as_object().expect("fields") {
        message[key] = value.clone();
    }
    json!({ "update_id": id, "message": message })
}

fn command(id: i64, text: &str) -> Value {
    let length = text
        .split_whitespace()
        .next()
        .unwrap_or(text)
        .encode_utf16()
        .count();
    owner_message(
        id,
        &json!({
            "text": text,
            "entities": [{ "type": "bot_command", "offset": 0, "length": length }],
        }),
    )
}

fn form(id: i64, payload: &str) -> Value {
    owner_message(
        id,
        &json!({ "web_app_data": { "data": payload, "button_text": "🔐 Add a secret" } }),
    )
}

/// The `sendMessage` bodies so far, once `count` went out.
fn sent(fake: &FakeBotApi, count: usize) -> Vec<Value> {
    fake.wait_sent(count);
    fake.calls("sendMessage")
        .iter()
        .map(support::fake_bot_api::Recorded::json)
        .collect()
}

/// The query of the button's form URL, by key.
fn form_query(body: &Value) -> HashMap<String, String> {
    let markup = &body["reply_markup"];
    assert_eq!(markup["one_time_keyboard"], json!(true), "{markup}");
    assert_eq!(markup["resize_keyboard"], json!(true), "{markup}");
    let button = &markup["keyboard"][0][0];
    assert!(
        button["text"]
            .as_str()
            .expect("button text")
            .starts_with('🔐')
    );
    let url = button["web_app"]["url"].as_str().expect("web_app url");
    let query = url
        .strip_prefix(&format!("{FORM_URL}?"))
        .unwrap_or_else(|| panic!("form URL {url}"));
    query
        .split('&')
        .map(|pair| {
            let (key, value) = pair.split_once('=').expect("key=value");
            (key.to_owned(), value.to_owned())
        })
        .collect()
}

#[test]
fn a_form_from_the_secret_button_is_stored_once_and_the_engine_gets_only_its_name() {
    let fake = bot_api(5);
    let dir = Scratch::new("stash");
    let config = write_config(&dir, &fake, "en");
    let engine = engine_answering_silently(&dir, 2);
    fake.queue_updates(&[command(1, "/secret")]);
    let child = spawn(&config);

    let bodies = sent(&fake, 1);
    assert_eq!(bodies[0]["chat_id"], json!(CHAT));
    assert!(bodies[0].get("parse_mode").is_none());
    let query = form_query(&bodies[0]);
    assert_eq!(query["v"], "1");
    assert_eq!(query["l"], "en");
    assert_eq!(query["t"].len(), 22);
    assert_eq!(query["k"].len(), 87);

    let payload = seal(&query["t"], &query["k"], "github_token", "CI pushes", VALUE).unwrap();
    fake.queue_updates(&[form(2, &payload)]);
    let bodies = sent(&fake, 2);
    let saved = bodies[1]["text"].as_str().expect("text");
    assert!(saved.contains("«github_token» saved"), "{saved}");
    assert!(saved.contains("{{secret:github_token}}"), "{saved}");
    assert_eq!(
        bodies[1]["reply_markup"],
        json!({ "remove_keyboard": true })
    );
    // The assistant is told at once, as a system event: the name, the comment and the
    // reference, never the value; its answer is a plain message, not a reply to the form.
    let turns = submitted(&engine, 1);
    let event = turns[0]["prompt"].as_str().expect("prompt");
    assert!(
        event.starts_with("[System event, not the owner's message"),
        "{event}"
    );
    assert!(event.contains("saved the secret «github_token»"), "{event}");
    assert!(event.contains("«CI pushes»"), "{event}");
    assert!(event.contains("{{secret:github_token}}"), "{event}");
    assert!(event.contains("NO_REPLY"), "{event}");
    assert!(turns[0].get("message_id").is_none(), "{}", turns[0]);

    fake.queue_updates(&[form(3, &payload)]);
    let bodies = sent(&fake, 3);
    let refused = bodies[2]["text"].as_str().expect("text");
    assert!(refused.contains("Send /secret again"), "{refused}");
    assert_eq!(
        bodies[2]["reply_markup"],
        json!({ "remove_keyboard": true })
    );

    fake.queue_updates(&[command(4, "/secrets")]);
    let bodies = sent(&fake, 4);
    let listed = bodies[3]["text"].as_str().expect("text");
    assert!(listed.contains("• github_token — CI pushes"), "{listed}");
    assert!(bodies[3].get("reply_markup").is_none());

    fake.queue_updates(&[command(5, "/secret_delete github_token")]);
    let bodies = sent(&fake, 5);
    let deleted = bodies[4]["text"].as_str().expect("text");
    assert!(deleted.contains("«github_token» deleted"), "{deleted}");
    // A refused payload and the list tell the engine nothing; the deletion does.
    let turns = submitted(&engine, 2);
    assert_eq!(turns.len(), 2, "{turns:?}");
    let event = turns[1]["prompt"].as_str().expect("prompt");
    assert!(
        event.contains("deleted the secret «github_token»"),
        "{event}"
    );

    sigterm(&child);
    let output = finish(child);
    let log = stderr(&output);
    assert_eq!(output.status.code(), Some(0), "{log}");
    assert!(log.contains("stash: a secret saved"), "{log}");
    assert!(!log.contains("synthetic-stash-value"), "{log}");
    let sealed: Value = serde_json::from_str(&payload).unwrap();
    assert!(!log.contains(sealed["c"].as_str().unwrap()), "{log}");
    for body in &bodies {
        assert!(
            !body.to_string().contains("synthetic-stash-value"),
            "{body}"
        );
    }
    // The canary: neither the value nor the sealed payload reaches any engine call.
    for (method, body) in engine.calls() {
        let body = body.to_string();
        assert!(!body.contains("synthetic-stash-value"), "{method} {body}");
        assert!(
            !body.contains(sealed["c"].as_str().unwrap()),
            "{method} {body}"
        );
    }
    assert_eq!(
        Store::new(dir.path("stash")).get("github_token").unwrap(),
        None
    );
}

#[test]
fn the_secret_stays_in_the_store_and_the_replies_follow_the_install_language() {
    let fake = bot_api(2);
    let dir = Scratch::new("stash-ru");
    let config = write_config(&dir, &fake, "ru");
    let engine = engine_answering_silently(&dir, 1);
    fake.queue_updates(&[command(1, "/secret@test_bot")]);
    let child = spawn(&config);
    let bodies = sent(&fake, 1);
    let query = form_query(&bodies[0]);
    assert_eq!(query["l"], "ru");
    assert!(
        bodies[0]["reply_markup"]["keyboard"][0][0]["text"]
            .as_str()
            .unwrap()
            .contains("Добавить секрет")
    );
    let payload = seal(&query["t"], &query["k"], "ключ.vm", "", VALUE).unwrap();
    fake.queue_updates(&[form(2, &payload)]);
    let bodies = sent(&fake, 2);
    let saved = bodies[1]["text"].as_str().expect("text");
    assert!(saved.contains("«ключ.vm» сохранён"), "{saved}");
    let turns = submitted(&engine, 1);
    let event = turns[0]["prompt"].as_str().expect("prompt");
    assert!(
        event.contains("сохранил через форму /secret секрет «ключ.vm»"),
        "{event}"
    );
    assert!(!event.contains("комментарием"), "{event}");
    assert!(!event.contains("synthetic-stash-value"), "{event}");
    sigterm(&child);
    let output = finish(child);
    assert_eq!(output.status.code(), Some(0), "{}", stderr(&output));

    let store = Store::new(dir.path("stash"));
    assert_eq!(store.get("ключ.vm").unwrap().as_deref(), Some(VALUE));
    let file = fs::read_to_string(dir.path("stash").join("secrets.json")).unwrap();
    assert!(!file.contains("synthetic-stash-value"));
}

#[test]
fn without_an_install_language_the_replies_follow_the_owners_telegram_client() {
    let fake = bot_api(2);
    let dir = Scratch::new("stash-owner-ru");
    let config = write_config(&dir, &fake, "");
    let _engine = engine_answering_silently(&dir, 1);
    let mut secret = command(1, "/secret");
    secret["message"]["from"]["language_code"] = json!("ru");
    fake.queue_updates(&[secret]);
    let child = spawn(&config);
    let bodies = sent(&fake, 1);
    let query = form_query(&bodies[0]);
    assert_eq!(query["l"], "ru");
    let payload = seal(&query["t"], &query["k"], "github_token", "CI", VALUE).unwrap();
    let mut filled = form(2, &payload);
    filled["message"]["from"]["language_code"] = json!("ru");
    fake.queue_updates(&[filled]);
    let bodies = sent(&fake, 2);
    let saved = bodies[1]["text"].as_str().expect("text");
    assert!(saved.contains("«github_token» сохранён"), "{saved}");
    sigterm(&child);
    let output = finish(child);
    assert_eq!(output.status.code(), Some(0), "{}", stderr(&output));
}
