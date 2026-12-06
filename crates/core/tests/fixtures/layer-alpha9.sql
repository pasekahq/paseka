-- The core data layer's file as v0.1.0-alpha.9 created it: its two migrations as released, then
-- its schema version (ADR-0175). Never edited: tests/layer.rs opens such a file with this host.
CREATE TABLE record (
  id INTEGER PRIMARY KEY,
  type TEXT NOT NULL,
  at INTEGER, at_offset INTEGER, at_local TEXT,
  start INTEGER, start_offset INTEGER, start_local TEXT,
  "end" INTEGER, end_offset INTEGER, end_local TEXT,
  day TEXT NOT NULL,
  value TEXT NOT NULL,
  corrected INTEGER NOT NULL DEFAULT 0,
  revision INTEGER NOT NULL DEFAULT 1,
  deleted TEXT CHECK (deleted IN ('source', 'owner')),
  created_at INTEGER NOT NULL
);
CREATE INDEX record_day ON record (type, day);
CREATE INDEX record_at ON record (type, at);
CREATE INDEX record_start ON record (type, start);
CREATE TABLE source (
  type TEXT NOT NULL,
  source_ref TEXT NOT NULL,
  record_id INTEGER NOT NULL REFERENCES record(id),
  writer TEXT NOT NULL,
  source TEXT NOT NULL,
  delivered TEXT NOT NULL,
  at INTEGER, at_offset INTEGER, at_local TEXT,
  start INTEGER, start_offset INTEGER, start_local TEXT,
  "end" INTEGER, end_offset INTEGER, end_local TEXT,
  value TEXT NOT NULL,
  first_seen INTEGER NOT NULL,
  last_seen INTEGER NOT NULL,
  removed INTEGER NOT NULL DEFAULT 0,
  PRIMARY KEY (type, source_ref)
);
CREATE INDEX source_record ON source (record_id);
CREATE TABLE revision (
  record_id INTEGER NOT NULL REFERENCES record(id),
  revision INTEGER NOT NULL,
  at INTEGER NOT NULL,
  cause TEXT NOT NULL,
  source_ref TEXT,
  reason TEXT,
  previous TEXT NOT NULL,
  PRIMARY KEY (record_id, revision)
);
CREATE TABLE mark (
  package TEXT NOT NULL,
  type TEXT NOT NULL,
  at INTEGER NOT NULL,
  PRIMARY KEY (package, type)
);
PRAGMA user_version = 1;
CREATE TABLE mark_of_kind (
  package TEXT NOT NULL,
  type TEXT NOT NULL,
  kind TEXT NOT NULL CHECK (kind IN ('replay', 'import')),
  at INTEGER NOT NULL,
  PRIMARY KEY (package, type, kind)
);
INSERT INTO mark_of_kind (package, type, kind, at) SELECT package, type, 'replay', at FROM mark;
DROP TABLE mark;
ALTER TABLE mark_of_kind RENAME TO mark;
PRAGMA user_version = 2;
