//! No path fragment of the owner's host under `deploy/` (AGENTS.md hard rule 7). The fragments are
//! known only by their FNV-1a 64 hashes in [`FRAGMENTS`], so the check itself never names them.

use std::path::Path;

use crate::util::{self, Errors, Res};

const DIR: &str = "deploy";

/// The hashes of the owner host's home path and of the repository names its engine drop-ins named.
const FRAGMENTS: &[u64] = &[
    0xfdf4_c71b_5c16_4281,
    0x3992_da3e_a3c7_3621,
    0x3c35_592d_e7cf_60a8,
    0xdd6e_0603_269d_bc4c,
    0x9dad_1fcf_2544_7ba4,
];

pub fn run(root: &Path) -> Res {
    let mut files = Vec::new();
    let mut errors = Errors::new();
    walk(&root.join(DIR), &mut files, &mut errors);
    files.sort();
    for file in files {
        let rel = util::rel(root, &file);
        if !hits(&rel, FRAGMENTS).is_empty() {
            errors.push(format!(
                "{rel}: its path holds a fragment of the owner's host"
            ));
        }
        match std::fs::read(&file) {
            Ok(bytes) => {
                for line in hits(&String::from_utf8_lossy(&bytes), FRAGMENTS) {
                    errors.push(format!(
                        "{rel}:{line}: a path fragment of the owner's host; make it a parameter"
                    ));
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

fn walk(dir: &Path, files: &mut Vec<std::path::PathBuf>, errors: &mut Errors) {
    let entries = match std::fs::read_dir(dir) {
        Ok(entries) => entries,
        Err(e) => {
            errors.push(format!("{}: {e}", dir.display()));
            return;
        }
    };
    for entry in entries {
        match entry {
            Ok(entry) => {
                let path = entry.path();
                if path.is_dir() {
                    walk(&path, files, errors);
                } else {
                    files.push(path);
                }
            }
            Err(e) => errors.push(format!("{}: {e}", dir.display())),
        }
    }
}

fn fnv1a64(bytes: &[u8]) -> u64 {
    bytes.iter().fold(0xcbf2_9ce4_8422_2325, |hash, byte| {
        (hash ^ u64::from(*byte)).wrapping_mul(0x0100_0000_01b3)
    })
}

/// The 1-based lines of `text` with a word of `[A-Za-z0-9._-]`, or such a word right after
/// `/home/` taken with that prefix, whose hash is in `hashes`.
fn hits(text: &str, hashes: &[u64]) -> Vec<usize> {
    let word = |c: char| c.is_ascii_alphanumeric() || matches!(c, '.' | '_' | '-');
    let mut found = Vec::new();
    for (index, line) in text.lines().enumerate() {
        let mut rest = line;
        let mut offset = 0;
        let mut hit = false;
        while let Some(start) = rest.find(word) {
            let len = rest[start..]
                .find(|c| !word(c))
                .unwrap_or(rest.len() - start);
            let token = &rest[start..start + len];
            let at = offset + start;
            let home = line[..at]
                .ends_with("/home/")
                .then(|| format!("/home/{token}"));
            hit |= hashes.contains(&fnv1a64(token.as_bytes()))
                || home.is_some_and(|path| hashes.contains(&fnv1a64(path.as_bytes())));
            offset = at + len;
            rest = &line[offset..];
        }
        if hit {
            found.push(index + 1);
        }
    }
    found
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_hash_is_fnv1a_64() {
        assert_eq!(fnv1a64(b""), 0xcbf2_9ce4_8422_2325);
        assert_eq!(fnv1a64(b"a"), 0xaf63_dc4c_8601_ec8c);
    }

    #[test]
    fn a_home_path_or_a_word_with_a_listed_hash_is_found_by_line() {
        let hashes = [fnv1a64(b"/home/example"), fnv1a64(b"example-repo")];
        let text = "[Service]\n\
                    BindPaths=/home/example/.local\n\
                    BindPaths=/srv/example\n\
                    BindReadOnlyPaths=-/srv/data/example-repo/x\n\
                    Description=examples /home/examples example-repository\n";
        assert_eq!(hits(text, &hashes), vec![2, 4]);
    }
}
