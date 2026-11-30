//! The page's sealing (`docs/stash/seal.mjs`) under Node against the server side of this crate:
//! a payload sealed by the browser code to a fresh link opens with the library. Without `node`
//! the test fails when `CI` is set and is skipped otherwise.

#![allow(missing_docs, clippy::unwrap_used)]

use std::io::Write as _;
use std::path::PathBuf;
use std::process::{Command, Stdio};
use std::time::Instant;

use paseka_stash::Forms;
use serde_json::json;

fn node_runs() -> bool {
    Command::new("node")
        .arg("--version")
        .output()
        .is_ok_and(|out| out.status.success())
}

fn seal_with_node(token: &str, public_key: &str, secret: &serde_json::Value) -> String {
    let manifest = PathBuf::from(env!("CARGO_MANIFEST_DIR"));
    let module = manifest.join("../../docs/stash/seal.mjs");
    let script = manifest.join("tests/seal_node.mjs");
    let mut child = Command::new("node")
        .arg(&script)
        .arg(&module)
        .arg(token)
        .arg(public_key)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .unwrap();
    child
        .stdin
        .take()
        .unwrap()
        .write_all(secret.to_string().as_bytes())
        .unwrap();
    let out = child.wait_with_output().unwrap();
    assert!(
        out.status.success(),
        "node failed: {}",
        String::from_utf8_lossy(&out.stderr)
    );
    String::from_utf8(out.stdout).unwrap()
}

#[test]
fn a_payload_sealed_by_the_page_module_under_node_opens_with_the_library() {
    if !node_runs() {
        assert!(
            std::env::var_os("CI").is_none(),
            "node is not on PATH, and CI is set: the page's sealing must be checked"
        );
        eprintln!("skipped: node is not on PATH");
        return;
    }
    let value_2048 = "x".repeat(2048);
    let cases = [
        ("github_token", "CI pushes", "ghp-synthetic-value"),
        ("ключ.2-x", "", "line one\nline \"two\" \\ ✓\n"),
        ("long", "a comment of some length", value_2048.as_str()),
    ];
    let mut forms = Forms::new();
    for (name, comment, value) in cases {
        let now = Instant::now();
        let link = forms.create(now).unwrap();
        let secret = json!({"name": name, "comment": comment, "value": value});
        let payload = seal_with_node(&link.token, &link.public_key, &secret);
        assert!(payload.len() <= 4096, "{}", payload.len());
        let opened = forms.open(&payload, now).unwrap();
        assert_eq!(
            (
                opened.name.as_str(),
                opened.comment.as_str(),
                opened.value.as_str()
            ),
            (name, comment, value)
        );
        assert_eq!(
            forms.open(&payload, now),
            Err(paseka_stash::form::FormError::UnknownLink)
        );
    }
}
