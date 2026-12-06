# ADR-0136: `paseka-toml-subset` reads floats and every TOML form for `paseka doctor`'s qb gateway config

Status: accepted
Date: 2026-11-30
Affects: crates/toml-subset, crates/core, ci/doctor_run.py, AGENTS.md
Amends: ADR-0119 (the crate's grammar gains a second and a third entry point), ADR-0121 (Consequences: a float `spend_cap`, and since section 5 any TOML form qb accepts, no longer fails the qb check), ADR-0118 section 4.1 (only by naming the other entry points; its files keep the subset)
Amended: 2026-11-30, sections 5 to 7 (`parse_lenient`), after the live install failed on the next form
Relates to: ADR-0121 (doctor checks the qb login credential)

## Context

`paseka doctor` reads qb's gateway config `~/.config/qb/gateway.toml` with `paseka-toml-subset`
(ADR-0121). qb's own documented config holds floats: a login's `spend_cap = 10.0` and the
per-model prices (`input = 4.0`, `cache_read = 0.2`). The subset refuses floats, so on a live
install doctor printed `FAIL qb: ... but gateway config ...: line 40: floats are not supported`
for a file the gateway accepts and serves, and the owner could get a green doctor only by
deleting real settings. ADR-0121's Consequences named this case and left it to its own ADR.

With sections 1 to 4 deployed, the live install's doctor stopped at the next line of the same
file: `line 129: dotted keys are not supported`. qb's gateway config (qb's `docs/config.md` at
the pin of `ecosystem.lock`) also uses quoted keys in table names (`[prices."model-a"]`), dotted
tables (`[fronts.messages]`, `[fronts.openai]`), dotted arrays of tables (`[[fronts.clients]]`,
`[[routes.chain]]`), inline tables (`models = { ... }`, a `chain` of `{ vendor, model }`) and an
octal `socket_mode = 0o660`. qb reads the file with a full TOML parser, so any TOML form may
appear in it; doctor needs only the `name` and `credentials` of each `[[logins]]` and the `alias`
and `logins` of each `[[routes]]`.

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
5. `paseka-toml-subset` gains a third entry point, `parse_lenient`, for files of other programs:
   it reads every TOML form and keeps only the entries whose value `Value` holds. On top of
   `parse_with_floats` it reads keys quoted as basic or literal strings and dotted keys, in table
   headers and in entries (a table's or entry's name is its keys joined by `.`, a key that is not
   bare written as a quoted basic string: `prices.model-a`, `fronts.clients`, `a."b.c"`); literal
   strings, multi-line basic and literal strings and all of TOML's escapes as `Value::Str`; and
   it reads to their end and skips, without an entry, inline tables (which may span lines),
   nested or mixed arrays, arrays of floats or booleans, signed, hexadecimal, octal and binary
   integers, integers with underscores, `inf`, `nan`, dates and times. A text that is no TOML is
   still refused with its line: an unterminated string, multi-line string, array or inline table,
   an unknown or malformed escape, an unknown bare value, a malformed float, a key twice in one
   table, a `[name]` twice. TOML's other rules on defining tables (such as `[a]` after `a.b = 1`)
   are the other program's to check; `parse_lenient` checks only what it needs to find each value's
   end.
6. `paseka doctor`'s gateway config reader uses `parse_lenient` instead of `parse_with_floats`.
   It still reads only the keys of ADR-0121; a file whose `[[logins]]` lack a name or a
   credentials path, or that is no TOML, still fails the check naming its line or login.
7. `parse` and `parse_with_floats` are unchanged: no `Value` variant is added, and an entry
   `parse_lenient` skips is absent from the `Document`, so a caller cannot mistake a skipped value
   for one it reads.

## Consequences

- A qb gateway config with float spend caps or prices passes doctor's credential check.
  Since section 5, so does every other TOML form qb accepts (quoted and dotted table names, dotted
  arrays of tables, inline tables, an octal `socket_mode`): doctor's verdict depends only on the
  logins and routes it reads.
- Skipping rather than rejecting fits doctor's job: it checks the credentials, not qb's config,
  which qb validates itself at start. A third entry point rather than a wider `parse_with_floats`
  keeps the meaning of the earlier one; widening the strict `parse` would change the meaning of the
  owner's own files.
- A second entry point rather than a wider `parse`: a user that wants floats asks for them, and
  no existing file of paseka changes meaning.
- `ci/doctor_run.py` writes a float `spend_cap` and a price into its gateway config, and since
  section 5 a `[prices."m"]` table, an inline table, a `[[fronts.clients]]` and a
  `[fronts.messages]`.
