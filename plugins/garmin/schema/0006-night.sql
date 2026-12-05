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
