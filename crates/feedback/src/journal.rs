//! Reading the engine's event journal from a cursor (ADR-0127 section 4.5): the file's inode, the
//! hash of its first line and the offset after the last whole line read, across the engine's
//! rotation of the file to `<file>.1` (ADR-0116).

use std::fs::File;
use std::io::{self, BufRead as _, BufReader, Seek as _, SeekFrom};
use std::os::unix::fs::MetadataExt as _;
use std::path::{Path, PathBuf};

use sha2::{Digest as _, Sha256};

/// Where reading stopped: the file and the offset after its last whole line.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Cursor {
    /// The inode of the file read last.
    pub inode: u64,
    /// The hash of its first line, by which the file is recognised; none in a cursor of a build
    /// that knew it by its inode alone.
    pub head: Option<i64>,
    /// The hash of the first line of the rotated file beside it, all of which was read.
    pub rotated: Option<i64>,
    /// The offset after its last whole line.
    pub offset: u64,
}

/// A file of the journal, open at its start.
struct Journal {
    path: PathBuf,
    reader: BufReader<File>,
    inode: u64,
    len: u64,
    /// The hash of its first whole line.
    head: i64,
}

impl Journal {
    /// The file at `path`; none when it is missing or holds no whole line yet.
    fn open(path: PathBuf) -> Result<Option<Self>, String> {
        let failed = |e: io::Error| format!("{}: {e}", path.display());
        let file = match File::open(&path) {
            Ok(f) => f,
            Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(None),
            Err(e) => return Err(failed(e)),
        };
        let meta = file.metadata().map_err(failed)?;
        let mut reader = BufReader::new(file);
        let mut first = Vec::new();
        reader.read_until(b'\n', &mut first).map_err(failed)?;
        if first.last() != Some(&b'\n') {
            return Ok(None);
        }
        let hash = Sha256::digest(&first);
        let mut head = [0; 8];
        head.copy_from_slice(&hash[..8]);
        Ok(Some(Self {
            path,
            reader,
            inode: meta.ino(),
            len: meta.len(),
            head: i64::from_be_bytes(head),
        }))
    }

    /// Where to read on when this is the file of `cursor`: an inode is given to another file once
    /// its own is gone, and a copied file has a new one, so the first line decides where known.
    fn resume(&self, cursor: Cursor) -> Option<u64> {
        match cursor.head {
            // A shorter file with the same start is an older copy: all it holds was read.
            Some(head) => (head == self.head).then(|| cursor.offset.min(self.len)),
            None if self.inode != cursor.inode => None,
            None if self.len < cursor.offset => Some(0),
            None => Some(cursor.offset),
        }
    }
}

/// The rotated file of `events`: `<events>.1`.
pub fn rotated(events: &Path) -> PathBuf {
    let mut name = events.as_os_str().to_owned();
    name.push(".1");
    PathBuf::from(name)
}

/// Calls `line` with every whole line after `cursor`, the rotated file's rest first, and returns
/// the new cursor; the cursor stays when there is nothing to read. A line that does not end in a
/// newline is left for the next run.
pub fn read_new(
    events: &Path,
    cursor: Option<Cursor>,
    mut line: impl FnMut(&[u8]) -> Result<(), String>,
) -> Result<Option<Cursor>, String> {
    // The current file first: a rotation between the two opens then shows one file twice instead
    // of hiding one.
    let current = Journal::open(events.to_owned())?;
    let mut previous = Journal::open(rotated(events))?;
    if let (Some(c), Some(p)) = (&current, &previous)
        && c.inode == p.inode
    {
        previous = None;
    }
    let beside = previous.as_ref().map(|p| p.head);
    let resumed = |file: &Option<Journal>| cursor.and_then(|c| file.as_ref()?.resume(c));
    let inputs = if let Some(start) = resumed(&current) {
        [(None, 0), (current, start)]
    } else {
        let start = resumed(&previous).unwrap_or(0);
        // A current file emptied in place leaves a rotated one that was read already.
        if beside.is_some() && beside == cursor.and_then(|c| c.rotated) {
            previous = None;
        }
        [(previous, start), (current, 0)]
    };
    let mut out = cursor;
    for (file, start) in inputs {
        let Some(mut file) = file else { continue };
        let failed = |e: io::Error| format!("{}: {e}", file.path.display());
        file.reader.seek(SeekFrom::Start(start)).map_err(failed)?;
        let mut offset = start;
        let mut buf = Vec::new();
        loop {
            buf.clear();
            let n = file.reader.read_until(b'\n', &mut buf).map_err(failed)?;
            if n == 0 || buf.last() != Some(&b'\n') {
                break;
            }
            offset += n as u64;
            line(&buf[..buf.len() - 1])?;
        }
        out = Some(Cursor {
            inode: file.inode,
            head: Some(file.head),
            rotated: beside.filter(|b| *b != file.head),
            offset,
        });
    }
    Ok(out)
}

#[cfg(test)]
mod tests {
    use std::fs;
    use std::io::Write as _;

    use super::*;

    fn scratch(name: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!(
            "paseka-feedback-journal-{name}-{}",
            std::process::id()
        ));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();
        dir
    }

    fn lines(events: &Path, cursor: Option<Cursor>) -> (Vec<String>, Option<Cursor>) {
        let mut seen = Vec::new();
        let next = read_new(events, cursor, |l| {
            seen.push(String::from_utf8_lossy(l).into_owned());
            Ok(())
        })
        .unwrap();
        (seen, next)
    }

    #[test]
    fn reads_once_and_follows_the_rotation() {
        let dir = scratch("rotation");
        let events = dir.join("events.ndjson");
        assert_eq!(lines(&events, None), (vec![], None));
        fs::write(&events, "a\nb\npartial").unwrap();
        let (seen, cursor) = lines(&events, None);
        assert_eq!(seen, ["a", "b"]);
        assert_eq!(lines(&events, cursor).0, Vec::<String>::new());
        let mut f = fs::OpenOptions::new().append(true).open(&events).unwrap();
        f.write_all(b" line\nc\n").unwrap();
        drop(f);
        let (seen, cursor) = lines(&events, cursor);
        assert_eq!(seen, ["partial line", "c"]);
        // The engine renames the file and starts a new one.
        let mut f = fs::OpenOptions::new().append(true).open(&events).unwrap();
        f.write_all(b"e\n").unwrap();
        drop(f);
        fs::rename(&events, rotated(&events)).unwrap();
        fs::write(&events, "f\n").unwrap();
        let (seen, cursor) = lines(&events, cursor);
        assert_eq!(seen, ["e", "f"]);
        assert_eq!(lines(&events, cursor).0, Vec::<String>::new());
        fs::remove_dir_all(&dir).unwrap();
    }

    /// Two rotations between two runs, the new file with the inode of the one read last, as a
    /// file system hands a freed inode out again.
    #[test]
    fn a_new_file_with_the_old_inode_is_read_from_its_start() {
        let dir = scratch("inode");
        let events = dir.join("events.ndjson");
        fs::write(&events, "a\n").unwrap();
        let (_, cursor) = lines(&events, None);
        let inode = cursor.unwrap().inode;
        fs::write(rotated(&events), "b\n").unwrap();
        // Written in place, so the inode stays while the file is another one.
        fs::write(&events, "c\nd\n").unwrap();
        assert_eq!(fs::metadata(&events).unwrap().ino(), inode);
        let (seen, cursor) = lines(&events, cursor);
        assert_eq!(seen, ["b", "c", "d"]);
        assert_eq!(lines(&events, cursor).0, Vec::<String>::new());
        fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn a_copied_journal_is_not_read_again() {
        let (dir, copy) = (scratch("copied"), scratch("copy"));
        let events = dir.join("events.ndjson");
        fs::write(rotated(&events), "a\n").unwrap();
        fs::write(&events, "b\nc\n").unwrap();
        let (seen, cursor) = lines(&events, None);
        assert_eq!(seen, ["a", "b", "c"]);
        // An older copy lacks the last line, which was read; a new one follows.
        let copied = copy.join("events.ndjson");
        fs::copy(rotated(&events), rotated(&copied)).unwrap();
        fs::write(&copied, "b\n").unwrap();
        let (seen, cursor) = lines(&copied, cursor);
        assert_eq!(seen, Vec::<String>::new());
        fs::write(&copied, "b\nd\n").unwrap();
        assert_eq!(lines(&copied, cursor).0, ["d"]);
        fs::remove_dir_all(&dir).unwrap();
        fs::remove_dir_all(&copy).unwrap();
    }

    #[test]
    fn a_cursor_without_the_first_line_goes_by_the_inode_and_takes_the_line() {
        let dir = scratch("legacy");
        let events = dir.join("events.ndjson");
        fs::write(rotated(&events), "a\n").unwrap();
        fs::write(&events, "b\nc\n").unwrap();
        let old = Cursor {
            inode: fs::metadata(&events).unwrap().ino(),
            head: None,
            rotated: None,
            offset: 2,
        };
        let (seen, cursor) = lines(&events, Some(old));
        assert_eq!(seen, ["c"]);
        assert!(cursor.unwrap().head.is_some());
        fs::remove_dir_all(&dir).unwrap();
    }

    /// Someone empties the current file while the rotated one stays, which was read already.
    #[test]
    fn a_journal_emptied_in_place_does_not_bring_back_the_rotated_file() {
        let dir = scratch("emptied");
        let events = dir.join("events.ndjson");
        fs::write(rotated(&events), "a\n").unwrap();
        fs::write(&events, "b\nc\n").unwrap();
        let (_, cursor) = lines(&events, None);
        fs::write(&events, "").unwrap();
        assert_eq!(lines(&events, cursor), (vec![], cursor));
        fs::write(&events, "d\n").unwrap();
        let (seen, cursor) = lines(&events, cursor);
        assert_eq!(seen, ["d"]);
        assert_eq!(lines(&events, cursor).0, Vec::<String>::new());
        fs::remove_dir_all(&dir).unwrap();
    }

    /// The engine has rotated and not written yet: the cursor stays on the file read last.
    #[test]
    fn a_file_without_a_whole_line_does_not_take_the_cursor() {
        let dir = scratch("empty");
        let events = dir.join("events.ndjson");
        fs::write(&events, "a\n").unwrap();
        let (_, cursor) = lines(&events, None);
        fs::rename(&events, rotated(&events)).unwrap();
        fs::write(&events, "b").unwrap();
        assert_eq!(lines(&events, cursor), (vec![], cursor));
        fs::write(&events, "b\n").unwrap();
        assert_eq!(lines(&events, cursor).0, ["b"]);
        fs::remove_dir_all(&dir).unwrap();
    }
}
