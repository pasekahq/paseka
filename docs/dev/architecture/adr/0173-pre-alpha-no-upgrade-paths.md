# ADR-0173: Until v0.1.0 there are no upgrade paths, migrations or compatibility shims; installs are fresh

Status: accepted
Date: 2026-12-06
Affects: none
Amends: ADR-0114 (section 2, a qb older than the pin is refused), ADR-0117 (section 3, no refusal of drop-ins 10 to 40 without 05)
Relates to: ADR-0114 (`deploy/bootstrap.sh`, its reruns), ADR-0068 (section 5, the hive's additive migrations), ADR-0113 (the move from the old names), ADR-0117 (the engine's optional sandbox), ADR-0171 (releases with the garden's model), ADR-0172 (the C9 keys and journal versions cut under this rule)

## Context

- paseka is pre-alpha: v0.1.0 has not been released, and nobody runs it but the owner's own test
  hosts, which are reinstalled at will.
- The tree still carries code for installs that do not exist: numbered migration chains of the
  stores, readers and serde aliases for old names and formats, "if an old X exists, convert it"
  branches in the bootstrap and the installer, fixtures of older releases, and docs that tell an
  older install how to move. Each costs review, tests and CI time, and each is a path a fresh
  install never takes, so it is the least tested code.
- The owner's directive of 2026-12-06, before the v0.1.0-alpha.9 release: pre-alpha, zero users,
  no upgrade paths.

## Decision

1. **Until v0.1.0 nothing carries an upgrade path.** No migration, no compatibility reader, no
   serde alias for an old name, no branch that converts an old file, no fixture or doc of an
   older release. What exists is removed, not maintained.
2. **The fresh format is the only one.** A numbered migration chain is squashed so that a fresh
   store is created directly in its final shape, byte for byte the schema a fresh install had
   after all migrations, and the chain is dropped.
3. **An old store, file or config key found at run time is refused** with one clear error that
   names it and says to reinstall or remove it. It is never converted and never ignored silently.
4. **What stays:** idempotent reruns of the same release (a failed install run again, a daemon
   restart), a switch of profile or mode on the same release, and repairs of the same release's
   own files. When something serves both an older release and one of these, it stays.
5. **Contracts:** removing a field is still a breaking change, a major bump with an ADR (AGENTS.md
   hard rule 3), through the generator; that ADR cites this directive in its context.
6. **Installs are fresh.** A newer release over an older install works only while it reads what
   the older one wrote; otherwise the owner uninstalls, removes what the error names and installs
   again. Installing an older release over a newer one is no rollback.
7. **The rule ends at v0.1.0.** From then on, how a release moves the stores and config of the
   one before is decided in its own ADR.

`AGENTS.md` carries the rule among its conventions; `docs/install.md` and `docs/install-agent.md`
tell the owner and the installing agent what a newer release means.

## Consequences

- Wave 4 of 2026-12-06 removes the legacy of the contracts, the stores, the plugins, the hive and
  the deploy files under this record. In the deploy files: `deploy/install.sh` no longer refuses
  the drop-ins of a host installed before ADR-0117 (they cannot exist), and `deploy/bootstrap.sh`
  refuses a qb older than the pin instead of replacing it.
- Kept as same-release behaviour of the bootstrap: `qbd.toml` rewritten when it does not admit
  the gateway's bearer (a bearer made again), root mode taking the profile of the account's own
  record (an account install that root mode later completes), the `paseka.toml` merge adding the
  template's keys (a switch to profile full) and units outside the profile disabled (a switch to
  profile minimal).
- An owner's test host on an older pre-release may need a fresh install for a newer one.
