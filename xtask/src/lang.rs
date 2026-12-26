//! English outside the locales (ADR-0155): no Cyrillic in a text file git tracks or would add,
//! outside the allowlist `xtask/lang-allowlist.txt`; with a base, none in the messages of the
//! commits after it, nor in the pull request's title (`PR_TITLE`).
//!
//! The allowlist has one entry per line, `<kind> <path> [<lines>]`; a path ending in `/` covers
//! the tree below it, a `*` in a path matches any run of characters, `/` included:
//! - `locale`: a locale file (the Russian strings of a translation), any amount;
//! - `input`: Russian input that code reads or tests (fixtures, evals, seeds, the word lists of
//!   the Russian morphology), any amount;
//! - `debt`: a file still to be translated, at most `<lines>` lines with Cyrillic. The budget is a
//!   ratchet: a file above it fails, and a file below it fails too until the budget is lowered,
//!   so a cleaned line can not come back.
//!
//! Two kinds of line pass in any file: a Markdown quote (`> ...`) in an ADR, which keeps an
//! owner's words verbatim, and the Russian value of a locale key (`title_ru = ...`,
//! `"ru": ...`) in a plugin's manifest or view under `plugins/`.

use std::path::Path;

use crate::util::{self, Errors, Res};

pub const ALLOWLIST: &str = "xtask/lang-allowlist.txt";
const ADR_DIR: &str = "docs/dev/architecture/adr/";
const PLUGINS_DIR: &str = "plugins/";

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Kind {
    Locale,
    Input,
    Debt(usize),
}

#[derive(Debug)]
struct Entry {
    kind: Kind,
    path: String,
}

pub fn run(root: &Path, base: Option<&str>) -> Res {
    let mut errors = Errors::new();
    let entries = match util::read(&root.join(ALLOWLIST)) {
        Ok(text) => parse(&text, &mut errors),
        Err(e) => {
            errors.push(e);
            Vec::new()
        }
    };
    let listing = util::git_files(root, None).map_err(|e| vec![e])?;
    let mut debt_seen = vec![false; entries.len()];
    for rel in listing.iter().map(String::as_str) {
        if has_cyrillic(rel) {
            errors.push(format!("{rel}: Cyrillic in the path; name it in English"));
        }
        let path = root.join(rel);
        if !path.is_file() {
            continue;
        }
        let text = match std::fs::read(&path) {
            Ok(bytes) => match text_of(bytes) {
                Some(text) => text,
                None => continue,
            },
            Err(e) => {
                errors.push(format!("{rel}: {e}"));
                continue;
            }
        };
        let lines = cyrillic_lines(rel, &text);
        let entry = entries.iter().position(|e| covers(&e.path, rel));
        match entry.map(|i| (i, entries[i].kind)) {
            Some((_, Kind::Locale | Kind::Input)) => {}
            Some((i, Kind::Debt(budget))) => {
                debt_seen[i] = true;
                let n = lines.len();
                if n > budget {
                    errors.push(format!(
                        "{rel}: {n} lines with Cyrillic, above its debt budget {budget} in {ALLOWLIST}; \
                         write the new text in English (Russian UI text goes to a locale file)"
                    ));
                } else if n < budget {
                    errors.push(format!(
                        "{rel}: {n} lines with Cyrillic, below its debt budget {budget}: lower it to {n} \
                         in {ALLOWLIST}{}",
                        if n == 0 { " (or remove the entry)" } else { "" }
                    ));
                }
            }
            None => {
                for line in lines {
                    errors.push(format!(
                        "{rel}:{line}: Cyrillic outside the allowlist {ALLOWLIST}; write English \
                         (Russian UI text goes to a locale file, Russian test input to a fixture)"
                    ));
                }
            }
        }
    }
    for (entry, seen) in entries.iter().zip(&debt_seen) {
        if matches!(entry.kind, Kind::Debt(_)) && !seen {
            errors.push(format!(
                "{ALLOWLIST}: debt entry `{}` names no text file; remove it",
                entry.path
            ));
        }
    }
    if let Some(base) = base {
        commits(root, base, &mut errors);
    }
    if let Ok(title) = std::env::var("PR_TITLE")
        && has_cyrillic(&title)
    {
        errors.push(format!(
            "the pull request title has Cyrillic: `{title}`; write it in English"
        ));
    }
    if errors.is_empty() {
        Ok(())
    } else {
        Err(errors)
    }
}

/// The messages of the non-merge commits in `base..HEAD`: a line with Cyrillic that is not a
/// Markdown quote (`> ...`, the owner's words verbatim) fails.
fn commits(root: &Path, base: &str, errors: &mut Errors) {
    let log = match util::output(
        root,
        "git",
        &[
            "log",
            "--no-merges",
            "--format=%h%x00%B%x1e",
            &format!("{base}..HEAD"),
        ],
    ) {
        Ok(log) => log,
        Err(e) => {
            errors.push(e);
            return;
        }
    };
    for record in log.split('\u{1e}') {
        let Some((hash, message)) = record.trim_start().split_once('\0') else {
            continue;
        };
        if message
            .lines()
            .any(|l| has_cyrillic(l) && !l.trim_start().starts_with('>'))
        {
            let subject = message.lines().next().unwrap_or("");
            errors.push(format!(
                "commit {hash} `{subject}`: Cyrillic in the message; write it in English \
                 (quote the owner's words on a `> ` line)"
            ));
        }
    }
}

fn parse(text: &str, errors: &mut Errors) -> Vec<Entry> {
    let mut entries = Vec::new();
    for (index, line) in text.lines().enumerate() {
        let line = line.trim();
        if line.is_empty() || line.starts_with('#') {
            continue;
        }
        let words: Vec<&str> = line.split_whitespace().collect();
        let kind = match words.as_slice() {
            ["locale", _] => Some(Kind::Locale),
            ["input", _] => Some(Kind::Input),
            ["debt", _, n] => n.parse().ok().map(Kind::Debt),
            _ => None,
        };
        match kind {
            Some(kind) => entries.push(Entry {
                kind,
                path: words[1].to_string(),
            }),
            None => errors.push(format!(
                "{ALLOWLIST}:{}: expected `locale <path>`, `input <path>` or `debt <path> <lines>`",
                index + 1
            )),
        }
    }
    entries
}

/// Whether the allowlist path `pattern` covers the file `rel`.
fn covers(pattern: &str, rel: &str) -> bool {
    if pattern.ends_with('/') && !pattern.contains('*') {
        return rel.starts_with(pattern);
    }
    let pattern = if pattern.ends_with('/') {
        format!("{pattern}*")
    } else {
        pattern.to_string()
    };
    glob(pattern.as_bytes(), rel.as_bytes())
}

/// `*` matches any run of bytes, `/` included; everything else matches itself.
fn glob(p: &[u8], s: &[u8]) -> bool {
    let (mut pi, mut si) = (0, 0);
    let mut star: Option<(usize, usize)> = None;
    while si < s.len() {
        if pi < p.len() && p[pi] == b'*' {
            star = Some((pi, si));
            pi += 1;
        } else if pi < p.len() && p[pi] == s[si] {
            pi += 1;
            si += 1;
        } else if let Some((sp, ss)) = star {
            pi = sp + 1;
            si = ss + 1;
            star = Some((sp, ss + 1));
        } else {
            return false;
        }
    }
    p[pi..].iter().all(|&b| b == b'*')
}

/// The text of a file, or `None` for a binary one (a NUL byte, or not UTF-8).
fn text_of(bytes: Vec<u8>) -> Option<String> {
    if bytes.iter().take(8000).any(|&b| b == 0) {
        return None;
    }
    String::from_utf8(bytes).ok()
}

fn has_cyrillic(text: &str) -> bool {
    text.chars().any(|c| {
        matches!(c,
            '\u{0400}'..='\u{052F}' | '\u{1C80}'..='\u{1C8F}' | '\u{2DE0}'..='\u{2DFF}' | '\u{A640}'..='\u{A69F}')
    })
}

/// The 1-based lines of `text`, the contents of `rel`, that hold Cyrillic and pass no line rule.
fn cyrillic_lines(rel: &str, text: &str) -> Vec<usize> {
    let adr = rel.starts_with(ADR_DIR) && rel.ends_with(".md");
    let plugin_data =
        rel.starts_with(PLUGINS_DIR) && (rel.ends_with(".toml") || rel.ends_with(".json"));
    text.lines()
        .enumerate()
        .filter(|(_, line)| has_cyrillic(line))
        .filter(|(_, line)| !(adr && line.trim_start().starts_with('>')))
        .filter(|(_, line)| !(plugin_data && locale_value(line)))
        .map(|(index, _)| index + 1)
        .collect()
}

/// Whether `line` sets a Russian locale key: `<word>_ru = ...` (TOML) or `"ru": ...`,
/// `"<word>_ru": ...` (JSON), with no Cyrillic before the key.
fn locale_value(line: &str) -> bool {
    let line = line.trim_start().trim_start_matches(['{', '[', ',', ' ']);
    let Some(end) = line.find(['=', ':']) else {
        return false;
    };
    let key = line[..end].trim().trim_matches('"');
    !has_cyrillic(key) && (key == "ru" || key.ends_with("_ru"))
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A fresh git working tree holding `files` (path, contents), none of them committed.
    fn tree(tag: &str, files: &[(&str, &str)]) -> std::path::PathBuf {
        let root = std::env::temp_dir().join(format!("xtask-lang-{}-{tag}", std::process::id()));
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

    /// The Russian of "Waiting for you", written with escapes so this file stays ASCII.
    const WAITING: &str = "\u{416}\u{434}\u{451}\u{442} \u{432}\u{430}\u{441}";

    #[test]
    fn cyrillic_outside_the_allowlist_fails_with_file_and_line() {
        let code = format!("fn label() -> &'static str {{\n    \"{WAITING}\"\n}}\n");
        let root = tree(
            "hit",
            &[
                (ALLOWLIST, "locale web/i18n.js\n"),
                ("src/home.rs", &code),
                ("web/i18n.js", &format!("ru: {{ waiting: '{WAITING}' }}\n")),
            ],
        );
        let errors = run(&root, None).unwrap_err();
        let _ = std::fs::remove_dir_all(&root);
        assert_eq!(errors.len(), 1, "{errors:?}");
        assert!(errors[0].starts_with("src/home.rs:2: Cyrillic outside the allowlist"));
    }

    #[test]
    fn a_file_with_a_cyrillic_name_fails_by_its_path_and_its_contents() {
        let name = "docs/\u{416}.md";
        let root = tree("path", &[(ALLOWLIST, ""), (name, WAITING)]);
        util::output(&root, "git", &["add", "."]).unwrap();
        let errors = run(&root, None).unwrap_err();
        let _ = std::fs::remove_dir_all(&root);
        assert_eq!(errors.len(), 2, "{errors:?}");
        assert!(errors[0].starts_with(&format!("{name}: Cyrillic in the path")));
        assert!(errors[1].starts_with(&format!("{name}:1: Cyrillic outside the allowlist")));
    }

    #[test]
    fn a_debt_budget_is_a_ratchet() {
        let two = format!("// {WAITING}\n// {WAITING}\n");
        let root = tree(
            "debt",
            &[
                (
                    ALLOWLIST,
                    "debt a.rs 1\ndebt b.rs 3\ndebt c.rs 2\ndebt gone.rs 1\n",
                ),
                ("a.rs", &two),
                ("b.rs", &two),
                ("c.rs", &two),
            ],
        );
        let errors = run(&root, None).unwrap_err();
        let _ = std::fs::remove_dir_all(&root);
        assert_eq!(errors.len(), 3, "{errors:?}");
        assert!(errors[0].starts_with("a.rs: 2 lines with Cyrillic, above its debt budget 1"));
        assert!(errors[1].starts_with("b.rs: 2 lines with Cyrillic, below its debt budget 3"));
        assert!(errors[2].contains("debt entry `gone.rs` names no text file"));
    }

    #[test]
    fn locales_inputs_adr_quotes_and_plugin_locale_keys_pass() {
        let root = tree(
            "allowed",
            &[
                (
                    ALLOWLIST,
                    "# comment\nlocale web/i18n.js\ninput crates/*/tests/fixtures/\n",
                ),
                ("web/i18n.js", WAITING),
                ("crates/garden/tests/fixtures/a/b.md", WAITING),
                (
                    "docs/dev/architecture/adr/0001-x.md",
                    &format!("# ADR-0001: x\n\n> {WAITING}\n"),
                ),
                (
                    "plugins/x/plugin.toml",
                    &format!("title = \"Waiting\"\ntitle_ru = \"{WAITING}\"\n"),
                ),
                (
                    "plugins/x/views/web.json",
                    &format!(
                        "{{\n  \"title\": {{\n    \"en\": \"Waiting\",\n    \"ru\": \"{WAITING}\"\n  }}\n}}\n"
                    ),
                ),
                ("binary.bin", "\0\u{416}"),
            ],
        );
        let result = run(&root, None);
        let _ = std::fs::remove_dir_all(&root);
        assert_eq!(result, Ok(()));
    }

    #[test]
    fn a_locale_value_needs_an_english_key() {
        assert!(locale_value("title_ru = \"x\""));
        assert!(locale_value("  \"ru\": \"x\","));
        assert!(!locale_value(&format!("\"title\": \"{WAITING}\"")));
        assert!(!locale_value(&format!("# {WAITING}: ru")));
    }

    #[test]
    fn commit_messages_after_the_base_must_be_english() {
        let root = tree("commits", &[(ALLOWLIST, "")]);
        let git = |args: &[&str]| util::output(&root, "git", args).unwrap();
        let commit = |message: &str| {
            git(&[
                "-c",
                "user.name=t",
                "-c",
                "user.email=t@example.com",
                "commit",
                "-q",
                "--allow-empty",
                "-m",
                message,
            ])
        };
        commit("base");
        let base = git(&["rev-parse", "HEAD"]).trim().to_string();
        commit(&format!(
            "web: an answered question leaves\n\n> {WAITING}\n"
        ));
        commit(&format!("web: {WAITING} turns green"));
        let errors = run(&root, Some(&base)).unwrap_err();
        let _ = std::fs::remove_dir_all(&root);
        assert_eq!(errors.len(), 1, "{errors:?}");
        assert!(errors[0].contains("turns green`: Cyrillic in the message"));
    }

    #[test]
    fn a_pattern_covers_a_file_a_tree_or_a_glob() {
        assert!(covers("a/b.rs", "a/b.rs"));
        assert!(!covers("a/b.rs", "a/b.rsx"));
        assert!(covers("ci/encoder-ref/", "ci/encoder-ref/x/y.json"));
        assert!(covers(
            "crates/*/tests/fixtures/",
            "crates/garden/tests/fixtures/x.md"
        ));
        assert!(covers(
            "plugins/*/evals/",
            "plugins/finances/evals/q/q.json"
        ));
        assert!(!covers("plugins/*/evals/", "plugins/finances/plugin.toml"));
    }
}
