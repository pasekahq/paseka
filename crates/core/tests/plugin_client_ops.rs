//! The plugin host's client socket ops and plugin names: an op the socket does not serve is
//! refused as an invalid request, and a package whose name holds `-` is not installed.
//! Fixture packages run by the scripted `paseka-plugin-fake`. Fictional data only.

#![allow(missing_docs, clippy::unwrap_used)]

mod common;

use std::io::{BufRead, BufReader, Write};
use std::os::unix::net::UnixStream;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::thread;

use common::Scratch;
use common::packages::{head, settings, tool, write_package};
use paseka_contracts::generated::c12::RefusalCode;
use paseka_contracts::plugin_client::ClientResponse;
use paseka_core::plugins::manifest::discover;
use paseka_core::plugins::{Host, client};

/// A product package `name` with one read tool.
fn product(name: &str) -> String {
    head(name, "product") + &tool("fake_context", "read")
}

/// Serves the client socket of a host over `scratch`'s packages; returns the socket.
fn serve(scratch: &Scratch) -> PathBuf {
    let settings = settings(scratch);
    let socket = settings.socket.clone();
    let listener = client::bind(&socket).unwrap();
    let host = Arc::new(Host::open(settings).unwrap());
    thread::spawn(move || client::serve(&host, &listener));
    socket
}

/// The host's answer to the raw request `line`.
fn ask(socket: &Path, line: &str) -> ClientResponse {
    let mut stream = UnixStream::connect(socket).unwrap();
    stream.write_all(format!("{line}\n").as_bytes()).unwrap();
    let mut answer = String::new();
    BufReader::new(&stream).read_line(&mut answer).unwrap();
    serde_json::from_str(&answer).unwrap()
}

#[test]
fn the_plugin_prompt_ops_are_refused_as_unknown() {
    let scratch = Scratch::new();
    write_package(&scratch.0.join("plugins"), "notes", &product("notes"));
    let socket = serve(&scratch);
    for op in ["prompts", "prompt", "prompt_set", "prompt_restore"] {
        let answer = ask(&socket, &format!(r#"{{"op": "{op}", "plugin": "notes"}}"#));
        assert!(!answer.ok, "{op}");
        let refusal = answer.refusal.unwrap();
        assert_eq!(refusal.code, RefusalCode::Invalid, "{op}");
        assert!(
            refusal.message.contains(&format!("unknown variant `{op}`")),
            "{}",
            refusal.message
        );
    }
    let listed = ask(&socket, r#"{"op": "plugins"}"#);
    assert!(listed.ok, "{:?}", listed.refusal);
}

#[test]
fn a_package_named_with_a_dash_is_refused_and_one_with_an_underscore_is_installed() {
    let scratch = Scratch::new();
    let dir = scratch.0.join("plugins");
    write_package(&dir, "a-b", &product("a-b"));
    write_package(&dir, "a_b", &product("a_b"));
    let (packages, faults) = discover(&dir);
    let names: Vec<&str> = packages.iter().map(|p| p.manifest.name.as_str()).collect();
    assert_eq!(names, ["a_b"]);
    assert_eq!(faults.len(), 1, "{faults:?}");
    assert_eq!(faults[0].lines().count(), 1, "{}", faults[0]);
    assert!(
        faults[0].ends_with("name \"a-b\" is not the directory's name or not a plugin name"),
        "{}",
        faults[0]
    );

    let socket = serve(&scratch);
    let listed = ask(&socket, r#"{"op": "plugins"}"#).result.unwrap();
    let listed: Vec<&str> = listed
        .as_array()
        .unwrap()
        .iter()
        .map(|p| p["name"].as_str().unwrap())
        .collect();
    assert_eq!(listed, ["a_b"]);
    let refused = ask(&socket, r#"{"op": "settings", "plugin": "a-b"}"#);
    assert_eq!(refused.refusal.unwrap().code, RefusalCode::UnknownPlugin);
}
