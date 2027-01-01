//! Plain replies over Telegram's limit of one message against the fake Bot API: a long bug report
//! of `/bug` and a long list of `/secrets` come whole, in several messages.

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

use std::fmt::Write as _;
use std::fs;
use std::os::unix::fs::PermissionsExt;

use paseka_stash::{Secret, Store};
use serde_json::{Value, json};
use support::process::{finish, sigterm};
use support::scratch::Scratch;
use support::stash_flow::{bot_api, command, sent, spawn, spawn_bin, write_config};

/// Telegram's limit of one message, in UTF-16 units.
const LIMIT: usize = 4096;

/// The texts of `bodies`, each checked against [`LIMIT`].
fn texts(bodies: &[Value]) -> Vec<String> {
    bodies
        .iter()
        .map(|body| {
            let text = body["text"].as_str().unwrap().to_owned();
            assert!(text.encode_utf16().count() <= LIMIT, "{}", text.len());
            text
        })
        .collect()
}

#[test]
fn a_long_bug_report_of_the_replied_answer_comes_whole_with_its_hash_and_commands() {
    let fake = bot_api(2);
    let dir = Scratch::new("long-report");
    let config = write_config(&dir, &fake, "en");
    // `paseka-tg` runs the `paseka-feedback` beside it: a stand-in that notes its arguments and
    // prints the mark's id and the report.
    let bin = dir.path("bin");
    fs::create_dir(&bin).unwrap();
    let tg = bin.join("paseka-tg");
    fs::copy(env!("CARGO_BIN_EXE_paseka-tg"), &tg).unwrap();
    let mut report = String::from("Bug report");
    for n in 0..100 {
        write!(
            report,
            "\nline {n} of what the owner is about to send, word by word"
        )
        .unwrap();
    }
    report.push_str(
        "\nsha256 0123abcd\nSend: /feedback send 0123abcd\nDon't send: /feedback no 0123abcd",
    );
    fs::write(bin.join("report"), &report).unwrap();
    let feedback = bin.join("paseka-feedback");
    fs::write(
        &feedback,
        "#!/bin/sh\necho \"$*\" >> \"${0%/*}/args\"\n\
         if [ \"$1\" = draft ]; then cat \"${0%/*}/report\"; else echo 17-0a1b2c3d; fi\n",
    )
    .unwrap();
    fs::set_permissions(&feedback, fs::Permissions::from_mode(0o755)).unwrap();

    let mut bug = command(1, "/bug it went wrong");
    bug["message"]["reply_to_message"] = json!({
        "message_id": 7, "date": 1_789_999_000, "chat": bug["message"]["chat"],
        "from": {"id": 999, "is_bot": true, "first_name": "Bot"}, "text": "an older answer",
    });
    fake.queue_updates(&[bug]);
    let child = spawn_bin(&tg, &config, &[]);
    let texts = texts(&sent(&fake, 2));
    assert_eq!(texts.join("\n"), report);
    assert_eq!(
        fs::read_to_string(bin.join("args")).unwrap(),
        "mark --kind bug --comment it went wrong --answer-at 1789999000000\n\
         draft mark:17-0a1b2c3d\n"
    );
    sigterm(&child);
    finish(child);
}

#[test]
fn a_long_list_of_secrets_names_every_one() {
    let fake = bot_api(2);
    let dir = Scratch::new("long-list");
    let config = write_config(&dir, &fake, "en");
    let store = Store::new(dir.path("stash"));
    let names: Vec<String> = (0..60)
        .map(|n| format!("synthetic_secret_{n:02}"))
        .collect();
    for name in &names {
        let secret = Secret {
            name: name.clone(),
            comment: "what this synthetic entry of the list is for, in some words".to_owned(),
            value: "synthetic".to_owned(),
        };
        store.put(&secret, 1).unwrap();
    }
    fake.queue_updates(&[command(1, "/secrets")]);
    let child = spawn(&config);
    let listed = texts(&sent(&fake, 2)).join("\n");
    for name in &names {
        assert!(listed.contains(&format!("• {name} — ")), "{name}");
    }
    sigterm(&child);
    finish(child);
}
