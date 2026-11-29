# ADR-0116: Event journal of the engine's turns and its export

Status: accepted
Date: 2026-11-29
Affects: contract:C9, crates/engine, crates/core

## Context

The debug trace (ADR-0092) carries text by design: the turn context with the owner's garden
pointers and channel context, the tool definitions, and debug text of errors and turn ends that
can quote model or tool output. It is for the owner's own console and stays off by default.

To help with a fault on an installed paseka, the owner needs something they can send by hand
without reading it first: what happened and how long it took, never what was said. The engine
already reaches every interesting point through the trace's emission points.

Like the trace, this is an owner-designed addition, not a port: the model never sees it.

## Decision

1. C9 0.21.0 (additive): `engine.events_file`, a path; `PASEKA_ENGINE_EVENTS_FILE` wins over
   it. Unset, nothing is written. `deploy/paseka.toml.in` sets it to
   `@STATE@/engine/events.ndjson`, so an owner install has it on.
2. The journal is a projection of the trace's lines, built at the same emission points from the
   same line (`crates/engine/src/trace.rs`), and written whether or not `engine.trace_file` is
   set. There is no second set of hooks in the agent loop. Fields the engine sets for the journal
   alone (an error class, how a turn ended) are merged into the line before the projection, so
   every written byte passes it.
3. One allowlist, `crates/engine/src/events.rs`, is the only place that decides what leaves the
   conversation. Per kind it lists fields, each kept only when its value has the listed shape: a
   number, a boolean, a value of a fixed set, or a token of at most 128 ASCII letters, digits and
   `._-:/+@` (a route alias, the vendor and model of a route, a tool name, the build version).
   Every other field, every value of another shape and every kind not listed is dropped.

   | `kind` | Fields besides `v`, `at`, `session`, `turn`, `paseka` |
   |---|---|
   | `turn` | `route`, `caller_context_chars`, `input_chars`, `images`, `garden`: `{ms, pointers}` |
   | `context` | `origin` (`TopLevelOwner`, `Other`), `chars`, `images` |
   | `tools` | `count`, `bytes` |
   | `request` | `start`, `end`, `ms`, `messages`, `usage`: `{input, output, cache_read, cache_write}`, `route`: `{vendor, model}`, `stop`, `error` |
   | `tool` | `name`, `start`, `end`, `ms`, `result_chars`, `is_error`, `spilled` |
   | `compaction` | `trigger`, `start`, `end`, `ms`, `messages_before`, `messages_after`, `ok` |
   | `turn_end` | `steps`, `end` (`stopped`, `max_steps`, `halted`, `error`), `stop`, `error` |

   `v` is the journal's format version (1), `paseka` the build version (ADR-0109), `session` and
   `turn` the journal's local sequence numbers. Session keys, sender and channel identifiers,
   request and call ids, hashes, the route's login and lease, the turn context, tool definitions,
   arguments and results, replies and every error text are dropped. A tool name the registry does
   not know is dropped too, since the model wrote it.
4. An error is one class of a fixed set the engine maps from how a request or a turn ended:
   `timeout`, `gateway_unavailable`, `quota`, `overloaded`, `context_too_long`, `refused` (auth,
   bad request, no route), `cancelled`, `interrupted`, `malformed`. No error text is kept.
5. The file is created with mode 0600 and rotates as the trace does: past 64 MiB it is renamed to
   `<file>.1` before the next line. A failed write is one stderr line per process and never
   fails a turn.
6. `paseka report export [--config FILE] [--out FILE]` runs `paseka-engine report export` from
   its own directory, as `status` and `doctor` run `paseka-inbox`, so `paseka` links nothing new.
   It reads `<file>.1`, then the file, passes every line through the same allowlist again (a
   hand-edited or older file cannot carry another field), and writes one header line (`v`,
   `kind` `export`, `paseka`, `at`) and the kept lines, in order, with mode 0600 to `--out` or
   `paseka-report-<unix seconds>.ndjson` in the working directory, and prints the path. Without
   the key or without both files it exits 1 with one line naming `engine.events_file`; an `--out`
   that resolves to the journal or its rotated file is refused with one line before anything is
   opened for writing.
7. Nothing is uploaded: neither the engine nor the export opens a network socket for it. The
   owner sends the file by hand.

## Consequences

- An owner can send a report without reviewing it: counts and times show where a turn spent its
  time and how it ended, and no line can hold conversation text unless the allowlist changes.
- A field added to the trace stays out of the journal until the allowlist names it; adding one is
  a change of this ADR.
- Size: under the trace's, a few hundred bytes per request and tool call; at most 128 MiB with
  the rotated file.
- No new dependency and no budget change beyond the engine's code for the projection and export.
