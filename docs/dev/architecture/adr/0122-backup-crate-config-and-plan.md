# ADR-0122: the crate `paseka-backup` with its config decoder and `plan`

Status: accepted
Date: 2026-11-29
Affects: crates/backup, crates/toml-subset, bin:paseka-backup, dep:paseka-contracts, dep:paseka-toml-subset, Cargo.toml, Cargo.lock, docs/dev/architecture/module-map.md, AGENTS.md
Relates to: ADR-0118 (the backup of the modules; this is its implementation step 2), ADR-0119 (the TOML subset library), ADR-0109 (build identity)

## Context

ADR-0118 decides the backup crate `crates/backup` and its schema. The ADR gate counts only the ADRs
a change adds, so the step that creates the crate names it and its dependencies here.

## Decision

1. The crate `crates/backup`, package `paseka-backup`, class 2, `contracts = []`, holds one binary
   `paseka-backup` and the decoder of `backup.toml` and of the module manifests, the core's
   built-in manifest, the refusal of `backup.env` and the command `plan`, as ADR-0118 sections 2
   to 5, 6 step 5, 11 and 12 say.
2. Its dependencies are `paseka-contracts` (`dep:paseka-contracts`, the build identity of
   `--version`) and the library crate `paseka-toml-subset` (`dep:paseka-toml-subset`), whose
   `users` gains `paseka-backup`. The dependencies of the later steps (`rusqlite`, `sha2`,
   `serde_json`, `rustix`) come with the steps that use them, each named in its own record.
3. `plan` prints one `ReadWritePaths=-<dir>` line per directory the unit of ADR-0118 section 12
   cannot write by itself: the directory of each database, each local repository outside
   `$HOME/.local/share/paseka-backup`, the spool outside the unit's cache directory, and
   `$XDG_CONFIG_HOME/rclone` for an `rclone:` repository, an inner directory dropped for the one
   holding it.
4. Until ADR-0118 step 9 the binary is built and tested but not released; the release installs
   ADR-0115's `deploy/backup.sh` as before. Its budgets are ADR-0118 section 13, measured from step 9.

## Consequences

- One more class-2 crate in the workspace and the module map. No new external crate.
