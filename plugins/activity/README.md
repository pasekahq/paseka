# activity — Спорт и движение

The activity product plugin of paseka (ADR-0141, ADR-0147). The program
`paseka-plugin-activity` (crate `crates/plugin-activity`) keeps the owner's own kinds of activity
(push-ups, yoga: none is shipped) besides the built-in "Steps" and "Running" (ADR-0152), their goals by day or week, and the entries from the
chat and the web. Every number is computed by the program; the agent and the clients only show
it. A day without an entry is 0; a week is the ISO week, Monday to Sunday.

- `plugin.toml`: the manifest (C12 `Manifest`); one typed setting, `primary_source`.
- `schema/`: the store's migrations (`NNNN-<slug>.sql`, forward only), the tools' input and output
  schemas (`tools.json`) and the events' payloads (`events.json`).
- `skills/activity-logging/`: the agent's skill, copied into the engine's skills directory under
  `plugin-activity` while the plugin is on.
- `views/web.json`: the tab; `views/settings.json`: the kinds and goals form of Settings →
  Plugins → "Sport and movement" and the list of workout types from connectors with where each
  goes (C12 view `settings`).
- `evals/`: the scenarios of ADR-0141 section 7.

Turn it on in Settings → Plugins (or on the Functions page) or with `paseka plugin enable
activity`; turn it off with `paseka plugin disable activity` (the data is kept). It consumes the
C12 data types `steps_day` and `workout` from any connector, such as `garmin` (ADR-0160): the host
delivers them to `activity_data`, which keeps each record once by its `source_ref`, so a replay
never doubles. Two connectors' records of one workout (the same kind, intervals overlapping by at
least half of the shorter one) or of one day's steps make one entry, which shows field by field
the values of the primary source, the setting `primary_source` or else the first connector a
record was filed from, and the other's where the primary's record has none. Steps and runs file into the built-in "Steps" and "Running", which appear by
themselves; a run shows its distance, duration and pace, and its average heart rate and elevation
gain when the connector sent them. Each other sport is asked once on "Waiting for you", whatever
the connector (what the sport is, in one line; how many wait and since when; the answer is kept
and can be changed in Settings), and so is each manual entry next to a connector's of the same
kind and day (ADR-0152). Without a connector nothing changes.
