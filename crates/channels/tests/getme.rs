//! `paseka-tg getme` against the fake Bot API on loopback.

#[allow(
    dead_code,
    reason = "the other test crates use other parts of the shared support"
)]
mod support {
    pub(crate) mod direct_config;
    pub(crate) mod fake_bot_api;
    pub(crate) mod process;
    pub(crate) mod scratch;
}

use std::path::Path;
use std::process::{Command, Output};

use serde_json::json;
use support::direct_config::{TOKEN, write_config};
use support::fake_bot_api::{FakeBotApi, fail, ok};
use support::process::{stderr, stdout};
use support::scratch::Scratch;

const TOKEN_ONLY: &str = "token_file = \"TOKEN_FILE\"\n";

fn getme(config: &Path) -> Output {
    Command::new(env!("CARGO_BIN_EXE_paseka-tg"))
        .arg("getme")
        .arg("--config")
        .arg(config)
        .output()
        .expect("run paseka-tg getme")
}

fn secret_part() -> &'static str {
    TOKEN.split_once(':').expect("token with a colon").1
}

#[test]
fn a_valid_token_prints_the_bot_name() {
    let dir = Scratch::new("getme-ok");
    let fake = FakeBotApi::start();
    fake.script(
        "getMe",
        ok(json!({ "id": 7, "is_bot": true, "username": "synthetic_bot" })),
    );
    let config = write_config(&dir, &fake, TOKEN_ONLY);

    let output = getme(&config);

    assert_eq!(output.status.code(), Some(0), "{}", stderr(&output));
    assert_eq!(stdout(&output), "@synthetic_bot\n");
    assert_eq!(stderr(&output), "");
    assert_eq!(fake.calls("getMe").len(), 1);
}

#[test]
fn a_refused_token_is_one_stderr_line_without_the_token() {
    let dir = Scratch::new("getme-401");
    let fake = FakeBotApi::start();
    fake.script("getMe", fail(401, "Unauthorized", None));
    let config = write_config(&dir, &fake, TOKEN_ONLY);

    let output = getme(&config);

    assert_eq!(output.status.code(), Some(1));
    assert_eq!(stdout(&output), "");
    assert_eq!(
        stderr(&output),
        "paseka-tg getme: getMe: telegram Unauthorized: Unauthorized\n"
    );
}

#[test]
fn an_unreachable_bot_api_names_the_failure_without_the_token() {
    let dir = Scratch::new("getme-down");
    let fake = FakeBotApi::start();
    let config = write_config(&dir, &fake, TOKEN_ONLY);
    drop(fake);

    let output = getme(&config);

    assert_eq!(output.status.code(), Some(1));
    let err = stderr(&output);
    assert!(
        err.starts_with("paseka-tg getme: getMe: telegram "),
        "{err}"
    );
    assert!(!err.contains(secret_part()), "{err}");
    assert_eq!(stdout(&output), "");
}

#[test]
fn a_config_without_the_token_file_is_refused_before_any_call() {
    let dir = Scratch::new("getme-config");
    let fake = FakeBotApi::start();
    let config = write_config(&dir, &fake, "");

    let output = getme(&config);

    assert_eq!(output.status.code(), Some(3));
    assert!(
        stderr(&output).starts_with("paseka-tg getme: "),
        "{}",
        stderr(&output)
    );
    assert!(fake.requests().is_empty());
}
