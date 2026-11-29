# ADR-0113: The core is named `paseka`, with no alias of the old name `ulei`

Status: accepted
Date: 2026-11-28
Affects: dep:ulei-contracts, dep:ulei-garden, dep:ulei-infer, dep:paseka-contracts, dep:paseka-garden, dep:paseka-infer, contract:C1, contract:C2, contract:C3, contract:C4, contract:C5, contract:C6, contract:C7, contract:C8, contract:C9, contract:C10, contract:C11, xtask/src/names.rs, .github/workflows/ci.yml, ci/units_run.py

## Context

- The core was named `ulei`, the name of another product of the owner as well. The organisation
  and its products are named `paseka`.
- No release has been tagged yet. The alpha has no users; the one live host is migrated by its own
  runbook, a separate operation.
- Every name of the core is spelled from the one word: packages, binaries, the CLI, the config file,
  the environment prefix, directories, units, the release's file names and a few wire and stored
  identifiers.

## Decision

### 1. One rename before the first tag

The core is renamed from `ulei` to `paseka` in one change before the first tag, so that no
release, installer or host-facing document ever carries the old name. The word keeps its case and
separators: `ulei` becomes `paseka`, `Ulei` becomes `Paseka`, `ULEI` becomes `PASEKA`. Crate
directories (`crates/engine`, ...) keep their names. `hive.slice`, `hive-heads.slice`,
`hive-urgent.slice` and `background.slice` keep theirs.

### 2. No alias

No code reads an old environment variable, config file name, path, unit or binary name, and no
old name is kept as an alias, symlink or fallback. With no user and one host that is migrated by a
runbook, an alias would only be dead code that keeps the old name alive and has to be removed
later.

### 3. History stays

ADR-0001 to ADR-0112 and the past entries of `contracts/CHANGELOG.md` stay byte for byte: they
record what was decided under the old name. The rename's contract changes get one new changelog
entry. Links to the GitHub repository `pasekahq/ulei` stay until the repository is renamed.

### 4. The guard

`cargo xtask names`, run by `cargo xtask check` and by CI job `architecture`, fails on any
case-insensitive `ulei` in the path or contents of a file git tracks or would add, naming the
file and line. Its allowlist is kept in one place, `xtask/src/names.rs`: ADR files 0001 to 0112,
this ADR, the changelog sections at or below each contract's version before the rename, the text
`pasekahq/ulei`, the weight file's magic `ULEIINFW` (8 bytes of its format, covered by its content
digest; changing it is a format change, not a rename), and the guard's own file.

### 5. Old to new

| What | Old | New |
|---|---|---|
| Cargo packages | `ulei-contracts`, `ulei-core`, `ulei-hive`, `ulei-memory`, `ulei-garden`, `ulei-infer`, `ulei-garden-embed`, `ulei-runtime-adapters`, `ulei-channels`, `ulei-glue`, `ulei-engine`, `ulei-connector-test`, `ulei-connector-mcp-example`, `ulei-hive-mcp`, `ulei-priv` | `paseka-*` with the same suffix |
| Rust crate names | `ulei_contracts`, `ulei_garden`, ... | `paseka_contracts`, `paseka_garden`, ... |
| Manifest metadata | `[package.metadata.ulei]` | `[package.metadata.paseka]` |
| Released binaries | `ulei`, `ulei-inbox`, `ulei-engine`, `ulei-web`, `ulei-tg`, `ulei-connectors`, `ulei-memory`, `ulei-hive-mcp`, `ulei-priv`, `ulei-garden`, `ulei-garden-embed`, `ulei-connector-test` | `paseka`, `paseka-inbox`, `paseka-engine`, `paseka-web`, `paseka-tg`, `paseka-connectors`, `paseka-memory`, `paseka-hive-mcp`, `paseka-priv`, `paseka-garden`, `paseka-garden-embed`, `paseka-connector-test` |
| Other binaries | `ulei-connector-mcp-example`, `ulei-connector-mcp-synthetic`, `ulei-hive-mcp-fake-hive` | `paseka-connector-mcp-example`, `paseka-connector-mcp-synthetic`, `paseka-hive-mcp-fake-hive` |
| CLI | `ulei status`, `ulei inbox ...`, `ulei contracts` | `paseka status`, `paseka inbox ...`, `paseka contracts` |
| Config file | `ulei.toml`, `$XDG_CONFIG_HOME/ulei/ulei.toml`, `~/.config/ulei/ulei.toml`, `%E/ulei/ulei.toml` | `paseka.toml`, `$XDG_CONFIG_HOME/paseka/paseka.toml`, `~/.config/paseka/paseka.toml`, `%E/paseka/paseka.toml` |
| Example config | `docs/ulei.example.toml` | `docs/paseka.example.toml` |
| Config schema | `contracts/c9-ulei-toml.schema.json`, title `ulei.toml` | `contracts/c9-paseka-toml.schema.json`, title `paseka.toml` |
| Environment | prefix `ULEI_`: `ULEI_CONFIG`, `ULEI_NIGHT_*`, `ULEI_ENGINE_*`, `ULEI_GARDEN_*`, `ULEI_BUILD_VERSION`, the budgets' `ULEI_*_MAX_*`, `ULEI_CHECK_JOBS`, ... | prefix `PASEKA_` with the same rest |
| Unit placeholders | `<ULEI_USER>`, `<ULEI_UID>`, `<ULEI_HOME>`, parameters `ULEI_HOST_DENY`, `ULEI_SECRETARY_*`, `ULEI_HEALTH_*` | `<PASEKA_USER>`, `<PASEKA_UID>`, `<PASEKA_HOME>`, `PASEKA_HOST_DENY`, `PASEKA_SECRETARY_*`, `PASEKA_HEALTH_*` |
| State, config and runtime directories | `%S/ulei/*`, `%E/ulei/*`, `%t/ulei`, `%t/ulei-connectors`, `$XDG_STATE_HOME/ulei/*`, `$XDG_RUNTIME_DIR/ulei/` | `%S/paseka/*`, `%E/paseka/*`, `%t/paseka`, `%t/paseka-connectors`, `$XDG_STATE_HOME/paseka/*`, `$XDG_RUNTIME_DIR/paseka/` |
| System paths | `/etc/ulei/priv.toml`, `/run/ulei-priv/`, `/var/log/ulei-priv/`, `/usr/local/lib/ulei/`, `/run/ulei-qb-proxy/` | `/etc/paseka/priv.toml`, `/run/paseka-priv/`, `/var/log/paseka-priv/`, `/usr/local/lib/paseka/`, `/run/paseka-qb-proxy/` |
| User units | `ulei-inbox`, `ulei-engine` (with `ulei-engine.service.d/`), `ulei-tg`, `ulei-connectors`, `ulei-memory`, `ulei-garden`, `ulei-hive-mcp`, `ulei-night` (`.service`, `.timer`), `ulei-uncertain` (`.service`, `.timer`), `ulei-hive-watchdog` (`.service`, `.timer`) | `paseka-*` with the same suffix |
| Interactive slice | `ulei.slice` | `paseka.slice` |
| System units | `ulei-engine.service` (with `ulei-engine.service.d/`), `ulei-qb-proxy.socket`, `ulei-qb-proxy.service`, `ulei-priv.service` | `paseka-engine.service`, `paseka-qb-proxy.socket`, `paseka-qb-proxy.service`, `paseka-priv.service` |
| Connector run units | `ulei-connector-<name>-<time>` | `paseka-connector-<name>-<time>` |
| Install record | `~/.local/bin/ulei-install.record` | `~/.local/bin/paseka-install.record` |
| Release artifact and asset | `ulei-x86_64-unknown-linux-musl`, `ulei-x86_64-unknown-linux-musl.tar.gz` and its `.sha256` | `paseka-x86_64-unknown-linux-musl`, `paseka-x86_64-unknown-linux-musl.tar.gz` and its `.sha256` |
| Engine weight file | `model.ulei-infer` | `model.paseka-infer` |
| MCP tool of a connector (C11) | `ulei_pull` | `paseka_pull` |
| Media type of dialogue items (C10, written) | `application/vnd.ulei.c4g-message+json` | `application/vnd.paseka.c4g-message+json` |
| Vendoring marker (C4, C5) | `x-ulei-vendored` | `x-paseka-vendored` |
| Schema ids | `https://ulei.invalid/contracts/<file>` | `https://paseka.invalid/contracts/<file>` |
| hive-py delivery adapter | `delivery = "ulei"` | `delivery = "paseka"` |

## Consequences

- An installation under the old names keeps running its old binaries until its host is migrated;
  the new binaries read none of its config, state or units.
- The weight file's magic keeps the old name inside its 8 bytes; a later format version may
  change it.
- Every contract except C4G gets a new version for its ids and descriptions. C9, C10 and C11 move
  a minor version for the renamed file, media type and tool name; the others a patch version.
