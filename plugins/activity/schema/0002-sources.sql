-- Sources (ADR-0141 section 4, ADR-0147 phase 2): a device's entries next to the owner's own.
-- `held` 1 is a device entry waiting for the owner's answer to a manual-or-device question: it is
-- kept but not counted. `title` is the device's title of an activity, data and never words.
ALTER TABLE entry ADD COLUMN held INTEGER NOT NULL DEFAULT 0;
ALTER TABLE entry ADD COLUMN title TEXT;
CREATE UNIQUE INDEX entry_source_ref ON entry (source_ref) WHERE source_ref IS NOT NULL;

-- What a question is about: `garmin:<device type>` for the kind of a device type,
-- `conflict:<kind id>:<day>` for a manual entry and a device's of one kind and day.
ALTER TABLE waiting ADD COLUMN about_ref TEXT;
CREATE INDEX waiting_about ON waiting (about_ref);

-- A device's records whose type has no confirmed kind yet, imported once the owner answers.
CREATE TABLE source_pending (
  source_ref TEXT PRIMARY KEY,
  source TEXT NOT NULL,
  device_type TEXT NOT NULL,
  day TEXT NOT NULL,
  data TEXT NOT NULL,
  seen_at INTEGER NOT NULL
);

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
