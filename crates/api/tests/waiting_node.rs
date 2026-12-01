//! "Waiting for you" under Node (the owner, msg:15263): `tests/waiting_node.mjs` runs the dashboard's own
//! `waitingList` from `src/web/` on a stand-in DOM. An answer turns the question green and takes it
//! off the list; a question already answered elsewhere leaves the same way in Russian, never as
//! an error; any other failure keeps it and says so without the plugin's English words. Without
//! `node` the test fails when `CI` is set and is skipped otherwise.

#![allow(missing_docs, clippy::unwrap_used)]

use std::path::PathBuf;
use std::process::Command;

#[test]
fn an_answered_question_turns_green_and_leaves_and_already_answered_is_no_error() {
    let runs = Command::new("node")
        .arg("--version")
        .output()
        .is_ok_and(|out| out.status.success());
    if !runs {
        assert!(
            std::env::var_os("CI").is_none(),
            "node is not on PATH, and CI is set: «Ждёт вас» must be checked"
        );
        eprintln!("skipped: node is not on PATH");
        return;
    }
    let manifest = PathBuf::from(env!("CARGO_MANIFEST_DIR"));
    let out = Command::new("node")
        .arg(manifest.join("tests/waiting_node.mjs"))
        .arg(manifest.join("src/web"))
        .output()
        .unwrap();
    assert!(
        out.status.success(),
        "{}{}",
        String::from_utf8_lossy(&out.stdout),
        String::from_utf8_lossy(&out.stderr)
    );
}
