# ADR-0124: `snapshots`, `restore` and `restore-test` of `paseka-backup`

Status: accepted
Date: 2026-11-29
Affects: crates/backup, dep:sha2, Cargo.lock, docs/dev/architecture/module-map.md, AGENTS.md
Relates to: ADR-0118 (the backup of the modules; this is its implementation step 8), ADR-0123 (the spool and `manifest.json`)

## Context

ADR-0118 decides the commands `snapshots`, `restore` and `restore-test` (sections 2 and 10) and
names `sha2` among the crate's dependencies (section 1). The ADR gate counts only the ADRs a change
adds, so the step that brings `sha2` names it here.

## Decision

1. `crates/backup` gains `paseka-backup snapshots [REPO]`, `restore REPO TARGET [SNAPSHOT]` and
   `restore-test REPO PATH DEST` as ADR-0118 sections 2 and 10 decide them.
2. Its new dependency is the workspace declaration `sha2` (`dep:sha2`), already in `Cargo.lock`,
   for the sha256 of `restore-test`.
3. `restore` moves only the entries of `manifest.json` whose spool name is relative and whose
   source is absolute, both without `.` or `..`, so that a manifest cannot move a file out of
   TARGET; another entry is a failure line.

## Consequences

- No new external crate.
