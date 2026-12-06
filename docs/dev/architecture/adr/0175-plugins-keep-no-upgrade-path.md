# ADR-0175: The plugins keep no upgrade path: no data import, no goal tone, one schema file per store (C12 0.5.0)

Status: accepted
Date: 2026-12-06
Affects: contract:C12, crates/core, crates/engine, crates/plugin-activity, plugins/activity, crates/plugin-garmin, plugins/garmin, crates/plugin-nutrition, plugins/nutrition, crates/plugin-finances, plugins/finances
Amends: ADR-0167 (section 3, the `imported` cause and the `import` mark; section 5, `Writes.import`; section 8, the replays of a held type; section 10, the move of weight and the hold; section 12, the C12 version), ADR-0165 (activity's own weigh-in tables)
Relates to: ADR-0143 (amendment of the tone), ADR-0129 (C12 and the host), ADR-0141, ADR-0151, ADR-0133, ADR-0142 (the plugins' stores)

## Context

The owner's directive of 2026-12-06: "pre-alpha, zero users, no upgrade paths". Nothing written
by an earlier release has to be read by this one; a store, file or key of an earlier release is
refused with one clear error that names it, never converted.

The plugins carried three such paths:

- The move of activity's weigh-ins into the core's data layer (ADR-0167 section 10): C12's
  `Writes.import` with `DataImport`, `DataImportPage`, `DataImportRecord`, `DataImportSource`,
  `DataImportRevision`, `DataDeletion` and `DataCause`; the host's hold of a type until its import
  ran, with the `unavailable` refusal of `data_query` and `data_correct` while it lasted; the
  layer's `imported` cause; activity's `activity_weight_export` tool and the `weigh_in`,
  `weigh_in_source` and `weigh_in_revision` tables it read. On a fresh install the import has
  nothing to move: activity was never enabled, so its mark is set without a call.
- `GoalOffer.tone` with `GoalTone`, deprecated since C12 0.1.7, and the core's removal of the
  setting `goal_nudges_tone` left in an older registry.
- Each plugin's chain of numbered migrations (activity 0001 to 0008, garmin 0001 to 0006,
  nutrition and finances 0001 and 0002), some of which moved data of an earlier store (garmin's
  0005, activity's 0005, 0006 and 0008), and the data layer's own chain of three migrations.

## Decision

1. **C12 0.5.0, breaking.** `Writes.import` and the definitions above are removed, and so are
   `GoalOffer.tone` and `GoalTone`. `data_query` and `data_correct` are no longer refused for a
   held type: no type is held. Every manifest moves to `contract = "0.5.0"`. The engine's test of
   the goal offer drops `tone`.
2. **The host.** The hold, the import's pages and the replays lifted after it are removed; the
   layer keeps one mark per package and type, the first replay of a writer. The refusal of
   `goal_nudges_tone` and the copy of activity's own `primary_source` into the core's, made once
   with the import, are removed.
3. **The data layer** `data.sqlite` is created in its final shape at version 3, with `mark` keyed
   by package and type only (the replay is its one kind left); a file of any other version is
   refused naming its path, its version and the host's, and saying to remove it or reinstall.
4. **One schema file per plugin store.** Each package's `schema/` holds one file that creates the
   whole store of this release, numbered with the version the old chain ended at: garmin
   `0006-init.sql`, nutrition and finances `0002-init.sql`. Activity's `0009-init.sql` is the old
   chain's final schema without the weigh-in tables (the export was their only reader), so its
   version is one higher. A store whose version is above 0 and below the package's first
   migration is refused, at `migrate` and at every call, naming the file, its version and the first
   migration, and saying to remove the plugin's store directory or reinstall. A store of this
   release migrated again is left as it is. Each plugin crate's `tests/schema.rs` pins the fresh
   store (version, every table, index and seeded row) in `tests/schema.txt`, written from the old
   chain's result, and checks the refusal.

## Consequences

- An install of an earlier release cannot be upgraded in place: its plugin stores and its
  `data.sqlite` are refused until removed. With zero users that costs nothing.
- The next change of a plugin's store is again a new migration file on top of the single one.
- The core setting `primary_source` keeps its reader in the layer's merge; no code writes it now.

## Alternatives

- **Keep the import as a generic move into the layer.** It has one producer (activity's weight)
  and runs only on a store of an earlier release; a later move would be designed for its own
  type.
- **Keep activity's weigh-in tables at version 8.** They would stay unread in every new store.
