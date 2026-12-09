# ADR-0147: The crate `plugin-activity`, the program of the activity plugin (phase 1)

Status: proposed
Date: 2026-12-01
Affects: crates/plugin-activity, dep:paseka-contracts, dep:serde, dep:serde_json, dep:rusqlite, plugins/activity, contract:C12, crates/api, crates/core, Cargo.toml, Cargo.lock, ci/release.sh, ci/budgets.sh, deploy/install.sh, docs/dev/architecture/module-map.md
Amended by: ADR-0177 (section 1: `[[event]]` leaves the manifest, so activity emits no own events, `activity.day_changed` included, and its package has no `schema/events.json`).
Relates to: ADR-0141 (the activity plugin "Sport and movement", its phases and the owner's answers),
ADR-0133 and ADR-0144 (the nutrition and finances crates, the pattern), ADR-0129 (C12 and the
host), ADR-0130 (paseka-api and the web client, section 10: a plugin's settings have one place),
ADR-0139 (one evening summary), ADR-0143 (goal nudges: `activity_goals`)

## Context

ADR-0141 makes "Sport and movement" a product plugin and asks for its program as the crate
`crates/plugin-activity`, with a record like ADR-0133. Its phase 1 is manual only: the owner's
own kinds of activity, goals per kind by day or week, entries from the chat and the web, the web
tab and the block of the evening summary. The owner's answers (2026-12-01, msg 15171 and 15173,
«Запускай») take the defaults of ADR-0141: the name and the id, goal periods day and week only,
a question when a manual entry and a device's describe the same thing, Garmin optional, no
reminder of its own (ADR-0143), the Garmin history imported once with a preview. Kinds are the
owner's data with no list in the package; the calorie balance is out of scope.

## Decision

1. **The crate.** `crates/plugin-activity`, package and binary `paseka-plugin-activity`, class 2,
   contracts C12. Dependencies: `paseka-contracts`, `serde`, `serde_json`, `rusqlite` with bundled
   SQLite, as ADR-0133. No network client and no device code (ADR-0141 section 4).
2. **The package** `plugins/activity/`: `plugin.toml`, `schema/0001-init.sql`, `schema/tools.json`
   and `schema/events.json`, `skills/activity-logging/`, `views/web.json` and `views/settings.json`,
   and `evals/`. No `seed/`: the package ships no kind (ADR-0141 section 2, the owner's msg 15111).
   As with nutrition, nothing of the package is compiled in. ADR-0177 section 1 removes
   `schema/events.json` from the package.
3. **Amounts.** An amount is an integer in thousandths of the kind's unit (`30` push-ups is
   30000, `5.2` km is 5200), read from decimal text or a JSON number's decimal text, never through
   a float; zero, a negative amount or more than three decimals are refused. Sums are exact.
4. **The store** `store.sqlite`: `kind` (the owner's name, aliases, the unit — `count`, `steps`,
   `min`, `km`, `m` or a free unit the owner names —, how a day adds up, `sum` or `max` for a best
   result, `one_go` for a goal done at once, `archived`), `goal` (a kind, `day` or `week`, a
   minimum and an optional maximum, `valid_from`; a row without bounds clears the goal from its
   day; a past period is judged by the goal in force on its day), `entry` (a kind, the amount,
   `at`, `local_at`, the logical `day`, the owner's `words` verbatim, `origin` `chat` or `web`, a
   `source_ref` for the sources of phase 2, a revision counter and a soft delete), `entry_revision`,
   `source_map` (empty until phase 2) and `waiting`.
5. **A new kind is a question.** `activity_log` with a kind the owner has not got (by name or
   alias, archived ones included) stores nothing: it opens one question in `waiting` holding the
   entry's draft and the proposed kind («Новый вид: «приседания», раз? Записать 20?», options
   create or not) and answers `asked`. The first answer, from the web or the chat, creates the kind
   and logs the entry once; «no» drops the draft; a later answer is `conflict`. A kind the owner
   asks for in so many words is created by `activity_kind_upsert`.
6. **Days and weeks.** A day is the core's logical day (`day_start`). A week is the ISO 8601 week,
   Monday to Sunday, of the day asked. A day with no entry of a kind is 0, never unknown (the
   owner's rule of 2026-12-01). A `sum` kind adds the day's entries; a `max` kind takes the best
   one, and its week the best day. The state of a goal is the program's: `over` above a maximum,
   `under` below a minimum, else `met`; `remaining` is what is left to the minimum.
7. **Duplicates.** An entry of the same kind and amount within the hour of another is refused as
   `duplicate` unless `force` (the owner says it is another one), as nutrition does.
8. **What the tab shows** (`views/web.json`): one `stat` per goal in force (today's value, or the
   week's for a weekly goal), "Waiting for you", the day's entries, the ISO week as a matrix of days by
   kind with the week's totals, and 30 days per kind as a series. The two tables have a column
   for each active kind and for each kind with an entry in the shown period (the owner,
   2026-12-01): a kind is active while it has an entry in the last 30 days, a goal in force, or is
   new without entries; the kind's `shown` (migration 0004, Settings and `activity_kind_upsert`)
   overrides it with `always` or `never`; an archived kind is never active. So the years-old kinds
   of a watch's history import are not columns of this week, yet a past week shows them. The
   evening summary's block is
   `activity_day`, each goal against the day and the day's entries. `activity_goals` answers C12
   `GoalState` of ADR-0143 for the goal nudges, and the manifest declares it as `[goals]` (C12
   0.1.3): the core's goal nudges are the only reminders about a goal (the owner's answer 5).
   Each item is `kind:<id>:<period>`, its label the kind's name, `pace` false for a kind marked
   one go. C12 holds at most 64 items and kinds have no limit, so past 64 goals the ones still
   `under` are kept first, in the owner's order (ADR-0143 phase 4 amendment).
9. **Kinds and goals in Settings → Plugins.** The kinds and goals form lives on the plugin's page
   in Settings → Plugins, never on the tab (ADR-0130 section 10, the owner's remark 9). C12 0.1.4
   (additive) adds the view kind `settings` (`views/settings.json`): the host lists it in
   `PluginEntry.tabs`, paseka-api serves it as `GET /api/plugins/<name>/view/settings`, and the web
   client draws it on that page under the plugin's typed settings, and puts the tab's gear when
   it exists. Its component is a `catalogue` of `activity_kinds`: each kind with its unit, how a
   day adds up and its daily and weekly goal, edited in place through `activity_kind_upsert`;
   a search for a name the owner has not got answers it as a new kind to fill in, so the owner's
   own «Сохранить» is the confirmation. The client's `catalogue` takes a field's label and its
   choices from an entry's `labels` and `choices` objects when the plugin gives them, in the
   asked language. A `stat` component without `metric` whose answer has an array `stats`
   (items `{id, title, stat}`) shows one stat per item: the goals are the owner's data, so the
   view cannot name them (C12 0.1.4, the description of `Component.metric`).
10. **Privacy.** Entries, words and kinds never leave the install: the feedback's outward
   projection keeps no tool argument and names an MCP tool only `mcp` (ADR-0127).

## Phase-1 limits

- Sources (`garmin` first) and the question of a manual entry against a device's are phase 2
  (ADR-0141 section 4, the owner's answers 3, 4 and 6). The store has `source_ref` and
  `source_map` already; `origin` takes only `chat` and `web` now.

## Phase 2: sources (garmin)

ADR-0141 section 4 and the owner's answer 3, on the side of `activity`; the source plugin itself
is the garmin record, ADR-0151. Nothing of a device is compiled into this crate: it reads a source only
through that plugin's declared read tools, relayed by the host.

11. **The manifest** declares `[[uses]] plugin = "garmin"`, `version = "^0.1"`, the read tools
    `garmin_day` and `garmin_activities_day`, the event `garmin.day_synced`, `required = false`,
    and `[[on]] garmin.day_synced` → `activity_source_sync`, a `write` tool with no face (the
    host only). The program answers a run's `Call` lines through a relay (`Relay`); a request
    that may not call reads no source.
12. **A sync** reads the event's day through both tools and makes one record of the day's steps
    (`garmin:steps:<day>`) and one per activity (`garmin:activity:<id>`). Each becomes an entry
    with `origin = source:garmin` and that `source_ref` (unique in the store); a re-sync updates
    it in place, with a revision only when the amount changed, and never adds a second one. An
    entry the owner deleted is never brought back. The event's id is kept: a second delivery is
    answered `repeated`. A source that is off, not installed or of another version answers
    `unavailable`: nothing is imported and the run succeeds (unknown, not zero); any other failure
    is a refusal, so the host delivers the event again.
13. **A device type is a question.** A type with no `source_map` row (the day's steps are the type
    `steps`) is one question per type on "Waiting for you": one of the owner's kinds (for steps, those
    counted in steps or times), a new kind named from the type (created only by this answer), or
    "don't record". The records of the type wait in `source_pending` and are imported by the
    answer, which is kept in `source_map`.
14. **The amount** follows the kind's unit, exactly in thousandths: `steps` the steps, `km` the
    metres (a thousandth of a km is a metre), `m` the metres, `min` the seconds rounded to a
    thousandth of a minute, `count` one workout (the steps for the day's steps), a free unit one
    workout (nothing for the day's steps). A record without the figure the unit needs is not an
    entry. A kind that takes the day's steps does not add an activity's steps again.
15. **A manual entry and a device's** of one kind and day may describe the same thing: the program
    opens one question per kind and day (keep both, keep the watch's, keep mine) and does not
    guess. Until the answer the owner's entry counts and the device's is **held**: kept, shown in
    no total. «Keep both» releases it; «keep the watch's» releases it and deletes the owner's
    entries of that kind and day with a revision; «keep mine» deletes the device's and remembers
    their ids, so a re-sync does not bring them back. After the answer, later device entries of
    that kind and day follow it («keep mine» skips them, the others count). A device entry is
    never a duplicate of the owner's within the hour: it is this question.
16. **A device title is data.** The activity's title is kept in `title` and shown; the entry's
    words are neutral («Garmin: бег»), and no kind, question or instruction comes from a title.
    Entries answer `source` (`garmin`) and their `detail` names it, so the tab labels them.
17. **The store** gains `0002-sources.sql`: `entry.held`, `entry.title`, a unique `source_ref`,
    `waiting.about_ref`, and the tables `source_pending`, `source_skip` and `source_event`. The
    event `activity.day_changed {day}` says that a source's entries of a day changed. ADR-0177
    section 1 removes this event: activity emits no own events.

## Consequences

- Every number about the owner's activity is computed by this program; the agent and the clients
  only show it.
- A schema change is a new migration file and a test, never an edit of an old one.
- Another plugin may ship `views/settings.json` for a form of its own data in its settings page.
