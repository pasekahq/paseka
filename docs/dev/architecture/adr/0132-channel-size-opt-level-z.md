# ADR-0132: `paseka-tg` size: opt-level "z" for the package `paseka-channels`

Status: accepted
Date: 2026-11-30
Affects: crates/channels, Cargo.toml

## Context

After the stash of ADR-0128 (ring and the one-time form in `paseka-tg`) the static musl
`paseka-tg` measured 2,618,320 B on main b33173f against its 2,621,440 B budget (ADR-0017
section 4): 3,120 B of room. Every binary carries the C9 key catalogue (`c9::KEYS`), so any new
`paseka.toml` section grows `paseka-tg` too. The 13 `[feedback]` keys of ADR-0131 step it one
4 KiB page, to 2,622,416 B, over the budget. Limits are not raised to make CI green (ADR-0001,
AGENTS.md rule 6), so the room comes from a size-neutral change that keeps behaviour.

## Decision

`Cargo.toml` sets `[profile.release.package.paseka-channels] opt-level = "z"` and repeats
`strip = true`, as ADR-0027 section 1 did for `paseka-engine`:

- Under fat LTO with one codegen unit the merged module of a binary is generated at the
  opt-level of the package that links it, so the override governs `paseka-tg` only; the other
  binaries are unchanged.
- A package override resets `strip` to cargo's default for the package; it is repeated.
- `paseka-tg` has no CPU or latency budget. It waits on `getUpdates`, the C6 socket and the
  owner; its per-update work is JSON of a few KiB and one TLS session. The RSS and idle wake-up
  budgets of ADR-0017 section 4 stay and are measured by `ci/budgets.sh` as before.

## Consequences

- `paseka-tg` gets room for the C9 keys of the feedback crate and of later sections; the
  figure is the `budgets` notice of the CI run of this change.
- TLS and JSON in `paseka-tg` run at "z" code; ring's assembly kernels are not affected.
- A later section that again steps `paseka-tg` over its budget needs its own size-neutral change.

## Alternatives

| Alternative | Why not |
|---|---|
| Raise `PASEKA_TG_MAX_BINARY_BYTES` by 4 KiB | Forbidden by ADR-0001: budgets are not raised to make CI green. |
| Keep `[feedback]` keys out of C9 | Every `paseka.toml` key is in C9; a binary-local catalogue would split the contract. |
| A denser `c9::KEYS` (one string table) | Touches the generator and every reader for about 2 KiB; "z" gives more for one profile line. |
