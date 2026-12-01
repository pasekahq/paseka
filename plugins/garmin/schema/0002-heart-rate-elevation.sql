-- A workout's average heart rate (beats a minute) and elevation gain (metres) when Garmin measured
-- them (ADR-0152 section 5): `activity` hands them to activity's connector-neutral run record.
ALTER TABLE activity ADD COLUMN avg_hr INTEGER;
ALTER TABLE activity ADD COLUMN elevation_gain_m INTEGER;
