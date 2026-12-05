# garmin — шаги и тренировки с часов Garmin

The garmin data connector of paseka (ADR-0151, ADR-0160), C12 class `connector`. It is off by
default. The program `paseka-plugin-garmin` (crate `crates/plugin-garmin`) reads the owner's steps
and workouts from Garmin's official Personal API with the owner's own key. It reaches the API only
through the host's network broker. The key is created in Garmin Connect (Settings → Personal API)
and saved with `/secret` as `GARMIN_API_KEY`; it reaches the program only in `Request.secrets` and
is never stored by it. The plugin syncs every hour (a host job), keeps what Garmin answered, and
emits, for each added or changed day of steps and workout, the C12 records `data.steps_day` and
`data.workout` (at most 100 per event; a day of 0 steps sends none).

It fetches a type only while an enabled package reads it (ADR-0167 section 8): every run of a
tool that asks Garmin (`garmin_sync`, `garmin_history` `preview` and `import`, the history's
answer) is refused as invalid without `Request.subscribed`, and asks Garmin only for the step days
while `steps_day` is subscribed, the workouts while `workout` is, and the weigh-ins while `weight`
is and the setting `weight` is on. With none of them it makes no request and answers zero counts.
Per type the store keeps the last day fetched and whether its history was read. A sync reads the
sync's days, widened for each type:
- once, the first time the type is subscribed after the owner imported the history: its history,
  the last `history_days` of steps or workouts, every weigh-in;
- after the type went unread: from the day after its last fetched day, at most `history_days`
  back, in steps requests of at most 28 days and Garmin's pages of workouts.

The owner's import reads the history of the subscribed types only; each other type reads its own
on its first subscription. While the history is declined or not yet answered, a new type reads only
the sync's days. `garmin_replay {type, from?}`
sends the stored records of a type again; the host calls it when a reader of the type is turned
on. Every plugin that reads the types, such as "Sport and movement", keeps each record once by
its `source_ref` (`garmin:steps:<day>`, `garmin:activity:<id>`), so nothing is doubled. A workout carries its distance, duration, steps, and its average heart rate
and elevation gain when the watch measured them (`avg_hr`, `elevation_gain_m`; ADR-0152 section 3).

Weigh-ins (ADR-0165), on by default with the setting `weight`: an Index scale's or one typed into
Garmin Connect, read from `/weight-service/weight/range/<from>/<to>?includeAll=true` with the
sync's days and every one as weight's history, stored by Garmin's `samplePk` and sent as
`data.weight`
(`garmin:weight:<samplePk>`, the weight in grams, the instant with its offset, `source_type` such
as `index_scale` or `manual`). A failed weigh-in request stops neither steps nor workouts; the
status names it.

- `plugin.toml`: the manifest (C12 0.2.0): `rights.network` (one host), `rights.secrets`, the
  hourly job, the settings `history_days` and `weight`, `[[writes]]` `steps_day`, `workout`
  and `weight`.
- `locale.json`: the Russian of the texts the program builds that are not in the manifest.
- `schema/`: the store's migrations and the tools' schemas.
- `views/settings.json`: Settings → Connectors → Garmin, which shows the connection, the last sync
  and its error, the key's expiry note, and the history's question ("Waiting for you").
- `evals/`: the scenarios.

Without garmin, "Sport and movement" works as before (manual entries only).
