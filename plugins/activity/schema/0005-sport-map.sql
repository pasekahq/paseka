-- The owner's answer about a workout type holds for every connector (ADR-0160 section 4):
-- `source_map` is keyed by `device_type` alone (`steps` or a C12 sport), and the question about
-- a type is `type:<device type>`. The rows of a store older than v0.1.0-alpha.9 are not moved:
-- such a store is refused (ADR-0175).
CREATE TABLE source_map_by_type (
  device_type TEXT PRIMARY KEY,
  kind_id INTEGER REFERENCES kind (id),
  ignored INTEGER NOT NULL DEFAULT 0,
  confirmed_at INTEGER NOT NULL
);
DROP TABLE source_map;
ALTER TABLE source_map_by_type RENAME TO source_map;

DROP INDEX source_pending_type;
CREATE INDEX source_pending_type ON source_pending (device_type, day);
