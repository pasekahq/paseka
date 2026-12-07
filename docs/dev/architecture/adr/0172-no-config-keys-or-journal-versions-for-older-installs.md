# ADR-0172: No config keys or journal versions kept for older installs

Status: accepted
Date: 2026-12-06
Affects: contract:C9, crates/contracts, crates/engine, crates/garden
Amends: ADR-0014 (section 2, the migration of an older file), ADR-0020 (section 6, `engine.index_file` kept in C9), ADR-0096 (section 7, `garden.edge.reconcile_min_cosine` accepted for one release), ADR-0159 (the refusal of a leftover `engine.web_env_file` or `telegram.stt_env_file` naming its stash entry)
Amended by: ADR-0173 (v0.1.0-alpha.9, the first release with these cuts, is the compatibility baseline: its config and its journal of schema version 12 keep working, and a later journal version comes with a migration from version 12)

## Context

The owner's directive of 2026-12-06 for the release v0.1.0-alpha.9: "pre-alpha, zero users, no
upgrade paths". Paseka has no install to upgrade, so code, keys and tests that exist only so that
a file an earlier release wrote still works are removed, and such a file is refused with one
clear error instead of being converted or ignored.

Four such paths were left around `paseka.toml` (C9) and the engine's journal:

- `engine.index_file`: nothing reads it since the system prompt stopped pointing to an INDEX.md
  (ADR-0020 section 6); C9 kept it so that a file an earlier install wrote still started.
- `garden.edge.reconcile_min_cosine`: not read since ADR-0096; the garden accepted it with one
  stderr line, its removal planned for the release after (ADR-0096 section 7).
- The C9 decoder refused `engine.web_env_file` and `telegram.stt_env_file`, out of C9 since 0.31.0,
  with a line of its own naming the stash entry to send (ADR-0159).
- `Journal::open` migrated a file of schema versions 1 to 11 in place to version 12 (ADR-0014
  section 2 and the versions after it), two of the steps copying every message (5 to 6 numbering
  them, 6 to 7 building the history index).

## Decision

1. C9 0.32.0 (breaking, a minor bump while 0.x) drops `engine.index_file` and
   `garden.edge.reconcile_min_cosine`. A `paseka.toml` that still holds one is refused like any
   key outside C9: every binary stops with `config <file> line <n>: unknown key <key>`. The engine
   has no setting for the key (nor its variable `PASEKA_ENGINE_INDEX_FILE`); the garden reads no
   key of the cosine rule.
2. The decoder keeps no list of removed keys: `engine.web_env_file` and `telegram.stt_env_file`
   get the same unknown-key line.
3. The journal has no migration chain. `Journal::open` creates a new or empty file (version 0)
   directly at schema version 12 with the statements a fresh journal was already created with,
   so a fresh journal is the same as one of the release before (its `sqlite_master`, every
   table's `table_xinfo` and its pragmas compared). A file of any other version, older or newer,
   is never converted: the read-write and the read-only open refuse it with
   `journal <file> has schema version <n>, this engine reads only 12: remove the file or
   reinstall`, and `serve` and `run` stop with that line.
4. The tests, fixtures, CI drivers and documents that wrote or described the dropped keys or the
   older journal versions go with them.

## Consequences

- A config holding a dropped key stops the binary that reads it at start, naming the file, the
  line and the key; deleting the line is the fix. `deploy/paseka.toml.in` writes neither key.
- A journal an earlier release wrote stops the engine; removing it starts an empty one and loses
  the conversation history it held. No such install exists.
- The journal module loses the copy steps and their helpers; restarting the engine on a journal of
  this release opens it as before.
