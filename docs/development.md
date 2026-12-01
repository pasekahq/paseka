# Development

## Requirements

- Rust stable with `rustfmt` and `clippy` (MSRV 1.89), target `x86_64-unknown-linux-musl` for
  release binaries.
- Python 3.9+ only to run `ci/broad_check.py` (standard library); CPython 3.12 for `hive-py/`.

## Quick start

```sh
cargo build --workspace
cargo test --workspace
python3 -m ci.broad_check     # fmt, clippy, tests, architecture and contract checks
cargo run -p paseka-core --bin paseka -- contracts
```

Release build and budgets: `ci/budgets.sh` measures the static musl binaries `paseka`,
`paseka-inbox`, `paseka-engine`, `paseka-web` (and its `web-loopback-http` test build), `paseka-tg`,
`paseka-garden`, `paseka-memory`, `paseka-connectors`, the backup `paseka-backup` and the garden's helper `paseka-garden-embed`, and that
helper's glibc build with `onnx`, which is not released. The builds and the call are the last
lines of [AGENTS.md, Commands](../AGENTS.md#commands-all-must-pass-before-you-push).

## Tooling

`cargo xtask <command>`:

- `arch` — crate-graph boundaries and source rules;
- `gen-contracts [--check]` — generate Rust types from `contracts/`;
- `contracts [--base REV]` — validate schemas and fixtures, compatibility against `REV`;
- `module-map [--check]` — regenerate the module map;
- `adr [--base REV]` — ADR format and "architecture changes need an ADR";
- `check` — all of the above in check mode.

## Python hive (`hive-py/`)

The task hive that runs today (cards, heads, gate, schedules and series, delivery of results) is
Python in [`hive-py/`](../hive-py/) until the Rust hive of step P6 replaces it
([ADR-0068](architecture/adr/0068-python-hive-in-hive-py.md)): the package `hive/`, its CLI and
scripts `scripts/hive*.py`, the tests `tests/hive/`, the neutral text samples `texts/*.sample` and
`config.example.toml`. Every hive process reads its config from `--config` or `HIVE_CONFIG` and fails
without one; the deployment's own config and texts live outside the repository.

```sh
HIVE_CONFIG=/path/to/config.toml python3 hive-py/scripts/hive.py list
```

[`hive-py/AGENTS.md`](../hive-py/AGENTS.md) gives the local test command, the same as the CI job `hive-py`.
The switch of the live hive to `hive-py/` and its rollback: [docs/runbooks/hive-cutover.md](runbooks/hive-cutover.md).
