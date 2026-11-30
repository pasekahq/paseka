//! Reading the engine's event journal from a cursor (ADR-0127 section 4.5): the file's inode and
//! the offset after the last whole line read, across the engine's rotation of the file to
//! `<file>.1` (ADR-0116).

use std::fs::{self, File};
use std::io::{self, BufRead as _, BufReader, Seek as _, SeekFrom};
use std::os::unix::fs::MetadataExt as _;
use std::path::{Path, PathBuf};

/// Where reading stopped: the file's inode and the offset after its last whole line.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Cursor {
    /// The inode of the file read last.
    pub inode: u64,
    /// The offset after its last whole line.
    pub offset: u64,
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
    let meta = |path: &Path| match fs::metadata(path) {
        Ok(m) => Ok(Some(m)),
        Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(None),
        Err(e) => Err(format!("{}: {e}", path.display())),
    };
    let old = rotated(events);
    let (current, previous) = (meta(events)?, meta(&old)?);
    let mut inputs: Vec<(PathBuf, u64)> = Vec::new();
    match cursor {
        Some(c) if current.as_ref().is_some_and(|m| m.ino() == c.inode) => {
            let len = current.as_ref().map_or(0, fs::Metadata::len);
            inputs.push((events.to_owned(), if len < c.offset { 0 } else { c.offset }));
        }
        Some(c) if previous.as_ref().is_some_and(|m| m.ino() == c.inode) => {
            inputs.push((old, c.offset));
            if current.is_some() {
                inputs.push((events.to_owned(), 0));
            }
        }
        _ => {
            if previous.is_some() {
                inputs.push((old, 0));
            }
            if current.is_some() {
                inputs.push((events.to_owned(), 0));
            }
        }
    }
    let mut out = cursor;
    for (path, start) in inputs {
        let failed = |e: io::Error| format!("{}: {e}", path.display());
        let file = match File::open(&path) {
            Ok(f) => f,
            Err(e) if e.kind() == io::ErrorKind::NotFound => continue,
            Err(e) => return Err(failed(e)),
        };
        let inode = file.metadata().map_err(failed)?.ino();
        let mut reader = BufReader::new(file);
        reader.seek(SeekFrom::Start(start)).map_err(failed)?;
        let mut offset = start;
        let mut buf = Vec::new();
        loop {
            buf.clear();
            let n = reader.read_until(b'\n', &mut buf).map_err(failed)?;
            if n == 0 || buf.last() != Some(&b'\n') {
                break;
            }
            offset += n as u64;
            line(&buf[..buf.len() - 1])?;
        }
        out = Some(Cursor { inode, offset });
    }
    Ok(out)
}

#[cfg(test)]
mod tests {
    use std::io::Write as _;

    use super::*;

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
        let dir =
            std::env::temp_dir().join(format!("paseka-feedback-journal-{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();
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
}
