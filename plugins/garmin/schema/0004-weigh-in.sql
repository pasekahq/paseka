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

-- `weight_history`: NULL until every weigh-in was read once, then `imported`. `weight_trouble`:
-- the last weigh-in request's failure as one line, NULL after one that succeeded.
ALTER TABLE sync ADD COLUMN weight_history TEXT;
ALTER TABLE sync ADD COLUMN weight_trouble TEXT;
