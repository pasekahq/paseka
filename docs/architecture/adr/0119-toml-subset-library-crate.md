# ADR-0119: `paseka-toml-subset` is the library crate of the strict TOML subset

Status: accepted
Date: 2026-11-29
Affects: crates/toml-subset, crates/priv, dep:paseka-toml-subset, Cargo.toml, Cargo.lock, docs/architecture/module-map.md, AGENTS.md
Relates to: ADR-0118 section 4.1 (the subset and its reader), ADR-0073 section 2 (the policy of `paseka-priv`), ADR-0072 (library crates)

## Context

ADR-0118 section 4.1 decides that the strict TOML reader of `crates/priv/src/policy.rs` moves into
a library crate and gains booleans, `[table]` headers and arrays across lines, so that
`paseka-priv` and `paseka-backup` read one grammar. The ADR gate counts only the ADRs a change
adds, so this record names the crate and the dependency of its first step.

## Decision

1. The library crate `crates/toml-subset`, package `paseka-toml-subset`, class `"lib"`, holds the
   reader of ADR-0118 section 4.1. It has no dependency.
2. Its `users` is `paseka-priv`. `paseka-backup` adds itself when its crate exists (ADR-0118
   step 2): `cargo xtask arch` refuses a user that is not a workspace package.
3. `paseka-priv` depends on it (`dep:paseka-toml-subset`) and holds no TOML parsing of its own;
   its policy checks stay in `policy.rs` and give the same results on every policy the old reader
   accepted.

## Consequences

- One copy of the grammar. A policy of `paseka-priv` may now hold an array across lines; a
  `[table]` header or a boolean there is refused by the policy's own checks as before.
