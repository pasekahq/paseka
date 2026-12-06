//! Old-name guard (ADR-0113): no case-insensitive `ulei` in the path or the contents of a file
//! git tracks or would add, outside the allowlist below, the one place that keeps it.

use std::path::Path;

use crate::util::{self, Errors, Res};

const OLD: &str = "ulei";

/// Files kept byte for byte: the ADRs written under the old name and the rename's own ADR.
const LAST_HISTORY_ADR: u32 = 112;
const RENAME_ADR: &str = "docs/dev/architecture/adr/0113-rename-ulei-to-paseka.md";
/// The ADR index, which lists those ADRs' titles and file names.
const ADR_INDEX: &str = "docs/dev/architecture/adr/INDEX.md";
/// The logs of ADR-0087, a history ADR, kept byte for byte beside it.
const ENCODER_LOGS: &str = "docs/dev/architecture/encoder/";
/// This file, which holds the allowlist and its test cases.
const GUARD: &str = "xtask/src/names.rs";
/// The migration runbook names the old install.
const RUNBOOK: &str = "docs/dev/runbooks/host-migration-to-paseka.md";

/// Text that may hold the old name in any file, with why.
const ALLOWED_TEXT: &[(&str, &str)] = &[
    (
        "pasekahq/ulei",
        "the GitHub repository, renamed outside this tree",
    ),
    (
        "ULEIINFW",
        "the 8-byte magic of the engine's weight file, part of its format and content digest",
    ),
    (
        "ulei-infer/",
        "the format identifiers stored in the weight file header, covered by its content digest",
    ),
    (
        "ulei-infer-bert-int8-",
        "the native embedder's model id, stored with every garden vector and compared to it",
    ),
];

const CHANGELOG: &str = "contracts/CHANGELOG.md";
/// Past `contracts/CHANGELOG.md` entries: a section `## <id> <version>` with a version at or
/// below the one listed for its contract here is history.
const CHANGELOG_HISTORY: &[(&str, &str)] = &[
    ("C1", "1.7.0"),
    ("C2", "0.7.0"),
    ("C3", "0.1.0"),
    ("C4", "0.3.0"),
    ("C4G", "1.0.0"),
    ("C5", "0.1.0"),
    ("C6", "0.15.0"),
    ("C7", "0.14.0"),
    ("C8", "0.11.0"),
    ("C9", "0.18.0"),
    ("C10", "0.6.0"),
    ("C11", "0.2.0"),
];

pub fn run(root: &Path) -> Res {
    let listing = util::output(
        root,
        "git",
        &["ls-files", "--cached", "--others", "--exclude-standard"],
    )
    .map_err(|e| vec![e])?;
    let mut errors = Errors::new();
    for rel in listing.lines() {
        if allowed_file(rel) {
            continue;
        }
        if rel.to_ascii_lowercase().contains(OLD) {
            errors.push(format!("{rel}: the path holds the old name `{OLD}`"));
        }
        let path = root.join(rel);
        if !path.is_file() {
            continue;
        }
        match std::fs::read(&path) {
            Ok(bytes) => {
                for line in hits(rel, &String::from_utf8_lossy(&bytes)) {
                    errors.push(format!("{rel}:{line}: the old name `{OLD}`"));
                }
            }
            Err(e) => errors.push(format!("{rel}: {e}")),
        }
    }
    if errors.is_empty() {
        Ok(())
    } else {
        Err(errors)
    }
}

fn allowed_file(rel: &str) -> bool {
    if [RENAME_ADR, GUARD, RUNBOOK, ADR_INDEX].contains(&rel) || rel.starts_with(ENCODER_LOGS) {
        return true;
    }
    rel.strip_prefix("docs/dev/architecture/adr/")
        .and_then(|name| name.get(..4))
        .and_then(|n| n.parse::<u32>().ok())
        .is_some_and(|n| (1..=LAST_HISTORY_ADR).contains(&n))
}

/// The 1-based lines of `text`, the contents of `rel`, that hold the old name outside the
/// allowlist.
fn hits(rel: &str, text: &str) -> Vec<usize> {
    let mut history = false;
    let mut found = Vec::new();
    for (index, line) in text.lines().enumerate() {
        if rel == CHANGELOG
            && let Some(heading) = line.trim().strip_prefix("## ")
        {
            history = past_entry(heading);
        }
        if history {
            continue;
        }
        let mut masked = line.to_string();
        for (text, _) in ALLOWED_TEXT {
            masked = masked.replace(text, "");
        }
        if masked.to_ascii_lowercase().contains(OLD) {
            found.push(index + 1);
        }
    }
    found
}

/// Whether the changelog heading `<id> <version>` opens a past entry.
fn past_entry(heading: &str) -> bool {
    let mut words = heading.split_whitespace();
    let (Some(id), Some(version), None) = (words.next(), words.next(), words.next()) else {
        return false;
    };
    CHANGELOG_HISTORY
        .iter()
        .find(|(c, _)| *c == id)
        .and_then(|(_, last)| Some((util::semver(version)?, util::semver(last)?)))
        .is_some_and(|(v, last)| v <= last)
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A fresh git working tree holding `files` (path, contents), none of them committed.
    fn tree(tag: &str, files: &[(&str, &str)]) -> std::path::PathBuf {
        let root = std::env::temp_dir().join(format!("xtask-names-{}-{tag}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        std::fs::create_dir_all(&root).unwrap();
        util::output(&root, "git", &["init", "-q"]).unwrap();
        for (rel, text) in files {
            let path = root.join(rel);
            std::fs::create_dir_all(path.parent().unwrap()).unwrap();
            std::fs::write(path, text).unwrap();
        }
        root
    }

    #[test]
    fn an_old_name_outside_the_allowlist_fails_with_file_and_line() {
        let root = tree(
            "hit",
            &[
                ("README.md", "# paseka\n\nInstall Ulei here.\n"),
                ("deploy/ulei.slice", "[Slice]\n"),
                (
                    CHANGELOG,
                    "# Contracts changelog\n\n## C9 0.19.0\n- renamed from ulei.toml\n",
                ),
            ],
        );
        let errors = run(&root).unwrap_err();
        let _ = std::fs::remove_dir_all(&root);
        assert_eq!(
            errors,
            vec![
                "README.md:3: the old name `ulei`".to_string(),
                format!("{CHANGELOG}:4: the old name `ulei`"),
                "deploy/ulei.slice: the path holds the old name `ulei`".to_string(),
            ]
        );
    }

    #[test]
    fn allowlisted_old_names_pass() {
        let root = tree(
            "allowed",
            &[
                (
                    "docs/dev/architecture/adr/0032-ulei-tg.md",
                    "# ADR-0032: ulei-tg\n",
                ),
                (RENAME_ADR, "| `ulei` | `paseka` |\n"),
                (
                    ADR_INDEX,
                    "| [0032](0032-ulei-tg.md) | ulei-tg | accepted |\n",
                ),
                (
                    "docs/dev/architecture/encoder/milestones.md",
                    "- the helper `ulei-garden-embed`\n",
                ),
                (
                    "Cargo.toml",
                    "repository = \"https://github.com/pasekahq/ulei\"\n",
                ),
                (
                    "crates/infer/src/file.rs",
                    "const MAGIC: [u8; 8] = *b\"ULEIINFW\";\n",
                ),
                (
                    CHANGELOG,
                    "# Contracts changelog\n\n## C9 0.19.0\n- paseka.toml\n\n## C9 0.18.0\n- `ulei.toml`\n",
                ),
            ],
        );
        let result = run(&root);
        let _ = std::fs::remove_dir_all(&root);
        assert_eq!(result, Ok(()));
    }
}
