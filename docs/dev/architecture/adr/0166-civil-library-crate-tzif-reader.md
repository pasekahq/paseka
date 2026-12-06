# ADR-0166: `paseka-civil` is the library crate of the TZif reader and the civil calendar

Status: accepted
Date: 2026-12-04
Affects: crates/civil, crates/api, crates/core, crates/channels, crates/engine, dep:paseka-civil, Cargo.toml, Cargo.lock, docs/dev/architecture/module-map.md, AGENTS.md
Relates to: ADR-0072 (library crates), ADR-0130 section 4 (the dashboard's zone), ADR-0129 (the plugin host's zone), ADR-0018 (the channels' zone)

## Context

`paseka-api`, `paseka-core` (the plugin host), `paseka-channels` and `paseka-engine` each held
their own copy of a reader of compiled zone files (`TZif`, RFC 8536) with its POSIX `TZ` rule and
of `days_from_civil` and `civil_from_days`. The copies drifted: the engine's summed the header
counts without overflow checks and computed the rule's instants in `i64`, the others in checked
arithmetic and `i128`; `civil_from_days` returned two different types; only the engine kept the
zone's name and abbreviations.

## Decision

1. The library crate `crates/civil`, package `paseka-civil`, class `"lib"`, `contracts = []`,
   holds the one `TZif` reader with its POSIX rule (`Zone`, its `Error`, `Local`, `LocalTime`,
   `ZONEINFO_DIRS`) and the calendar helpers `days_from_civil`, `civil_from_days`, `weekday` and
   `month_len`. It has no dependency. It reads no environment or configuration and opens only
   the paths its caller hands it: the host's `/etc/localtime` is opened by the user through
   `Zone::from_file`.
2. Its `users` are `paseka-api`, `paseka-core`, `paseka-channels` and `paseka-engine`
   (`dep:paseka-civil`). Each holds no zone reader or day count conversion of its own.
3. The reader is the checked form: a zone file whose header counts overflow `usize` or describe
   a data block longer than the file is refused, a footer that is no valid POSIX rule (with the
   ranges RFC 8536 allows) leaves the zone without a rule, a zone name holds only
   `[A-Za-z0-9/_+-]`, and the rule's instants are computed in `i128`. A zone keeps its name and
   the abbreviation of each local time type; a zone error names the zone or its file.

## Consequences

- One reader to fix. The engine reads a zone whose footer rule is malformed without that rule
  instead of refusing it, as the other users did; the other users refuse a zone file whose
  abbreviations are not NUL-terminated UTF-8, as the engine did, and name the zone or its file
  in their zone warnings.
- The small calendar helpers of other modules stay theirs; linking this crate from another module
  is an edit of `users` and needs its own ADR (ADR-0072 section 3).
