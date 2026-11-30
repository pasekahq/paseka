# ADR-0136: `paseka-toml-subset` reads floats for `paseka doctor`'s qb gateway config

Status: accepted
Date: 2026-11-30
Affects: crates/toml-subset, crates/core, ci/doctor_run.py, AGENTS.md
Amends: ADR-0119 (the crate's grammar gains a second entry point), ADR-0121 (Consequences: a float `spend_cap` no longer fails the qb check), ADR-0118 section 4.1 (only by naming the second entry point; its files keep the subset)
Relates to: ADR-0121 (doctor checks the qb login credential)

## Context

`paseka doctor` reads qb's gateway config `~/.config/qb/gateway.toml` with `paseka-toml-subset`
(ADR-0121). qb's own documented config holds floats: a login's `spend_cap = 10.0` and the
per-model prices (`input = 4.0`, `cache_read = 0.2`). The subset refuses floats, so on a live
install doctor printed `FAIL qb: ... but gateway config ...: line 40: floats are not supported`
for a file the gateway accepts and serves, and the owner could get a green doctor only by
deleting real settings. ADR-0121's Consequences named this case and left it to its own ADR.

## Decision

1. `paseka-toml-subset` gains `parse_with_floats` and the value `Value::Float(f64)`. It reads
   what `parse` reads and, outside an array, a TOML decimal float: an optional sign, an integer
   part without a leading zero, then a fraction `.digits`, an exponent `e`/`E` with an optional
   sign and digits, or both; underscores only between two digits. `inf`, `nan`, a float out of
   `f64` range, a malformed float (`1.`, `.5`, `1__0.0`, `1.0.0`) and an array holding a float
   stay refused with their line.
2. `parse` is unchanged: it still refuses every float with `floats are not supported`. So the
   policy of `paseka-priv`, `backup.toml` and the manifests of `paseka-backup` and the plugins'
   `plugin.toml` keep the grammar and the error lines of ADR-0118 section 4.1.
3. `paseka doctor`'s gateway config reader (`crates/core/src/doctor.rs`) uses
   `parse_with_floats`; it reads no float, it only no longer refuses the file for one.
4. `Value`, `Entry`, `Table` and `Document` derive `PartialEq` without `Eq`.

## Consequences

- A qb gateway config with float spend caps or prices passes doctor's credential check.
  Other TOML forms outside the subset (an octal `socket_mode`, `[[routes.chain]]`) still fail it
  naming their line, as ADR-0121 says.
- A second entry point rather than a wider `parse`: a user that wants floats asks for them, and
  no existing file of paseka changes meaning.
- `ci/doctor_run.py` writes a float `spend_cap` and a price into its gateway config.
