# ADR-0173: Compatibility baseline: v0.1.0-alpha.9; installs and formats before it are unsupported

Status: accepted
Date: 2026-12-06
Affects: none
Amends: ADR-0117 (section 3, no refusal of drop-ins 10 to 40 without 05)
Relates to: ADR-0114 (`deploy/bootstrap.sh`, its reruns and upgrades), ADR-0068 (section 5, the hive's migrations), ADR-0113 (the move from the old names), ADR-0171 (releases with the garden's model), ADR-0172 (the C9 keys and journal versions cut before alpha.9), ADR-0175 (the plugins' paths from before alpha.9)

## Context

- Until 2026-12-06 paseka had no users: only the owner's own test hosts ran it, reinstalled at
  will. The tree still carried code for installs older than anything that runs: migration chains
  of the stores, readers and aliases of old names and formats, "if an old X exists, convert it"
  branches in the bootstrap and the installer, fixtures of older releases, and docs that told an
  older install how to move.
- The owner's first directive of 2026-12-06, before the release: pre-alpha, zero users, no upgrade
  paths. Wave 4 began cutting that code (ADR-0172 for the C9 keys and the journal's versions).
- The same day the owner tagged v0.1.0-alpha.9 and a first user installed it. The owner's second
  directive: from now on backward compatibility is required.

## Decision

1. **Installs and formats from before v0.1.0-alpha.9 are unsupported.** Their shims, migrations
   from them, readers of their formats, fixtures and docs may be cut. A store, file or config key
   of such an install is refused with one clear error that names it and says to reinstall or
   remove it; it is never ignored silently.
2. **v0.1.0-alpha.9 is the compatibility baseline.** Everything it writes keeps working in every
   later release: the stores and journals, `paseka.toml` and the other config files, the plugins'
   schemas and data, the hive's database and `hive.toml`, the garden's model asset, qb's binary
   and config, and the bootstrap's records.
3. **Rerunning the install command upgrades an alpha.9 install in place**, keeping its config,
   credentials, data and qb (an older qb than a new pin is replaced, ADR-0114). The command runs
   the `bootstrap.sh` of the release it installs (ADR-0114, amended 2026-12-06), so the script of
   every later release upgrades alpha.9, and a change of `main`'s script reaches an install with
   the next tag.
4. **A later format change comes with a real migration** from the alpha.9 shape and from every
   release after it, tested on a fixture of that shape. Removing or renaming a contract field
   stays a breaking change with a major bump and an ADR (AGENTS.md hard rule 3).

`AGENTS.md` carries the rule among its conventions; `docs/install.md` and `docs/install-agent.md`
say that an upgrade starts from alpha.9.

## Consequences

- What wave 4 merged before the tag is part of alpha.9 and so of the baseline. A change after the
  tag drops nothing alpha.9 writes.
- In the deploy files: `deploy/install.sh --system` no longer refuses drop-ins 10 to 40 without
  05, which only a host installed before ADR-0117 has; the move of a host under the old names
  leaves `docs/install.md`. The bootstrap's upgrade behaviour stays: a qb older than the pin
  replaced, `qbd.toml` rewritten for a new bearer, root mode taking the profile of the account's
  own record, the `paseka.toml` merge adding the template's new keys, and units outside the
  profile disabled.
- An install of an earlier pre-release is removed with `--uninstall` and installed again.
