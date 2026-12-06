-- The garmin source plugin's store (ADR-0151): what Garmin's Personal API answered, the sync's
-- state, the short-lived bearer token and the plugin's questions. Never the owner's key: it stays
-- in the stash (/secret) and reaches a run only in `Request.secrets`. One file creates the store
-- of this release (ADR-0175); a store of an earlier one is refused.

-- A day's steps as Garmin counts them; `day` is Garmin's calendar day.
CREATE TABLE day (
  day TEXT PRIMARY KEY CHECK (length(day) = 10),
  steps INTEGER NOT NULL CHECK (steps >= 0),
  distance_m INTEGER,
  goal INTEGER,
  synced_at INTEGER NOT NULL
);

-- One workout; `day` is the owner's logical day of its local start (`engine.day_start`).
-- `avg_hr` (beats a minute) and `elevation_gain_m` (metres) when Garmin measured them
-- (ADR-0152 section 5); `utc_offset`, seconds, is the offset at its start (Garmin's
-- `startTimeLocal` minus `startTimeGMT`, ADR-0160), NULL when the answer carried no
-- `startTimeGMT`.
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
  synced_at INTEGER NOT NULL,
  avg_hr INTEGER,
  elevation_gain_m INTEGER,
  utc_offset INTEGER
);
CREATE INDEX activity_by_day ON activity (day);

-- The bearer token of the key, about 24 hours; replaced an hour before it ends.
CREATE TABLE token (
  id INTEGER PRIMARY KEY CHECK (id = 1),
  value TEXT NOT NULL,
  expires_at INTEGER NOT NULL
);

-- The last sync: when it was tried, when it last succeeded, and why it failed (a code and one
-- line, never the key). `history`: NULL, `asked`, `imported` or `declined`. `weight_trouble`:
-- the last weigh-in request's failure as one line, NULL after one that succeeded.
CREATE TABLE sync (
  id INTEGER PRIMARY KEY CHECK (id = 1),
  last_try_at INTEGER,
  last_ok_at INTEGER,
  trouble TEXT,
  detail TEXT,
  history TEXT CHECK (history IS NULL OR history IN ('asked', 'imported', 'declined')),
  weight_trouble TEXT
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

-- The owner's weigh-ins (ADR-0165): an Index scale's or one typed into Garmin Connect, by Garmin's
-- `samplePk`. `day` is Garmin's calendar day, `at` the instant (Unix seconds), `utc_offset` the
-- offset of its local time (seconds), `grams` the weight rounded once, `source_type` Garmin's
-- `sourceType` in snake case (`index_scale`, `manual`, ...).
CREATE TABLE weigh_in (
  id TEXT PRIMARY KEY,
  day TEXT NOT NULL CHECK (length(day) = 10),
  at INTEGER NOT NULL,
  utc_offset INTEGER NOT NULL,
  grams INTEGER NOT NULL CHECK (grams > 0),
  source_type TEXT,
  synced_at INTEGER NOT NULL
);
CREATE INDEX weigh_in_by_day ON weigh_in (day);

-- What the plugin fetched of each written C12 type (ADR-0167 section 8), by its wire name:
-- `last_day`, the owner's logical day of the last run that fetched it; `history_read`, 1 once its
-- history was read. A type without a row was never fetched.
CREATE TABLE fetched (
  type TEXT PRIMARY KEY,
  last_day TEXT NOT NULL CHECK (length(last_day) = 10),
  history_read INTEGER NOT NULL CHECK (history_read IN (0, 1))
);

-- The owner's nights (ADR-0167 section 10), one per Garmin `calendarDate` (`day`, the morning the
-- night ends in): `start_at` and `end_at` in Unix seconds, each with the UTC offset of its local
-- time in seconds, and the measures of Garmin's daily sleep, NULL when Garmin gave none.
CREATE TABLE night (
  day TEXT PRIMARY KEY CHECK (length(day) = 10),
  start_at INTEGER NOT NULL,
  start_offset INTEGER NOT NULL,
  end_at INTEGER NOT NULL,
  end_offset INTEGER NOT NULL,
  asleep_s INTEGER,
  deep_s INTEGER,
  light_s INTEGER,
  rem_s INTEGER,
  awake_s INTEGER,
  score INTEGER,
  synced_at INTEGER NOT NULL
);
