-- The activity store (ADR-0141 section 2, ADR-0147 section 4). Kinds are the owner's own; an
-- amount is an integer in thousandths of its kind's unit; a day without an entry is 0.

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
  created_at INTEGER NOT NULL
);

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
  deleted INTEGER NOT NULL DEFAULT 0
);
CREATE INDEX entry_day ON entry (day);
CREATE INDEX entry_kind_at ON entry (kind_id, at);

CREATE TABLE entry_revision (
  id INTEGER PRIMARY KEY,
  entry_id INTEGER NOT NULL,
  revision INTEGER NOT NULL,
  at INTEGER NOT NULL,
  reason TEXT NOT NULL,
  previous TEXT NOT NULL
);

-- A device's activity type to a kind of the owner's, confirmed by him (phase 2, ADR-0141
-- section 4); `kind_id` null with `ignored` 1 is "ignore it".
CREATE TABLE source_map (
  source TEXT NOT NULL,
  device_type TEXT NOT NULL,
  kind_id INTEGER REFERENCES kind (id),
  ignored INTEGER NOT NULL DEFAULT 0,
  confirmed_at INTEGER NOT NULL,
  PRIMARY KEY (source, device_type)
);

-- Open questions: `kind_of` is `new_kind` (a kind the owner has not got), `amount` (an entry
-- without its amount) or `free` (asked by the agent); `draft` is the entry held back.
CREATE TABLE waiting (
  id INTEGER PRIMARY KEY,
  created_at INTEGER NOT NULL,
  kind_of TEXT NOT NULL DEFAULT 'free',
  question TEXT NOT NULL,
  options TEXT NOT NULL DEFAULT '[]',
  draft TEXT,
  entry_id INTEGER,
  answer TEXT,
  answered_at INTEGER
);
