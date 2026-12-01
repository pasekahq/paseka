# garmin — шаги и тренировки с часов Garmin

The garmin source plugin of paseka (ADR-0141 section 4, ADR-0151). It is off by default. The
program `paseka-plugin-garmin` (crate `crates/plugin-garmin`) reads the owner's steps and workouts
from Garmin's official Personal API with the owner's own key. It reaches the API only through the
host's network broker. The key is created in Garmin Connect (Settings → Personal API) and saved
with `/secret` as `GARMIN_API_KEY`; it reaches the program only in `Request.secrets` and is never
stored by it. The plugin syncs every hour (a host job), keeps what Garmin answered, and emits
`garmin.day_synced` for each changed day. The activity plugin "Sport and movement" listens and
imports the day's steps and workouts once each (`source_ref`), so nothing is doubled. A workout
carries its distance, duration, steps, and its average heart rate and elevation gain when the
watch measured them (`avg_hr`, `elevation_gain_m`; ADR-0152 section 3).

- `plugin.toml`: the manifest (C12 0.1.6): `rights.network` (one host), `rights.secrets`, the
  hourly job, the setting `history_days`.
- `schema/`: the store's migrations, the tools' schemas, the event's payload.
- `views/settings.json`: Settings → Plugins → Garmin, which shows the connection, the last sync
  and its error, the key's expiry note, and the history's question ("Waiting for you").
- `evals/`: the scenarios.

Without garmin, "Sport and movement" works as before (manual entries only).
