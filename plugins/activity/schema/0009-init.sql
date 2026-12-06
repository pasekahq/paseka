-- The activity store (ADR-0141 section 2, ADR-0147 section 4), created whole: a store of an
-- earlier version than this file is refused, never upgraded (ADR-0175). Kinds are the owner's
-- own; an amount is an integer in thousandths of its kind's unit; a day without an entry is 0.

-- Built-in kinds (ADR-0152): "Steps" and "Running" are the plugin's own, each marked by its
-- `builtin` key (`steps`, `running`); every other kind stays the owner's own. Which kinds the
-- tables show (the owner, 2026-12-01): `auto` shows a kind that is active (an entry in the last 30
-- days, a goal in force, or new and still without entries); `always` and `never` are the owner's
-- override. A kind with an entry in the shown period is shown either way.
CREATE TABLE kind (
  id INTEGER PRIMARY KEY,
  key TEXT NOT NULL UNIQUE,
  name TEXT NOT NULL,
  aliases TEXT NOT NULL DEFAULT '[]',
  unit TEXT NOT NULL,
  aggregate TEXT NOT NULL CHECK (aggregate IN ('sum', 'max')),
  one_go INTEGER NOT NULL DEFAULT 0,
  archived INTEGER NOT NULL DEFAULT 0,
  position INTEGER NOT NULL DEFAULT 0,
  origin TEXT NOT NULL,
  created_at INTEGER NOT NULL,
  builtin TEXT,
  shown TEXT NOT NULL DEFAULT 'auto' CHECK (shown IN ('auto', 'always', 'never'))
);
CREATE UNIQUE INDEX kind_builtin ON kind (builtin) WHERE builtin IS NOT NULL;

-- A goal of a kind by day or week from `valid_from` on; a row without bounds clears it.
CREATE TABLE goal (
  id INTEGER PRIMARY KEY,
  kind_id INTEGER NOT NULL REFERENCES kind (id),
  period TEXT NOT NULL CHECK (period IN ('day', 'week')),
  min_milli INTEGER CHECK (min_milli > 0),
  max_milli INTEGER CHECK (max_milli > 0),
  valid_from TEXT NOT NULL,
  set_at INTEGER NOT NULL
);
CREATE INDEX goal_kind ON goal (kind_id, period, valid_from);

-- Sources (ADR-0141 section 4, ADR-0147 phase 2): a device's entries next to the owner's own.
-- `held` 1 is a device entry waiting for the owner's answer to a manual-or-device question: it is
-- kept but not counted. `title` is the device's title of an activity, data and never words. A
-- source entry keeps its device type and the record it shows (`source_data`, merged field by
-- field from its `entry_source` rows), so a type the owner files elsewhere in Settings moves its
-- entries with it; `source_ref` keeps the record that made the entry.
CREATE TABLE entry (
  id INTEGER PRIMARY KEY,
  kind_id INTEGER NOT NULL REFERENCES kind (id),
  amount_milli INTEGER NOT NULL CHECK (amount_milli > 0),
  at INTEGER NOT NULL,
  local_at TEXT NOT NULL,
  day TEXT NOT NULL,
  words TEXT NOT NULL,
  origin TEXT NOT NULL,
  source_ref TEXT,
  created_at INTEGER NOT NULL,
  revision INTEGER NOT NULL DEFAULT 1,
  deleted INTEGER NOT NULL DEFAULT 0,
  held INTEGER NOT NULL DEFAULT 0,
  title TEXT,
  device_type TEXT,
  source_data TEXT
);
CREATE INDEX entry_day ON entry (day);
CREATE INDEX entry_kind_at ON entry (kind_id, at);
CREATE UNIQUE INDEX entry_source_ref ON entry (source_ref) WHERE source_ref IS NOT NULL;
CREATE INDEX entry_source_type ON entry (device_type) WHERE device_type IS NOT NULL;

CREATE TABLE entry_revision (
  id INTEGER PRIMARY KEY,
  entry_id INTEGER NOT NULL,
  revision INTEGER NOT NULL,
  at INTEGER NOT NULL,
  reason TEXT NOT NULL,
  previous TEXT NOT NULL
);

-- The owner's answer about a workout type, for every connector (ADR-0160 section 4): keyed by
-- `device_type` alone (`steps` or a C12 sport); `kind_id` null with `ignored` 1 is "ignore it".
CREATE TABLE source_map (
  device_type TEXT PRIMARY KEY,
  kind_id INTEGER REFERENCES kind (id),
  ignored INTEGER NOT NULL DEFAULT 0,
  confirmed_at INTEGER NOT NULL
);

-- Open questions: `kind_of` is `new_kind` (a kind the owner has not got), `amount` (an entry
-- without its amount) or `free` (asked by the agent); `draft` is the entry held back. What a
-- question is about: `type:<device type>` for the kind of a device type, `conflict:<kind
-- id>:<day>` for a manual entry and a device's of one kind and day.
CREATE TABLE waiting (
  id INTEGER PRIMARY KEY,
  created_at INTEGER NOT NULL,
  kind_of TEXT NOT NULL DEFAULT 'free',
  question TEXT NOT NULL,
  options TEXT NOT NULL DEFAULT '[]',
  draft TEXT,
  entry_id INTEGER,
  answer TEXT,
  answered_at INTEGER,
  about_ref TEXT
);
CREATE INDEX waiting_about ON waiting (about_ref);

-- A device's records whose type has no confirmed kind yet, filed once the owner answers; also
-- those of a type the owner chose not to record, so a later change of mind in Settings files them.
CREATE TABLE source_pending (
  source_ref TEXT PRIMARY KEY,
  source TEXT NOT NULL,
  device_type TEXT NOT NULL,
  day TEXT NOT NULL,
  data TEXT NOT NULL,
  seen_at INTEGER NOT NULL
);
CREATE INDEX source_pending_type ON source_pending (device_type, day);

-- A device record the owner turned down («keep mine»): a re-sync never brings it back.
CREATE TABLE source_skip (
  source_ref TEXT PRIMARY KEY,
  at INTEGER NOT NULL
);

-- The events of a source already handled, by their outbox id (delivery is at least once).
CREATE TABLE source_event (
  id TEXT PRIMARY KEY,
  at INTEGER NOT NULL
);

-- Two sources, one entry (ADR-0160 section 5): every connector record filed into an entry is one
-- row, found by its `source_ref`, with its connector and its data as delivered. Two connectors'
-- records of one workout or one day's steps share an entry.
CREATE TABLE entry_source (
  source_ref TEXT PRIMARY KEY,
  entry_id INTEGER NOT NULL REFERENCES entry (id),
  source TEXT NOT NULL,
  data TEXT
);
CREATE INDEX entry_source_entry ON entry_source (entry_id);

-- The primary source when the setting `primary_source` is unset: `first`, the first connector a
-- record was filed from. `applied` is the primary the linked entries were last merged under.
CREATE TABLE source_primary (
  id INTEGER PRIMARY KEY CHECK (id = 1),
  first TEXT NOT NULL,
  applied TEXT NOT NULL
);

-- Weigh-ins and sleep live in the core's data layer (ADR-0167 section 10). `weight_hand` holds the
-- last id of the owner's entries by hand of every type (`activity:hand:<id>`), so no id repeats.
CREATE TABLE weight_hand (
  id INTEGER PRIMARY KEY CHECK (id = 1),
  last INTEGER NOT NULL
);
INSERT INTO weight_hand (id, last) VALUES (1, 0);
