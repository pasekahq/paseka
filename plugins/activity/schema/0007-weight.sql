-- Weigh-ins (ADR-0165): the owner's body weight by hand or from connectors, outside the kinds.
-- A weigh-in shows `grams` at `at` (Unix seconds), `local_at` (local `YYYY-MM-DD HH:MM`) and its
-- logical `day`, taken from its paths (below) unless the owner corrected it (`fixed` 1).
CREATE TABLE weigh_in (
  id INTEGER PRIMARY KEY,
  grams INTEGER NOT NULL CHECK (grams > 0),
  at INTEGER NOT NULL,
  local_at TEXT NOT NULL,
  day TEXT NOT NULL,
  fixed INTEGER NOT NULL DEFAULT 0,
  created_at INTEGER NOT NULL,
  revision INTEGER NOT NULL DEFAULT 1,
  deleted INTEGER NOT NULL DEFAULT 0
);
CREATE INDEX weigh_in_day ON weigh_in (day);
CREATE INDEX weigh_in_at ON weigh_in (at);

-- Each path a weigh-in came by: the owner's hand entry (`source` `hand`, `source_ref`
-- `hand:<weigh-in id>`, `origin` `chat` or `web`, his words) or a connector's record (its name, its
-- C12 `source_ref`, `origin` `source:<name>`, its `source_type`), with the weight and time it
-- gave. A redelivery finds its path by `source_ref` and never doubles.
CREATE TABLE weigh_in_source (
  source_ref TEXT PRIMARY KEY,
  weigh_in_id INTEGER NOT NULL REFERENCES weigh_in (id),
  source TEXT NOT NULL,
  origin TEXT NOT NULL,
  grams INTEGER NOT NULL CHECK (grams > 0),
  at INTEGER NOT NULL,
  local_at TEXT NOT NULL,
  source_type TEXT,
  words TEXT,
  seen_at INTEGER NOT NULL
);
CREATE INDEX weigh_in_source_of ON weigh_in_source (weigh_in_id);

-- The previous version of a weigh-in before each change of its weight or time, or its deletion.
CREATE TABLE weigh_in_revision (
  id INTEGER PRIMARY KEY,
  weigh_in_id INTEGER NOT NULL,
  revision INTEGER NOT NULL,
  at INTEGER NOT NULL,
  reason TEXT NOT NULL,
  previous TEXT NOT NULL
);
