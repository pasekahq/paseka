# ADR-0158: The hive ships in the paseka release and one install puts it in place

Status: accepted
Date: 2026-12-02
Affects: hive-py, deploy/install.sh, deploy/bootstrap.sh, deploy/systemd, ci/release.sh, crates/core
Amended by: ADR-0173 (amendment of 2026-12-07: no downgrades; an older release installed again is no rollback)
Relates to: ADR-0068 (the hive in `hive-py/`, its locks and compatibility promise), ADR-0042
section 10 (the release and its install script), ADR-0109 (the build identity), ADR-0112 (the
GitHub release), ADR-0114 (`deploy/bootstrap.sh`), ADR-0153 section 2 (one tag for all of paseka,
the hive included)

## Context

The Rust binaries come from a release (a CI artifact or a GitHub release of a tag) and
`deploy/install.sh` installs them; a rerun of an older release is the rollback. The Python hive of
`hive-py/` does not: a deployment runs it from a git checkout, with a venv it made by hand and
units it wrote itself, and updates it with `git pull` or a cherry-pick. That checkout drifts from
the release the binaries come from, a new user has no documented way to install it, and nothing
says which hive runs beside which binaries. ADR-0153 already says one tag versions all of
paseka, the hive included.

The owner asked for one install that puts and upgrades everything, and a README a new person can
follow quickly.

## Decision

### 1. What the release holds

`ci/release.sh` adds the hive to every release directory, listed in `SHA256SUMS` like any file:

- the tracked files it runs from: `hive-py/hive/`, `hive-py/scripts/`, `hive-py/texts/`,
  `hive-py/config.example.toml`, `hive-py/requirements.lock` and `hive-py/bin/paseka-hive`;
- `hive-py/VERSION`, the build identity of ADR-0109, the same string every binary's `--version`
  prints;
- `hive-py/wheels/`, the wheel of each pin of the runtime lock, fetched by
  `pip download --require-hashes` from that lock. Today that is one wheel, `cronsim`.

So a release is self-contained and installs without a network. The hashes of the lock fix the
wheels' bytes, so the reproducibility check of ADR-0042 still holds. The tests, the test lock and
the hive's `AGENTS.md` stay out.

A wheel must be pure Python (`py3-none-any`). The installer unpacks it itself, so a host needs
neither pip nor the `python3-venv` package. Ubuntu 24.04 has `python3` but not `python3-venv`, so
`python3 -m venv` fails there while `python3 -m venv --without-pip` works. A runtime dependency
with compiled code would need this ADR amended. The rule for a new package (ADR-0068 section 3)
is unchanged.

### 2. What the installer does

`deploy/install.sh RELEASE_DIR`, run as the account, after it has checked the whole `SHA256SUMS`
(`--verify` now also requires `hive-py/VERSION`, `hive-py/bin/paseka-hive`,
`hive-py/scripts/hive.py` and `hive-py/requirements.lock`):

1. **Stage, before any binary.** It copies the hive's files into
   `${XDG_DATA_HOME:-~/.local/share}/paseka/hive/releases/<identity>/`, with mode 0644, or 0755
   for `bin/`. It makes a venv there with `python3 -m venv --without-pip`, unless one with the
   same python version and wheels exists, and unpacks each wheel into it after it has found the
   wheel's sha256 in `requirements.lock`. It builds the venv beside the release and moves it into
   place, so a broken run never leaves half a venv.
2. **Check and migrate.** When `${XDG_CONFIG_HOME:-~/.config}/paseka/hive.toml` exists, it runs
   `paseka-hive migrate` of the new release on it. That loads the config with the new code, so a
   key the new release needs and the config lacks fails here. It also opens the store, which
   applies the release's additive migrations, `store.connect` as before. A refusal fails the
   install with one `install.sh: hive: ...` line. No binary has been written at that point and
   `current` is unchanged. The migration is additive (ADR-0068 section 5), so the running older
   dispatcher keeps working on the migrated store, and so does an older release after a rollback.
3. **Switch, after the units.** It points `hive/current` at the release and `hive/previous` at
   the one before. It removes every other release directory and links `~/.local/bin/paseka-hive`
   to `hive/current/bin/paseka-hive`. A running dispatcher keeps its own release directory, which
   is `previous` now, until it is restarted.

Without `python3` 3.12 or newer it prints one `skipped the hive` line and installs the rest. It
never writes `hive.toml` or the hive's store. The store stays where the config's `db` puts it.

A **rollback** is the same as for the binaries: run `install.sh` (or `bootstrap.sh
--release-dir`) on the older release. Its directory is still there as `previous`, or the install
puts it back.

### 3. The command and the units

`hive-py/bin/paseka-hive` is a small `sh` script that resolves its own link. It runs
`scripts/hive.py` of its release with that release's venv. `paseka-hive steward ...` runs
`hive_steward.py` and `paseka-hive rotation ...` runs `hive_worktree_rotation.py`.
`paseka-hive --version` prints `paseka-hive <identity>`. `hive.py` gets the subcommand `migrate`,
which connects, which migrates, and exits.

`deploy/systemd/` gets these user units:

- `paseka-hive.service`: the dispatcher, `paseka-hive daemon --interval 10`, in `paseka.slice`
  with `KillMode=process`, as the hive ran before.
- `paseka-hive-steward.service` and its daily timer: `paseka-hive steward --apply` in
  `background.slice`.
- `paseka-hive-rotation.service` and its 4-hourly timer: `paseka-hive rotation --apply` in
  `background.slice`.

Each sets `HIVE_CONFIG=%E/paseka/hive.toml` and starts only when that file exists
(`ConditionPathExists`). None has a sandbox: the hive runs gates, scripts, git and model turns as
the account, and its heads run in transient units of their own. Job `systemd-units` gives them
the exposure threshold 9.4 they measure. A deployment whose config lives elsewhere links it to
`hive.toml`.

### 4. bootstrap and doctor

`deploy/bootstrap.sh` enables and starts `paseka-hive.service`, `paseka-hive-steward.timer` and
`paseka-hive-rotation.timer`, in any profile, while `hive.toml` exists. It restarts them on an
upgrade like the other units it enabled, and treats a switch of `hive/current` as a change.
Without `hive.toml` it says the hive is installed and off. `--uninstall` also removes the hive's
releases and `paseka-hive`, and keeps `hive.toml` and the store.

`paseka doctor` gets a `hive` check between `qb` and `bot`:

- `ok` when no hive is installed and there is no `hive.toml`;
- `ok` when the hive's `current/VERSION` is the binaries' own build identity;
- `FAIL` when the hive is of another release, or when `hive.toml` exists without a hive.

`paseka status` is unchanged: its budget is one file open (`ci/budgets.sh`), and the hive's
version is a file read, so the version check is in `doctor`.

## Consequences

- One `bootstrap.sh` run or one `install.sh` run installs and upgrades the binaries, the hive
  with its venv, and the units, and migrates the hive's store. A hive checkout and `git pull` are
  no longer part of a deployment. `docs/install.md` and the README say how.
- A deployment that runs the hive from a checkout moves once: write or link `hive.toml`, point
  the callers that name the old checkout (`hive_command` of `paseka.toml`, `HIVE_CLI` of
  `hive-watchdog.env`, the hive's own `card_show_command`) at `~/.local/bin/paseka-hive`, then
  swap its old units for the three above (`docs/install.md`, "Hive").
- A hive change reaches a host only with a release, like any other change. Carrying a commit by
  hand to the hive alone is no longer possible without leaving the release.
- The release grows by about 0.7 MB of Python source and one 14 kB wheel.
