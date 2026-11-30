//! The registry `<plugins.state>/host.sqlite` (ADR-0129 section 4): installed plugins, their
//! flags, settings, prompt overrides, audit lines, the event outbox and its deliveries. Only the
//! process holding `host.lock` opens it.

use std::path::Path;

use rusqlite::{Connection, OptionalExtension, params};

const PRAGMAS: &str =
    "PRAGMA journal_mode=DELETE; PRAGMA synchronous=FULL; PRAGMA foreign_keys=ON;";
const SCHEMA: &str = "
CREATE TABLE IF NOT EXISTS plugin (
  name TEXT PRIMARY KEY,
  version TEXT NOT NULL,
  sha256 TEXT NOT NULL,
  enabled INTEGER NOT NULL DEFAULT 0,
  schema_version INTEGER NOT NULL DEFAULT 0,
  seeded INTEGER NOT NULL DEFAULT 0
);
CREATE TABLE IF NOT EXISTS setting (
  plugin TEXT NOT NULL,
  key TEXT NOT NULL,
  valid_from TEXT NOT NULL,
  value TEXT NOT NULL,
  PRIMARY KEY (plugin, key, valid_from)
);
CREATE TABLE IF NOT EXISTS prompt_override (
  plugin TEXT NOT NULL,
  id TEXT NOT NULL,
  text TEXT NOT NULL,
  factory_sha256 TEXT NOT NULL,
  PRIMARY KEY (plugin, id)
);
CREATE TABLE IF NOT EXISTS audit (
  id INTEGER PRIMARY KEY,
  at INTEGER NOT NULL,
  plugin TEXT NOT NULL,
  what TEXT NOT NULL
);
CREATE TABLE IF NOT EXISTS outbox (
  id INTEGER PRIMARY KEY,
  emitter TEXT NOT NULL,
  name TEXT NOT NULL,
  day TEXT,
  payload TEXT NOT NULL,
  at INTEGER NOT NULL
);
CREATE TABLE IF NOT EXISTS delivery (
  outbox_id INTEGER NOT NULL REFERENCES outbox(id),
  listener TEXT NOT NULL,
  tool TEXT NOT NULL,
  attempts INTEGER NOT NULL DEFAULT 0,
  next_at INTEGER NOT NULL,
  done INTEGER NOT NULL DEFAULT 0,
  PRIMARY KEY (outbox_id, listener)
);
CREATE TABLE IF NOT EXISTS core_state (
  key TEXT PRIMARY KEY,
  value TEXT NOT NULL
);
CREATE TABLE IF NOT EXISTS series (
  plugin TEXT NOT NULL,
  schedule TEXT NOT NULL,
  cron TEXT NOT NULL,
  card TEXT NOT NULL,
  PRIMARY KEY (plugin, schedule)
);
";

/// One row of `plugin`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PluginRow {
    /// The plugin's name.
    pub name: String,
    /// The version last enabled.
    pub version: String,
    /// The package sha256 last seen.
    pub sha256: String,
    /// Whether it is on.
    pub enabled: bool,
    /// Whether its seed has been loaded.
    pub seeded: bool,
}

/// One delivery due: an outbox event and the listener that has not taken it yet.
#[derive(Debug, Clone, PartialEq)]
pub struct Due {
    /// The outbox id.
    pub outbox_id: i64,
    /// The listening plugin.
    pub listener: String,
    /// Its tool.
    pub tool: String,
    /// Failed attempts so far.
    pub attempts: i64,
    /// The emitter, a plugin or `core`.
    pub emitter: String,
    /// The event's name.
    pub name: String,
    /// The event's day.
    pub day: Option<String>,
    /// The payload as JSON text.
    pub payload: String,
    /// When it was emitted, Unix seconds.
    pub at: i64,
}

/// One row of `series`: a plugin's schedule and the hive series that carries it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SeriesRow {
    /// The plugin.
    pub plugin: String,
    /// The schedule's id.
    pub schedule: String,
    /// The cron expression the series was made with.
    pub cron: String,
    /// The hive card of the series.
    pub card: String,
}

/// The open registry.
#[derive(Debug)]
pub struct Registry {
    conn: Connection,
}

/// A registry error as one line.
fn sql(e: &rusqlite::Error) -> String {
    format!("host.sqlite: {e}")
}

impl Registry {
    /// Opens (creating) the registry at `path`.
    ///
    /// # Errors
    /// The file cannot be opened or its schema created.
    pub fn open(path: &Path) -> Result<Self, String> {
        let conn = Connection::open(path).map_err(|e| sql(&e))?;
        conn.busy_timeout(std::time::Duration::from_secs(5))
            .map_err(|e| sql(&e))?;
        conn.execute_batch(PRAGMAS).map_err(|e| sql(&e))?;
        conn.execute_batch(SCHEMA).map_err(|e| sql(&e))?;
        Ok(Self { conn })
    }

    /// The row of `name`, none when it was never enabled.
    ///
    /// # Errors
    /// A database error.
    pub fn plugin(&self, name: &str) -> Result<Option<PluginRow>, String> {
        self.conn
            .query_row(
                "SELECT name, version, sha256, enabled, seeded FROM plugin WHERE name = ?1",
                params![name],
                |r| {
                    Ok(PluginRow {
                        name: r.get(0)?,
                        version: r.get(1)?,
                        sha256: r.get(2)?,
                        enabled: r.get(3)?,
                        seeded: r.get(4)?,
                    })
                },
            )
            .optional()
            .map_err(|e| sql(&e))
    }

    /// Whether `name` is on.
    ///
    /// # Errors
    /// A database error.
    pub fn enabled(&self, name: &str) -> Result<bool, String> {
        Ok(self.plugin(name)?.is_some_and(|row| row.enabled))
    }

    /// Records `name` at `version` and `sha256`, on or off.
    ///
    /// # Errors
    /// A database error.
    pub fn set_plugin(
        &self,
        name: &str,
        version: &str,
        sha256: &str,
        enabled: bool,
    ) -> Result<(), String> {
        self.conn
            .execute(
                "INSERT INTO plugin (name, version, sha256, enabled) VALUES (?1, ?2, ?3, ?4)
                 ON CONFLICT(name) DO UPDATE SET version = ?2, sha256 = ?3, enabled = ?4",
                params![name, version, sha256, enabled],
            )
            .map(|_| ())
            .map_err(|e| sql(&e))
    }

    /// Marks `name` seeded.
    ///
    /// # Errors
    /// A database error.
    pub fn set_seeded(&self, name: &str) -> Result<(), String> {
        self.conn
            .execute(
                "UPDATE plugin SET seeded = 1 WHERE name = ?1",
                params![name],
            )
            .map(|_| ())
            .map_err(|e| sql(&e))
    }

    /// Appends one audit line.
    ///
    /// # Errors
    /// A database error.
    pub fn audit(&self, at: i64, plugin: &str, what: &str) -> Result<(), String> {
        self.conn
            .execute(
                "INSERT INTO audit (at, plugin, what) VALUES (?1, ?2, ?3)",
                params![at, plugin, what],
            )
            .map(|_| ())
            .map_err(|e| sql(&e))
    }

    /// The audit lines of `plugin`, oldest first, as `(at, what)`.
    ///
    /// # Errors
    /// A database error.
    pub fn audit_lines(&self, plugin: &str) -> Result<Vec<(i64, String)>, String> {
        let mut stmt = self
            .conn
            .prepare("SELECT at, what FROM audit WHERE plugin = ?1 ORDER BY id")
            .map_err(|e| sql(&e))?;
        let rows = stmt
            .query_map(params![plugin], |r| Ok((r.get(0)?, r.get(1)?)))
            .map_err(|e| sql(&e))?;
        rows.collect::<Result<Vec<_>, _>>().map_err(|e| sql(&e))
    }

    /// Every stored value of `plugin`'s settings as `(key, valid_from, value)`, by key and day.
    ///
    /// # Errors
    /// A database error.
    pub fn settings(&self, plugin: &str) -> Result<Vec<(String, String, String)>, String> {
        let mut stmt = self
            .conn
            .prepare(
                "SELECT key, valid_from, value FROM setting WHERE plugin = ?1
                 ORDER BY key, valid_from",
            )
            .map_err(|e| sql(&e))?;
        let rows = stmt
            .query_map(params![plugin], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)))
            .map_err(|e| sql(&e))?;
        rows.collect::<Result<Vec<_>, _>>().map_err(|e| sql(&e))
    }

    /// Stores `value` of `plugin`'s `key` from `valid_from` on; an undated setting keeps one row.
    ///
    /// # Errors
    /// A database error.
    pub fn set_setting(
        &self,
        plugin: &str,
        key: &str,
        valid_from: &str,
        value: &str,
        dated: bool,
    ) -> Result<(), String> {
        if !dated {
            self.conn
                .execute(
                    "DELETE FROM setting WHERE plugin = ?1 AND key = ?2",
                    params![plugin, key],
                )
                .map_err(|e| sql(&e))?;
        }
        self.conn
            .execute(
                "INSERT INTO setting (plugin, key, valid_from, value) VALUES (?1, ?2, ?3, ?4)
                 ON CONFLICT(plugin, key, valid_from) DO UPDATE SET value = ?4",
                params![plugin, key, valid_from, value],
            )
            .map(|_| ())
            .map_err(|e| sql(&e))
    }

    /// The owner's override of a prompt as `(text, factory sha256 it was made against)`.
    ///
    /// # Errors
    /// A database error.
    pub fn prompt_override(
        &self,
        plugin: &str,
        id: &str,
    ) -> Result<Option<(String, String)>, String> {
        self.conn
            .query_row(
                "SELECT text, factory_sha256 FROM prompt_override WHERE plugin = ?1 AND id = ?2",
                params![plugin, id],
                |r| Ok((r.get(0)?, r.get(1)?)),
            )
            .optional()
            .map_err(|e| sql(&e))
    }

    /// Stores the owner's override, or removes it when `text` is none.
    ///
    /// # Errors
    /// A database error.
    pub fn set_prompt_override(
        &self,
        plugin: &str,
        id: &str,
        text: Option<(&str, &str)>,
    ) -> Result<(), String> {
        let done = match text {
            Some((text, factory)) => self.conn.execute(
                "INSERT INTO prompt_override (plugin, id, text, factory_sha256) VALUES (?1, ?2, ?3, ?4)
                 ON CONFLICT(plugin, id) DO UPDATE SET text = ?3, factory_sha256 = ?4",
                params![plugin, id, text, factory],
            ),
            None => self.conn.execute(
                "DELETE FROM prompt_override WHERE plugin = ?1 AND id = ?2",
                params![plugin, id],
            ),
        };
        done.map(|_| ()).map_err(|e| sql(&e))
    }

    /// Writes an event to the outbox with one delivery per `(listener, tool)`, all due at `at`;
    /// returns its id.
    ///
    /// # Errors
    /// A database error.
    pub fn emit(
        &mut self,
        emitter: &str,
        name: &str,
        day: Option<&str>,
        payload: &str,
        at: i64,
        listeners: &[(String, String)],
    ) -> Result<i64, String> {
        let tx = self.conn.transaction().map_err(|e| sql(&e))?;
        tx.execute(
            "INSERT INTO outbox (emitter, name, day, payload, at) VALUES (?1, ?2, ?3, ?4, ?5)",
            params![emitter, name, day, payload, at],
        )
        .map_err(|e| sql(&e))?;
        let id = tx.last_insert_rowid();
        for (listener, tool) in listeners {
            tx.execute(
                "INSERT INTO delivery (outbox_id, listener, tool, next_at) VALUES (?1, ?2, ?3, ?4)",
                params![id, listener, tool, at],
            )
            .map_err(|e| sql(&e))?;
        }
        tx.commit().map_err(|e| sql(&e))?;
        Ok(id)
    }

    /// The deliveries due at `now`, in outbox order.
    ///
    /// # Errors
    /// A database error.
    pub fn due(&self, now: i64) -> Result<Vec<Due>, String> {
        let mut stmt = self
            .conn
            .prepare(
                "SELECT d.outbox_id, d.listener, d.tool, d.attempts, o.emitter, o.name, o.day,
                        o.payload, o.at
                 FROM delivery d JOIN outbox o ON o.id = d.outbox_id
                 WHERE d.done = 0 AND d.next_at <= ?1 ORDER BY d.outbox_id, d.listener",
            )
            .map_err(|e| sql(&e))?;
        let rows = stmt
            .query_map(params![now], |r| {
                Ok(Due {
                    outbox_id: r.get(0)?,
                    listener: r.get(1)?,
                    tool: r.get(2)?,
                    attempts: r.get(3)?,
                    emitter: r.get(4)?,
                    name: r.get(5)?,
                    day: r.get(6)?,
                    payload: r.get(7)?,
                    at: r.get(8)?,
                })
            })
            .map_err(|e| sql(&e))?;
        rows.collect::<Result<Vec<_>, _>>().map_err(|e| sql(&e))
    }

    /// The earliest time a delivery is due, none when nothing waits.
    ///
    /// # Errors
    /// A database error.
    pub fn next_due(&self) -> Result<Option<i64>, String> {
        self.conn
            .query_row(
                "SELECT MIN(next_at) FROM delivery WHERE done = 0",
                [],
                |r| r.get(0),
            )
            .map_err(|e| sql(&e))
    }

    /// Marks a delivery done (`next_at` none) or due again at `next_at` after one more attempt.
    ///
    /// # Errors
    /// A database error.
    pub fn delivered(
        &self,
        outbox_id: i64,
        listener: &str,
        next_at: Option<i64>,
    ) -> Result<(), String> {
        let done = match next_at {
            None => self.conn.execute(
                "UPDATE delivery SET done = 1 WHERE outbox_id = ?1 AND listener = ?2",
                params![outbox_id, listener],
            ),
            Some(at) => self.conn.execute(
                "UPDATE delivery SET attempts = attempts + 1, next_at = ?3
                 WHERE outbox_id = ?1 AND listener = ?2",
                params![outbox_id, listener, at],
            ),
        };
        done.map(|_| ()).map_err(|e| sql(&e))
    }

    /// Drops the open deliveries to `listener` (it was turned off: nothing is queued for it).
    ///
    /// # Errors
    /// A database error.
    pub fn drop_deliveries(&self, listener: &str) -> Result<(), String> {
        self.conn
            .execute(
                "UPDATE delivery SET done = 1 WHERE listener = ?1 AND done = 0",
                params![listener],
            )
            .map(|_| ())
            .map_err(|e| sql(&e))
    }

    /// A value of `core_state`.
    ///
    /// # Errors
    /// A database error.
    pub fn state(&self, key: &str) -> Result<Option<String>, String> {
        self.conn
            .query_row(
                "SELECT value FROM core_state WHERE key = ?1",
                params![key],
                |r| r.get(0),
            )
            .optional()
            .map_err(|e| sql(&e))
    }

    /// Sets a value of `core_state`.
    ///
    /// # Errors
    /// A database error.
    pub fn set_state(&self, key: &str, value: &str) -> Result<(), String> {
        self.conn
            .execute(
                "INSERT INTO core_state (key, value) VALUES (?1, ?2)
                 ON CONFLICT(key) DO UPDATE SET value = ?2",
                params![key, value],
            )
            .map(|_| ())
            .map_err(|e| sql(&e))
    }
    /// Every series the host made and has not stopped.
    ///
    /// # Errors
    /// A database error.
    pub fn series(&self) -> Result<Vec<SeriesRow>, String> {
        let mut stmt = self
            .conn
            .prepare("SELECT plugin, schedule, cron, card FROM series ORDER BY plugin, schedule")
            .map_err(|e| sql(&e))?;
        let rows = stmt
            .query_map([], |r| {
                Ok(SeriesRow {
                    plugin: r.get(0)?,
                    schedule: r.get(1)?,
                    cron: r.get(2)?,
                    card: r.get(3)?,
                })
            })
            .map_err(|e| sql(&e))?;
        rows.collect::<Result<_, _>>().map_err(|e| sql(&e))
    }

    /// Records the series `card` of `plugin`'s `schedule` made with `cron`.
    ///
    /// # Errors
    /// A database error.
    pub fn set_series(
        &self,
        plugin: &str,
        schedule: &str,
        cron: &str,
        card: &str,
    ) -> Result<(), String> {
        self.conn
            .execute(
                "INSERT INTO series (plugin, schedule, cron, card) VALUES (?1, ?2, ?3, ?4)
                 ON CONFLICT(plugin, schedule) DO UPDATE SET cron = ?3, card = ?4",
                params![plugin, schedule, cron, card],
            )
            .map(|_| ())
            .map_err(|e| sql(&e))
    }

    /// Forgets the series of `plugin`'s `schedule` (it was stopped).
    ///
    /// # Errors
    /// A database error.
    pub fn drop_series(&self, plugin: &str, schedule: &str) -> Result<(), String> {
        self.conn
            .execute(
                "DELETE FROM series WHERE plugin = ?1 AND schedule = ?2",
                params![plugin, schedule],
            )
            .map(|_| ())
            .map_err(|e| sql(&e))
    }
}
