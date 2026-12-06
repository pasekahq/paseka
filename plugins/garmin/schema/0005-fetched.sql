-- What the plugin fetched of each written C12 type (ADR-0167 section 8), by its wire name:
-- `last_day`, the owner's logical day of the last run that fetched it; `history_read`, 1 once its
-- history was read. A type without a row was never fetched.
CREATE TABLE fetched (
  type TEXT PRIMARY KEY,
  last_day TEXT NOT NULL CHECK (length(last_day) = 10),
  history_read INTEGER NOT NULL CHECK (history_read IN (0, 1))
);

-- `fetched` replaces the `weight_history` of 0004. What a store older than v0.1.0-alpha.9 fetched
-- is not carried over: such a store is refused (ADR-0175).
ALTER TABLE sync DROP COLUMN weight_history;
