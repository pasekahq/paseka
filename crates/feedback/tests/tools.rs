//! `outward::PASEKA_TOOLS` against the sources of the engine: a tool the engine defines and the
//! list lacks would leave as `other`. The engine is no dependency of this crate, so its names are
//! read from its sources.

#![allow(missing_docs, clippy::unwrap_used)]

use std::collections::BTreeSet;
use std::fs;
use std::path::{Path, PathBuf};

use paseka_feedback::outward::{self, PASEKA_TOOLS};

/// Public text constants of the engine's tools that name no tool.
const NO_TOOL: [&str; 2] = ["plugins", "spillover"];

/// Every `.rs` file under `dir`.
fn sources(dir: &Path) -> Vec<PathBuf> {
    let mut out = Vec::new();
    for entry in fs::read_dir(dir).unwrap() {
        let path = entry.unwrap().path();
        if path.is_dir() {
            out.extend(sources(&path));
        } else if path.extension().is_some_and(|e| e == "rs") {
            out.push(path);
        }
    }
    out
}

/// The snake-case word a line holds between `before` and the next quote.
fn word<'a>(line: &'a str, before: &str) -> Option<&'a str> {
    let (_, rest) = line.split_once(before)?;
    let (word, _) = rest.split_once('"')?;
    let snake = |c: char| c.is_ascii_lowercase() || c == '_';
    (!word.is_empty() && word.chars().all(snake)).then_some(word)
}

/// The names the engine registers its tools by: a `pub const NAME: &str = "..."` of `tools.rs` or
/// `tools/`, and the `name` of each entry of the mail and calendar tools' JSON.
fn engine_tools() -> BTreeSet<String> {
    let engine = Path::new(env!("CARGO_MANIFEST_DIR")).join("../engine/src");
    let mut files = sources(&engine.join("tools"));
    files.push(engine.join("tools.rs"));
    let mut found = BTreeSet::new();
    for path in files {
        let text = fs::read_to_string(&path).unwrap();
        for line in text.lines() {
            let name = if line.starts_with("pub const ") {
                word(line, ": &str = \"").filter(|w| !NO_TOOL.contains(w))
            } else if line.starts_with("{\"name\": ") {
                word(line, "{\"name\": \"")
            } else {
                None
            };
            found.extend(name.map(str::to_owned));
        }
    }
    found
}

#[test]
fn every_tool_of_the_engine_leaves_by_its_own_name() {
    let tools = engine_tools();
    for known in ["read_file", "mail_send", "plugins_list", "web_search"] {
        assert!(tools.contains(known), "{known} is not found in the sources");
    }
    let missing: Vec<&String> = tools
        .iter()
        .filter(|t| !PASEKA_TOOLS.contains(&t.as_str()))
        .collect();
    assert!(
        missing.is_empty(),
        "outward::PASEKA_TOOLS lacks {missing:?}"
    );
    assert_eq!(outward::tool_name("mail_send"), "mail_send");
}
