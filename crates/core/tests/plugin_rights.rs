//! A package's `rights.secrets` and `[connector]` at load (ADR-0177 sections 3 and 5): a secret
//! is one of its own `[connector]` or of a built-in connector, a `[connector]` claims no secret of
//! a built-in or of another installed package, and its keys follow C12's patterns. Fixture
//! packages run by the scripted `paseka-plugin-fake`. Fictional data only.

#![allow(missing_docs, clippy::unwrap_used)]

mod common;

use std::path::{Path, PathBuf};

use common::Scratch;
use common::checks::put;
use common::packages::{head, settings, tool, write_package};
use paseka_contracts::generated::c12::Face;
use paseka_core::plugins::Host;
use serde_json::{Map, json};

/// A full `[connector]` of two secrets, a header check and a guide of two steps.
const CONNECTOR: &str = "\n[connector]\nsecrets = [\"NOTES_KEY\", \"NOTES_ID\"]\n\
    hosts = [\"api.notes.example.invalid:443\"]\ncheck_what_en = \"the signed-in user\"\n\
    check_method = \"GET\"\ncheck_path = \"/v1/me\"\ncheck_header = \"Authorization\"\n\
    check_prefix = \"Bearer \"\ncheck_accept = \"application/json\"\n\
    guide_en = [\"Open the key page.\", \"Send the key with /secret.\"]\n\
    guide_links = [\"https://notes.example.invalid/keys\", \"\"]\n";

/// The product `name` with a context tool, its `[rights]` listing `secrets`, and `extra`.
fn package(name: &str, secrets: &str, extra: &str) -> String {
    head(name, "product")
        + &tool("fake_context", "read")
        + &format!("\n[rights]\nsecrets = [{secrets}]\n")
        + extra
}

/// The refusal of the package `bad` with `toml`, the same one line at check and at enable.
fn refusal(host: &Host, dir: &Path, toml: &str) -> String {
    write_package(dir, "bad", toml);
    let checked = host.package("bad").unwrap_err().message;
    let enabled = host.enable("bad", "en").unwrap_err().message;
    assert_eq!(checked, enabled);
    assert_eq!(checked.lines().count(), 1, "{checked}");
    checked
}

/// The refusal of `bad` with [`CONNECTOR`] where `from` is replaced by `to`.
fn connector_refusal(host: &Host, dir: &Path, from: &str, to: &str) -> String {
    assert!(CONNECTOR.contains(from), "{from}");
    let toml = package("bad", "\"NOTES_KEY\"", &CONNECTOR.replace(from, to));
    refusal(host, dir, &toml)
}

/// A host over `scratch`'s packages and their directory.
fn host_of(scratch: &Scratch) -> (Host, PathBuf) {
    let settings = settings(scratch);
    let dir = settings.dir.clone();
    (Host::open(settings).unwrap(), dir)
}

#[test]
fn a_rights_secret_that_no_connector_declares_is_refused_with_its_fix() {
    let scratch = Scratch::new();
    let (host, dir) = host_of(&scratch);
    let want = "secret STRAY_KEY is declared by no connector; list it in the package's \
                [connector] secrets or use a built-in connector's secret";
    for extra in ["", CONNECTOR] {
        let line = refusal(&host, &dir, &package("bad", "\"STRAY_KEY\"", extra));
        assert!(line.ends_with(want), "{line}");
    }
}

#[test]
fn a_connector_that_declares_a_built_in_secret_is_refused_naming_the_entry() {
    let scratch = Scratch::new();
    let (host, dir) = host_of(&scratch);
    let line = connector_refusal(&host, &dir, "\"NOTES_ID\"", "\"GITHUB_TOKEN\"");
    assert!(
        line.ends_with(
            "[connector] secrets entry GITHUB_TOKEN is the secret of the built-in connector github"
        ),
        "{line}"
    );
}

#[test]
fn a_connector_that_declares_another_installed_packages_secret_is_refused_at_enable() {
    let scratch = Scratch::new();
    let (host, dir) = host_of(&scratch);
    write_package(&dir, "notes", &package("notes", "\"NOTES_KEY\"", CONNECTOR));
    write_package(&dir, "copy", &package("copy", "\"NOTES_KEY\"", CONNECTOR));
    host.package("copy").unwrap();
    let refused = host.enable("copy", "en").unwrap_err();
    assert_eq!(
        refused.message,
        "[connector] secrets entry NOTES_KEY: the installed package notes declares it"
    );
}

#[test]
fn a_connector_host_that_is_not_host_port_is_refused() {
    let scratch = Scratch::new();
    let (host, dir) = host_of(&scratch);
    let listed = "api.notes.example.invalid:443";
    for entry in [
        "api.notes.example.invalid",
        "*.example.invalid:443",
        "a b:443",
        "api.notes.example.invalid:0",
    ] {
        let line = connector_refusal(&host, &dir, listed, entry);
        assert!(
            line.ends_with(&format!(
                "[connector] hosts entry {entry:?} is not host:port"
            )),
            "{line}"
        );
    }
}

#[test]
fn a_guide_link_that_is_neither_https_nor_empty_is_refused() {
    let scratch = Scratch::new();
    let (host, dir) = host_of(&scratch);
    let listed = "https://notes.example.invalid/keys";
    for link in ["http://notes.example.invalid/keys", "https://"] {
        let line = connector_refusal(&host, &dir, listed, link);
        assert!(
            line.ends_with(&format!(
                "[connector] guide_links entry {link:?} is neither https://... nor \"\""
            )),
            "{line}"
        );
    }
}

#[test]
fn guide_links_of_another_count_than_the_english_steps_are_refused() {
    let scratch = Scratch::new();
    let (host, dir) = host_of(&scratch);
    let line = connector_refusal(&host, &dir, "\"\"]", "\"\", \"\"]");
    assert!(
        line.ends_with("[connector] guide_links has 3 entries for the 2 steps of guide_en"),
        "{line}"
    );
}

#[test]
fn a_check_header_outside_its_pattern_is_refused() {
    let scratch = Scratch::new();
    let (host, dir) = host_of(&scratch);
    let long = "H".repeat(65);
    for header in ["X Api Key", "X_Key", long.as_str()] {
        let line = connector_refusal(&host, &dir, "Authorization", header);
        assert!(
            line.ends_with(&format!(
                "[connector] check_header {header:?} does not match ^[A-Za-z0-9-]{{1,64}}$"
            )),
            "{line}"
        );
    }
}

#[test]
fn a_check_method_outside_its_pattern_is_refused() {
    let scratch = Scratch::new();
    let (host, dir) = host_of(&scratch);
    for method in ["get", "", "PROPPATCHPROPPATCH"] {
        let line = connector_refusal(&host, &dir, "\"GET\"", &format!("{method:?}"));
        assert!(
            line.ends_with(&format!(
                "[connector] check_method {method:?} does not match ^[A-Z]{{1,16}}$"
            )),
            "{line}"
        );
    }
}

#[test]
fn own_built_in_and_bare_connector_secrets_load_and_enable() {
    let scratch = Scratch::new();
    let (host, dir) = host_of(&scratch);
    let bare = "\n[connector]\nsecrets = [\"BARE_KEY\"]\nhosts = [\"bare.example.invalid:443\"]\n";
    let packages = [
        (
            "notes",
            package("notes", "\"NOTES_KEY\", \"NOTES_ID\"", CONNECTOR),
        ),
        ("trainer", package("trainer", "\"GARMIN_API_KEY\"", "")),
        ("bare", package("bare", "\"BARE_KEY\"", bare)),
    ];
    for (name, toml) in &packages {
        write_package(&dir, name, toml);
    }
    let listed: [(&str, &[&str]); 3] = [
        ("notes", &["NOTES_KEY", "NOTES_ID"]),
        ("trainer", &["GARMIN_API_KEY"]),
        ("bare", &["BARE_KEY"]),
    ];
    for (name, secrets) in listed {
        assert_eq!(host.package(name).unwrap().secrets(), secrets);
        host.enable(name, "en").unwrap();
    }
}

#[test]
fn a_run_gets_the_held_values_of_its_connectors_secrets_and_a_missing_one_refuses_nothing() {
    let scratch = Scratch::new();
    let mut settings = settings(&scratch);
    let stash = scratch.0.join("stash");
    put(&stash, "NOTES_KEY", "notes-key-0000");
    put(&stash, "OTHER_KEY", "other-key-0000");
    settings.stash = Some(stash);
    write_package(
        &settings.dir,
        "notes",
        &package("notes", "\"NOTES_KEY\", \"NOTES_ID\"", CONNECTOR),
    );
    let host = Host::open(settings).unwrap();
    host.enable("notes", "en").unwrap();
    let context = host
        .call("notes", "fake_context", Map::new(), Face::Client, "en")
        .unwrap();
    assert_eq!(context["secrets"], json!({"NOTES_KEY": "notes-key-0000"}));
}
