# ADR-0164: `paseka-tg` size: opt-level "z" for the package `rustls`

Status: accepted
Date: 2026-12-04
Affects: Cargo.toml, crates/channels, crates/engine, crates/feedback, crates/plugin-garmin

## Context

The static musl `paseka-tg` measured 2,614,224 B on main 6559f35d against its 2,621,440 B budget
(ADR-0017 section 4): 7,216 B of room. The file grows by whole 4 KiB pages: its text segment
ended 199 B before a page boundary, and the read-only segment after it and the relocated data
start on the next pages. The google connector of ADR-0159 section 6 (the OAuth client, the
refresh and the code exchange in `paseka-tg`) added 14,464 B of `.text` and stepped the binary
five pages, to 2,634,704 B. One token call for both the refresh and the exchange, the grant's
granted scopes as one string and a plain form encoder took that to 7,168 B of `.text`, still
three pages, 2,626,512 B. Limits are not raised to make CI green (ADR-0001, AGENTS.md rule 6), and
ADR-0132 leaves a later step over the budget to its own size-neutral change.

Under fat LTO a dependency is optimised at its own package's opt-level before the merged module
is generated, so the "z" of ADR-0132 does not reach rustls, the largest dependency of
`paseka-tg`: its handshake and record code is built at "s". Every package that links rustls is
size-first or has no CPU budget: `paseka-channels`, `paseka-engine` and `paseka-feedback` link it
through ureq and are at "z" (ADR-0132, ADR-0027, ADR-0137), and `paseka-plugin-garmin` links it
itself and has a size budget only (ADR-0151).

## Decision

`Cargo.toml` sets `[profile.release.package.rustls] opt-level = "z"` and repeats `strip = true`,
as the other package overrides do. Measured on the static musl builds of this change:

| Binary | rustls at "s" | rustls at "z" | Budget |
|---|---|---|---|
| `paseka-tg` | 2,626,512 B | 2,614,224 B | 2,621,440 B |
| `paseka-web` | 1,917,904 B | 1,909,712 B | 2,097,152 B |
| `paseka-feedback-upload` | 1,696,688 B | 1,680,304 B | 2,097,152 B |

`paseka-tg` loses 25,088 B of `.text` and gains 18,024 B of unwind tables (`.eh_frame` and its
header) and 2,136 B of relocations; the file is the size of main's. On the glibc builds
`paseka-plugin-garmin` is 12,672 B smaller; `paseka-feedback` does not link rustls and is
unchanged.

## Consequences

- `paseka-tg` keeps 7,216 B of room, as on main.
- TLS handshakes of `paseka-tg`, `paseka-web`, `paseka-feedback-upload` and the garmin plugin run
  rustls code built at "z"; ring's assembly kernels are not affected. None of these has a CPU or
  latency budget on a TLS path: the engine's latency budgets use the C6 and gateway sockets.
- The binaries that do not link rustls are unchanged.
- A later change that again steps `paseka-tg` over its budget needs its own size-neutral change.

## Alternatives

| Alternative | Why not |
|---|---|
| Raise `PASEKA_TG_MAX_BINARY_BYTES` | Forbidden by ADR-0001: budgets are not raised to make CI green. |
| `paseka-stash` at "z" | 2,622,416 B: one page over unless the connector code loses another 1,465 B of `.text`; and it reaches `paseka-core` and `paseka-backup`, which are at "s". |
| `ureq` at "z" | 2,626,512 B: 6,528 B less `.text` but 13,248 B more unwind tables. |
| Only more compaction of the connector code | The text segment had 199 B before its page end; fitting one page needs at most 4.3 KB of new `.text`, and the refresh, the exchange and the grant cost 7 KB. |
