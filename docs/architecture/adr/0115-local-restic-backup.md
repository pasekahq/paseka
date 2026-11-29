# ADR-0115: A nightly local restic backup of the account's paseka and qb state, by a user timer

Status: accepted
Date: 2026-11-29
Affects: deploy/backup.sh, deploy/systemd, deploy/install.sh, deploy/bootstrap.sh, ci/install_run.py, ci/bootstrap_run.py, ci/backup_run.py, .github/workflows/ci.yml, docs/runbooks/backup-restore.md
Relates to: ADR-0057 (encrypted external backups)
Amends: ADR-0114 (`bootstrap.record` keeps the backup script beside the unit files)
Amended by: ADR-0118 (`paseka-backup` is a Rust release binary over restic with `backup.toml`, module manifests, several repositories and reused SQLite snapshots; `backup.env` is refused)

## Context

- The deployment keeps its state in files of one account: SQLite stores under the state
  directory, most in WAL mode (ADR-0108), the config with its token files, the garden's model
  files and qb's gateway config and credentials. Nothing copies them; a broken disk or a bad
  upgrade loses them.
- ADR-0057 designs the external copy: a `paseka-backup` binary that encrypts a snapshot with age
  for a target off the host. It quotes the owner's rule that data on the server is not encrypted
  and only external backups are. A copy on the same host is the layer under it: it answers a
  deleted directory or a broken upgrade, not a lost host.

## Decision

1. Scope. A local backup on the deployment host, in a restic repository of the same account,
   with no external target and no encryption beyond restic's own. Restic always encrypts its
   repository; the key is a generated password file beside the repository, so the copy is only
   trivially keyed, as the owner's rule allows for data on the server. ADR-0057 stays the plan
   for the external encrypted copy and is not changed by this record; a later external copy can
   take this repository's latest snapshot as its input.
2. Restic from the Ubuntu 24.04 package `restic` (universe, version 0.16.4, kept current by
   `noble-updates` and `noble-security`), installed by the owner with `apt-get install restic
   sqlite3`. The package brings its security fixes with the host's updates, and no release binary
   needs a pin and a checksum here. Restic before 0.17 has no `--insecure-no-password`, so the
   script makes the key on the repository's first use: 32 random bytes in hex, mode 0600, at
   `PASEKA_BACKUP_PASSWORD_FILE` beside the repository. Losing that file loses the repository.
3. The script `deploy/backup.sh`, installed by `deploy/install.sh` as
   `$HOME/.local/bin/paseka-backup`, has the modes `backup`, `restore TARGET [SNAPSHOT]` and
   `snapshots`. It reads `$XDG_CONFIG_HOME/paseka/backup.env` (KEY=VALUE lines, never executed)
   over its defaults, so the timer's run and a restore by hand use the same values; the unit adds
   no value of its own beyond the XDG directories its specifiers name. No C9 key.

   | Key | Default |
   |---|---|
   | `PASEKA_BACKUP_REPOSITORY` | `$HOME/.local/share/paseka-backup/repo` |
   | `PASEKA_BACKUP_PASSWORD_FILE` | `$HOME/.local/share/paseka-backup/password` |
   | `PASEKA_BACKUP_PATHS` | `$XDG_STATE_HOME/paseka $XDG_CONFIG_HOME/paseka $HOME/.local/share/paseka` |
   | `PASEKA_BACKUP_QB_DIR` | `$HOME/.config/qb` |
   | `PASEKA_BACKUP_KEEP` | `--keep-daily 7 --keep-weekly 4` |

4. Covered paths: the paseka state directory (`%S/paseka`, ADR-0042 section 3: the inbox, the
   engine's journal and files, the archive, the garden, the connectors' state, the night's
   reports, the hive's default root), the config directory (`%E/paseka`: `paseka.toml`, the
   token files, the env-files), the model directory `~/.local/share/paseka`, and qb's account
   paths as qb documents them at the pin of `ecosystem.lock`: the config directory
   `~/.config/qb` of its user units (`gateway.toml`, `agent.toml`, `qbd-bearer`) and the
   directories of the files `gateway.toml` names (`credentials` of each login,
   `qbd_bearer_file`, `spend_file`, `audit_file`, `[usage] file`, `[batches] file`,
   `token_file`, `grace_file`; qb `docs/config.md`, "Gateway config"), which have no default
   location. A path that does not exist is skipped with one line; a path that holds the home is
   refused. Not covered: the system `qbd` state under `/var/lib/qb` and its config under
   `/etc/qb`, which the account cannot read; the vendor CLI credentials a `qb agent` reads; the
   gateway's files when the gateway runs as another account; anything outside these paths, such
   as a hive root elsewhere, unless `PASEKA_BACKUP_PATHS` names it.
5. Consistency: every file under the covered paths that starts with the SQLite header is copied
   with `VACUUM INTO` on a read-only `sqlite3` connection with a 10 s busy timeout, into the
   staging directory `$XDG_CACHE_HOME/paseka-backup/staging` at its own absolute path, and set to
   rollback journal mode there so that a restored database is one file; each daemon sets its own
   journal mode on open. `VACUUM INTO` runs in one read transaction, so the copy is the state of
   one commit while WAL writers go on; the online backup API of `.backup` copies in steps of 100
   pages and restarts on each write of another process, which a busy store can repeat without
   end (the same reasoning as ADR-0057 section 6). Stopping the writing units was rejected: the
   owner's assistant would be down each night and the hive's heads write outside the paseka
   units. The snapshot holds the live paths without each database and its `-wal`, `-shm` and
   `-journal` files, and the staging directory; `restore` moves each copy back to its path. The
   staging needs free space for one copy of every database during the run.
6. Retention: after a successful snapshot only, `restic forget --group-by host --prune` with
   `PASEKA_BACKUP_KEEP`, by default 7 daily and 4 weekly snapshots: the newest of each day and
   ISO week, and, while a bucket has counts left, also the oldest snapshot, as restic 0.16's
   policy does. Grouping by host keeps the policy across a change of the covered paths.
7. Units. `paseka-backup.service`: oneshot in `background.slice` with the idle IO class (ADR-0103),
   `ExecStart=%h/.local/bin/paseka-backup backup`, the sandbox of `paseka-night.service` with
   `AF_UNIX` only, writable only the repository's directory, `%S/paseka` (a read-only SQLite
   connection to a WAL database still writes its `-shm`) and its cache directory; a repository
   or a database elsewhere needs a drop-in with `ReadWritePaths=`. `paseka-backup.timer`: nightly
   at 04:30 with up to 15 minutes' delay, `Persistent=true`. `deploy/install.sh` installs both
   and prints the timer's enable line; it enables nothing. `deploy/bootstrap.sh` (ADR-0114)
   enables the timer in its `full` profile while `restic` and `sqlite3` are on `PATH`, root mode
   installing their packages first, and keeps
   `~/.local/bin/paseka-backup` in `bootstrap.record` when `install.sh` installed it new, so
   `--uninstall` removes it with the unit files.
8. Restore: `paseka-backup restore TARGET [SNAPSHOT]` restores into an absent or empty directory
   with `restic restore --verify`, moves the database copies into place under it and checks each
   with `PRAGMA integrity_check`. Moving the files into the live paths is the runbook's
   (`docs/runbooks/backup-restore.md`), with the units stopped and the replaced directories kept.
9. Failures: every step that fails exits 1 with one stderr line `paseka-backup: <step>: <reason>`
   (usage exits 2); a missing restic, sqlite3 or flock is the line of that tool.
10. CI: job `systemd-units` runs `ci/backup_run.py`: the installed service backs up synthetic
    paseka and qb directories while a WAL database is written, the directories are deleted and
    restored and checked byte for byte and by `integrity_check` and rows, a second and a third
    run leave the snapshots the retention keeps, and the failure lines are checked.

## Consequences

- One more unit pair and a shell script; no binary, crate, dependency or budget row changes.
- The repository lives on the same disk as the data: it does not survive the host. The external
  copy of ADR-0057 is still needed for that.
- The key file is in clear beside the repository; anyone who can read the account's files can
  read the backup, as they can the data itself.
