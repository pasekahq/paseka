# ADR-0123: the spool and the database copies of `paseka-backup`

Status: accepted
Date: 2026-11-29
Affects: crates/backup, dep:rusqlite, dep:rustix, dep:serde_json, Cargo.lock, docs/dev/architecture/module-map.md, AGENTS.md
Relates to: ADR-0118 (the backup of the modules; this is its implementation step 3), ADR-0122 (the crate, its decoder and `plan`)

## Context

ADR-0118 decides the spool, the SQLite copies, their reuse by fingerprint and the free-space check
(sections 6 and 7) and names the dependencies of the crate. The ADR gate counts only the ADRs a
change adds, so the step that brings the first three of them names them here.

## Decision

1. `crates/backup` gains the spool of ADR-0118 section 6 step 2, the copies of section 7 and the
   command `paseka-backup backup`, which runs steps 1, 2 and 5 to 7 of section 6 for the
   databases; the later steps of ADR-0118 add the rest of the run to it.
2. Its new dependencies are workspace declarations already in `Cargo.lock`: `rusqlite`
   (`dep:rusqlite`) with its empty feature `backup`, the online backup API of section 7.1;
   `rustix` (`dep:rustix`) with `fs` and `process`, for the spool's `flock`, its free space and
   the account's uid; `serde_json` (`dep:serde_json`), for `<spool>/.fingerprints.json`.
3. A database under two nested `scan_sqlite` trees is found by the first tree in the order of the
   plan, under its module, and copied once.

## Consequences

- No new external crate. `sha2` comes with the step that uses it, named in its own record.
