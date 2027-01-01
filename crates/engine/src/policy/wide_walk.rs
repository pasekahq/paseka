//! `wide-walk`: a `terminal` command that walks a whole home folder or the whole disk is refused
//! with the way to narrow it (ADR-0016 section 17).
//!
//! `find`, `du`, `tree`, `ls -R`, `fd`, `rg` and a recursive `grep` read every folder below their
//! path. On `/`, `/home` or a home folder that takes minutes and what is looked for is nearly
//! always in one known folder. A walk of any narrower folder, and a `find`, `fd` or `tree` at most
//! [`SHALLOW`] levels deep, runs as it is; so does any command that carries [`MARK`], for the walk
//! that has to be that wide. Read from the text of the command alone: a path a variable or another
//! command supplies is not judged.

use std::path::{Path, PathBuf};

use paseka_contracts::generated::c4g::ToolCall;
use serde_json::Value;

use super::state_db_guard::{Word, lex};
use super::{Policy, Verdict};
use crate::tools::{TERMINAL, basename, normalize};

/// The shell comment that lets a walk of a whole home folder or disk run.
pub const MARK: &str = "# whole-tree";
/// Levels below a wide path a `find`, `fd` or `tree` may go: a look at what is there.
const SHALLOW: usize = 3;
/// Commands that run the command after them.
const WRAPPERS: [&str; 11] = [
    "sudo", "nice", "ionice", "timeout", "env", "nohup", "time", "command", "exec", "stdbuf", "ssh",
];
/// Shells and kin, whose operand with a space is a command of its own.
const SHELLS: [&str; 6] = ["sh", "bash", "dash", "zsh", "eval", "ssh"];
/// Shell words a command may follow.
const KEYWORDS: [&str; 9] = [
    "if", "then", "else", "elif", "do", "while", "until", "!", "{",
];
/// How deep commands within commands are read.
const MAX_NESTING: usize = 4;

/// Refuses a `terminal` command that walks a whole home folder or the whole disk without [`MARK`].
#[derive(Debug, Clone)]
pub struct WideWalk {
    home: Option<PathBuf>,
}

impl WideWalk {
    /// The policy of an engine whose home folder is `home`.
    pub fn new(home: Option<PathBuf>) -> Self {
        Self { home }
    }

    /// The first walk of a wide path in `command`, run in `cwd`: its program and that path.
    fn find(&self, command: &str, cwd: &Path, nesting: usize) -> Option<(String, PathBuf)> {
        if nesting > MAX_NESTING {
            return None;
        }
        let mut cwd = cwd.to_path_buf();
        for segment in lex(command)? {
            let words: Vec<&Word> = segment.iter().filter(|w| !w.redirect).collect();
            let quoted = words
                .iter()
                .filter(|w| w.expands)
                .filter_map(|w| w.text.split_once("$("))
                .find_map(|(_, inner)| self.find(inner, &cwd, nesting + 1));
            if quoted.is_some() {
                return quoted;
            }
            let start = words
                .iter()
                .position(|w| !KEYWORDS.contains(&w.text.as_str()) && !is_assignment(&w.text));
            let Some((first, rest)) = start.and_then(|at| words[at..].split_first()) else {
                continue;
            };
            if first.text == "cd" {
                let to = rest.first().map_or("~", |w| w.text.as_str());
                cwd = self.resolve(&cwd, to).unwrap_or_default();
                continue;
            }
            if let Some(found) = self.walked(&first.text, rest, &cwd, nesting) {
                return Some(found);
            }
        }
        None
    }

    /// The first walk of a wide path by the simple command `program` with `rest` after it.
    fn walked(
        &self,
        program: &str,
        rest: &[&Word],
        cwd: &Path,
        nesting: usize,
    ) -> Option<(String, PathBuf)> {
        let mut program = basename(program);
        let mut operands = rest;
        // A remote command starts in the home folder there.
        let cwd = match &self.home {
            Some(home) if program == "ssh" => home,
            _ => cwd,
        };
        if WRAPPERS.contains(&program) {
            let at = rest.iter().position(|w| {
                let name = basename(&w.text);
                SHELLS.contains(&name) || Walk::of(name).is_some() || w.text.contains(' ')
            })?;
            if rest[at].text.contains(' ') {
                (program, operands) = ("sh", &rest[at..]);
            } else {
                (program, operands) = (basename(&rest[at].text), &rest[at + 1..]);
            }
        }
        if SHELLS.contains(&program) {
            return operands
                .iter()
                .filter(|w| w.text.contains(' '))
                .find_map(|w| self.find(&w.text, cwd, nesting + 1));
        }
        Walk::of(program)?
            .roots(operands)
            .into_iter()
            .filter_map(|root| self.resolve(cwd, root))
            .find(|path| self.is_wide(path))
            .map(|path| (program.to_owned(), path))
    }

    /// `path` in `cwd` with the home folder put in and the globs that only list a folder cut off;
    /// `None` when the text does not show it.
    fn resolve(&self, cwd: &Path, path: &str) -> Option<PathBuf> {
        let home = ["~", "$HOME", "${HOME}"].iter().find_map(|name| {
            path.strip_prefix(name)
                .filter(|rest| rest.is_empty() || rest.starts_with('/'))
        });
        let path = match (home, &self.home) {
            (Some(rest), Some(home)) => home.join(rest.trim_start_matches('/')),
            _ if path.contains(['$', '`']) => return None,
            _ => cwd.join(path),
        };
        let mut path = normalize(&path);
        while path
            .file_name()
            .and_then(|name| name.to_str())
            .is_some_and(|name| name.chars().all(|c| "*?.[]!^".contains(c)))
        {
            path.pop();
        }
        Some(path)
    }

    /// Whether `path` is the root, `/home`, a folder right in it, the superuser's home or the
    /// engine's.
    fn is_wide(&self, path: &Path) -> bool {
        let homes = Path::new("/home");
        [Path::new("/"), homes, Path::new("/root")].contains(&path)
            || path.parent() == Some(homes)
            || self.home.as_deref() == Some(path)
    }
}

impl Policy for WideWalk {
    fn name(&self) -> &'static str {
        "wide-walk"
    }

    fn pre_tool(&mut self, call: &ToolCall, cwd: &Path) -> Verdict {
        let field = |name: &str| call.input.get(name).and_then(Value::as_str);
        let Some(command) = field("command").filter(|_| call.name == TERMINAL) else {
            return Verdict::Allow;
        };
        if command.contains(MARK) {
            return Verdict::Allow;
        }
        let cwd = match field("workdir") {
            Some(dir) => self.resolve(cwd, dir).unwrap_or_default(),
            None => cwd.to_path_buf(),
        };
        match self.find(command, &cwd, 0) {
            None => Verdict::Allow,
            Some((program, path)) => Verdict::Deny(format!(
                "`{program}` would walk all of {}, which takes minutes. Give it the folder where \
                 the thing must be: a project, the downloads, a state directory. When you do not \
                 know the folder, look with `find {} -maxdepth 2 -type d` first; for free space \
                 use `df -h`. If it really has to be all of it, run the same command with \
                 `{MARK}` at the end of its first line.",
                path.display(),
                path.display(),
            )),
        }
    }
}

/// `text` is a variable assignment before a command.
fn is_assignment(text: &str) -> bool {
    text.split_once('=').is_some_and(|(name, _)| {
        !name.is_empty() && name.chars().all(|c| c.is_ascii_alphanumeric() || c == '_')
    })
}

/// How a program that walks folders takes its paths.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Walk {
    /// Paths, then the expression.
    Find,
    /// A pattern, then paths; walks with `-r` or `-R` only, without a path the working directory.
    Grep,
    /// A pattern, then paths; without a path it may read a pipe.
    Rg,
    /// A pattern, then paths; without a path the working directory.
    Fd,
    /// Paths; walks with `-R` only.
    Ls,
    /// Paths; without one the working directory.
    Du,
    /// As [`Walk::Du`], with a depth.
    Tree,
}

impl Walk {
    fn of(program: &str) -> Option<Self> {
        Some(match program {
            "find" => Self::Find,
            "grep" | "egrep" | "fgrep" | "zgrep" => Self::Grep,
            "rg" => Self::Rg,
            "fd" | "fdfind" => Self::Fd,
            "ls" => Self::Ls,
            "du" => Self::Du,
            "tree" => Self::Tree,
            _ => return None,
        })
    }

    /// The paths the program walks with `words` after its name; none when it does not walk or goes
    /// at most [`SHALLOW`] levels deep.
    fn roots<'a>(self, words: &[&'a Word]) -> Vec<&'a str> {
        let texts: Vec<&str> = words.iter().map(|w| w.text.as_str()).collect();
        let short = |flags: &[char]| {
            texts
                .iter()
                .any(|t| t.starts_with('-') && !t.starts_with("--") && t.contains(flags))
        };
        let long = |names: &[&str]| texts.iter().any(|t| names.contains(t));
        let walks = match self {
            Self::Grep => short(&['r', 'R']) || long(&["--recursive", "--dereference-recursive"]),
            Self::Ls => short(&['R']) || long(&["--recursive"]),
            Self::Find => !shallow(&texts, &["-maxdepth"]),
            Self::Fd => !shallow(&texts, &["-d", "--max-depth"]),
            Self::Tree => !shallow(&texts, &["-L"]),
            Self::Rg | Self::Du => true,
        };
        if !walks {
            return Vec::new();
        }
        let mut paths: Vec<&str> = if self == Self::Find {
            texts
                .into_iter()
                .skip_while(|t| matches!(*t, "-H" | "-L" | "-P"))
                .take_while(|t| !t.starts_with(['-', '(', '!']))
                .collect()
        } else {
            let takes_pattern = matches!(self, Self::Grep | Self::Rg | Self::Fd);
            operands(&texts, takes_pattern)
        };
        if paths.is_empty() && self != Self::Rg {
            paths.push(".");
        }
        paths
    }
}

/// Whether `texts` bound the depth with one of `options` to at most [`SHALLOW`].
fn shallow(texts: &[&str], options: &[&str]) -> bool {
    texts.iter().enumerate().any(|(i, text)| {
        let value = match text.split_once('=') {
            Some((name, value)) if options.contains(&name) => Some(value),
            _ if options.contains(text) => texts.get(i + 1).copied(),
            _ => None,
        };
        value
            .and_then(|v| v.parse::<usize>().ok())
            .is_some_and(|depth| depth <= SHALLOW)
    })
}

/// The words of `texts` that are no options and no numbers, which only options take; with
/// `takes_pattern` without the pattern, given by `-e` or `-f` or as the first of them.
fn operands<'a>(texts: &[&'a str], takes_pattern: bool) -> Vec<&'a str> {
    let mut paths = Vec::new();
    let mut given = !takes_pattern;
    let mut texts = texts.iter();
    while let Some(text) = texts.next() {
        if text.len() > 1 && text.starts_with('-') {
            let short = takes_pattern && !text.starts_with("--");
            given |= short && text.ends_with(['e', 'f'])
                || text.starts_with("--regexp")
                || text.starts_with("--file=");
            if short && text.ends_with(['e', 'f', 'A', 'B', 'C', 'm']) || *text == "--regexp" {
                texts.next();
            }
        } else if !given {
            given = true;
        } else if !text.chars().all(|c| c.is_ascii_digit()) {
            paths.push(*text);
        }
    }
    paths
}
