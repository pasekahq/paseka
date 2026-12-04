-- The owner's answer about a workout type holds for every connector (ADR-0160 section 4):
-- `source_map` is keyed by `device_type` alone (`steps` or a C12 sport), and the question about
-- a type is `type:<device type>`. Every answer is kept; of two answers for one type the later one.
CREATE TABLE source_map_by_type (
  device_type TEXT PRIMARY KEY,
  kind_id INTEGER REFERENCES kind (id),
  ignored INTEGER NOT NULL DEFAULT 0,
  confirmed_at INTEGER NOT NULL
);
-- SQLite takes the bare columns of a MAX() aggregate from the row that holds the maximum.
INSERT INTO source_map_by_type (device_type, kind_id, ignored, confirmed_at)
  SELECT device_type, kind_id, ignored, MAX(confirmed_at) FROM source_map GROUP BY device_type;
DROP TABLE source_map;
ALTER TABLE source_map_by_type RENAME TO source_map;

UPDATE waiting SET about_ref = 'type:' || substr(about_ref, instr(about_ref, ':') + 1)
  WHERE kind_of = 'source_type' AND instr(about_ref, ':') > 0;

DROP INDEX source_pending_type;
CREATE INDEX source_pending_type ON source_pending (device_type, day);
