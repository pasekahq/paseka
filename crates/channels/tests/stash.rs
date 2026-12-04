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
    pub(crate) mod stash_flow;
}

use std::fs;

use paseka_stash::Store;
use paseka_stash::form::seal;
use serde_json::{Value, json};
use support::process::{finish, sigterm, stderr};
use support::scratch::Scratch;
use support::stash_flow::{
    CHAT, bot_api, command, engine_answering_silently, form, form_query, sent, spawn, submitted,
    write_config,
};

const VALUE: &str = "synthetic-stash-value-7f3a\nsecond line";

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
