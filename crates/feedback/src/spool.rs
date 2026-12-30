//! The spool of marks (ADR-0127 section 4.2): one small JSON file per mark, written with write,
//! fsync and rename, mode 0600, without the store's lock.

use std::fs::{self, OpenOptions};
use std::io::Write as _;
use std::os::unix::fs::OpenOptionsExt as _;
use std::path::{Path, PathBuf};

use serde_json::{Value, json};

use crate::store::make_dir;

/// The kinds a mark may have.
pub const KINDS: &[&str] = &[
    "bug",
    "reaction_negative",
    "reaction_positive",
    "edited_after_reply",
    "stopped",
];

/// Longest comment a mark keeps, in characters.
pub const COMMENT_CHARS: usize = 2000;

/// One mark.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Mark {
    /// Its id, also its file name without `.json`.
    pub id: String,
    /// When it was made, in milliseconds since 1970.
    pub at_ms: i64,
    /// One of [`KINDS`].
    pub kind: String,
    /// The C6 turn identity of the message it is about.
    pub turn: Option<String>,
    /// When the message it is about was sent, in milliseconds since 1970: the answer the owner
    /// replied to with `/bug` or reacted to.
    pub answer_ms: Option<i64>,
    /// The owner's words of a `bug`.
    pub comment: Option<String>,
}

/// Whether `text` is a C6 `TurnId`: 1 to 128 ASCII letters, digits and `:._-`.
pub fn is_turn_id(text: &str) -> bool {
    (1..=128).contains(&text.len())
        && text
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b':' | b'.' | b'_' | b'-'))
}

impl Mark {
    /// The mark as its file's JSON.
    pub fn to_json(&self) -> Value {
        json!({
            "v": 1,
            "id": self.id,
            "at": self.at_ms,
            "kind": self.kind,
            "turn": self.turn,
            "answer_at": self.answer_ms,
            "comment": self.comment,
        })
    }

    /// The mark of a file's JSON; none for anything else.
    pub fn from_json(value: &Value) -> Option<Self> {
        let kind = value["kind"].as_str().filter(|k| KINDS.contains(k))?;
        let id = value["id"].as_str().filter(|id| is_turn_id(id))?;
        let turn = match &value["turn"] {
            Value::Null => None,
            Value::String(t) if is_turn_id(t) => Some(t.clone()),
            _ => return None,
        };
        let comment = match &value["comment"] {
            Value::Null => None,
            Value::String(c) => Some(crate::cut(c, COMMENT_CHARS)),
            _ => return None,
        };
        Some(Self {
            id: id.to_owned(),
            at_ms: value["at"].as_i64()?,
            kind: kind.to_owned(),
            turn,
            answer_ms: value["answer_at"].as_i64(),
            comment,
        })
    }
}

/// Writes `mark` into `spool` as `<id>.json` and returns its path.
pub fn write(spool: &Path, mark: &Mark) -> Result<PathBuf, String> {
    make_dir(spool)?;
    let path = spool.join(format!("{}.json", mark.id));
    let tmp = spool.join(format!(".{}.tmp", mark.id));
    let failed = |e: std::io::Error| format!("{}: {e}", tmp.display());
    let mut file = OpenOptions::new()
        .write(true)
        .create_new(true)
        .mode(0o600)
        .open(&tmp)
        .map_err(failed)?;
    let mut bytes = serde_json::to_vec(&mark.to_json()).map_err(|e| e.to_string())?;
    bytes.push(b'\n');
    file.write_all(&bytes).map_err(failed)?;
    file.sync_all().map_err(failed)?;
    drop(file);
    fs::rename(&tmp, &path).map_err(|e| format!("{}: {e}", path.display()))?;
    Ok(path)
}

/// The marks in `spool` in name order with their paths; a file that is no mark is `Err` with its
/// path. A missing spool is empty.
pub fn list(spool: &Path) -> Vec<(PathBuf, Option<Mark>)> {
    let Ok(entries) = fs::read_dir(spool) else {
        return Vec::new();
    };
    let mut paths: Vec<PathBuf> = entries
        .flatten()
        .map(|e| e.path())
        .filter(|p| p.extension().is_some_and(|e| e == "json"))
        .filter(|p| {
            p.file_name()
                .and_then(|n| n.to_str())
                .is_some_and(|n| !n.starts_with('.'))
        })
        .collect();
    paths.sort();
    paths
        .into_iter()
        .map(|p| {
            let mark = fs::read(&p)
                .ok()
                .and_then(|b| serde_json::from_slice::<Value>(&b).ok())
                .as_ref()
                .and_then(Mark::from_json);
            (p, mark)
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use std::os::unix::fs::PermissionsExt as _;

    use super::*;

    #[test]
    fn a_mark_round_trips_through_its_owner_only_file() {
        let dir =
            std::env::temp_dir().join(format!("paseka-feedback-spool-{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        let mark = Mark {
            id: "1700000000000-0a1b2c3d".to_owned(),
            at_ms: 1_700_000_000_000,
            kind: "bug".to_owned(),
            turn: Some("t-1".to_owned()),
            answer_ms: Some(1_699_999_990_000),
            comment: Some("it forgot the file".to_owned()),
        };
        let path = write(&dir, &mark).unwrap();
        let mode = fs::metadata(&path).unwrap().permissions().mode();
        assert_eq!(mode & 0o777, 0o600);
        assert_eq!(list(&dir), vec![(path, Some(mark))]);
        fs::write(dir.join("broken.json"), b"{").unwrap();
        assert_eq!(list(&dir)[1].1, None);
        fs::remove_dir_all(&dir).unwrap();
    }
}
