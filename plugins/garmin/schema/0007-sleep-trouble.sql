-- The last failure of a request for nights as one line, NULL after a read that succeeded: like
-- `weight_trouble` of 0004, it stops no other data.
ALTER TABLE sync ADD COLUMN sleep_trouble TEXT;
