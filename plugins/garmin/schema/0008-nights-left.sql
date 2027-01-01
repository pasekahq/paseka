-- The dates of older nights still to read: a run reads the sync's days first and then these, the
-- newest first, for as long as it has time; the next runs go on.
CREATE TABLE night_left (day TEXT PRIMARY KEY CHECK (length(day) = 10));
