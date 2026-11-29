# AGENTS.md: `paseka-backup`

The backup of paseka's modules over restic (ADR-0118, ADR-0122, ADR-0123): `src/config.rs`
decodes `$XDG_CONFIG_HOME/paseka/backup.toml` and the module manifests `backup.d/*.toml` and builds
the core's manifest; `src/plan.rs` is `paseka-backup plan` and the plan of a run, with its
databases and excludes; `src/pattern.rs` matches restic's exclude patterns; `src/spool.rs` is the
spool with its lock; `src/copy.rs` decides by fingerprint which databases to copy, checks the
spool's free space and copies them with `src/sqlite.rs`, the online backup API in one step.
`paseka-backup backup` runs the spool, the plan and the copies and calls no restic; the other
commands of ADR-0118 section 2 are not built yet, and the release still installs ADR-0115's
`deploy/backup.sh` as `paseka-backup`.

Read the root `AGENTS.md` first. Rules specific to this crate:

- The schema, defaults and refusal texts are ADR-0118 section 4; a change of them is a change of
  that ADR. Every refusal is one line `paseka-backup: config: <file> line <n>: <reason>` and exit
  1, raised before anything else runs. `backup.env` refuses every command while it exists.
- The files are read with `paseka-toml-subset` (ADR-0119); this crate holds no TOML parsing,
  except the line scan of qb's `gateway.toml`, which is wider TOML than the subset.
- `plan` reads metadata and, under `scan_sqlite`, at most the first 16 bytes of a file. It opens no
  database, runs no child and writes nothing; `tests/plan.rs` proves it on a snapshot of the tree.
- No path of the owner's host in code, tests or fixtures: tests use their scratch account under
  cargo's target tmp directory and `/srv/example`, `backup.example.org`, `final-2026`.
- Dependencies are `paseka-contracts` for the build identity (ADR-0109), `paseka-toml-subset`
  (ADR-0122), and `rusqlite` with `backup`, `rustix` and `serde_json` (ADR-0123); a new one needs
  an ADR. Budgets are ADR-0118 section 13.
- A copy never replaces the previous one until it is checked: a failure removes the temporary
  file, keeps the previous copy and its fingerprint entry, and fails the run.
- Check: `python3 -m ci.broad_check` from the repository root.
