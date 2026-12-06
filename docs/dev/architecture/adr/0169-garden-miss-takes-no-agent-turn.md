# ADR-0169: A `garden_miss` is settled in the owner inbox without an agent turn

Status: accepted
Date: 2026-12-06
Affects: crates/core
Amends: ADR-0036 (section 2, steps 4 to 6; section 7)
Relates to: ADR-0047 (section 5, the garden publishes each miss), ADR-0135 (the handoff of an `uncertain` event)

## Context

A garden `search` that finds nothing for a non-trivial query queues a miss, and the garden
publishes each one its second level does not answer as a C1 `garden_miss` (ADR-0047 section 5).
The per-turn recall and the forget candidates set `no_miss` (ADR-0156, ADR-0051 section 5), but
the agent's `garden_search` and `archive_search` tools do not, so every empty search the agent
makes in an owner turn ends up as an event in the owner inbox.

The delivery loop injects every event it claims into the owner session (ADR-0036 sections 2 and
4). A `garden_miss` gets the task policy, so the agent spends a whole model turn on the line "The
garden has nothing for: ..." and answers `NO_REPLY_DONE`. On the first install from scratch
(2026-12-06) the agent itself reported that every empty garden answer came back as a separate
background event that cost a turn. The event tells the agent nothing new: the turn that searched
already had the empty answer, and the second level already tried to answer the query. An answer
of another silence marker is worse: `silent` acks `deferred`, the event is offered three times,
and the inbox then hands it to the agent once more as an `uncertain` event (ADR-0135).

The reference's loop (`Bridge.tick` in `gateway/owner_inbox.py`, port map R12) gives every kind a
turn, but it never receives a `garden_miss`: the kind comes from the product shape (C1 1.0.0),
and its producer, the garden, exists only here.

## Decision

1. The delivery loop runs its step as before: the busy check, then `claim` of the oldest
   claimable event. When the claimed packet's kind is `garden_miss` (`deliver::takes_turn`), it
   builds no model text and calls no engine method: `Inbox::settle_without_turn` moves the
   `leased` row that holds the claim's lease to `done` with outcome `silent` in one statement,
   and the loop goes on at once. The row keeps its packet, `attempts` 1 and no `session_id`; it
   is the record of the miss (C1 `get`, `paseka inbox`).
2. `settle_without_turn` is a step of the store that the Python store does not have; no C1 wire
   operation calls it. It changes nothing for a stale lease or a row that is not `leased`, and the
   loop then counts a failed step (ADR-0036 section 1): the row keeps its lease until `recover`
   returns it to `pending`, and the next claim settles it.
3. The garden is unchanged: it still signs and publishes every miss (ADR-0047 section 5), and
   `health.unpublished_misses` still counts the ones the inbox has not stored.
4. Misses are not collected into the next owner turn either: the engine never reads the inbox
   (the inbox drives the engine over C6), and nothing in that turn would act on them.

## Consequences

- An empty search costs no model call and no turn after it; the owner session is not held by
  a quiet inbox turn while the owner may be writing.
- While the owner session is busy or no channel holds `inbox_turns`, a miss waits as `pending`
  like every event, since the busy check still comes before the claim. Once the session is free,
  the loop settles the waiting misses one claim after another without a tick between them.
- A `garden_miss` never ends `uncertain` through a turn, so the handoff of ADR-0135 never sends
  one to the agent.
- `crates/core/tests/deliver.rs` checks that a published `garden_miss` is settled `silent` with
  no `inject`, and that the next event still takes its turn; `crates/core/tests/inbox.rs` checks
  the store step.
