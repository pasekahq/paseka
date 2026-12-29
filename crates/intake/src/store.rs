//! The intake's store `intake.sqlite` (ADR-0137 section 5): WAL, mode 0600 in a 0700 directory.
//! One row per document: its random id, kind, sha256, install id, the UTC second it arrived, its
//! size and its exact bytes. No column holds a peer address, a header or anything not in the body.

use std::fs::{self, DirBuilder, OpenOptions};
use std::os::unix::fs::{DirBuilderExt as _, OpenOptionsExt as _, PermissionsExt as _};
use std::path::Path;

use rusqlite::{Connection, OptionalExtension as _, TransactionBehavior, params};

/// `PRAGMA user_version` of the schema this code writes.
pub const SCHEMA_VERSION: i64 = 1;

/// The schema: every column the intake keeps.
pub const SCHEMA: &str = "
CREATE TABLE doc(
  id TEXT PRIMARY KEY,
  kind TEXT NOT NULL CHECK(kind IN ('report', 'batch')),
  sha256 TEXT NOT NULL UNIQUE,
  install_id TEXT NOT NULL,
  received_at INTEGER NOT NULL,
  size INTEGER NOT NULL,
  body BLOB NOT NULL
);
CREATE INDEX doc_install ON doc(install_id, kind, received_at);
CREATE INDEX doc_received ON doc(received_at);
";

/// Seconds of a UTC day.
pub const DAY_S: i64 = 86_400;

/// The limits of ADR-0137 section 4.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Limits {
    /// Reports per install id per UTC day.
    pub reports_per_install: i64,
    /// Batches per install id per UTC day.
    pub batches_per_install: i64,
    /// Reports without an install id per UTC day, all together.
    pub anonymous_reports: i64,
    /// Documents per UTC day, all together.
    pub docs_per_day: i64,
    /// Bytes of all stored bodies.
    pub max_bytes: i64,
}

impl Default for Limits {
    fn default() -> Self {
        Self {
            reports_per_install: 20,
            batches_per_install: 10,
            anonymous_reports: 200,
            docs_per_day: 2000,
            max_bytes: 1 << 30,
        }
    }
}

/// `report` or `batch`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Kind {
    /// A C14 bug report.
    Report,
    /// A C13 statistics batch.
    Batch,
}

impl Kind {
    /// The stored name.
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Report => "report",
            Self::Batch => "batch",
        }
    }
}

/// What `insert` did.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Stored {
    /// A new row with this id.
    New(String),
    /// The same sha256 was stored before under this id; nothing was written.
    Existing(String),
    /// Refused with this status and reason; nothing was written.
    Refused(u16, &'static str),
}

/// One stored document without its body.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Row {
    /// Its random id.
    pub id: String,
    /// `report` or `batch`.
    pub kind: String,
    /// Its sha256.
    pub sha256: String,
    /// The install id of its header, empty for a report without one.
    pub install_id: String,
    /// The UTC second it arrived.
    pub received_at: i64,
    /// Its bytes.
    pub size: i64,
}

/// The open store.
pub struct Store {
    conn: Connection,
}

/// The one line of an SQLite error.
pub fn sql(e: rusqlite::Error) -> String {
    format!("intake.sqlite: {e}")
}

impl Store {
    /// Opens `<dir>/intake.sqlite`, creating the directory (0700) and the file (0600).
    pub fn open(dir: &Path) -> Result<Self, String> {
        DirBuilder::new()
            .recursive(true)
            .mode(0o700)
            .create(dir)
            .map_err(|e| format!("{}: {e}", dir.display()))?;
        let path = dir.join("intake.sqlite");
        let file = OpenOptions::new()
            .read(true)
            .write(true)
            .create(true)
            .truncate(false)
            .mode(0o600)
            .open(&path)
            .map_err(|e| format!("{}: {e}", path.display()))?;
        file.set_permissions(fs::Permissions::from_mode(0o600))
            .map_err(|e| format!("{}: {e}", path.display()))?;
        drop(file);
        let mut conn = Connection::open(&path).map_err(|e| format!("{}: {e}", path.display()))?;
        conn.execute_batch(
            "PRAGMA journal_mode = WAL; PRAGMA synchronous = NORMAL; PRAGMA busy_timeout = 5000;
             PRAGMA secure_delete = ON;",
        )
        .map_err(sql)?;
        let tx = conn.transaction().map_err(sql)?;
        match tx
            .query_row("PRAGMA user_version", [], |r| r.get::<_, i64>(0))
            .map_err(sql)?
        {
            0 => {
                tx.execute_batch(SCHEMA).map_err(sql)?;
                tx.pragma_update(None, "user_version", SCHEMA_VERSION)
                    .map_err(sql)?;
            }
            SCHEMA_VERSION => {}
            found => {
                return Err(format!(
                    "intake.sqlite: schema {found} is newer than this build's {SCHEMA_VERSION}"
                ));
            }
        }
        tx.commit().map_err(sql)?;
        Ok(Self { conn })
    }

    /// The connection, for checks.
    pub fn conn(&self) -> &Connection {
        &self.conn
    }

    /// Stores `body` of `kind` from `install_id` (empty: none) at `now_s` within `limits`; the same
    /// sha256 again gives the existing id and writes nothing.
    pub fn insert(
        &mut self,
        kind: Kind,
        install_id: &str,
        body: &[u8],
        sha256: &str,
        now_s: i64,
        limits: &Limits,
    ) -> Result<Stored, String> {
        let tx = self
            .conn
            .transaction_with_behavior(TransactionBehavior::Immediate)
            .map_err(sql)?;
        let existing: Option<String> = tx
            .query_row("SELECT id FROM doc WHERE sha256 = ?1", [sha256], |r| {
                r.get(0)
            })
            .optional()
            .map_err(sql)?;
        if let Some(id) = existing {
            return Ok(Stored::Existing(id));
        }
        let day = now_s - now_s.rem_euclid(DAY_S);
        let count = |sql_text: &str, p: &[&dyn rusqlite::ToSql]| -> Result<i64, String> {
            tx.query_row(sql_text, p, |r| r.get(0)).map_err(sql)
        };
        let mine = count(
            "SELECT count(*) FROM doc WHERE install_id = ?1 AND kind = ?2 AND received_at >= ?3",
            &[&install_id, &kind.as_str(), &day],
        )?;
        let cap = match (kind, install_id.is_empty()) {
            (Kind::Report, true) => limits.anonymous_reports,
            (Kind::Report, false) => limits.reports_per_install,
            (Kind::Batch, _) => limits.batches_per_install,
        };
        if mine >= cap {
            return Ok(Stored::Refused(
                429,
                "too many documents of this install today",
            ));
        }
        if count("SELECT count(*) FROM doc WHERE received_at >= ?1", &[&day])?
            >= limits.docs_per_day
        {
            return Ok(Stored::Refused(507, "the intake is full for today"));
        }
        let total = count("SELECT coalesce(sum(size), 0) FROM doc", &[])?;
        if total + body.len() as i64 > limits.max_bytes {
            return Ok(Stored::Refused(507, "the intake is full"));
        }
        let id = random_id()?;
        tx.execute(
            "INSERT INTO doc(id, kind, sha256, install_id, received_at, size, body)
             VALUES(?1, ?2, ?3, ?4, ?5, ?6, ?7)",
            params![
                id,
                kind.as_str(),
                sha256,
                install_id,
                now_s,
                body.len() as i64,
                body
            ],
        )
        .map_err(sql)?;
        tx.commit().map_err(sql)?;
        Ok(Stored::New(id))
    }

    /// Deletes every document of `install_id`; returns how many.
    pub fn delete_install(&mut self, install_id: &str) -> Result<usize, String> {
        self.delete("install_id = ?1", &install_id)
    }

    /// Deletes the document `id`; returns how many that were, 0 or 1.
    pub fn delete_id(&mut self, id: &str) -> Result<usize, String> {
        self.delete("id = ?1", &id)
    }

    /// Deletes every document received before `before_s`; returns how many.
    pub fn delete_before(&mut self, before_s: i64) -> Result<usize, String> {
        self.delete("received_at < ?1", &before_s)
    }

    /// Deletes the documents `which` selects by `value`: `secure_delete` zeroes their bytes in the
    /// database and the WAL is emptied. A copy SQLite left when it moved a small row between pages
    /// stays until [`Store::scrub`], which the server never runs: a rewrite of the whole store at a
    /// peer's request would stop the uploads.
    fn delete(&mut self, which: &str, value: &dyn rusqlite::ToSql) -> Result<usize, String> {
        let deleted = self
            .conn
            .execute(&format!("DELETE FROM doc WHERE {which}"), [value])
            .map_err(sql)?;
        match self.empty_wal() {
            Ok(()) => Ok(deleted),
            Err(e) => Err(format!(
                "deleted {deleted} documents, but their text can still be in the store's files: {e}"
            )),
        }
    }

    /// Rewrites the database without its free space and empties the WAL, so nothing deleted stays
    /// in either file, also what a build without `secure_delete` deleted.
    pub fn scrub(&self) -> Result<(), String> {
        self.conn.execute_batch("VACUUM").map_err(sql)?;
        self.empty_wal()
    }

    fn empty_wal(&self) -> Result<(), String> {
        let busy: bool = self
            .conn
            .query_row("PRAGMA wal_checkpoint(TRUNCATE)", [], |r| r.get(0))
            .map_err(sql)?;
        if busy {
            return Err("another process is reading it; run the same delete again".to_owned());
        }
        Ok(())
    }

    /// The documents of `kind` (any when none) received at or after `from_s`, oldest first.
    pub fn list(&self, kind: Option<Kind>, from_s: i64) -> Result<Vec<Row>, String> {
        let mut stmt = self
            .conn
            .prepare(
                "SELECT id, kind, sha256, install_id, received_at, size FROM doc
                 WHERE received_at >= ?1 AND (?2 IS NULL OR kind = ?2)
                 ORDER BY received_at, id",
            )
            .map_err(sql)?;
        stmt.query_map(params![from_s, kind.map(Kind::as_str)], |r| {
            Ok(Row {
                id: r.get(0)?,
                kind: r.get(1)?,
                sha256: r.get(2)?,
                install_id: r.get(3)?,
                received_at: r.get(4)?,
                size: r.get(5)?,
            })
        })
        .map_err(sql)?
        .collect::<Result<_, _>>()
        .map_err(sql)
    }

    /// The row and the body of document `id`.
    pub fn get(&self, id: &str) -> Result<Option<(Row, Vec<u8>)>, String> {
        self.conn
            .query_row(
                "SELECT id, kind, sha256, install_id, received_at, size, body FROM doc WHERE id = ?1",
                [id],
                |r| {
                    Ok((
                        Row {
                            id: r.get(0)?,
                            kind: r.get(1)?,
                            sha256: r.get(2)?,
                            install_id: r.get(3)?,
                            received_at: r.get(4)?,
                            size: r.get(5)?,
                        },
                        r.get(6)?,
                    ))
                },
            )
            .optional()
            .map_err(sql)
    }

    /// The body of document `id`, for its title.
    pub fn body(&self, id: &str) -> Result<Option<Vec<u8>>, String> {
        self.conn
            .query_row("SELECT body FROM doc WHERE id = ?1", [id], |r| r.get(0))
            .optional()
            .map_err(sql)
    }

    /// Per kind: documents, bytes, distinct install ids, documents since `from_s`.
    pub fn stats(&self, from_s: i64) -> Result<Vec<(String, i64, i64, i64, i64)>, String> {
        let mut stmt = self
            .conn
            .prepare(
                "SELECT kind, count(*), coalesce(sum(size), 0), count(DISTINCT install_id),
                 sum(received_at >= ?1) FROM doc GROUP BY kind ORDER BY kind",
            )
            .map_err(sql)?;
        stmt.query_map([from_s], |r| {
            Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?, r.get(4)?))
        })
        .map_err(sql)?
        .collect::<Result<_, _>>()
        .map_err(sql)
    }
}

/// 64 random bits from `/dev/urandom` as 16 lowercase hex digits.
pub fn random_id() -> Result<String, String> {
    use std::io::Read as _;
    let mut bytes = [0u8; 8];
    fs::File::open("/dev/urandom")
        .and_then(|mut f| f.read_exact(&mut bytes))
        .map_err(|e| format!("/dev/urandom: {e}"))?;
    Ok(crate::hex(&bytes))
}
