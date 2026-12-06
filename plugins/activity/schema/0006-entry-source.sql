-- Two sources, one entry (ADR-0160 section 5): every connector record filed into an entry is one
-- row, found by its `source_ref`, with its connector and its data as delivered. Two connectors'
-- records of one workout or one day's steps share an entry; `entry.source_data` holds the record
-- the entry shows, merged field by field from these rows. `entry.source_ref` keeps the record
-- that made the entry. The rows of a store older than v0.1.0-alpha.9 are not moved: such a store
-- is refused (ADR-0175).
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
