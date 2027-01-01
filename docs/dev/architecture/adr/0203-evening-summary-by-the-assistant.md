# ADR-0203: The evening summary written by the assistant, and the plans that reach the morning

Status: accepted
Date: 2026-12-28
Affects: crates/core, crates/dashboard, crates/plugin-nutrition, crates/plugin-finances, crates/plugin-activity, plugins/nutrition, plugins/finances, plugins/activity, contract:C12, contract:C1
Amends: ADR-0139 (sections 3 and 4: a second style of the one summary), ADR-0143 ("Core goals in the
  channel", item 8: the morning summary carries the day's plans)
Relates to: ADR-0177 (sections 1 and 14, the evening schedule and its `notify`), ADR-0195 (the core
  skill `daily-briefings`), issues #1418 and #992

## Context

The evening summary of ADR-0139 is the plugins' lines retold in order, and its policy forbids any
other topic. The assistant has the day's conversation, the goals, the calendar and the hive's cards,
and may use none of them, so the message says nothing of what moved or what is stuck. It also tells
silence as a fact: a day without a logged meal reads `energy 0 kcal`, one without a logged expense
`Expenses: 0 EUR`. The assistant cannot tell that from a real zero, so it cannot ask either.

## Decision

### 1. One summary, two styles

The core setting `summary_style` (enum, Settings → General, block Time) says who writes the evening
summary:

- `brief`, the default: ADR-0139 as it was. Its event's payload and its policy are unchanged.
- `assistant`: the assistant writes it from the day.

The time stays `summary_time`, and there is one event a day in both styles, with the same id. The
default is `brief` for a new and for an existing install: the new style reads more of the user's day,
asks questions and costs a longer turn, so nobody gets it by an update. The user is told of the
choice where they set the time. A later release may change the default for new installs only.

### 2. The event of style `assistant`

The payload gains `style` (`assistant`), `from`, the UTC time at which the logical day began, `goals`,
the core's live goals and those done since `from`, a line each with the day's newest journal entry (the
engine gives `<goals-live>` to an owner turn only, never to an event's), and in each block `no_records`
(section 3). It is published without a block too, since the day is more than
the plugins; `brief` still sends nothing then. The kind stays `evening_summary`, so C1 changes only
in the description. The policy is chosen by the payload's `style`, not by the setting at delivery.

### 3. A missing record is not a zero

C12 `NotifyPayload` gains the optional `no_records`: the names of the numbers in `text` that no record
stands behind. Empty means that every number has a record, so a zero is real; absent means that the
plugin does not tell the two apart, and the assistant then states no zero as a fact. Nutrition names
energy and protein on a day without a logged item, finances the expenses on a day without an expense,
activity each goal (or the steps) without an entry in its period. The line's `text` stays as it was,
for `brief` and for an older host. The host passes `no_records` on only in the style `assistant`.

### 4. What the assistant does

The policy, not code, holds the behaviour: look at the conversation since `from` with the day's
earlier sessions, the goals, the calendar and the hive, skipping what is missing; write one short
message of what moved, what is stuck and the numbers worth a word; then ask, in the same message,
about food and money when nothing is logged and that plugin is on, and about the plans for tomorrow.
It never states an unlogged number, never stores a guess, does not repeat what was discussed or
declined, does not press about food or the body and leaves food out after a heavy topic. A goodnight
or a request for silence sends nothing. The tools it uses are those the assistant has in any turn;
the core gathers nothing but the goals for it, so an install without a calendar or a hive needs no switch.

### 5. The plans for tomorrow reach the morning

The answer to the last question needs a place that the morning reads on any install. The host keeps it:
the agent's tool `day_plan` stores one text per logical day (at most 2,000 characters, today to 31
days ahead) in the registry's `core_state`, and the morning summary (ADR-0143, item 8) of that day
carries it as `plan`. A plan is enough for that message, with no goal due, and passes the goals'
filters (nudges off, the pause, N, and at its time the quiet window): the user named it for that
morning and chose the time. It counts as no nudge. Decided over three hours late (the host was down),
it keeps to the quiet window and the last call as the goals do, and the day's plan is then not sent.
The policy sends it after an evening's goodnight; only a request for silence that covers the morning
withholds it.
`morning_summary_time` empty still sends nothing; the tool then answers `morning_summary_at` null,
and the assistant keeps the plan where that user's morning briefing reads it. The tool also reads a
plan, for a morning briefing the assistant assembles itself.

This is not the morning summary of issue #992: blocks of the plugins, the hive and the calendar and
the summary on demand stay there.

## Consequences

- An evening in the style `assistant` is one longer agent turn a day with a few tool calls.
- What the message says depends on the model. The tests hold the event, the policy's text and the
  storage; the behaviour is checked by scenarios on a live model with synthetic data.
- A plan is overwritten whole: the assistant sends the full text, and a second answer the same
  evening does not merge by itself.
- An older host refuses a package that declares `contract = "1.5.0"` (ADR-0177 section 2), so the
  bundled plugins roll back together with the host.

## Alternatives

- **Replacing the short summary.** Some want only the numbers; and an update would change what
  arrives in the chat unasked.
- **The core also gathers the conversation, cards and calendar into the payload.** It would tie the
  plugin host to the engine's journal, the hive and the connectors, and the assistant reads them
  already.
- **Plans as a goal or a hive reminder.** A goal is an outcome, not a day's list; a reminder is a
  second message and needs the hive.
- **A `no_records` flag for the whole block.** A line may hold a logged and an unlogged number.
