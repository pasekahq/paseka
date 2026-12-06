-- What the plugin fetched of each written C12 type (ADR-0167 section 8), by its wire name:
-- `last_day`, the owner's logical day of the last run that fetched it; `history_read`, 1 once its
-- history was read. A type without a row was never fetched.
CREATE TABLE fetched (
  type TEXT PRIMARY KEY,
  last_day TEXT NOT NULL CHECK (length(last_day) = 10),
  history_read INTEGER NOT NULL CHECK (history_read IN (0, 1))
);

-- A store that synced fetched steps and workouts on every sync and read their history with the
-- owner's import; `weight_history` marked the weigh-ins' history read.
INSERT INTO fetched (type, last_day, history_read)
  SELECT 'steps_day', date(last_ok_at, 'unixepoch'), history IS 'imported'
  FROM sync WHERE id = 1 AND last_ok_at IS NOT NULL;
INSERT INTO fetched (type, last_day, history_read)
  SELECT 'workout', date(last_ok_at, 'unixepoch'), history IS 'imported'
  FROM sync WHERE id = 1 AND last_ok_at IS NOT NULL;
INSERT INTO fetched (type, last_day, history_read)
  SELECT 'weight', date(last_ok_at, 'unixepoch'), 1
  FROM sync WHERE id = 1 AND last_ok_at IS NOT NULL AND weight_history IS NOT NULL;
ALTER TABLE sync DROP COLUMN weight_history;
