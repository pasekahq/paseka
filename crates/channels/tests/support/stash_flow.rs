//! The /secret flow of `paseka-tg` against the fake Bot API and a fake C6 engine: the config, the
//! process, the owner's updates and what the bot and the engine got.

use std::collections::HashMap;
use std::fs;
use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};

use serde_json::{Value, json};

use super::fake_bot_api::{FakeBotApi, ok};
use super::fake_c6::{FakeC6, end, ok as c6_ok, page, start, text};
use super::scratch::Scratch;

const TOKEN: &str = "123456:SECRET-TOKEN-OF-THE-TEST-BOT";
pub(crate) const OWNER: i64 = 42;
pub(crate) const CHAT: i64 = 1001;
pub(crate) const FORM_URL: &str = "https://example.invalid/stash/";

/// `paseka.toml` pointing at `fake`, with the stash under the scratch directory and the install
/// language `language`, none for an empty one.
pub(crate) fn write_config(dir: &Scratch, fake: &FakeBotApi, language: &str) -> PathBuf {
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

pub(crate) fn spawn(config: &Path) -> Child {
    spawn_with(config, &[])
}

/// [`spawn`] with the variables `env` added.
pub(crate) fn spawn_with(config: &Path, env: &[(&str, &str)]) -> Child {
    spawn_bin(Path::new(env!("CARGO_BIN_EXE_paseka-tg")), config, env)
}

/// [`spawn_with`] of the `paseka-tg` at `bin`, whose directory holds the programs it runs.
pub(crate) fn spawn_bin(bin: &Path, config: &Path, env: &[(&str, &str)]) -> Child {
    Command::new(bin)
        .arg("--config")
        .arg(config)
        .envs(env.iter().copied())
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .expect("spawn paseka-tg")
}

/// The fake with the bot account and `replies` message ids for `sendMessage`.
pub(crate) fn bot_api(replies: i64) -> FakeBotApi {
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
pub(crate) fn engine_answering_silently(dir: &Scratch, count: u64) -> FakeC6 {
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
pub(crate) fn submitted(engine: &FakeC6, count: usize) -> Vec<Value> {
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

pub(crate) fn owner_message(id: i64, fields: &Value) -> Value {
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

pub(crate) fn command(id: i64, text: &str) -> Value {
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

pub(crate) fn form(id: i64, payload: &str) -> Value {
    owner_message(
        id,
        &json!({ "web_app_data": { "data": payload, "button_text": "🔐 Add a secret" } }),
    )
}

/// The `sendMessage` bodies so far, once `count` went out.
pub(crate) fn sent(fake: &FakeBotApi, count: usize) -> Vec<Value> {
    fake.wait_sent(count);
    fake.calls("sendMessage")
        .iter()
        .map(super::fake_bot_api::Recorded::json)
        .collect()
}

/// The query of the button's form URL, by key.
pub(crate) fn form_query(body: &Value) -> HashMap<String, String> {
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
