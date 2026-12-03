-- A workout's UTC offset at its start, seconds (Garmin's `startTimeLocal` minus `startTimeGMT`):
-- the offset of the `start` of C12's `workout` record (ADR-0160). NULL when the stored answer
-- carried no `startTimeGMT`.
ALTER TABLE activity ADD COLUMN utc_offset INTEGER;
