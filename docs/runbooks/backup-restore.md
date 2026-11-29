# Runbook: the local backup and its restore

A manual procedure, never run in CI and never run by an agent: the owner runs it on the deployment
host, as the account that runs the paseka units. It sets up the nightly local backup of ADR-0115
and restores the latest or a chosen snapshot over the live state. Every step names its command,
what it must show, and how to roll it back. A step that fails stops the run: record the command,
its output and exit code and `journalctl --user -u paseka-backup -n 50`, then roll back from that
step upwards.

Placeholders. Fill them on the host only; never write a value into this repository.

| Placeholder | Meaning |
|---|---|
| `<PASEKA_CHECKOUT>`, `<RELEASE_DIR>` | A checkout of the release's commit and the release directory, as in `docs/runbooks/mvp-pilot-cutover.md` 1.3. |
| `<CONFIG_HOME>`, `<STATE_HOME>`, `<CACHE_HOME>` | `$XDG_CONFIG_HOME` (default `$HOME/.config`), `$XDG_STATE_HOME` (default `$HOME/.local/state`) and `$XDG_CACHE_HOME` (default `$HOME/.cache`) of the account. |
| `<SNAPSHOT>` | The ID of the snapshot to restore, from step 2, or `latest`. |
| `<RESTORE_DIR>` | A directory that does not exist yet, on the same file system as the restored paths, e.g. `$HOME/paseka-restore`. |
| `<PATHS>` | The paths of `<SNAPSHOT>` as step 2 lists them, without the staging directory `<CACHE_HOME>/paseka-backup/staging`, separated by spaces. |
| `<STAMP>` | The UTC time of step 5, `date -u +%Y%m%dT%H%M%SZ`. |
| `<HOME>`, `<HIVE_ROOT>` | The account's home and the hive's root, written out: `backup.env` expands no variable. |

The backup runs while the units run: each SQLite database is copied in one read transaction
(ADR-0115 section 5). The repository and its key are under `~/.local/share/paseka-backup/` unless
`<CONFIG_HOME>/paseka/backup.env` names others; keep both together, the repository cannot be read
without its key.

## 1. Install and the first snapshot

```sh
sudo apt-get install restic sqlite3
<PASEKA_CHECKOUT>/deploy/install.sh <RELEASE_DIR>
systemctl --user daemon-reload
systemctl --user start paseka-backup.service
systemctl --user show -p Result paseka-backup.service
~/.local/bin/paseka-backup snapshots
systemctl --user enable --now paseka-backup.timer
systemctl --user list-timers paseka-backup.timer --no-pager
```

To change the defaults of ADR-0115 section 3, write `<CONFIG_HOME>/paseka/backup.env` with mode
0600 before the first start, one `KEY=VALUE` line per key, e.g. a hive root outside the state
directory added to the paths:

```sh
PASEKA_BACKUP_PATHS=<STATE_HOME>/paseka <CONFIG_HOME>/paseka <HOME>/.local/share/paseka <HIVE_ROOT>
```

A repository or a database outside `~/.local/share/paseka-backup` and `<STATE_HOME>/paseka` also
needs its directory writable for the unit: `systemctl --user edit paseka-backup.service` with
`[Service]` and `ReadWritePaths=<the directory>`.

Expected: the install prints `installed ~/.local/bin/paseka-backup` and the two units;
`Result=success`; one snapshot whose paths are the state, config and model directories,
`~/.config/qb` and the directories of the gateway's credentials and data, and the staging
directory; the timer's next run at 04:30 or within 15 minutes after. The journal of the run names
each database it copied (`copied <path>`) and each path it skipped because it does not exist.

Pass: all hold. Fail: `Result=exit-code` with the line `paseka-backup: <step>: <reason>` in
`journalctl --user -u paseka-backup -n 50`; `restic` or `sqlite3` as the step means the package is
missing.

Roll back: `systemctl --user disable --now paseka-backup.timer`, then `rm -r
~/.local/share/paseka-backup <CACHE_HOME>/paseka-backup` to drop the repository.

## 2. Choose the snapshot

```sh
~/.local/bin/paseka-backup snapshots
```

Expected: one line per snapshot with its ID, time, host and paths: the newest of each of the last
7 days and 4 weeks, and the oldest while there are fewer than 7 days of snapshots.
Take `<SNAPSHOT>` and `<PATHS>` from it.

Roll back: nothing to undo.

## 3. Stop the units and the qb gateway

```sh
systemctl --user stop paseka-backup.timer paseka-night.timer paseka-uncertain.timer \
  paseka-hive-watchdog.timer
systemctl --user stop paseka-connectors.service paseka-tg.service paseka-inbox.service \
  paseka-engine.service paseka-hive-mcp.service paseka-night.service paseka-garden.service \
  paseka-memory.service
systemctl --user stop qb-gateway.service
systemctl --user list-units 'paseka-*' 'qb-*' --state=active --no-pager
```

On a host whose engine runs as the system unit (`mvp-pilot-cutover.md` 6.3, case (b)), also
`sudo systemctl stop paseka-engine.service`. Stop anything else that writes under `<PATHS>`, such
as the hive's dispatcher when its root is under `<STATE_HOME>/paseka`.

Expected: the last command lists no unit.

Roll back: start what was stopped, as in step 6.

## 4. Restore into a fresh directory and check it

```sh
~/.local/bin/paseka-backup restore <RESTORE_DIR> <SNAPSHOT>
for p in <PATHS>; do ls -ld "<RESTORE_DIR>$p"; diff -rq "<RESTORE_DIR>$p" "$p"; done
```

Expected: restic's `restoring <Snapshot ...> to <RESTORE_DIR>` and its verification, one line
`restored the database <path>: integrity_check ok` for each database, and `restored snapshot
<SNAPSHOT> of <repository> into <RESTORE_DIR>`. Each path of `<PATHS>` lies under `<RESTORE_DIR>`
at its own absolute path; `diff` names only what changed after the snapshot, and the databases.

Pass: exit 0 and every path present. Fail: `paseka-backup: restore: ...` (the directory is not
empty or the repository is missing), `paseka-backup: check: ...` (a database copy is damaged:
choose an older snapshot).

Roll back: `rm -r <RESTORE_DIR>`.

## 5. Move the restored files into place, keeping the replaced ones

```sh
stamp=<STAMP>
for p in <PATHS>; do
  if [ -e "$p" ]; then mv "$p" "$p.before-restore-$stamp"; fi
  mv "<RESTORE_DIR>$p" "$p"
done
ls -ld <PATHS>
```

Expected: each path holds the restored files, and each replaced directory stays beside it as
`<path>.before-restore-<STAMP>` until the owner confirms in step 7.

Pass: every `mv` exits 0. Fail: `Invalid cross-device link` or a copy instead of a rename means
`<RESTORE_DIR>` is on another file system; stop and roll back.

Roll back: the rollback of step 7.

## 6. Start the units and check them

```sh
systemctl --user start qb-gateway.service
systemctl --user start paseka-engine.service paseka-inbox.service paseka-tg.service
systemctl --user start paseka-memory.service paseka-garden.service paseka-connectors.service \
  paseka-hive-mcp.service
systemctl --user start paseka-uncertain.timer paseka-night.timer paseka-hive-watchdog.timer \
  paseka-backup.timer
~/.local/bin/paseka status; echo "exit $?"
~/.local/bin/paseka doctor; echo "exit $?"
```

Start only the units that ran before step 3 (`systemctl --user is-enabled <unit>`); in case (b),
`sudo systemctl start paseka-engine.service` first.

Expected: `paseka status` prints its lines with every daemon `up` and `exit 0`; `paseka doctor`
prints one `ok` line per check and `exit 0`; a message to the bot gets its answer.

Pass: both exit 0. Fail: a `down` line of `paseka status` or a `FAIL` line of `paseka doctor`:
roll back by step 7.

## 7. Confirm, or roll back

When the owner confirms the restored state, remove the kept directories:

```sh
for p in <PATHS>; do rm -r "$p.before-restore-<STAMP>"; done
find <RESTORE_DIR> -type f | wc -l
rm -r <RESTORE_DIR>
```

Expected: `find` counts 0 files, so `<RESTORE_DIR>` holds only the empty parents of the moved
paths.

Roll back, instead of confirming: stop the units as in step 3, put the kept directories back and
start the units as in step 6:

```sh
for p in <PATHS>; do
  if [ -e "$p.before-restore-<STAMP>" ]; then
    mv "$p" "$p.restored-<STAMP>"
    mv "$p.before-restore-<STAMP>" "$p"
  fi
done
```

Expected: each path holds what it held before step 5; the restored files stay as
`<path>.restored-<STAMP>` until the owner removes them.
