-- The garmin source plugin's store (ADR-0151): what Garmin's Personal API answered, the sync's
-- state, the short-lived bearer token and the plugin's questions. Never the owner's key: it stays
-- in the stash (/secret) and reaches a run only in `Request.secrets`.

-- A day's steps as Garmin counts them; `day` is Garmin's calendar day.
CREATE TABLE day (
  day TEXT PRIMARY KEY CHECK (length(day) = 10),
  steps INTEGER NOT NULL CHECK (steps >= 0),
  distance_m INTEGER,
  goal INTEGER,
  synced_at INTEGER NOT NULL
);

-- One workout; `day` is the owner's logical day of its local start (`engine.day_start`).
CREATE TABLE activity (
  id TEXT PRIMARY KEY,
  day TEXT NOT NULL CHECK (length(day) = 10),
  kind TEXT NOT NULL,
  name TEXT NOT NULL,
  start_local TEXT NOT NULL,
  duration_s INTEGER NOT NULL CHECK (duration_s >= 0),
  distance_m INTEGER,
  steps INTEGER,
  kcal INTEGER,
  synced_at INTEGER NOT NULL
);
CREATE INDEX activity_by_day ON activity (day);

-- The bearer token of the key, about 24 hours; replaced an hour before it ends.
CREATE TABLE token (
  id INTEGER PRIMARY KEY CHECK (id = 1),
  value TEXT NOT NULL,
  expires_at INTEGER NOT NULL
);

-- The last sync: when it was tried, when it last succeeded, and why it failed (a code and one
-- line, never the key). `history`: NULL, `asked`, `imported` or `declined`.
CREATE TABLE sync (
  id INTEGER PRIMARY KEY CHECK (id = 1),
  last_try_at INTEGER,
  last_ok_at INTEGER,
  trouble TEXT,
  detail TEXT,
  history TEXT CHECK (history IS NULL OR history IN ('asked', 'imported', 'declined'))
);
INSERT INTO sync (id) VALUES (1);

-- Questions on "Waiting for you" (the history's import with its preview); the first answer counts.
CREATE TABLE waiting (
  id INTEGER PRIMARY KEY AUTOINCREMENT,
  about TEXT NOT NULL,
  question_en TEXT NOT NULL,
  question_ru TEXT NOT NULL,
  created_at INTEGER NOT NULL,
  answered_at INTEGER,
  answer TEXT
);
