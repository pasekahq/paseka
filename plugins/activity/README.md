# activity — Спорт и движение

The activity product plugin of paseka (ADR-0141, ADR-0147). The program
`paseka-plugin-activity` (crate `crates/plugin-activity`) keeps the owner's own kinds of activity
(push-ups, steps, runs: none is shipped), their goals by day or week, and the entries from the
chat and the web. Every number is computed by the program; the agent and the clients only show
it. A day without an entry is 0; a week is the ISO week, Monday to Sunday.

- `plugin.toml`: the manifest (C12 `Manifest`); no typed setting.
- `schema/`: the store's migrations (`NNNN-<slug>.sql`, forward only), the tools' input and output
  schemas (`tools.json`) and the events' payloads (`events.json`).
- `skills/activity-logging/`: the agent's skill, copied into the engine's skills directory under
  `plugin-activity` while the plugin is on.
- `views/web.json`: the tab; `views/settings.json`: the kinds and goals form of Settings →
  Plugins → «Спорт и движение» (C12 0.1.4 view `settings`).
- `evals/`: the scenarios of ADR-0141 section 7.

Turn it on in Settings → Plugins (or on the Functions page) or with `paseka plugin enable
activity`; turn it off with `paseka plugin disable activity` (the data is kept). Devices such as
Garmin are optional plugins of their own: with `garmin` on, its steps and workouts arrive on
`garmin.day_synced` (`activity_source_sync`), each device type and each manual entry next to the
watch's of the same kind and day asked once on «Ждёт вас» (ADR-0147 phase 2). Without it nothing
changes.
