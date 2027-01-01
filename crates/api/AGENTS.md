# AGENTS.md — `paseka-api`

The one HTTP backend of the owner's clients (ADR-0126 section 5, ADR-0130): the embedded web
dashboard, its one-time login links and sessions, the core settings it shows, and each enabled
plugin's views and `client` tools, the connectors' live state (`GET /api/connectors`) and an
OAuth connector's consent (`POST /api/connectors/<name>/authorize`, `GET
/api/connectors/<name>/callback`) passed through the plugin host's client socket
(`plugins.socket`, `ClientRequest` / `ClientResponse` of `paseka_contracts::plugin_client`).

Read the root `AGENTS.md` first. Rules specific to this crate:

- **It computes nothing a plugin computes.** No sums, averages, targets, days or states of a
  plugin's domain, here or in the client. A host answer `ok` goes to the client unchanged but for the goals' added fields; a
  refusal goes with its code and message and the status of ADR-0130 section 4. The client
  replaces `$day` and `$today`; this daemon substitutes no argument and caches no answer.
- **Sessions** (ADR-0130 section 3): a login token lives ten minutes and works once (the
  removal of its file decides); only sha256 names of tokens are stored, under the state
  directory, mode 0700/0600. Every `/api/` request but `login` needs a live session, every
  request a known `Host`, every change `application/json` and, with an `Origin`, a known one.
  A consent callback without the session cookie, which a `SameSite=Strict` cookie never brings
  on the consent page's cross-site redirect, gets one page that reloads it from this origin
  with only its `state`, `code` and `error` (`paseka_bounced=1`); the host gets the session's sha256 id, never the token.
  Never log a token, a cookie, a request body or a host answer.
- **The web client** lives in `crates/dashboard/src/web/`, embedded deflated (ADR-0196): vanilla JS and
  CSS, no build step, no npm, no CDN, no web font, no inline script or style (the CSP is
  `default-src 'self'`). One renderer per C12 component in `views.js`, registered as
  `RENDERERS.<type> = `; `assets::tests` checks that every component type has one. A plugin's page
  is drawn only from its view spec: never a page written for one plugin. `stat` shows unknown
  (`null`) as a dash, never as 0, and no state line for state `unknown`. A `matrix` cell is green or red only by
  the goal state the plugin gives beside it (a row's `states`, the answer's `sums_states`): `met` green,
  `over` and `under` red, no state plain, and no red for `under` of today or of a period holding today. Its
  footer lines are the plugin's `sums` and `averages` with their `<line>_states`; when the plugin left a
  running today out of them (`totals_without_today`, asked by the view's `exclude_today`) they read "Total
  without today" and "Average without today", and the averages, of finished days, are red when `under`.
  An average's title names its days (`averages_days`) and the goal it was judged against
  (`averages_goals`); the client computes no total and judges no goal itself. A sum that lacks some of its
  parts is marked only when the plugin says so: `matrix` draws the metrics a row names in `partial` and the answer in
  `sums_partial` as `≥` with a line under the table saying what that means, and `stat` says it with the stat's `note`. A day of the table is
  a button that makes it the page's day. The look is one, dark: `base.css` alone, its
  colours only the tokens of its `:root`, each text colour at least 4.5:1 on the surfaces it is used on; a long
  word wraps by the one rule of `.main`, so no page scrolls sideways. The
  sections are on top: Today, Goals, People, Me (`#/people/owner`), Agents, Plugins (`#/functions`), Settings; the calendar is linked from Today, a
  plugin's page from its tile on Plugins, which has the plugin's first layer of today from `/api/days` and
  names no plugin. Each page of Settings is `settingsPage` with its body. Strings are in `i18n.js`, Russian and English.
  The warning of the prompt editor is the owner's text, verbatim. Nothing names a tariff, a
  price or a payment.
- **Today and the calendar** (ADR-0187): `GET /api/days?from=&to=` asks the host's `days` (every enabled plugin's
  `[days]` tool, C12 `Days`) and passes its answer unchanged. Today's tiles, the week matrix, the month grid and the
  day page (`calendar.js`) read only that answer: a cell is coloured only by the plugin's `DayState` (`met`
  green, `missed` amber, `no_data` grey, `open` plain), in the matrix and the grid today and later days never, in
  Today's tiles today only green: a running day is never shown as missed. A tile's bar is the value against the
  goal's lower bound, else the upper one, never a judgement; the totals are the plugin's
  `DayTotal`. Today's matrix is `weekMatrix` over the rolling seven days, whatever `paseka.week` says.
  The client computes dates only: the week is the 7 days ending on its day by default, or the calendar
  week from Monday or Sunday by the browser's setting `paseka.week`; a month grid is whole weeks, at most 42 days.
  The agents' board is the section Agents (`#/agents`), not Today: `agentColumns` puts every card of the answer
  in one of three columns, a column it does not know among the waiting, and a card asks the owner by its
  `owner_question` (or the wait cause `owner`), in progress as well as waiting; Home's `next` is folded under them.
- **The goals** (ADR-0189 section 3): `/api/goals` passes the host's `aims_heads`, `aim_get`, `aim_state` and `aim_edit`
  through whole; the routes and bodies are in ADR-0130 section 4. It adds only `at_local` of the journal's entries and
  `people_now`, who the raw ids of `people` are now (`src/goals.rs`). A change's cause is always the actor `owner`, never
  taken from the body; the host checks values, unknown ids and changes that change nothing.
  The page Goals (`#/goals`, `renderGoals`) reads one list per live state and the closed states only behind the switch;
  after each change, accepted, refused or without an answer, it reads the goal again and shows that, never the value
  it sent. A goal's texts go in as text, and only an `https` address is a link. A goal that keeps ids without
  `people_now` says that its people are not known now, never that there are none.
- **The people** (ADR-0130 section 4): with `garden.socket` set, `src/people.rs` asks the garden's C7 `people`, `person`,
  `person_facts` and `person_important` for `GET /api/people`, `GET /api/people/<id>`, `GET /api/people/<id>/facts` and
  `POST /api/people/<id>/important`. An answer is checked against C7 and goes on whole, with only the wall times and
  each attribute's `topic` added, a refusal with C7's code; a garden that is off, refuses or does not answer is never an
  empty list. The one table of topics is `src/topics.rs`.
  The pages People (`#/people`) and a person's card (`#/people/<id>`) are `people.js`, which gets from `app.js` what the
  pages share; their behaviour is in ADR-0130 section 5. They show the mark only as the garden last said it, an
  `unconfirmed` attribute's value and `others` only in its own fold, a refusal never as an empty list or card, every
  text as text and only an `https` source as a link. The card with `owner` is the section Me: its values by `topic`, no goals.
- **Who an id or a name is** comes only from the garden, never from a guess here: `who::Garden` asks C7 `people_now` and
  `people_named` for a whole answer at once, all its calls within `who::WAIT`. Goals and day summaries stay whole
  without it and say so in `people_refusal`; `GET /api/people/<id>/goals` answers its refusal.
- **Wall times** (ADR-0130 section 4): `times::with_local` is the one way to put a wall time beside the Unix times a page
  shows, and the one rule of its name. The hive's views build their fields by hand under the same names.
- **The hive** (ADR-0130 section 8, ADR-0145): with `hive_mcp.hive_command` and `hive_mcp.hive_config`
  set, `src/board/reader.rs` reads the hive only through its long-lived reader `<hive_command> reader`
  (argv, never a shell, cleared environment, `HIVE_CONFIG`), asked over its
  stdin and stdout (one JSON line each way, matched by `id`, several at once), and only reads:
  never a create, steer or cancel. It is started by the first request and stopped after 10 minutes
  without one (`QUIET`), which is no failure. While the reader cannot start or ended without an answer, the
  CLI serves for 60 s (`board --json`; `inspect <id> --json --no-github` and `file <id> REPORT.md`,
  one card at a time); a reader silent for 20 s is stopped and the next read starts another, until a second
  one in a row is as silent, after which the CLI serves too. The board is read at most once per
  15 s, in the background once a snapshot exists: `/api/home` and `/api/board` always answer from
  the snapshot (`refreshing`, `age_s`, `updated_local`, Home's `board_refreshing`), and `warm`
  reads the first one at start, by the CLI, so that no reader runs until somebody looks. A card opens read only (`GET /api/board/card/<id>`,
  `#/board/<id>`): the reader's dashboard view of `inspect` and the card's REPORT.md, cards in
  parallel, not cached, the answer built field by field in `board::card_view` (no prompt, pid,
  unit, path or token count). The hive places each card; this crate only splits two of its
  columns into five and writes every time as the install's wall time. `start_latency` of `/api/board` is the
  hive's figures of the last day's head starts (`hive-py/AGENTS.md`, Start latency), absent without any.
- **The core's prompts** (ADR-0138): with `engine.c6_socket` set, `src/engine.rs` asks the
  engine's C6 `core_prompts`, `core_prompt`, `core_prompt_set`, `core_prompt_restore` and
  `core_prompt_decide`; the engine keeps the store, this daemon checks each answer against C6 and adds
  only `at_local`. The owner's edits need no confirmation; the agent's proposals wait on Home
  (`prompt_proposals`) and are confirmed or rejected only here.
- **The day summary** (ADR-0188 section 7): `GET /api/days/<day>/summary` asks the engine's C6
  `day_summary` with `generate` true, so a past day without one has it written by the engine;
  this daemon checks the answer against C6 and adds only `generated_local` to its `summary` and `entity` to the
  people whose name the garden knows. Without `engine.c6_socket` it is `not_configured`, an engine without the method `unavailable`.
- **The day's meetings** (ADR-0194 section 3): `GET /api/days/<day>/meetings` passes the engine's C6
  `day_meetings` on unchanged; `answer_holds` checks what C6 says beyond its types, so a `connected`
  answer without its list is out of contract and never a day without meetings. At most
  `MAX_MEETING_READS` run at once, one more is `busy`. Today (`loadMeetings`) never waits for them, shares
  one request between its drawings, shows a refusal as a failure with "Try again", and puts titles and
  places in as text, never a link.
- **Models and subscriptions** (ADR-0130 sections 9 and 11): `src/models.rs` reads qb only over
  C4G (`qb.socket`) and C4 (qbd's `GET /v1/state` with `api.qbd_bearer_file`) and never switches
  or writes anything of qb: qb's config edit moves the comments between its `[[routes]]` items. The
  conversation's model is the engine's: C6 `status` of `engine.owner_session` (in force) and of
  `models::DEFAULT_PROBE`, a key with no session (the default), and its switch is C6 `set_route`
  with `global` on the owner session, the owner's `/model <alias> --global`. Its answers are built
  field by field from the contract types: names, models, efforts, states, shares and wall times,
  never a credential path, key, token, bearer or amount of money. `api.models_edit = false`
  refuses the switch before the engine is asked.
- **The engine's and the garden's sockets** share one transport, `src/unix_http.rs`: one request per connection, sent
  after the daemon's `SO_PEERCRED` uid is checked against this process's own, with a deadline and a bound of bytes.
- Dependencies are the ones ADR-0130 names: `paseka-contracts`, `serde_json`, `sha2`, `rustix`
  (`net`, for `SO_PEERCRED`, ADR-0138), `miniz_oxide` (deflate for gzip, ADR-0146),
  `paseka-dashboard` (the client's files, ADR-0196) and `paseka-civil` (wall times, ADR-0166). No HTTP
  framework, async runtime or TLS crate; a new one needs an ADR.
- **Round trips and transport** (ADR-0146): `GET /api/bootstrap` gives the session, settings and
  plugins at once, and the client asks a page's data beside it; `POST /api/plugins/<p>/calls`
  passes 1 to 32 calls to the host one by one, unchanged, within `BATCH_DEADLINE` together, and the client merges a view's
  identical calls into one batch. The embedded files go out as their stored deflate streams
  (`src/assets.rs`), inflated for a client without gzip, and are named in `index.html` with
  `?v=<assets::version>`, served `immutable` with that version and `no-cache` without it; JSON answers of 1 KiB or more go compressed to a client that takes gzip.
  Connections stay open (HTTP/1.1 keep-alive, 5 s idle, at most 100 requests) while fewer than
  six are being served.
- The client socket types of `plugin_client`: `host.rs` builds each request as a `ClientRequest` (a value of the
  wrong kind is refused `invalid` before the host is asked) and reads each answer as a
  `ClientResponse`, whose `result` stays a JSON value so it passes through unchanged.
- Check: as the root `AGENTS.md`, "Commands", says; `node --check` on the JS files.
