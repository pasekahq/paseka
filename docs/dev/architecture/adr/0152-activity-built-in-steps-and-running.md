# ADR-0152: Built-in "Steps" and "Running" in the activity plugin, and device-type questions the owner understands

Status: accepted
Date: 2026-12-01
Affects: crates/plugin-activity, plugins/activity, crates/core, crates/plugin-garmin, plugins/garmin
Amends: ADR-0141 (section 2, «the package ships no list of kinds», and section 4, «steps are a kind like any other»), ADR-0147 (phase 2, the device-type question)
Relates to: ADR-0151 (the garmin source plugin), ADR-0130 (a plugin's settings have one place, Settings → Plugins)

Amended by ADR-0160: the run types per source (section 3) move into the connectors, which map their
native types to the C12 `sport` vocabulary; the question of section 5 is asked once per `sport`,
not per source and type.

## Context

The owner, after the Garmin history arrived (2026-12-01, msg 15261 and msg 15268):

- The ten "Waiting for you" questions named Garmin's types in English («breathwork», «bouldering»,
  «mountaineering») and he could not tell what they were.
- Steps should not be a kind of his own: they are everywhere and useful to many things. Running
  too: it should work with Garmin, with Strava later and with other watches, which send about the
  same figures. On "Sport and movement" a run should appear by itself when such a source is
  connected, and steps too; steps can also be turned on by hand and filled in.
- Is the question per workout or per type? He wants it explicit: one question per type, saying
  how many workouts of the type wait and since when; the answer files all of them and is kept, so
  later workouts of the type go in with no new question; the options say so in words ("Record in
  'Pilates', now and always", "Never record"); the choice can be changed later in the
  plugin's settings.

## Decision

1. **Two built-in kinds.** `kind.builtin` (migration `0003-builtin-kinds.sql`) marks the kind that
   is "Steps" (`steps`, unit steps) or "Running" (`running`, unit km). Every other kind stays the
   owner's own; the package still seeds none.
2. **They appear with their source.** A source record of the day's steps, or of a run type, with
   no answer kept for its type creates the built-in kind (in the request's language) the first
   time and files the type into it, with no question. An owner's kind of that name whose unit can
   hold it ("Steps" in steps or times; "Running" in any unit) becomes the built-in one; a kind of that
   name in a unit that cannot hold steps leaves the type to the ordinary question. Records of these
   types that waited before (the reference deployment's 1230 step days and 129 runs) are filed the
   next time "Waiting for you" is read or a source syncs, and their old questions are closed.
3. **The run model is the source's, not Garmin's.** A run is a distance, a duration, a start (its
   date), the source's id (`source_ref`), and, when the source measured them, the average heart
   rate (`avg_hr`, beats a minute) and the elevation gain (`elevation_gain_m`, metres); those two
   are optional fields of the source record and are left out when the source has none. The entry
   keeps its device type and its record (`entry.device_type`, `entry.source_data`), and the tools
   show the run's distance, duration, pace, heart rate and climb ("7.507 km · Running · Garmin · 51
   min, 6:44 /km, HR 146, climb 12 m"). Garmin sends them from its workout's
   `averageHR` and `elevationGain` (garmin's store migration `0002-heart-rate-elevation.sql`,
   `garmin_activities_day` answers `avg_hr` and `elevation_gain_m`). The run types are listed per source in
   one table: Garmin's (`running`, `trail_running`, `treadmill_running`, …) and Strava's (`run`,
   `trailrun`, `virtualrun`), for when Strava is built.
4. **"Steps" by hand.** While it is off, Settings → Plugins → "Sport and movement" lists "Steps" to
   turn on ("Edit" → "Save"); a kind the owner names "steps" in chat is the built-in one.
   Its unit stays steps (or times). "Running" needs no switch: a source or the owner's words bring it.
5. **The device-type question.** One question per source and type, worded from the type's
   name in the reader's language (breathwork, bouldering, mountaineering, strength training, …), with how
   many records of the type wait and the day of the first, one line on what the type is
   ("Bouldering: climbing low rocks or a wall without a rope, over crash pads"; a type
   Paseka does not know has none), and the promise that the choice is kept. Its options are "Record in
   '<kind>', now and always" (the type's own name first, a new kind when the owner has none of
   that name, then his kinds that may take it) and "Never record". The text is refreshed each time "Waiting for you" is read, so the count stays
   true. The answer was already kept in `source_map` (ADR-0147 phase 2); now the records of a type
   never to record are kept unfiled too, so a later change can file them.
6. **Changing the answer.** Settings → Plugins → "Sport and movement" has a second list, "Workout
   types from the watch" (`activity_source_types`, `activity_source_type_set`): each type a source
   has sent, with the same one line on what it is, and where it goes (one of the owner's kinds, a
   new kind of the type's name, or never).
   A change holds for later records and moves the type's entries already filed: each is retired
   with a revision and its record filed again, so nothing is counted twice; an entry the owner
   deleted stays deleted.

## Consequences

- The owner answers one question per workout type; steps and runs ask nothing.
- A Strava source plugin, when built, only has to name its run types in the table and send the
  same record (distance, duration, start, and heart rate and climb when it has them).
- The core test of the activity package sees one offered built-in kind (id null) instead of an
  empty list.
