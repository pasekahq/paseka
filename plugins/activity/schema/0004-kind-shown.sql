-- Which kinds the tables show (the owner, 2026-12-01): `auto` shows a kind that is active (an
-- entry in the last 30 days, a goal in force, or new and still without entries); `always` and
-- `never` are the owner's override. A kind with an entry in the shown period is shown either way.
ALTER TABLE kind ADD COLUMN shown TEXT NOT NULL DEFAULT 'auto'
  CHECK (shown IN ('auto', 'always', 'never'));
