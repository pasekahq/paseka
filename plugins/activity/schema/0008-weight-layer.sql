-- Weigh-ins live in the core's data layer (ADR-0167 section 10); nothing reads the tables of 0007
-- (ADR-0175). `weight_hand` held the last id of the owner's entries by hand; the ids are random now.
CREATE TABLE weight_hand (
  id INTEGER PRIMARY KEY CHECK (id = 1),
  last INTEGER NOT NULL
);
INSERT INTO weight_hand (id, last) VALUES (1, 0);
