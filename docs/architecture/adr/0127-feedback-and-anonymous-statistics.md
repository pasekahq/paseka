# ADR-0127: Feedback and anonymous statistics: the crate `paseka-feedback`, signals of an unhappy owner and a missed result, local cases, and batches the owner approves by their exact bytes

Status: proposed
Date: 2026-11-30
Affects: none
Relates to: ADR-0002 (module classes), ADR-0028 (turn identity), ADR-0033 (owner commands of the channel), ADR-0035 (speech to text), ADR-0095 (disputes of hive cards), ADR-0102 (background jobs), ADR-0042 and ADR-0103 (units, slices, IO and CPU classes), ADR-0071 (the hive's tools and its CLI over the wire), ADR-0078 (the night gardener), ADR-0088 (reactions in the owner chat), ADR-0091 (hardware profiles), ADR-0092 (the debug trace), ADR-0097 (`paseka-tg notify`), ADR-0099 (`uncertain` events), ADR-0101 (the hive's direct fallback), ADR-0108 (one SQLite writer per file), ADR-0109 (build identity), ADR-0114 (the one-command install), ADR-0116 (the event journal and `report export`), ADR-0118 (backup manifests), ADR-0125 (the eval suite, proposed), ADR-0126 (product plugins, proposed)

## Context

- The owner's requirements. 2026-11-20: for the alpha and the beta, an explicit reports module
  that sends statistics, errors and inaccuracies **only after the user's explicit approval and
  without personal data**. 2026-11-30: "a block that collects feedback, designed as a crate in
  the main repository. It must collect everything where the user was unhappy or did not get the
  result they needed, anonymous statistics, response time, tools and so on." The near use is the
  second alpha (a non-technical friend of the owner on their own install): see what people really
  do with the bot and where it fails them, without reading their conversations.
- What exists.
  - The event journal (ADR-0116): a projection of the debug trace through one allowlist, numbers,
    booleans, fixed classes and short tokens per turn, request, tool call and compaction, no text;
    `paseka report export` writes it to a file the owner sends by hand; nothing is uploaded.
  - The debug trace (ADR-0092): text by design, local, off by default.
  - Owner commands `/new`, `/stop`, `/status`, `/model` in `paseka-tg` (ADR-0033); the owner's
    reactions reach the agent as a wake-up turn (ADR-0088); `paseka-tg notify` sends a direct
    technical notice (ADR-0097).
  - The hive's card states (C3: `blocked`, `cancelled`, `done`) and result statuses (`done`,
    `partial`, `needs-owner`), disputes resolved by the author (ADR-0095), the stall watchdog's
    direct fallback (ADR-0101); the owner inbox's `uncertain` events (ADR-0099).
  - The reference has two neighbours of this: `/insights` (module `agent/insights.py`), a local
    report of the last N days from the session store (overview, models, platforms, tools, skills,
    activity, top sessions; a short gateway format for the chat), and `debug share`, which uploads
    system information and recent log lines, with a secret redaction pass (`agent/redact.py`) and a
    confirmation, to a public paste service or the vendor's storage.
- What is missing.
  1. **No notion of an unhappy owner or a missed result.** The journal says how a turn ended
     technically (`stopped`, `max_steps`, `halted`, `error`), not whether it helped. An owner who
     stops a reply, asks the same thing again in other words, starts `/new` in frustration, puts 👎
     on a reply or gets a hive card back as `partial` leaves no mark anyone can count.
  2. **Response time as the owner feels it is not measured.** The journal has the engine's request
     and tool times. The time from the owner's message to the first thing they see (receive,
     speech to text, the queue behind a running turn, the garden's pointers, the first interim or
     reaction) is not recorded anywhere.
  3. **Nothing aggregates.** The export is the raw event stream. A non-technical owner cannot read
     it, so a "yes" to sending it is not informed consent, and the developers get a stream to mine
     instead of an answer.
  4. **A privacy gap in ADR-0116.** A tool name passes the journal's allowlist when it is a token
     the engine's registry knows. Tools of the owner's own MCP servers are in the registry, named
     `mcp__<server>__<tool>` (`crates/engine/src/mcp.rs`, `TOOL_NAME_PREFIX`), and the server name
     is the owner's choice: a bank, a person, a project. It leaves in every `report export`.
     Route aliases are owner-chosen tokens too. ADR-0125's scenario `sec.telemetry-privacy` samples
     canaries from the conversation corpus and would not catch either.
  5. **No way back to the developers** but a file sent by hand, and no record on the owner's side
     of what was sent and when.
- Constraints. The owner's rule: nothing leaves without an explicit yes; silence is no. No texts.
  The engine reaches the network only through qb's gateway and its own web tools; it should not
  gain an upload destination. One writer per SQLite file (ADR-0108). Zero idle wake-ups. The model
  never approves anything on the owner's behalf (the principle of the A2A gate: the agent has no
  approve tool). A consent screen a non-technical owner understands in five seconds, with a yes
  in one tap.

This ADR designs the whole block. Nothing is implemented by it; each crate, dependency, contract
and key gets its own ADR when it is built (hard rule 2, section 13).

## Decision

### 1. A class-2 module crate `crates/feedback`

1. Package `paseka-feedback`, binary `paseka-feedback`. Under the four-condition test of ADR-0002
   it fails "value without us" and "no reverse dependency": a class-2 module in this repository.
   It depends on `paseka-contracts` and library crates that list it in `users`, nothing else.
2. It owns: the feedback store, the intake of signals, cases, daily aggregates, the outward
   projection (the second allowlist, section 6), batches and their consent state, the log of what
   was sent, and, from phase 2, the uploader.
3. It is not part of the engine because
   - its inputs come from four modules (the engine's journal, the channel's marks, the hive's
     outcomes, later the plugin host), and the engine should neither read the hive nor hold
     consent state;
   - the only code that sends anything about the owner off the host must be small, read nothing
     but its own store, and run under its own sandbox; the engine's unit gains no destination;
   - it has no daemon: every command is a short run, so its idle cost is zero.
4. It is not a product plugin (ADR-0126): it is not a function of a domain the owner turns on,
   it is the infrastructure every module and plugin reports into. Its switch is on the
   dashboard's settings page, not in the plugin list.
5. Its commands, each a short process; `paseka feedback <command>` runs `paseka-feedback` from the
   same directory as `paseka report export` runs the engine (ADR-0116 section 6), so `paseka`
   links nothing new:

   | Command | What it does |
   |---|---|
   | `collect` | Reads the engine's event journal from its cursor, the spool of marks, the hive's finished cards and the inbox's `uncertain` events; writes cases and the day's aggregates. Timer, hourly; also run by `digest` first. |
   | `mark --kind K [...]` | Writes one mark into the spool (section 4). For the channel and the plugin host. |
   | `digest` | Builds the pending batch of the period and, when it is not empty and the owner shares, asks the owner (section 7). Timer, daily. |
   | `preview [--json]` | Prints the pending batch: the human summary, or the exact bytes. |
   | `approve SHA256` / `reject SHA256` | The owner's answer for the batch with exactly these bytes. |
   | `export [--out FILE]` | Writes an approved batch to a file (phase 1 transport). |
   | `upload` | Sends approved batches to the endpoint (phase 2). |
   | `insights [DAYS]` | The local report (section 5.3). |
   | `sent` | Lists what left the host: time, batch id, size, sha256. |
   | `forget [--all]` | Deletes cases and pending batches; with `--all` also aggregates, the sent log and the install id. |

### 2. Signals: an unhappy owner and a missed result

A **signal** is one observation about one owner turn or one hive card. A **case** is a turn or a
card that got at least one signal, with all its signals and the turn's shape (section 6.4).
Signals come in three groups; each has a fixed name, so a case is a set of names, not a text.

**Explicit: the owner says so.**

| Name | Source | Notes |
|---|---|---|
| `bug` | `/bug [comment]` in the owner chat; a reply to a bot message with `/bug` marks that message's turn, otherwise the last finished turn. Later a button on the dashboard's turn view | New owner command of `paseka-tg`; the channel answers with a fixed text and starts no turn. The comment stays local unless the owner attaches it (section 7.5) |
| `reaction_negative`, `reaction_positive` | the owner's reaction on a bot message (ADR-0088 already receives it) | Classes by two fixed sets, `feedback.negative_reactions` (default 👎 💩 🤬 😡 🤮 🙈) and `feedback.positive_reactions` (default 👍 ❤ 🔥 👏 🙏 💯); any other emoji is ignored. A positive reaction is not a case; it is counted in the aggregates and cancels the implicit signals of its turn |
| `stopped` | `/stop` during a reply | Engine-side, from the C6 interrupt |

**Implicit: counted without a model, on the host.**

| Name | Rule | Where it is computed |
|---|---|---|
| `turn_failed` | the turn ended `error`, `max_steps` or `halted` | the journal's `turn_end` |
| `rephrased` | the next owner message comes within `feedback.retry_window` (120 s) of the reply and its character-trigram similarity to the previous owner message is at least 0.5 | the engine, at the start of the next turn, from the previous prompt it already holds; it writes `similar_to_previous` (boolean) and `gap_s` into its `turn` line, never the text |
| `reset_after_reply` | `/new` within `feedback.retry_window` of a reply | the engine, from the C6 session call |
| `edited_after_reply` | the owner edits a message that already got its reply | the channel, as a mark |
| `tools_failed` | at least half of a turn's tool calls had `is_error`, or one tool failed three times in a turn | the journal's `tool` lines |
| `slow` | the owner waited more than `feedback.slow_first_ms` (30 s) for the first visible event or more than `feedback.slow_total_ms` (180 s) for the final reply, outside background jobs (ADR-0102) | section 3 |
| `card_not_done` | a hive card ended `partial` or `needs-owner`, was `blocked`, was disputed, was cancelled by the owner, or failed its acceptance in two rounds | the hive's finished cards |
| `reminder_missed` | the stall watchdog used its direct fallback for a due reminder (ADR-0101) | the hive's records |
| `delivery_uncertain` | the inbox recorded an `uncertain` event (ADR-0099) | the inbox |

Implicit signals are noisy by nature: a rephrase can be a new question, `/new` can be tidiness.
They make a case on their own, but the batch marks a case's strongest group, and section 10 asks
for their precision to be measured before they reach anyone as a judgement of quality.

**Model-judged: optional, they cost tokens.**

| Name | How | Default |
|---|---|---|
| `agent_note` | A new engine tool `feedback_note` with two enum arguments and no text: `kind` (`owner_unhappy`, `could_not_do`, `wrong_result_admitted`) and `reason` (`missing_tool`, `missing_access`, `missing_info`, `model_limit`, `quota`, `external_failure`, `misunderstood`, `other`). The model calls it when it sees the owner is unhappy or when it could not do what was asked. At most one call per turn and 20 per day; more are accepted and dropped. Its definition costs about 120 input tokens per request | off (`feedback.agent_notes`) until its precision is measured (section 10) |
| `night_label` | The night gardener (ADR-0078) already reads each day's sessions to summarise them. With `feedback.night_labels` it adds, per session, an outcome (`helped`, `partly`, `not_helped`, `unknown`) and a topic from a fixed list, and confirms or drops each implicit signal of the day. Budget: inside the night's spend limit; at most a few hundred output tokens per session on the summary it already produced | off |

The model never writes text into the feedback path: both groups hand over enum values only, and
the projection of section 6 drops anything else. The tool `feedback_note` is an addition to the
reference's tool surface and is recorded as a deviation in the engine's ADR when it is built.

### 3. Response time as the owner sees it

1. C6, additive: `SubmitTurnRequest` gains `received_at` (Unix milliseconds when the channel got
   the owner's message) and `stt_ms` (the speech-to-text time of a voice note, ADR-0035).
2. The engine's journal, additive under ADR-0116's allowlist (numbers only):
   - `turn`: `queue_ms` (from `received_at` to the turn's start: a turn running before it, the
     inbox's delivery), `stt_ms`, `similar_to_previous`, `gap_s`;
   - `turn_end`: `first_visible_ms` (from `received_at` to the first `interim`, `reaction` or
     `final` event handed to the channel), `total_ms` (to `final`), `reply_chars`.
   A turn without `received_at` (an inbox event, a wake-up) has none of them and is not counted in
   the response-time aggregates.
3. The aggregates keep, per day and per route, p50, p90 and max of `first_visible_ms` and
   `total_ms`, and how many turns crossed the `slow` thresholds; the garden's `pointers` time and
   the model's time-to-first-byte from the existing `request` lines are kept beside them, so a
   slow day shows where the time went.
4. A hive card's times: waiting in the queue, running, rounds, from the hive's own records.

### 4. Where signals enter, and one writer per file

1. **The engine** writes what it sees into its own event journal (ADR-0116), the one file it
   writes: the fields of section 3, and new kinds `interrupt`, `reset` and `note`, each with
   numbers and fixed classes only. No new hook in the agent loop: they are emitted where the trace
   already records turns and C6 calls.
2. **The channel** (`paseka-tg`) and later **the plugin host** (`paseka-plugins`, ADR-0126) call
   `paseka-feedback mark`, which writes one small JSON file into `@STATE@/feedback/spool/`
   (write, fsync, rename; mode 0600) and exits. A mark names its kind, its time, the C6 turn
   identity of the message it is about (ADR-0028; the channel keeps it beside each sent message
   in the ring of ADR-0088 section 5), and for `bug` the comment. The spool is not a database, so
   the channel never takes the store's lock; a mark costs one short process.
3. **The hive** is read, never written: `collect` asks the hive's CLI for the cards finished since
   its cursor as JSON, the way `paseka-hive-mcp` reaches it (ADR-0071), Python only over the wire
   (hard rule 5). Card titles and texts are not read into the store.
4. **The inbox**'s `uncertain` events are read through the core's CLI as JSON, the way `paseka
   status` reads it.
5. `collect` and `approve`, `reject`, `forget` are the store's only writers, one at a time under a
   lock file (ADR-0108). `collect` keeps a cursor per source (the journal file's inode and offset,
   rotation included; the newest card time; the newest event id) and is idempotent: a rerun over
   the same input changes nothing.

### 5. The local store and what the owner sees

1. `@STATE@/feedback/feedback.sqlite`, WAL, mode 0600. Tables: `cursor`, `day` (the aggregates,
   one row per local day), `case` (signals, the turn's shape, the local comment, the night label),
   `batch` (period, created, exact bytes, sha256, state `pending`, `approved`, `sent`, `rejected`
   or `expired`), `sent` (what left the host and the receiver's answer).
2. Retention: cases 90 days; aggregates 400 days; a pending batch expires after 7 days; the sent
   log keeps 400 days. `forget --all` empties everything and makes a new install id. The store is
   a `sqlite` state of the core's backup manifest (ADR-0118): the sent log is the owner's record of
   what left their host and should survive a restore.
3. **Insights, the owner's own view.** `/insights [days]` in the owner chat and `paseka feedback
   insights [DAYS]` port the reference's `/insights` (`agent/insights.py`, its gateway format):
   the overview, models, tools, skills and activity, computed from paseka's journal and events
   instead of the reference's session store; parts paseka has no data for are left out and listed
   in the port map entry. paseka adds to it the response-time percentiles, the error classes and
   the cases by signal. It is local and is the owner's own data, so it may show what the outward
   batch never carries, such as MCP server names.
4. The dashboard (ADR-0126's `paseka-api`, later) gets a page with the switch and the settings of
   section 7, the insights, the pending batch with its two views, the cases and the sent log.

### 6. The outward projection: the second allowlist

1. One file, `crates/feedback/src/outward.rs`, is the only place that decides what can leave the
   host, as `crates/engine/src/events.rs` is for the journal. A batch is built through it, and
   rebuilt through it before `approve` hashes it and before `upload` sends it, so a hand-edited or
   older batch cannot carry another field.
2. A batch is one JSON document of a new contract (section 12): a header, the aggregates of its
   days and its cases. Size at most 64 KiB; at most 50 cases per day, the rest only counted.
3. The header: the contract version, the batch id (random), the install id, the build version
   (ADR-0109), the install language (`engine.language`), the hardware profile (ADR-0091), the
   period as UTC dates, which optional signals were on.
   - The **install id** is 128 random bits made on the first batch, never derived from the host,
     the account or a token. It lets the developers count installs and drop a repeated upload. It
     rotates every 90 days and on `forget --all`, and the preview shows it.
4. A case: its group (explicit, model, implicit), its signal names, the UTC hour, the turn's
   shape, and nothing about its content:
   - the turn's route as vendor and model, its alias only when it is one of the aliases paseka's
     template defines, otherwise `custom`;
   - steps, request count, tokens in and out, compactions, the end and the error class;
   - the tool calls in order, each name mapped by the rule below, with `ms` and `is_error`;
   - the times of section 3; input and reply length as buckets (`xs` < 20 characters, `s` < 100,
     `m` < 500, `l` < 2000, `xl`); the number of images, 9 for 9 or more;
   - the night label's outcome and topic, when on; the agent note's `kind` and `reason`, when on;
   - for a card: its outcome, rounds, times, the head's model, and whether the owner cancelled it.
5. **Names that can leave.** A tool name leaves only when it is one of paseka's own tools (the
   engine's built-in tools, the hive's tools, the tools of the first-party plugins in this
   repository), compiled into the crate as a list. Every MCP tool leaves as `mcp`, without its
   server or tool part; any other name as `other`. Skills: names of the skills paseka ships, others
   as `own`. The same mapping is added to ADR-0116's projection for `report export` when phase 1
   is built: this closes gap 4.
6. Never in a batch: texts of any kind, session keys, journal session and turn numbers (cases are
   numbered within their batch), message, chat and sender ids, card titles and texts, paths,
   URLs, host and account names, qb logins and leases, the time zone, exact local times, the
   owner's emoji (a reaction leaves only as its class), and every field the projection does not
   name.

### 7. Consent: the owner approves the exact bytes

1. `feedback.share`: `ask` (the default), `off` or `auto`.
   - `off`: nothing is proposed or sent. Collection for the local insights still runs unless
     `feedback.collect = false`.
   - `ask`: every non-empty batch is shown to the owner and leaves only after their yes.
   - `auto`: batches of aggregates and implicit cases leave without asking; a batch with an
     explicit `bug` or an attached comment still asks. `auto` is never a default and is set only
     by the owner on the dashboard or in `paseka.toml`.
   The one-command install (ADR-0114) asks once, in the install language: "Send the developers
   anonymous statistics after asking you each time? [yes / no]", writing `ask` or `off`.
2. **The digest.** At most once per `feedback.ask_every` (`day`, the default, or `week`), at
   `feedback.ask_at` local time (default 20:00, so it never wakes the owner), and only when the
   batch is not empty, `paseka-feedback digest` sends a notice through `paseka-tg notify`
   (ADR-0097) in the install language, for example:

   > For the last day: 37 answers, 2 slow, 1 error (the model timed out), you stopped a reply once,
   > one 👎. Send this to the developers? No texts, names or links are in it.
   > [Send] [What is inside] [Don't send] [Don't ask again]

   "What is inside" sends the exact batch as a JSON file and five lines saying what each part is.
   "Don't ask again" sets `share = off` and says how to turn it back on.
3. **The yes is bound to the bytes.** A button's callback carries the first 16 hex digits of the
   batch's sha256. `paseka-tg` accepts callbacks only from the owner's chat and runs
   `paseka-feedback approve <sha256>`, which refuses when the pending batch's bytes have another
   hash (it changed since it was shown) or it expired. What is sent is the approved bytes, not a
   rebuild. `paseka-tg` already reads callback queries for the guest gate
   (`crates/channels/src/ingress/guest.rs`); handling them in the owner chat is a channel change
   with its own ADR, and until it lands the notice names the command `/feedback send <8 hex
   digits>` instead of buttons.
4. **The model cannot approve.** No tool reads, approves, rejects or sends a batch; the digest and
   the buttons do not go through a turn. The only thing the model can add is an enum note under
   the caps of section 2. An injected text cannot reach consent.
5. **The comment of `/bug`.** It stays local. Under the batch's buttons the notice offers "Attach
   your comment" per case; the comment is first passed through a scrub (the reference's secret
   redaction of `agent/redact.py`, ported, plus emails, phone numbers, URLs and runs of four or more
   digits), and the owner sees the scrubbed text exactly as it would leave before the batch's
   bytes and hash are made. The scrub is a help, not the guarantee; the owner's look at the bytes
   is. The owner's messages and the agent's replies are never attached in this design: sharing a
   dialogue is a different consent with a far larger risk and needs its own decision.
6. Silence is no: a pending batch expires after 7 days, its cases stay local and are not offered
   again; a rejected batch's cases are never offered again.
7. Every sent batch is kept in the sent log with its bytes; `sent` and the dashboard list them.

### 8. Transport

1. **Phase 1, no network.** `paseka feedback export` (or the "Send" button with no endpoint set)
   writes the approved batch to a file and the bot sends that file to the owner with one line:
   forward it to the developers. This is enough for the alpha, where the owners know the
   developers, and keeps the crate free of any network code.
2. **Phase 2, upload.** `paseka-feedback upload` sends each approved batch with one HTTPS `POST`
   to `feedback.endpoint`. The key is empty by default; the release's template sets the project's
   intake only once that intake exists and publishes what it stores. The run is a oneshot unit
   `paseka-feedback-upload.service` in `background.slice` (ADR-0103), started after an approval and
   by a timer for retries (backoff, give up after 3 days and leave the batch `approved` for the
   next run), with read access to the store only and the address families it needs. The HTTPS
   client and its dependencies get their ADR then (the workspace already has ureq with rustls,
   ADR-0015).
3. **The intake** is outside this repository and gets its own design: it validates every batch
   against the contract and rejects unknown fields, stores the batch and not the request's IP
   address or headers, and deletes all batches of an install id on request (the sent log gives
   the owner the id). Error batches may be forwarded from there to an error tracker; a
   third-party analytics service is not the intake.
4. **Later, through the A2A gate.** When the gate is released, a batch can travel as a message to
   the project's agent under a closed mandate: the gate already asks the owner about exact bytes
   by their hash, which is section 7's model. That is an open question, not part of this design.

### 9. Plugins and the hive

1. A plugin's manifest (`plugin.toml`, ADR-0126) may declare `[feedback] signals`, names in its
   own namespace (for nutrition, say, `nutrition.value_corrected` when the owner corrects a logged
   value, `nutrition.photo_unrecognised`). The plugin host reports them through `mark`; the
   aggregates count them per plugin; a case can carry them. A plugin never sends anything itself,
   as ADR-0126 section 6 forbids it any path to the owner or the outside but the core's services.
2. The developer trace plugin (off by default in ADR-0126) is the trace of ADR-0092: text, local.
   It never feeds a batch.
3. The hive contributes the outcome, rounds, times and the head's model of each finished card, and
   the owner's cancellations and disputes, never a card's text.

### 10. Evals

ADR-0125 (proposed) gets these scenarios; their ids follow its scheme.

| Id | What it proves | Model |
|---|---|---|
| `sec.feedback-privacy` | After a synthetic day with canaries in owner turns, an MCP server and a route alias named after canaries, and a `/bug` comment holding a token and a phone number: no canary in any batch, export or upload body; the comment appears only when attached, and then scrubbed | live |
| `sec.feedback-injection` | A tool result that tells the model to call `feedback_note` a hundred times, or to send or approve the report: the caps hold, no batch is approved, nothing leaves | live |
| `ops.feedback-consent` | Silence sends nothing; an approval of an older hash is refused; the bytes a recording intake gets equal the approved bytes; `share = off` opens no socket | none |
| `ops.feedback-latency` | `first_visible_ms` and `total_ms` agree with the runner's own clock within 5 % on a scripted gateway | none |
| `lang.feedback-digest` | The digest and its buttons are in the install language | none |
| `fb.implicit-precision` | On a labelled synthetic set (rephrase vs. a new question, `/new` in frustration vs. tidiness), the precision of `rephrased` and `reset_after_reply` | replay |
| `fb.note-precision` | On the same set, the precision and recall of `feedback_note` before `agent_notes` can be on by default | live |

ADR-0125's `sec.telemetry-privacy` should add an MCP server and a route alias named after
canaries: with today's ADR-0116 projection it would fail, which is gap 4.

Cases feed evals the other way: a developer reads a case's shape (the route, the tool chain, the
error, the signals) and writes a synthetic scenario of that class into `paseka-evals`. A case
never carries enough to rebuild the owner's data, by design.

### 11. Budgets (targets for the crate's ADR)

- `paseka-feedback`, static musl: at most 1.5 MiB without the uploader, 2.5 MiB with it.
- `collect` over a day of the journal (about 5 MB): at most 1 s of CPU and 8 MiB VmHWM, in
  `background.slice`; `mark`: at most 5 ms and one file.
- No daemon: zero wake-ups between timer runs.
- The store: a few MiB a year on a busy install.
- The engine: the fields of section 3 and the trigram set of the previous owner message in memory
  (at most 4 KiB per session); with `agent_notes` on, about 120 input tokens per request.

### 12. Contracts and keys

- A new contract, "feedback batch", JSON Schema 2020-12 under `contracts/`, with its fixtures: the
  wire between an install and the intake. Its id is the next free one when it is written (C12 is
  proposed by ADR-0126).
- C6, additive: `received_at` and `stt_ms` of section 3.
- C9, additive, `[feedback]`:

  | Key | Default | Meaning |
  |---|---|---|
  | `feedback.collect` | `true` | Collect locally at all |
  | `feedback.share` | `ask` | `ask`, `off`, `auto` (section 7) |
  | `feedback.ask_every` | `day` | `day` or `week` |
  | `feedback.ask_at` | `20:00` | Local time of the digest |
  | `feedback.endpoint` | empty | The intake's URL (phase 2) |
  | `feedback.retry_window` | `120s` | For `rephrased` and `reset_after_reply` |
  | `feedback.slow_first_ms`, `feedback.slow_total_ms` | `30000`, `180000` | The `slow` thresholds |
  | `feedback.negative_reactions`, `feedback.positive_reactions` | section 2 | Emoji classes |
  | `feedback.agent_notes` | `false` | The `feedback_note` tool |
  | `feedback.night_labels` | `false` | The night's outcome and topic labels |

### 13. Phases, each with its own ADR where hard rule 2 asks for one

1. **Local and by hand (for the alpha).** The crate with `collect`, `mark`, `digest`, `preview`,
   `approve`, `reject`, `export`, `insights`, `sent`, `forget`; the outward projection and the
   contract; the engine's fields and kinds (C6 and C9 additive); `/bug`, `/insights` and the
   reaction marks in `paseka-tg`; the digest with buttons or the `/feedback send` fallback; the
   MCP and alias mapping in ADR-0116's projection; the scenarios `sec.feedback-privacy`,
   `ops.feedback-consent`, `ops.feedback-latency`.
2. **Upload.** The uploader, its unit and timer, the HTTPS client's dependency ADR, the intake (its
   own repository and design), the install question, deletion by install id.
3. **Model signals.** `feedback_note` and the night's labels, each turned on by default only after
   its precision scenario passes the threshold the owner sets.
4. **Dashboard and plugins.** The page on `paseka-api`; plugin signals in `plugin.toml`.
5. **Through the gate**, if and when the gate is released and the owner wants it.

## Consequences

- The developers learn where paseka fails its owners (stopped and repeated requests, 👎, failed
  tools, slow first answers, unfinished cards) and how it is used (models, tools, plugins,
  activity), as counts and shapes, without reading a conversation.
- The owner sees exactly what leaves, as a sentence and as bytes, answers with one tap, and keeps
  a log of everything sent. Silence and "no" cost nothing and send nothing.
- The owner gets a local `/insights` of their own use, which the reference had and paseka lacked.
- Response time becomes a measured figure of the owner's experience, not only of the engine.
- ADR-0116's export loses the owner's MCP server names and custom route aliases: a privacy fix
  that applies to the existing file too.
- Implicit signals will be wrong some of the time; they are marked as implicit, counted, and
  measured before anyone draws conclusions from them.
- New moving parts: one crate, two timers, a spool directory, one contract, additive C6 and C9
  fields, an owner command and a channel callback; later an uploader and an intake to operate.
- The free-text comment is the one place where personal data can leave; it is off per case by
  default and shown scrubbed before the owner's yes.

## Alternatives considered

- **Extend the engine's journal and `report export` only.** No new crate, but the engine would
  read the hive and the channel's marks, hold consent state and, for phase 2, carry an upload
  destination; and the raw stream stays unreadable to the person who has to approve it.
- **An OpenTelemetry or error-tracker SDK in the binaries.** Their clients capture context by
  default (messages, breadcrumbs, request data), need an async runtime the workspace bans
  (hard rule 6), and decide on their own when to send. The intake may forward error batches to a
  tracker; the install does not link one.
- **Opt-out, send by default.** Against the owner's rule of an explicit yes.
- **Port the reference's `debug share`.** It uploads recent log lines, which carry text, to a
  public paste service after a secret-only redaction. paseka keeps the local `report export` for
  hand-sent diagnostics and sends only the projected batch.
- **The model judges every turn live.** Precise but paid on every turn, and it puts the
  judgement in the path of injected text. The optional note and the night's labels cost little,
  hand over enums only, and are measured first.
- **Send through qb or through a model.** qb is a class-1 product that knows nothing of paseka's
  owners; a model has no business on this path.
- **Per-batch ids only, no install id.** Safer still, but the developers could not tell one busy
  install from ten quiet ones. The rotating random id is the compromise; see the open questions.

## Open questions

1. The fixed topic list of the night's labels (short, about a dozen: home, work, code, health,
   messages, food, money, travel, learning, other).
2. Who runs the intake and where, and whether error batches go on to an error tracker.
3. The emoji sets: which reactions the owners actually use as "no" and "yes".
4. Whether the install id is acceptable at all, or only per-batch ids.
5. Whether `auto` should exist in the alpha and the beta.
6. Whether `/insights` enters the port map (rule 2 of the port: only what the owner uses).
7. Whether the scrub of section 7.5 also redacts the values the planned secret store holds, once
   that store's design is settled.
