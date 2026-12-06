# ADR-0111: `deploy/install.sh --system` installs the engine's system unit with its drop-in templates

Status: accepted
Date: 2026-11-28
Affects: deploy/systemd, deploy/install.sh, ci/install_run.py, ci/units_run.py, xtask, .github/workflows/ci.yml
Amends: ADR-0042 section 10 (`deploy/install.sh` never runs as root), ADR-0069 section 2 (the
system unit filled by hand)

## Context

- The system unit of ADR-0069 section 2 and the gateway proxy of its section 4 carry placeholders
  that the runbook filled with `sed`. The sandbox the pilot ran with was more than that unit: the
  owner host wrote drop-ins by hand that hide the home behind a tmpfs, bind back the engine's own
  paths and the secretary's data, and deny more secret paths. A fresh server had no copy of them.
- Those drop-ins hold the host's paths. Hard rule 7 keeps them out of the repository, so a copy
  must be a template whose paths are parameters.

## Decision

1. `deploy/systemd/system/ulei-engine.service.d/` ships four templates, read in name order:
   `10-host.conf` (more `InaccessiblePaths=`, parameter `ULEI_HOST_DENY`), `20-home-allowlist.conf`
   (the home behind `TemporaryFileSystem=<home>:ro`, the engine's binary, config, state directory
   and attachments bound back), `30-secretary-health.conf` (the secretary's checkout, brain, health
   log and health data bound) and `40-owner-full-access.conf`. 40 resets `TemporaryFileSystem=`
   and `InaccessiblePaths=` and sets again the runtime directory's tmpfs and the Docker socket's
   denial; it keeps the binds, so what 20 and 30 make writable stays writable.
2. `deploy/install.sh --system ACCOUNT [--params FILE] [--owner-full-access] [--root DIR]` runs as
   root and fills the system unit, the proxy's two units and the drop-ins for the account's name,
   uid and home (from `getent passwd`) and the `KEY=VALUE` lines of FILE, a host file outside the
   checkout; the values are absolute paths of `[A-Za-z0-9._/@+-]`, an unknown key fails. It puts
   them into `/etc/systemd/system` (under DIR with `--root`, which needs no root). A drop-in with
   a placeholder no input fills is skipped with one line; 40 is written only with
   `--owner-full-access`. It writes through `place`: the same bytes stay, other bytes are replaced
   and named, and it removes nothing, so a host drop-in of its own stays. It calls no `systemctl`.
   No C9 key carries the parameters: they are the root's input, not the account's config.
3. `cargo xtask personal` fails on any file under `deploy/` holding a word, or a `/home/<word>`
   path, whose FNV-1a 64 hash is in its list: the owner host's home path and the repository names
   its drop-ins named. The list holds only hashes, so the check names no fragment. CI job
   `architecture` runs it.
4. `ci/install_run.py` covers the mode in scratch roots; `ci/units_run.py system` installs the
   candidate through it, requires `systemd-analyze verify` to accept the units with all four
   drop-ins and the manager's lists with and without 40, then runs its turns without drop-ins
   (20 hides the home where its synthetic config keeps the soul file).

## Consequences

- The runbook's part 6.3 installs and re-installs the system unit with one command, and lists the
  drop-ins, their order, parameters and rollback in one place.
- The qb gateway's own unit carries `RuntimeDirectoryPreserve=yes`, and `ulei-qb-proxy` of
  ADR-0069 section 4 keeps the engine's view of the gateway stable: no qb drop-in is shipped.
- 20 is installed on every run, since its only parameter is the account's home; an owner who wants
  the home reachable chooses 40.
