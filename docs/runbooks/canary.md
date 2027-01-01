# Runbook: the canary

An optional procedure for an owner who wants their own install to run the newest builds first:
every night the install is updated to the newest nightly (on Friday and Saturday to the open
release candidate), and an update whose `paseka doctor` is red is rolled back to the release, the
config and the database schemas of just before it. The decisions are ADR-0153 (amendment of 2026-12-08); the project's own
canary is the maintainer's secretary, as `RELEASING.md` of `pasekahq/.github` says.

It is **off by default**: `deploy/bootstrap.sh` neither installs nor enables it. It needs the
backup of [backup-restore.md](backup-restore.md) set up and green, `python3` 3.11 or newer, and,
for `bootstrap = "root"`, password-less `sudo` for the account. It never downgrades: a release
that is not newer than the installed one by semver, or that lacks code of `main` the installed one
has, is no update.

The installed build must be a release. A build of `main` between two releases
(`<tag>-<commits>-g<hash>` in `paseka --version`) cannot be installed again after a bad update, so
the canary reports `failed` with `is no release` until you install a release that has its code.

## What a night does

`paseka-canary.timer` starts `paseka-canary run` at about 04:00 local time.

1. **Choose.** Release candidates on the days of `candidate_days` (Friday and Saturday: after the
   Thursday cut until the Saturday release): the newest open `v0.M.P-rc.N`. Every other day: the
   newest release GitHub lists that is no candidate (the nightly of `main`). GitHub often starts
   the nightly hours late: when tonight's is not listed and `main` has something newer than the
   newest release, the run waits for up to `nightly_wait` seconds (3.5 hours by default), then goes on
   with what there is, and the report says which nightly was missing. The nightly is made of the
   newest commit of `main` with green CI, but the wait looks at the head of `main`: when only
   commits with red or unfinished CI are newer, the run waits the whole time for a nightly that is
   not made. Nothing newer than the
   installed release (the identity of `~/.local/bin/paseka-install.record`), or it lacks the newest
   commit of `main` the installed one has (GitHub's comparison): the night ends here and, unless a
   nightly was missing, reports nothing.
2. **Snapshot.** `systemctl --user start paseka-backup.service`, then its new snapshot in
   `repository` tagged `canary` and `canary-<YYYYMMDDTHHMMSS>`, the run's own tag (restic gives a
   snapshot a new id when its tags change, so the run finds it again by that tag); `canary` must be among `keep_tags` of
   `[retention]` in `backup.toml`, so that no retention forgets it. Then it keeps in
   `~/.local/state/paseka-canary/previous` what a rollback needs: the config directory and a copy
   of each database, the backup run's or, of one Litestream ships, its own. Without room on the
   disk for those copies and 3 GiB more the night ends as `failed`, nothing changed.
3. **Update.** The install command of the README for this account with `--channel nightly --tag
   <release>`: the script of `bootstrap_url` piped into `sudo -n timeout ... sh -s -- --user
   <account>` (`bootstrap = "root"`, as the README installs) or into `timeout ... sh -s` as the
   account (`"account"`, without the root steps such as qb). An install that runs over an hour is
   stopped with everything it started and counts as failed.
4. **Doctor.** `paseka doctor`, retried for `doctor_wait` seconds while the units start; one that
   does not end within 5 minutes is red.
   **Green:** the update stays, and the older snapshots tagged `canary` go back to the retention.
   **Red** (or a failed update): the account's running units of paseka and qb and the Hive's runs
   (`hive-run-*`) stopped, timers first, the config directory put back, each database whose schema
   the update changed put back as it was before the update, the previous release installed again
   with `--tag <previous>`, the units started, and the doctor again. Nothing of this needs the new release to work. A replaced file stays as
   `<path>.before-restore-<STAMP>`. What was written since the update stays, but for the config and
   those databases. A database that cannot be put back does not stop the rest; the outcome is then
   `restore-failed`, as it is when the doctor is still red. While a unit still runs after its stop,
   nothing is put back: the new release stays, its units are started again, and the outcome is
   `restore-failed` with the units that ran on.
5. **Report.** The run's report goes to `~/.local/state/paseka-canary/last.json` and a line to `history.log` beside it. `paseka-canary-report.timer` at about
   08:00 publishes it once to the owner inbox as a `task_result` event, so the secretary tells
   the owner in the morning which release runs, or what failed and what was restored. When a run is
   still going at 08:00, the report waits for its end. A report that has not gone out when the next
   run ends (an inbox that was down) waits beside it as `unsent-<started>.json` and goes out first.
   A report file that is not valid JSON is logged once and moved aside as `<file>.invalid`.

The unit stops a run after 13 hours, more than the limits of its steps together; a larger
`nightly_wait` or `doctor_wait` needs a larger `TimeoutStartSec`. A run that is stopped
(`systemctl stop`, a shutdown) saves its report first, `failed` before the update and
`restore-failed` after its start, and asks for the units of before the update to start again. With
`bootstrap = "root"` it cannot end root's install, which may go on after it.

Once the state after a rollback is confirmed, the owner removes the
`<path>.before-restore-<STAMP>` files (beside a replicated database also
`.<name>-litestream.before-restore-<STAMP>`), and the tag `canary` of a snapshot no longer needed
(`restic ... tag --remove canary <id>`).

Not covered: an engine that runs as the system unit (case (b) of `mvp-pilot-cutover.md` 6.3),
and repositories that need keys in restic's environment (the `r2` copy of the stash); name a
local, `rclone:` or `sftp:` repository of `backup.toml` as `repository`. Root's files outside the
account (qb's `/etc/qb/qbd.toml`, `/usr/local/bin/qb`) are not put back: the reinstall of the
previous release writes its own. Nor is a file of the state directory that is no database: the
snapshot has it as it was.

## Turn it on

From a checkout or the source archive of the release you run:

```sh
python3 deploy/canary/paseka-canary.py install
install -m 0600 deploy/canary/canary.example.toml ~/.config/paseka/canary.toml
${EDITOR:-vi} ~/.config/paseka/canary.toml ~/.config/paseka/backup.toml   # repository; keep_tags with "canary"
~/.local/bin/paseka-canary run --dry-run; echo "exit $?"
```

Expected: `install` prints the script and the four units it put in place and `enabled nothing`;
the dry run prints `canary: dry-run: would update <installed> -> <release> after a snapshot of
<repository>` (or `canary: unchanged: ...` when nothing is newer), exit 0. A line `canary:
failed: no update: ...` names what is missing.

Then, once:

```sh
systemctl --user enable --now paseka-canary.timer paseka-canary-report.timer
systemctl --user list-timers 'paseka-canary*' --no-pager
```

Expected: the canary's next run at about 04:00 and the report's at 08:00.

An update of paseka does not update the canary itself. When `deploy/canary/` changes, run
`python3 deploy/canary/paseka-canary.py install` again from a checkout or the source archive; it
keeps `canary.toml` and the timers as they are.

## Watch it

```sh
~/.local/bin/paseka-canary status
journalctl --user -u paseka-canary -n 100 --no-pager
cat ~/.local/state/paseka-canary/history.log
```

The outcomes: `unchanged` (nothing newer), `updated` (kept, doctor green), `restored` (the
release failed; the previous release is back and green), `restore-failed`
(the release failed and the rollback did not end green: the install needs a hand; the report's
steps say what is missing, and the snapshot it names restores all by the backup runbook from step
4), `failed` (no update was tried: the
reason is in the summary, e.g. the backup run failed).

A run or a report that exits non-zero fails its unit, whose `OnFailure=` starts
`paseka-alert@paseka-canary.service` (or `@paseka-canary-report.service`): the failure goes to the
agent as a `unit_failed` event of the owner inbox with the unit's `Result` and its journal's tail,
and only when the inbox cannot take it does the owner get a Telegram notice directly ([the
systemd units](../systemd.md)).

## Turn it off

```sh
systemctl --user disable --now paseka-canary.timer paseka-canary-report.timer
```

Or set `enabled = false` in `canary.toml`: a run then prints `the canary is off` and changes
nothing. Remove `~/.local/bin/paseka-canary`, the four `paseka-canary*` units in
`~/.config/systemd/user` and `~/.local/state/paseka-canary` to remove it.

## Checked in CI

Workflow `canary.yml` (`ci/canary_run.py`) runs the script on a disposable install on a fresh
runner VM: an install of an older release, a red night (an update that leaves a config and a garden
the older release refuses and a doctor that fails, rolled back to the older release with its config
and garden, every unit active and the real doctor green), a red night
whose install fails with the engine stopped, a green night (the update kept, only its snapshot keeping the
tag `canary`) and the morning report, published once.
