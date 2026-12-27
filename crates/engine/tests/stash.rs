//! The owner's secrets in the tools (ADR-0128): `{{secret:NAME}}` filled in only when a tool
//! runs, every value redacted from the results, an unknown name refused before anything runs,
//! and `secrets_list` without values.

#![allow(missing_docs, clippy::unwrap_used)]

mod fake_gateway;

use std::fs;
use std::path::Path;

use fake_gateway::Scratch;
use paseka_engine::tools::redact::Redactor;
use paseka_engine::tools::{Context, Interrupt, Output, Registry, Stash, StashList};
use paseka_stash::oauth::Grant;
use paseka_stash::r2::Target;
use paseka_stash::{Secret, Store};
use serde_json::{Map, Value, json};

const PHRASE: &str = "correct horse battery staple 42";
/// A value a shell would mangle unless it is quoted right: quotes, `$`, backticks, a newline.
const PEM: &str = "-----BEGIN K-----\nline \"one\" $HOME `id` 'x' \\n\n-----END K-----";

fn registry(dir: &Path) -> Registry {
    let mut registry = Registry::builtin(
        &dir.join("spill"),
        Redactor { enabled: true },
        None,
        &fake_gateway::skills(&dir.join("spill")),
        None,
    );
    let stash = Stash::new(Some(dir.join("stash")));
    registry.use_stash(stash.clone());
    registry.register(Box::new(StashList::new(stash))).unwrap();
    registry
}

fn put(dir: &Path, name: &str, comment: &str, value: &str) {
    let entry = Secret {
        name: name.to_owned(),
        comment: comment.to_owned(),
        value: value.to_owned(),
    };
    Store::new(dir.join("stash"))
        .put(&entry, 1_790_000_000)
        .unwrap();
}

fn call(registry: &Registry, dir: &Path, tool: &str, value: Value) -> Output {
    let Value::Object(input) = value else {
        panic!("not an object");
    };
    let interrupt = Interrupt::new();
    let ctx = Context {
        cwd: dir,
        interrupt: &interrupt,
    };
    registry.execute(tool, &input, ctx)
}

fn terminal_output(out: &Output) -> String {
    let body: Map<String, Value> = serde_json::from_str(&out.content).unwrap();
    body["output"].as_str().unwrap().to_owned()
}

fn no_value(out: &Output) {
    for value in [PHRASE, PEM, "battery staple", "BEGIN K", "$HOME `id`"] {
        assert!(!out.content.contains(value), "{}", out.content);
    }
}

#[test]
fn terminal_gives_the_value_to_the_command_and_redacts_it_from_the_result() {
    let dir = Scratch::new();
    put(&dir.0, "pw", "the test account", PHRASE);
    let tools = registry(&dir.0);

    let direct = call(
        &tools,
        &dir.0,
        "terminal",
        json!({"command": format!("printf %s '{PHRASE}' | sha256sum")}),
    );
    let expected = terminal_output(&direct);
    assert!(expected.ends_with("  -"), "{expected}");

    let hashed = call(
        &tools,
        &dir.0,
        "terminal",
        json!({"command": "printf %s \"{{secret:pw}}\" | sha256sum"}),
    );
    assert!(!hashed.is_error, "{}", hashed.content);
    assert_eq!(terminal_output(&hashed), expected);

    let echoed = call(
        &tools,
        &dir.0,
        "terminal",
        json!({"command": "echo \"{{secret:pw}}\" > pw.txt; cat pw.txt; echo {{secret:pw}} | tr a-z A-Z"}),
    );
    no_value(&echoed);
    let shown = terminal_output(&echoed);
    assert_eq!(shown, "{{secret:pw}}\nCORRECT HORSE BATTERY STAPLE 42");
    assert_eq!(
        fs::read_to_string(dir.0.join("pw.txt")).unwrap(),
        format!("{PHRASE}\n")
    );

    let read = call(&tools, &dir.0, "read_file", json!({"path": "pw.txt"}));
    assert!(!read.is_error, "{}", read.content);
    no_value(&read);
    assert!(read.content.contains("{{secret:pw}}"), "{}", read.content);
    let searched = call(
        &tools,
        &dir.0,
        "search_files",
        json!({"pattern": "horse", "path": "."}),
    );
    no_value(&searched);
    assert!(
        searched.content.contains("{{secret:pw}}"),
        "{}",
        searched.content
    );
}

#[test]
fn a_value_with_quotes_newlines_and_dollars_reaches_the_command_unchanged() {
    let dir = Scratch::new();
    put(&dir.0, "deploy_key", "", PEM);
    let tools = registry(&dir.0);
    let out = call(
        &tools,
        &dir.0,
        "terminal",
        json!({"command": "printf %s \"{{secret:deploy_key}}\" > key.txt && cat key.txt"}),
    );
    assert!(!out.is_error, "{}", out.content);
    assert_eq!(fs::read_to_string(dir.0.join("key.txt")).unwrap(), PEM);
    no_value(&out);
    assert_eq!(terminal_output(&out), "{{secret:deploy_key}}");

    let read = call(&tools, &dir.0, "read_file", json!({"path": "key.txt"}));
    assert!(!read.is_error, "{}", read.content);
    no_value(&read);
    assert!(
        read.content.contains("{{secret:deploy_key}}"),
        "{}",
        read.content
    );
}

#[test]
fn a_secret_field_of_a_json_value_is_redacted_on_its_own_and_its_public_fields_are_not() {
    let dir = Scratch::new();
    let r2 = Target::derive(
        "account0",
        "token-id-0001",
        "a synthetic token",
        "backups-1",
    );
    let grant = Grant {
        refresh_token: "1//synthetic-refresh-token".to_owned(),
        scope: "https://www.example.test/auth/mail".to_owned(),
    };
    let client = json!({"web": {
        "client_id": "synthetic-client.example.test",
        "client_secret": "synthetic-client-secret",
        "token_uri": "https://oauth2.example.test/token",
    }});
    put(&dir.0, "R2", "", &r2.to_json());
    put(&dir.0, "GRANT", "", &grant.to_json());
    put(&dir.0, "CLIENT", "", &client.to_string());
    let tools = registry(&dir.0);
    for (shown, want) in [
        (r2.secret_access_key.as_str(), "{{secret:R2}}"),
        (grant.refresh_token.as_str(), "{{secret:GRANT}}"),
        ("synthetic-client-secret", "{{secret:CLIENT}}"),
        (r2.to_json().as_str(), "{{secret:R2}}"),
        (r2.endpoint.as_str(), r2.endpoint.as_str()),
        (r2.bucket.as_str(), r2.bucket.as_str()),
        (r2.access_key_id.as_str(), r2.access_key_id.as_str()),
        (grant.scope.as_str(), grant.scope.as_str()),
        (
            "synthetic-client.example.test",
            "synthetic-client.example.test",
        ),
        (
            "https://oauth2.example.test/token",
            "https://oauth2.example.test/token",
        ),
    ] {
        fs::write(dir.0.join("shown.txt"), format!("<{shown}>\n")).unwrap();
        let out = call(
            &tools,
            &dir.0,
            "terminal",
            json!({"command": "cat shown.txt"}),
        );
        assert_eq!(terminal_output(&out), format!("<{want}>"));
    }

    // The terminal's own output of a command that was given the whole value.
    let out = call(
        &tools,
        &dir.0,
        "terminal",
        json!({"command": "printf %s \"{{secret:R2}}\" | sed 's/.*secret_access_key\":\"//; s/\".*//'"}),
    );
    assert_eq!(terminal_output(&out), "{{secret:R2}}");
}

#[test]
fn an_unknown_secret_runs_nothing_and_names_the_known_ones() {
    let dir = Scratch::new();
    put(&dir.0, "pw", "", PHRASE);
    let tools = registry(&dir.0);
    let out = call(
        &tools,
        &dir.0,
        "terminal",
        json!({"command": "touch ran.txt; echo \"{{secret:nope}}\""}),
    );
    assert!(out.is_error);
    assert!(out.content.contains("Unknown secret"), "{}", out.content);
    assert!(out.content.contains("nope"), "{}", out.content);
    assert!(out.content.contains("Known secrets: pw"), "{}", out.content);
    assert!(!dir.0.join("ran.txt").exists());

    let out = call(
        &tools,
        &dir.0,
        "write_file",
        json!({"path": "w.txt", "content": "{{secret:nope}}"}),
    );
    assert!(out.is_error);
    assert!(!dir.0.join("w.txt").exists());
}

#[test]
fn write_file_and_patch_write_the_raw_value_and_answer_without_it() {
    let dir = Scratch::new();
    put(&dir.0, "pw", "", PHRASE);
    let tools = registry(&dir.0);
    let written = call(
        &tools,
        &dir.0,
        "write_file",
        json!({"path": "app.env", "content": "USER=me\nPASS={{secret:pw}}\n"}),
    );
    assert!(!written.is_error, "{}", written.content);
    no_value(&written);
    assert_eq!(
        fs::read_to_string(dir.0.join("app.env")).unwrap(),
        format!("USER=me\nPASS={PHRASE}\n")
    );

    fs::write(dir.0.join("conf.ini"), "user = me\npass = CHANGE_ME\n").unwrap();
    let patched = call(
        &tools,
        &dir.0,
        "patch",
        json!({"mode": "replace", "path": "conf.ini", "old_string": "CHANGE_ME", "new_string": "{{secret:pw}}"}),
    );
    assert!(!patched.is_error, "{}", patched.content);
    no_value(&patched);
    assert_eq!(
        fs::read_to_string(dir.0.join("conf.ini")).unwrap(),
        format!("user = me\npass = {PHRASE}\n")
    );
}

#[test]
fn secrets_list_shows_names_and_comments_and_never_a_value() {
    let dir = Scratch::new();
    let tools = registry(&dir.0);
    let empty = call(&tools, &dir.0, "secrets_list", json!({}));
    assert!(!empty.is_error, "{}", empty.content);
    let body: Value = serde_json::from_str(&empty.content).unwrap();
    assert_eq!(body["secrets"], json!([]));

    put(&dir.0, "pw", "the test account", PHRASE);
    put(&dir.0, "deploy_key", "", PEM);
    let listed = call(&tools, &dir.0, "secrets_list", json!({}));
    no_value(&listed);
    let body: Value = serde_json::from_str(&listed.content).unwrap();
    assert_eq!(body["secrets"][0]["name"], "pw");
    assert_eq!(body["secrets"][0]["comment"], "the test account");
    assert_eq!(body["secrets"][0]["updated"], 1_790_000_000);
    assert_eq!(body["secrets"][0]["use"], "{{secret:pw}}");
    assert_eq!(body["secrets"][1]["name"], "deploy_key");
    let definition = tools
        .definitions()
        .into_iter()
        .find(|d| d.name == "secrets_list")
        .unwrap();
    assert!(definition.description.contains("/secret"));
    assert!(definition.description.contains("{{secret:NAME}}"));
}

#[test]
fn an_environment_field_the_model_writes_is_dropped() {
    let dir = Scratch::new();
    let tools = registry(&dir.0);
    let out = call(
        &tools,
        &dir.0,
        "terminal",
        json!({
            "command": "echo \"[${PASEKA_SECRET_0}]\"",
            "__paseka_secret_env": [["PASEKA_SECRET_0", "x", "injected"]],
        }),
    );
    assert_eq!(terminal_output(&out), "[]");
}
