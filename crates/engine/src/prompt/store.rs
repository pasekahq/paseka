//! The store of the core's prompts (ADR-0138): every version of every id in `prompts.sqlite3`
//! beside the journal, the version in force per id, the seed synced from the code before every
//! read. An owner-designed addition, not a port.
//!
//! Each operation opens its own connection and runs one immediate transaction; versions are
//! never deleted.

use std::fmt;
use std::fs::OpenOptions;
use std::io;
use std::os::unix::fs::OpenOptionsExt as _;
use std::path::{Path, PathBuf};
use std::time::Duration;

use paseka_contracts::generated::c6::{
    CorePrompt, CorePromptHistory, CorePromptKind, PromptAuthor, PromptStatus, PromptVersion,
};
use rusqlite::{
    Connection, OpenFlags, OptionalExtension, Transaction, TransactionBehavior, params,
};

use super::core::{Core, Item, Kind};
use crate::tools::py_strip;

/// The file name of the store, in the journal's directory.
pub const FILE_NAME: &str = "prompts.sqlite3";
/// Most characters of a prompt's text.
pub const MAX_CHARS: usize = 20_000;
/// Most proposals of the agent waiting for the owner per prompt.
pub const MAX_PENDING: usize = 3;
/// The schema version of the file, in `PRAGMA user_version`.
pub const SCHEMA_VERSION: i64 = 1;

const BUSY_TIMEOUT: Duration = Duration::from_secs(5);
const SCHEMA: &str = "CREATE TABLE IF NOT EXISTS versions (
  id TEXT NOT NULL, version INTEGER NOT NULL, text TEXT NOT NULL,
  author TEXT NOT NULL CHECK (author IN ('seed', 'owner', 'agent')),
  at INTEGER NOT NULL,
  status TEXT NOT NULL CHECK (status IN ('confirmed', 'pending', 'rejected')),
  seed INTEGER NOT NULL, restored_from INTEGER, reason TEXT, decided_at INTEGER,
  PRIMARY KEY (id, version)) WITHOUT ROWID;
CREATE TABLE IF NOT EXISTS active (id TEXT PRIMARY KEY, version INTEGER NOT NULL) WITHOUT ROWID;";
const COLUMNS: &str = "version, text, author, status, at, seed, restored_from, reason, decided_at";

/// The store's file beside the journal file `journal`.
pub fn beside(journal: &Path) -> PathBuf {
    journal.with_file_name(FILE_NAME)
}

/// Why an operation of the store failed.
#[derive(Debug)]
pub enum Error {
    /// No shipped prompt has this id.
    UnknownId(String),
    /// The request is not valid: a blank or long text, a version that is not pending or not
    /// confirmed, too many proposals.
    Invalid(String),
    /// The file is of a newer schema version than [`SCHEMA_VERSION`].
    SchemaVersion(i64),
    /// Creating the file failed.
    Io(io::Error),
    /// `SQLite` failure.
    Sqlite(rusqlite::Error),
}

impl fmt::Display for Error {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::UnknownId(id) => write!(f, "no core prompt has the id {id}"),
            Self::Invalid(why) => f.write_str(why),
            Self::SchemaVersion(found) => write!(
                f,
                "the prompts store has schema version {found}, this engine knows {SCHEMA_VERSION}"
            ),
            Self::Io(e) => write!(f, "the prompts store: {e}"),
            Self::Sqlite(e) => write!(f, "the prompts store: {e}"),
        }
    }
}

impl std::error::Error for Error {}

impl From<rusqlite::Error> for Error {
    fn from(e: rusqlite::Error) -> Self {
        Self::Sqlite(e)
    }
}

/// One shipped prompt: its id, its kind, its seed text and whether it is enabled.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Seed {
    /// The id.
    pub id: &'static str,
    /// Safeguard, meta-skill or guidance.
    pub kind: Kind,
    /// The text the code ships under the settings.
    pub text: String,
    /// Whether the prompt carries it.
    pub enabled: bool,
}

impl Seed {
    /// The seeds of [`Core::seeds`]: every item with whether it is enabled.
    pub fn of(items: Vec<(Item, bool)>) -> Vec<Self> {
        items
            .into_iter()
            .map(|(item, enabled)| Self {
                id: item.id,
                kind: item.kind,
                text: py_strip(&item.text).to_owned(),
                enabled,
            })
            .collect()
    }
}

/// One stored version.
#[derive(Debug, Clone, PartialEq, Eq)]
struct Row {
    version: u64,
    text: String,
    author: PromptAuthor,
    status: PromptStatus,
    at: i64,
    seed: u64,
    restored_from: Option<u64>,
    reason: Option<String>,
    decided_at: Option<i64>,
}

impl Row {
    fn read(row: &rusqlite::Row<'_>) -> rusqlite::Result<Self> {
        let author: String = row.get(2)?;
        let status: String = row.get(3)?;
        Ok(Self {
            version: row.get::<_, i64>(0)?.cast_unsigned(),
            text: row.get(1)?,
            author: match author.as_str() {
                "owner" => PromptAuthor::Owner,
                "agent" => PromptAuthor::Agent,
                _ => PromptAuthor::Seed,
            },
            status: match status.as_str() {
                "pending" => PromptStatus::Pending,
                "rejected" => PromptStatus::Rejected,
                _ => PromptStatus::Confirmed,
            },
            at: row.get(4)?,
            seed: row.get::<_, i64>(5)?.cast_unsigned(),
            restored_from: row.get::<_, Option<i64>>(6)?.map(i64::cast_unsigned),
            reason: row.get(7)?,
            decided_at: row.get(8)?,
        })
    }

    fn wire(&self) -> PromptVersion {
        PromptVersion {
            version: self.version,
            author: self.author,
            status: self.status,
            at: self.at.max(0).cast_unsigned(),
            text: self.text.clone(),
            seed: self.seed,
            restored_from: self.restored_from,
            reason: self.reason.clone(),
            decided_at: self.decided_at.map(|t| t.max(0).cast_unsigned()),
        }
    }
}

/// An open store.
pub struct Store {
    conn: Connection,
}

impl Store {
    /// Opens the store at `path`, creating it (mode 0600, WAL) when it is absent.
    ///
    /// # Errors
    /// [`Error::Io`], [`Error::SchemaVersion`] or [`Error::Sqlite`].
    pub fn open(path: &Path) -> Result<Self, Error> {
        // `create_new` never follows a symlink; an existing file is left to the NOFOLLOW open.
        match OpenOptions::new()
            .write(true)
            .create_new(true)
            .mode(0o600)
            .open(path)
        {
            Err(e) if e.kind() != io::ErrorKind::AlreadyExists => return Err(Error::Io(e)),
            _ => {}
        }
        let flags = OpenFlags::SQLITE_OPEN_READ_WRITE
            | OpenFlags::SQLITE_OPEN_NO_MUTEX
            | OpenFlags::SQLITE_OPEN_NOFOLLOW;
        let mut conn = Connection::open_with_flags(path, flags)?;
        conn.busy_timeout(BUSY_TIMEOUT)?;
        let mode: String = conn.query_row("PRAGMA journal_mode=WAL", [], |r| r.get(0))?;
        if !mode.eq_ignore_ascii_case("wal") {
            return Err(Error::Io(io::Error::other(format!(
                "journal mode {mode}, not wal"
            ))));
        }
        conn.execute_batch("PRAGMA synchronous=FULL; PRAGMA cache_size=-256;")?;
        let version: i64 = conn.query_row("PRAGMA user_version", [], |r| r.get(0))?;
        match version {
            SCHEMA_VERSION => {}
            0 => {
                let tx = conn.transaction_with_behavior(TransactionBehavior::Immediate)?;
                tx.execute_batch(SCHEMA)?;
                tx.pragma_update(None, "user_version", SCHEMA_VERSION)?;
                tx.commit()?;
            }
            found => return Err(Error::SchemaVersion(found)),
        }
        Ok(Self { conn })
    }

    /// Adds a seed version for every seed whose text differs from its id's latest seed version,
    /// in force when the version in force is a seed version or there is none. Writes nothing
    /// when every seed is stored and in force somewhere.
    ///
    /// # Errors
    /// [`Error::Sqlite`].
    pub fn sync(&mut self, seeds: &[Seed], now: i64) -> Result<(), Error> {
        let mut stale = false;
        for seed in seeds {
            let latest = latest_seed(&self.conn, seed.id)?;
            if latest.is_none_or(|(_, text)| text != seed.text)
                || active(&self.conn, seed.id)?.is_none()
            {
                stale = true;
                break;
            }
        }
        if !stale {
            return Ok(());
        }
        let tx = self.immediate()?;
        sync_in(&tx, seeds, now)?;
        tx.commit()?;
        Ok(())
    }

    /// The core `core` with the text in force of each of its items, after a sync with `seeds`.
    ///
    /// # Errors
    /// [`Error::Sqlite`].
    pub fn apply(&mut self, seeds: &[Seed], core: &Core, now: i64) -> Result<Core, Error> {
        self.sync(seeds, now)?;
        applied(&self.conn, core)
    }

    /// Every prompt of `seeds` with the version in force, in their order.
    ///
    /// # Errors
    /// [`Error::Sqlite`].
    pub fn list(&mut self, seeds: &[Seed], now: i64) -> Result<Vec<CorePrompt>, Error> {
        self.sync(seeds, now)?;
        seeds.iter().map(|seed| prompt(&self.conn, seed)).collect()
    }

    /// Prompt `id` with every version, newest first.
    ///
    /// # Errors
    /// [`Error::UnknownId`] or [`Error::Sqlite`].
    pub fn history(
        &mut self,
        seeds: &[Seed],
        id: &str,
        now: i64,
    ) -> Result<CorePromptHistory, Error> {
        let seed = find(seeds, id)?;
        self.sync(seeds, now)?;
        history(&self.conn, seed)
    }

    /// The owner's text of prompt `id`, in force at once; a text equal to the one in force
    /// changes nothing.
    ///
    /// # Errors
    /// [`Error::UnknownId`], [`Error::Invalid`] for a blank or long text, or [`Error::Sqlite`].
    pub fn set(
        &mut self,
        seeds: &[Seed],
        id: &str,
        text: &str,
        now: i64,
    ) -> Result<CorePromptHistory, Error> {
        let seed = find(seeds, id)?;
        let text = checked(text)?;
        let tx = self.immediate()?;
        sync_in(&tx, seeds, now)?;
        if current_text(&tx, id)?.as_deref() != Some(text) {
            let version = next_version(&tx, id)?;
            insert(
                &tx,
                id,
                &Row {
                    version,
                    text: text.to_owned(),
                    author: PromptAuthor::Owner,
                    status: PromptStatus::Confirmed,
                    at: now,
                    seed: latest_seed(&tx, id)?.map_or(version, |(v, _)| v),
                    restored_from: None,
                    reason: None,
                    decided_at: None,
                },
            )?;
            set_active(&tx, id, version)?;
        }
        let answer = history(&tx, seed)?;
        tx.commit()?;
        Ok(answer)
    }

    /// The agent's proposal of `text` for prompt `id` with its `reason`: a pending version that
    /// is not in force until the owner confirms it. Answers its version.
    ///
    /// # Errors
    /// [`Error::UnknownId`], [`Error::Invalid`] for a blank or long text, the text in force or
    /// [`MAX_PENDING`] proposals waiting already, or [`Error::Sqlite`].
    pub fn propose(
        &mut self,
        seeds: &[Seed],
        id: &str,
        text: &str,
        reason: &str,
        now: i64,
    ) -> Result<u64, Error> {
        find(seeds, id)?;
        let text = checked(text)?;
        let reason = py_strip(reason);
        if reason.is_empty() {
            return Err(Error::Invalid("the reason is blank".into()));
        }
        let tx = self.immediate()?;
        sync_in(&tx, seeds, now)?;
        if current_text(&tx, id)?.as_deref() == Some(text) {
            return Err(Error::Invalid(format!(
                "the text is the one in force for {id} already"
            )));
        }
        let pending: i64 = tx.query_row(
            "SELECT count(*) FROM versions WHERE id=?1 AND status='pending'",
            [id],
            |r| r.get(0),
        )?;
        if usize::try_from(pending).unwrap_or(usize::MAX) >= MAX_PENDING {
            return Err(Error::Invalid(format!(
                "{id} has {MAX_PENDING} proposals waiting for the owner already"
            )));
        }
        let version = next_version(&tx, id)?;
        insert(
            &tx,
            id,
            &Row {
                version,
                text: text.to_owned(),
                author: PromptAuthor::Agent,
                status: PromptStatus::Pending,
                at: now,
                seed: latest_seed(&tx, id)?.map_or(version, |(v, _)| v),
                restored_from: None,
                reason: Some(reason.to_owned()),
                decided_at: None,
            },
        )?;
        tx.commit()?;
        Ok(version)
    }

    /// The owner's decision on the pending `version` of prompt `id`: `confirm` puts it in force,
    /// else it is rejected.
    ///
    /// # Errors
    /// [`Error::UnknownId`], [`Error::Invalid`] for a version that is not pending, or
    /// [`Error::Sqlite`].
    pub fn decide(
        &mut self,
        seeds: &[Seed],
        id: &str,
        version: u64,
        confirm: bool,
        now: i64,
    ) -> Result<CorePromptHistory, Error> {
        let seed = find(seeds, id)?;
        let tx = self.immediate()?;
        sync_in(&tx, seeds, now)?;
        if !row(&tx, id, version)?.is_some_and(|found| found.status == PromptStatus::Pending) {
            return Err(Error::Invalid(format!(
                "version {version} of {id} is not a pending proposal"
            )));
        }
        let status = if confirm { "confirmed" } else { "rejected" };
        tx.execute(
            "UPDATE versions SET status=?3, decided_at=?4 WHERE id=?1 AND version=?2",
            params![id, version.cast_signed(), status, now],
        )?;
        if confirm {
            set_active(&tx, id, version)?;
        }
        let answer = history(&tx, seed)?;
        tx.commit()?;
        Ok(answer)
    }

    /// Back to the seed of prompt `id`, which it then follows, or with `version` to the text of
    /// that confirmed version, copied into a new owner version.
    ///
    /// # Errors
    /// [`Error::UnknownId`], [`Error::Invalid`] for a version that is not confirmed, or
    /// [`Error::Sqlite`].
    pub fn restore(
        &mut self,
        seeds: &[Seed],
        id: &str,
        version: Option<u64>,
        now: i64,
    ) -> Result<CorePromptHistory, Error> {
        let seed = find(seeds, id)?;
        let tx = self.immediate()?;
        sync_in(&tx, seeds, now)?;
        let latest = latest_seed(&tx, id)?.map(|(v, _)| v);
        match version {
            None => {
                if let Some(latest) = latest {
                    set_active(&tx, id, latest)?;
                }
            }
            Some(v) if Some(v) == latest => set_active(&tx, id, v)?,
            Some(v) => {
                let Some(source) = row(&tx, id, v)?.filter(|r| r.status == PromptStatus::Confirmed)
                else {
                    return Err(Error::Invalid(format!(
                        "version {v} of {id} is not a confirmed version"
                    )));
                };
                if current_text(&tx, id)?.as_deref() != Some(source.text.as_str()) {
                    let new = next_version(&tx, id)?;
                    insert(
                        &tx,
                        id,
                        &Row {
                            version: new,
                            text: source.text,
                            author: PromptAuthor::Owner,
                            status: PromptStatus::Confirmed,
                            at: now,
                            seed: latest.unwrap_or(new),
                            restored_from: Some(v),
                            reason: None,
                            decided_at: None,
                        },
                    )?;
                    set_active(&tx, id, new)?;
                }
            }
        }
        let answer = history(&tx, seed)?;
        tx.commit()?;
        Ok(answer)
    }

    fn immediate(&mut self) -> Result<Transaction<'_>, Error> {
        Ok(self
            .conn
            .transaction_with_behavior(TransactionBehavior::Immediate)?)
    }
}

/// The core `core` under the store beside the journal `journal`, synced with `seeds` at Unix
/// time `now`; the store's failure, with `core` unchanged, when it cannot be read.
pub fn in_force(journal: &Path, seeds: &[Seed], core: &Core, now: i64) -> (Core, Option<Error>) {
    match Store::open(&beside(journal)).and_then(|mut store| store.apply(seeds, core, now)) {
        Ok(applied) => (applied, None),
        Err(e) => (core.clone(), Some(e)),
    }
}

/// The core [`in_force`] answers, without a version written: no store is created, and the sync
/// with `seeds` is rolled back.
///
/// # Errors
/// The failure of a store that exists.
pub fn preview(journal: &Path, seeds: &[Seed], core: &Core, now: i64) -> Result<Core, Error> {
    let path = beside(journal);
    if !path.try_exists().map_err(Error::Io)? {
        return Ok(core.clone());
    }
    let mut store = Store::open(&path)?;
    let tx = store.immediate()?;
    sync_in(&tx, seeds, now)?;
    applied(&tx, core)
}

/// The wire kind of `kind`.
pub fn wire_kind(kind: Kind) -> CorePromptKind {
    match kind {
        Kind::Safeguard => CorePromptKind::Safeguard,
        Kind::MetaSkill => CorePromptKind::MetaSkill,
        Kind::Guidance => CorePromptKind::Guidance,
    }
}

fn find<'a>(seeds: &'a [Seed], id: &str) -> Result<&'a Seed, Error> {
    seeds
        .iter()
        .find(|seed| seed.id == id)
        .ok_or_else(|| Error::UnknownId(id.to_owned()))
}

/// `text` stripped, refused when blank or over [`MAX_CHARS`].
fn checked(text: &str) -> Result<&str, Error> {
    let text = py_strip(text);
    if text.is_empty() {
        return Err(Error::Invalid("the text is blank".into()));
    }
    if text.chars().count() > MAX_CHARS {
        return Err(Error::Invalid(format!(
            "the text is longer than {MAX_CHARS} characters"
        )));
    }
    Ok(text)
}

/// `core` with the text in force of each of its items.
fn applied(conn: &Connection, core: &Core) -> Result<Core, Error> {
    let mut items = Vec::with_capacity(core.items.len());
    for item in &core.items {
        items.push(Item {
            id: item.id,
            kind: item.kind,
            text: current_text(conn, item.id)?.unwrap_or_else(|| item.text.clone()),
        });
    }
    Ok(Core { items })
}

fn sync_in(conn: &Connection, seeds: &[Seed], now: i64) -> Result<(), Error> {
    for seed in seeds {
        let latest = latest_seed(conn, seed.id)?;
        let in_force = active(conn, seed.id)?;
        if latest.as_ref().is_some_and(|(_, text)| *text == seed.text) {
            if in_force.is_none()
                && let Some((version, _)) = latest
            {
                set_active(conn, seed.id, version)?;
            }
            continue;
        }
        let version = next_version(conn, seed.id)?;
        insert(
            conn,
            seed.id,
            &Row {
                version,
                text: seed.text.clone(),
                author: PromptAuthor::Seed,
                status: PromptStatus::Confirmed,
                at: now,
                seed: version,
                restored_from: None,
                reason: None,
                decided_at: None,
            },
        )?;
        let follows = match in_force {
            None => true,
            Some(v) => row(conn, seed.id, v)?.is_none_or(|r| r.author == PromptAuthor::Seed),
        };
        if follows {
            set_active(conn, seed.id, version)?;
        }
    }
    Ok(())
}

fn latest_seed(conn: &Connection, id: &str) -> Result<Option<(u64, String)>, Error> {
    Ok(conn
        .query_row(
            "SELECT version, text FROM versions WHERE id=?1 AND author='seed' ORDER BY version DESC LIMIT 1",
            [id],
            |r| Ok((r.get::<_, i64>(0)?.cast_unsigned(), r.get(1)?)),
        )
        .optional()?)
}

fn active(conn: &Connection, id: &str) -> Result<Option<u64>, Error> {
    Ok(conn
        .query_row("SELECT version FROM active WHERE id=?1", [id], |r| {
            r.get::<_, i64>(0)
        })
        .optional()?
        .map(i64::cast_unsigned))
}

fn set_active(conn: &Connection, id: &str, version: u64) -> Result<(), Error> {
    conn.execute(
        "INSERT INTO active (id, version) VALUES (?1, ?2) ON CONFLICT (id) DO UPDATE SET version=excluded.version",
        params![id, version.cast_signed()],
    )?;
    Ok(())
}

fn row(conn: &Connection, id: &str, version: u64) -> Result<Option<Row>, Error> {
    Ok(conn
        .query_row(
            &format!("SELECT {COLUMNS} FROM versions WHERE id=?1 AND version=?2"),
            params![id, version.cast_signed()],
            Row::read,
        )
        .optional()?)
}

fn current_text(conn: &Connection, id: &str) -> Result<Option<String>, Error> {
    Ok(match active(conn, id)? {
        Some(version) => row(conn, id, version)?.map(|r| r.text),
        None => None,
    })
}

fn next_version(conn: &Connection, id: &str) -> Result<u64, Error> {
    let next: i64 = conn.query_row(
        "SELECT coalesce(max(version), 0) + 1 FROM versions WHERE id=?1",
        [id],
        |r| r.get(0),
    )?;
    Ok(next.cast_unsigned())
}

fn insert(conn: &Connection, id: &str, row: &Row) -> Result<(), Error> {
    conn.execute(
        &format!(
            "INSERT INTO versions (id, {COLUMNS}) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10)"
        ),
        params![
            id,
            row.version.cast_signed(),
            row.text,
            row.author.as_str(),
            row.status.as_str(),
            row.at,
            row.seed.cast_signed(),
            row.restored_from.map(u64::cast_signed),
            row.reason,
            row.decided_at,
        ],
    )?;
    Ok(())
}

/// The versions of `id`, newest first.
fn versions(conn: &Connection, id: &str) -> Result<Vec<Row>, Error> {
    let mut select = conn.prepare(&format!(
        "SELECT {COLUMNS} FROM versions WHERE id=?1 ORDER BY version DESC"
    ))?;
    let rows = select.query_map([id], Row::read)?;
    Ok(rows.collect::<Result<_, _>>()?)
}

fn prompt(conn: &Connection, seed: &Seed) -> Result<CorePrompt, Error> {
    let all = versions(conn, seed.id)?;
    prompt_of(conn, seed, &all)
}

fn prompt_of(conn: &Connection, seed: &Seed, all: &[Row]) -> Result<CorePrompt, Error> {
    let latest = all.iter().find(|r| r.author == PromptAuthor::Seed);
    let in_force = active(conn, seed.id)?.and_then(|v| all.iter().find(|r| r.version == v));
    let (seed_version, seed_text) =
        latest.map_or((0, seed.text.clone()), |r| (r.version, r.text.clone()));
    let pending = all
        .iter()
        .rev()
        .filter(|r| r.status == PromptStatus::Pending)
        .map(Row::wire)
        .collect();
    Ok(match in_force {
        Some(r) => CorePrompt {
            id: seed.id.to_owned(),
            kind: wire_kind(seed.kind),
            enabled: seed.enabled,
            version: r.version,
            author: r.author,
            at: r.at.max(0).cast_unsigned(),
            text: r.text.clone(),
            seed_text,
            seed_version: seed_version.max(1),
            against_older_seed: r.author != PromptAuthor::Seed && r.seed < seed_version,
            pending,
        },
        None => CorePrompt {
            id: seed.id.to_owned(),
            kind: wire_kind(seed.kind),
            enabled: seed.enabled,
            version: seed_version.max(1),
            author: PromptAuthor::Seed,
            at: 0,
            text: seed.text.clone(),
            seed_text,
            seed_version: seed_version.max(1),
            against_older_seed: false,
            pending,
        },
    })
}

fn history(conn: &Connection, seed: &Seed) -> Result<CorePromptHistory, Error> {
    let all = versions(conn, seed.id)?;
    Ok(CorePromptHistory {
        prompt: prompt_of(conn, seed, &all)?,
        versions: all.iter().map(Row::wire).collect(),
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    struct Dir(PathBuf);

    impl Dir {
        fn new(name: &str) -> Self {
            let dir = std::env::temp_dir().join(format!(
                "paseka-prompts-{name}-{}-{}",
                std::process::id(),
                crate::tools::random_hex(4).unwrap()
            ));
            std::fs::create_dir_all(&dir).unwrap();
            Self(dir)
        }

        fn store(&self) -> Store {
            Store::open(&self.0.join(FILE_NAME)).unwrap()
        }
    }

    impl Drop for Dir {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.0);
        }
    }

    fn seeds(text: &str) -> Vec<Seed> {
        vec![
            Seed {
                id: "search",
                kind: Kind::MetaSkill,
                text: text.to_owned(),
                enabled: true,
            },
            Seed {
                id: "task_completion",
                kind: Kind::Guidance,
                text: "Finish the job.".to_owned(),
                enabled: false,
            },
        ]
    }

    fn search(store: &mut Store, seeds: &[Seed]) -> CorePrompt {
        store.list(seeds, 10).unwrap().remove(0)
    }

    #[test]
    fn a_fresh_store_puts_every_seed_in_force_and_a_second_sync_writes_nothing() {
        let dir = Dir::new("fresh");
        let mut store = dir.store();
        let list = store.list(&seeds("Look it up."), 10).unwrap();
        assert_eq!(list.len(), 2);
        assert_eq!(list[0].text, "Look it up.");
        assert_eq!((list[0].version, list[0].author), (1, PromptAuthor::Seed));
        assert!(!list[1].enabled);
        assert_eq!(list[1].kind, CorePromptKind::Guidance);
        let count = |store: &Store| -> i64 {
            store
                .conn
                .query_row("SELECT count(*) FROM versions", [], |r| r.get(0))
                .unwrap()
        };
        assert_eq!(count(&store), 2);
        let mut again = dir.store();
        again.sync(&seeds("Look it up."), 20).unwrap();
        assert_eq!(count(&again), 2);
    }

    #[test]
    fn a_new_seed_is_followed_until_the_owner_edits_and_then_flagged() {
        let dir = Dir::new("seed");
        let mut store = dir.store();
        store.sync(&seeds("Look it up."), 10).unwrap();
        let p = search(&mut store, &seeds("Look it up twice."));
        assert_eq!((p.text.as_str(), p.version), ("Look it up twice.", 2));
        assert!(!p.against_older_seed);

        store
            .set(&seeds("Look it up twice."), "search", "  Mine.\n", 30)
            .unwrap();
        let p = search(&mut store, &seeds("Look it up three times."));
        assert_eq!(p.text, "Mine.");
        assert_eq!(p.author, PromptAuthor::Owner);
        assert!(p.against_older_seed);
        assert_eq!(p.seed_text, "Look it up three times.");
        assert_eq!(p.seed_version, 4);

        let back = store
            .restore(&seeds("Look it up three times."), "search", None, 40)
            .unwrap();
        assert_eq!(back.prompt.text, "Look it up three times.");
        assert_eq!(back.prompt.author, PromptAuthor::Seed);
        let p = search(&mut store, &seeds("Four."));
        assert_eq!(p.text, "Four.");
    }

    #[test]
    fn an_agent_proposal_is_not_in_force_until_the_owner_confirms_it() {
        let dir = Dir::new("agent");
        let mut store = dir.store();
        let s = seeds("Look it up.");
        let core = Core {
            items: vec![Item {
                id: "search",
                kind: Kind::MetaSkill,
                text: "Look it up.".into(),
            }],
        };
        let version = store
            .propose(&s, "search", "Search first.", "the owner asked", 10)
            .unwrap();
        assert_eq!(version, 2);
        assert_eq!(
            store.apply(&s, &core, 11).unwrap().items[0].text,
            "Look it up."
        );
        let p = search(&mut store, &s);
        assert_eq!(p.pending.len(), 1);
        assert_eq!(p.pending[0].reason.as_deref(), Some("the owner asked"));

        let rejected = store.decide(&s, "search", version, false, 12).unwrap();
        assert_eq!(rejected.prompt.text, "Look it up.");
        assert_eq!(rejected.versions[0].status, PromptStatus::Rejected);
        assert!(matches!(
            store.decide(&s, "search", version, true, 13),
            Err(Error::Invalid(_))
        ));

        let again = store
            .propose(&s, "search", "Search first.", "asked again", 14)
            .unwrap();
        let confirmed = store.decide(&s, "search", again, true, 15).unwrap();
        assert_eq!(confirmed.prompt.text, "Search first.");
        assert_eq!(confirmed.prompt.author, PromptAuthor::Agent);
        assert_eq!(
            store.apply(&s, &core, 16).unwrap().items[0].text,
            "Search first."
        );
    }

    #[test]
    fn proposals_are_limited_and_checked() {
        let dir = Dir::new("limits");
        let mut store = dir.store();
        let s = seeds("Look it up.");
        assert!(matches!(
            store.propose(&s, "search", "Look it up.", "same", 1),
            Err(Error::Invalid(_))
        ));
        assert!(matches!(
            store.propose(&s, "search", "x", " ", 1),
            Err(Error::Invalid(_))
        ));
        assert!(matches!(
            store.propose(&s, "nothing", "x", "y", 1),
            Err(Error::UnknownId(_))
        ));
        for n in 0..MAX_PENDING {
            store
                .propose(&s, "search", &format!("text {n}"), "why", 2)
                .unwrap();
        }
        assert!(matches!(
            store.propose(&s, "search", "one more", "why", 3),
            Err(Error::Invalid(_))
        ));
        assert!(matches!(
            store.set(&s, "search", " \n ", 4),
            Err(Error::Invalid(_))
        ));
        assert!(matches!(
            store.set(&s, "search", &"x".repeat(MAX_CHARS + 1), 4),
            Err(Error::Invalid(_))
        ));
    }

    #[test]
    fn a_restore_of_a_version_copies_it_into_a_new_owner_version() {
        let dir = Dir::new("restore");
        let mut store = dir.store();
        let s = seeds("Look it up.");
        store.set(&s, "search", "First.", 1).unwrap();
        store.set(&s, "search", "Second.", 2).unwrap();
        let back = store.restore(&s, "search", Some(2), 3).unwrap();
        assert_eq!(back.prompt.text, "First.");
        assert_eq!(back.prompt.version, 4);
        assert_eq!(back.versions[0].restored_from, Some(2));
        let unchanged = store.set(&s, "search", "First.", 4).unwrap();
        assert_eq!(unchanged.versions.len(), 4);
        let pending = store.propose(&s, "search", "Third.", "why", 5).unwrap();
        assert!(matches!(
            store.restore(&s, "search", Some(pending), 6),
            Err(Error::Invalid(_))
        ));
    }
}
