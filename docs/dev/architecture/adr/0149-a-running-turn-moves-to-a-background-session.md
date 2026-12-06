# ADR-0149: A running turn's journal home moves to a background child session

Status: proposed
Date: 2026-12-01
Affects: crates/engine, contract:C8
Relates to: ADR-0014 (the session journal), ADR-0140 (the background head; section 2 points 1
and 2, section 9)

## Context

ADR-0140 detaches a long owner turn without stopping it: from the detach on, the turn writes only a
background session of its own, a child of the owner session, and the owner session takes its next
turn. A turn takes its number from its session at its start and appends under it at its end; a
second append of that number is `StaleTurn`, and a compaction archives the session's whole live
set. So the turn's writes need a target that can move while the turn runs, and the journal needs a
session that records where it came from and which turn it holds.

## Decision

1. C8 `Session` gains two optional fields, 0.11.1 to 0.12.0, additive: `parent`, the id of the
   session a background session was started from, and `detached_turn`, the C6 `TurnId` of the turn
   it holds. Both are present on a background session only. The journal keeps them as columns of
   `sessions` in schema version 11; a version 10 file migrates with neither on its sessions.
2. A session with a `parent` is never the current session of its key: the current session is the
   one with the highest id among the key's sessions without one. The owner's next turn therefore
   still resolves to the owner session, and the key's last stored turn is that session's.
3. `Journal::background_session` creates the child of a turn's session in one transaction, only
   while that turn is still the session's next one (else `StaleTurn`): the child has the owner's
   key, system prompt and route, and starts with a copy of the owner's live set as its turn 1 with
   origin `compaction`, outside the history index, so a search never finds a message twice and the
   child's live set alone is the turn's conversation.
4. A running turn writes through `journal::Home`, its write target: the turn it took at its start
   until `Home::rehome` moves it to the child session's next turn. The final append and a
   compaction the turn writes go through it; a write and a re-home never interleave. The re-homed
   append signs the marks the turn made under its start with the child's turn, and its steps keep
   the request ids of the start. Without a re-home every write is the one the journal made before.
5. The lane's detach of ADR-0140 section 2 calls `Home::detach`: the re-home of point 4 and, in the
   same transaction, the turn's request and hand-off appended to the owner session under the turn's
   start number, without signing the turn's marks, which its background append signs.

## Consequences

- The owner session is never written by a re-homed turn, so it has at most one turn in flight and
  its next turn appends without `StaleTurn`.
- A background session's turn 1 repeats the owner's live set, and the detached turn is its next
  turn (turn 1 itself when the owner session had no message).
- An engine of schema version 10 refuses a version 11 journal, as for every version before.
