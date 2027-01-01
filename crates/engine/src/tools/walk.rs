//! The directory walk of `search_files`: depth first in name order, bounded in directory
//! entries read and held, in time and by the interrupt handle; skips hidden entries and never
//! enters a symlink.

use std::fs::{self, FileType};
use std::io;
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

use super::Interrupt;

/// Most directory entries one `search_files` call reads before it stops.
pub const MAX_SCAN_ENTRIES: usize = 200_000;
/// Most directory entries one `search_files` call holds in memory at once: those of the
/// directory it is in and of the directories above it.
pub const MAX_HELD_ENTRIES: usize = 20_000;
/// Longest one `search_files` call searches before it stops.
pub const MAX_SCAN_TIME: Duration = Duration::from_secs(20);

/// File type of a walked entry, symlinks not followed.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum Kind {
    File,
    Dir,
    Symlink,
    Other,
}

impl From<FileType> for Kind {
    fn from(t: FileType) -> Self {
        if t.is_symlink() {
            Self::Symlink
        } else if t.is_dir() {
            Self::Dir
        } else if t.is_file() {
            Self::File
        } else {
            Self::Other
        }
    }
}

/// What the walk does after a visit.
pub(super) enum Step {
    Continue,
    /// Do not enter this directory.
    Prune,
    Stop,
}

/// The bound that stopped a search before it covered everything.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum Limit {
    /// The bytes of file content one call reads.
    Bytes,
    /// [`MAX_SCAN_ENTRIES`].
    Entries,
    /// [`MAX_HELD_ENTRIES`].
    Held,
    /// [`MAX_SCAN_TIME`].
    Time,
}

/// Why the walk ended.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) enum End {
    Complete,
    /// A visit returned [`Step::Stop`].
    Stopped,
    /// The bound, and the entry relative to the root that the walk did not get past.
    Limited(Limit, Vec<String>),
    Interrupted,
}

/// What a walk may still read.
struct Budget {
    entries: usize,
    held: usize,
    until: Instant,
}

/// Paths that could not be read; the walk goes on without them.
#[derive(Debug, Default)]
pub(super) struct Unreadable {
    first: Option<String>,
}

impl Unreadable {
    pub(super) fn note(&mut self, rel: &str, error: &io::Error) {
        self.first.get_or_insert_with(|| format!("{rel}: {error}"));
    }

    pub(super) fn absorb(&mut self, other: Self) {
        self.first = self.first.take().or(other.first);
    }

    /// The first unreadable path and its error, if any.
    pub(super) fn first(&self) -> Option<&str> {
        self.first.as_deref()
    }
}

/// How a walk ended and the directories it could not read.
pub(super) struct Walked {
    pub(super) end: End,
    pub(super) unreadable: Unreadable,
}

/// Visits every entry under the directory `root` with its path components relative to `root`,
/// until the time `until`.
///
/// # Errors
/// The text of the failure when `root` itself cannot be read.
pub(super) fn walk(
    root: &Path,
    until: Instant,
    interrupt: &Interrupt,
    visit: impl FnMut(&[String], &Path, Kind) -> Step,
) -> Result<Walked, String> {
    let budget = Budget {
        entries: MAX_SCAN_ENTRIES,
        held: MAX_HELD_ENTRIES,
        until,
    };
    let mut unreadable = Unreadable::default();
    let end = walk_entries(root, budget, interrupt, &mut unreadable, visit)?;
    Ok(Walked { end, unreadable })
}

/// [`walk`] within `budget`.
fn walk_entries(
    root: &Path,
    mut budget: Budget,
    interrupt: &Interrupt,
    unreadable: &mut Unreadable,
    mut visit: impl FnMut(&[String], &Path, Kind) -> Step,
) -> Result<End, String> {
    let mut stack = match read_sorted(root, &mut budget) {
        Ok(Ok(entries)) => vec![(entries.len(), entries.into_iter())],
        Ok(Err(limit)) => return Ok(End::Limited(limit, Vec::new())),
        Err(e) => return Err(format!("cannot read {}: {e}", root.display())),
    };
    let mut comps: Vec<String> = Vec::new();
    while let Some((held, top)) = stack.last_mut() {
        let Some((name, path, kind)) = top.next() else {
            budget.held += *held;
            stack.pop();
            comps.pop();
            continue;
        };
        if interrupt.is_interrupted() {
            return Ok(End::Interrupted);
        }
        if name.starts_with('.') {
            continue;
        }
        comps.push(name);
        if Instant::now() >= budget.until {
            return Ok(End::Limited(Limit::Time, comps));
        }
        match visit(&comps, &path, kind) {
            Step::Stop => return Ok(End::Stopped),
            Step::Continue if kind == Kind::Dir => match read_sorted(&path, &mut budget) {
                Ok(Ok(entries)) => {
                    stack.push((entries.len(), entries.into_iter()));
                    continue;
                }
                Ok(Err(limit)) => return Ok(End::Limited(limit, comps)),
                Err(e) => unreadable.note(&comps.join("/"), &e),
            },
            Step::Continue | Step::Prune => {}
        }
        comps.pop();
    }
    Ok(End::Complete)
}

type Entries = Vec<(String, PathBuf, Kind)>;

/// Entries of `dir` sorted by name, taken from `budget`; the bound they exceed when it has less.
fn read_sorted(dir: &Path, budget: &mut Budget) -> io::Result<Result<Entries, Limit>> {
    let mut entries = Vec::new();
    for entry in fs::read_dir(dir)? {
        if budget.held == entries.len() {
            return Ok(Err(Limit::Held));
        }
        let Some(left) = budget.entries.checked_sub(1) else {
            return Ok(Err(Limit::Entries));
        };
        budget.entries = left;
        let entry = entry?;
        let name = entry.file_name().to_string_lossy().into_owned();
        entries.push((name, entry.path(), entry.file_type()?.into()));
    }
    budget.held -= entries.len();
    crate::sort::sort_by(&mut entries, |a, b| a.0.cmp(&b.0));
    Ok(Ok(entries))
}

#[cfg(test)]
mod tests {
    use std::fs;
    use std::path::{Path, PathBuf};
    use std::time::{Duration, Instant};

    use super::{Budget, End, Interrupt, Limit, Step, Unreadable, walk_entries};

    /// A budget of `entries` read and `held` that no test outlasts.
    fn budget(entries: usize, held: usize) -> Budget {
        Budget {
            entries,
            held,
            until: Instant::now() + Duration::from_secs(600),
        }
    }

    fn comps(names: &[&str]) -> Vec<String> {
        names.iter().map(|&name| name.to_owned()).collect()
    }

    /// A fresh directory with the files `a/1`, `a/2`, `b`; removed on drop.
    struct Tree(PathBuf);

    impl Tree {
        fn new(name: &str) -> Self {
            let dir =
                std::env::temp_dir().join(format!("paseka-walk-{}-{name}", std::process::id()));
            let _ = fs::remove_dir_all(&dir);
            fs::create_dir_all(dir.join("a")).unwrap();
            for file in ["a/1", "a/2", "b"] {
                fs::write(dir.join(file), "").unwrap();
            }
            Self(dir)
        }
    }

    impl Drop for Tree {
        fn drop(&mut self) {
            let _ = fs::remove_dir_all(&self.0);
        }
    }

    /// The end of a walk of `root` under `budget` and the paths it visited.
    fn visits(root: &Path, budget: Budget, interrupt: &Interrupt) -> (End, Vec<String>) {
        let mut seen = Vec::new();
        let end = walk_entries(
            root,
            budget,
            interrupt,
            &mut Unreadable::default(),
            |c, _, _| {
                seen.push(c.join("/"));
                Step::Continue
            },
        )
        .unwrap();
        (end, seen)
    }

    #[test]
    fn walk_stops_at_the_directory_that_exceeds_the_entries_it_may_read() {
        let tree = Tree::new("budget");
        let interrupt = Interrupt::new();
        assert_eq!(
            visits(&tree.0, budget(4, 9), &interrupt),
            (
                End::Complete,
                vec!["a".into(), "a/1".into(), "a/2".into(), "b".into()]
            )
        );
        assert_eq!(
            visits(&tree.0, budget(3, 9), &interrupt),
            (
                End::Limited(Limit::Entries, comps(&["a"])),
                vec!["a".into()]
            )
        );
        assert_eq!(
            visits(&tree.0, budget(1, 9), &interrupt),
            (End::Limited(Limit::Entries, vec![]), vec![])
        );
    }

    #[test]
    fn walk_counts_only_the_entries_of_open_directories_as_held() {
        let tree = Tree::new("held");
        for file in ["c/1", "c/2", "d/1"] {
            fs::create_dir_all(tree.0.join(file).parent().unwrap()).unwrap();
            fs::write(tree.0.join(file), "").unwrap();
        }
        let interrupt = Interrupt::new();
        // Four entries of the root and two of one directory at a time, nine in all.
        let (end, seen) = visits(&tree.0, budget(9, 6), &interrupt);
        assert_eq!((end, seen.len()), (End::Complete, 9));
        assert_eq!(
            visits(&tree.0, budget(9, 5), &interrupt),
            (End::Limited(Limit::Held, comps(&["a"])), vec!["a".into()])
        );
    }

    #[test]
    fn walk_stops_before_the_entry_at_which_its_time_is_up() {
        let tree = Tree::new("time");
        let late = Budget {
            until: Instant::now(),
            ..budget(9, 9)
        };
        assert_eq!(
            visits(&tree.0, late, &Interrupt::new()),
            (End::Limited(Limit::Time, comps(&["a"])), vec![])
        );
    }

    #[test]
    fn walk_ends_interrupted_before_the_entry_after_the_interrupt() {
        let tree = Tree::new("interrupt");
        let interrupt = Interrupt::new();
        let mut seen = Vec::new();
        let end = walk_entries(
            &tree.0,
            budget(4, 9),
            &interrupt,
            &mut Unreadable::default(),
            |c, _, _| {
                seen.push(c.join("/"));
                interrupt.interrupt();
                Step::Continue
            },
        );
        assert_eq!(end, Ok(End::Interrupted));
        assert_eq!(seen, ["a"]);
    }
}
