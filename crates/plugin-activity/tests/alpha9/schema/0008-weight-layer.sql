-- Weigh-ins live in the core's data layer (ADR-0167 section 10); the tables of 0007 are read only by
-- `activity_weight_export`. `weight_hand` holds the last id of the owner's entries by hand
-- (`activity:hand:<id>`), starting after the largest hand id of `weigh_in_source`, so no id repeats.
CREATE TABLE weight_hand (
  id INTEGER PRIMARY KEY CHECK (id = 1),
  last INTEGER NOT NULL
);
INSERT INTO weight_hand (id, last)
SELECT 1, coalesce(max(CAST(substr(source_ref, 6) AS INTEGER)), 0)
FROM weigh_in_source WHERE source = 'hand' AND source_ref LIKE 'hand:%';
