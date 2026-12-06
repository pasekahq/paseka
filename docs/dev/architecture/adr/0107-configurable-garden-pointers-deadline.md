# ADR-0107: The deadline of an owner turn's garden `pointers` is `garden.pointers_deadline_ms`, default 400 ms (C9 0.18.0)

Status: accepted
Date: 2026-11-28
Affects: crates/engine, contract:C9

Amends ADR-0047 section 3b and ADR-0077 (the 150 ms deadline of the engine's `pointers` call).

## Context

- ADR-0047 section 3b and ADR-0077 give the engine's C7 `pointers` call at the start of an owner
  turn a fixed deadline of 150 ms; a later answer starts the turn without pointers.
- On the pilot host (3 vCPU, e5-small int8, the two-lane `native` helper of ADR-0087 section 9)
  the engine's trace shows 82 of 135 owner turns of 27 and 28 November 2026 (61%) ending with
  `garden timed out`. The time of `pointers` grows with the length of the query: direct
  `POST /v1/pointers` probes took about 60 ms at 30 characters, 135 ms at 200, 200 ms at 400,
  370 to 420 ms at 800 and 750 ms at 1500. Every message over about 200 characters missed the
  deadline, so most owner turns ran without pointers.

## Decision

- The engine reads `garden.pointers_deadline_ms` (environment `ULEI_GARDEN_POINTERS_DEADLINE_MS`)
  as it reads `garden.core_char_limit`: an integer of milliseconds above 0, default 400. A value
  of 0, a negative or a non-integer is the settings error `must be a positive integer` naming
  the key, as for the engine's other positive integers. A value past 5000 is cut to 5000, the
  C7 deadline of every connect, read and write.
- The whole call, connect to last byte, and each of its connect, write and reads are bounded by
  that deadline, as they were by 150 ms; a refused, failed or late call still starts the turn
  without pointers with one stderr line.
- C9 0.18.0 adds the key (additive).
- The garden's own latency targets of `pointers` (ADR-0047, ADR-0050, ADR-0087) are unchanged.

## Consequences

- With the default an owner turn may wait up to about 400 ms for pointers before its first model
  step, instead of 150 ms; messages up to about 600 characters get pointers on the pilot host.
- A slower or faster host sets its own deadline in `ulei.toml` without a release.
