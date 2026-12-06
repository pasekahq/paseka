# ADR-0119: `paseka-toml-subset` is the library crate of the strict TOML subset

Status: accepted
Date: 2026-11-29
Affects: crates/toml-subset, crates/priv, dep:paseka-toml-subset, Cargo.toml, Cargo.lock, docs/dev/architecture/module-map.md, AGENTS.md
Amended by: ADR-0136 (`parse_with_floats` and `Value::Float`, then `parse_lenient`, which reads every TOML form and keeps only the values of `Value`, for the qb gateway config of `paseka doctor`; `parse` unchanged)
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

## Amendment 2026-11-30 (ADR-0136)

The crate also gives `parse_with_floats`, which reads a TOML decimal float outside an array as
`Value::Float(f64)`, so that `paseka doctor` reads qb's gateway config with its float spend caps
and prices. `parse` keeps refusing floats, so `paseka-priv`, `paseka-backup` and the plugin
manifests read the same grammar and give the same errors as before.
