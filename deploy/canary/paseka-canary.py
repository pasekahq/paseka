#!/usr/bin/env python3
"""paseka-canary: the nightly canary update of one paseka install (ADR-0153, amendment of 2026-12-08).

An install that runs the newest builds before anyone else, and undoes an update whose doctor is
red. Off unless ``canary.toml`` beside ``paseka.toml`` says ``enabled = true``; nothing here is
installed or enabled by ``deploy/bootstrap.sh``. The procedure is docs/runbooks/canary.md.

    paseka-canary [--config FILE] run [--mode nightly|candidate] [--dry-run]
    paseka-canary report
    paseka-canary install
    paseka-canary status

``run`` (timer ``paseka-canary.timer``, about 04:00): waits up to ``nightly_wait`` seconds for
tonight's nightly, which GitHub often starts late, chooses the release, and when it is newer than the installed one takes a restic snapshot of the install (``paseka-backup.service``,
then the snapshot tagged ``canary`` and ``canary-<local time>``), updates with ``deploy/bootstrap.sh
--channel nightly --tag <release>`` and runs ``paseka doctor``. A green doctor keeps the update
and gives the older ``canary`` snapshots back to the retention. A failed update (also one stopped
after an hour) or a red doctor (also one that does not end) is rolled back with what the run kept
of before the update in ``<STATE_HOME>/paseka-canary/previous``, so it needs nothing of the new
release: the units and the Hive's runs stopped, the config directory put back, each database whose
schema the new release changed put back from its copy of before the update, the replaced files kept, the previous release installed again with ``--tag <previous>``,
the units started and the doctor run again. The snapshot stays for a rollback by hand. Every run
writes its report to ``<STATE_HOME>/paseka-canary/last.json``, also one that SIGTERM ends.
The release: on the days of ``candidate_days`` (Friday and Saturday by default, after the
Thursday cut) the newest open release candidate ``v0.M.P-rc.N``, else the newest release GitHub
lists that is no candidate (channel nightly's newest but for candidates). A release that is not
newer than the installed one by semver, or that lacks code of main the installed one has, is no
update. An installed build that is no release is not updated: a rollback could not install it again.
``report`` (timer ``paseka-canary-report.timer``, about 08:00, after a run that is still going): publishes the last run's report
and those of earlier runs that have not gone out, each once, to the owner inbox as a ``task_result`` event signed with the inbox's ``producer.key``, so
the secretary tells the owner in the morning. A night without an update publishes nothing, unless
its nightly was missing.
``install`` copies this script to ``~/.local/bin/paseka-canary`` and its units beside it into
``~/.config/systemd/user``; it enables nothing.
Exit 0 when the run did what its report says (also a restore after a red doctor); 1 when the
canary could not run or could not restore; 2 on a wrong command line.
"""

from __future__ import annotations

import argparse
import contextlib
import datetime
import hashlib
import hmac
import json
import os
import pwd
import re
import shutil
import signal
import socket
import sqlite3
import subprocess
import sys
import time
import tomllib
import urllib.request
from collections.abc import Callable, Iterator
from pathlib import Path

# The account's home from the password database: a user manager may carry another HOME in its
# environment (one imported from the session that started it).
ACCOUNT = pwd.getpwuid(os.getuid()).pw_name
HOME = Path(pwd.getpwuid(os.getuid()).pw_dir)


def xdg(name: str, default: str) -> Path:
    """``$name`` when it lies in the account's home, else ``HOME/default``."""
    value = os.environ.get(name, "")
    if value.startswith(f"{HOME}/"):
        return Path(value)
    return HOME / default


CONFIG_HOME = xdg("XDG_CONFIG_HOME", ".config")
STATE_HOME = xdg("XDG_STATE_HOME", ".local/state")
CACHE_HOME = xdg("XDG_CACHE_HOME", ".cache")
PASEKA_CONF = CONFIG_HOME / "paseka"
CANARY_TOML = PASEKA_CONF / "canary.toml"
STATE = STATE_HOME / "paseka-canary"
# What a rollback needs of the installed release, kept before the update.
PREVIOUS = STATE / "previous"
# Disk space left beside those copies, for the update and for what else the host writes meanwhile.
SPARE_BYTES = 3 << 30
BIN = HOME / ".local/bin"
RECORD = BIN / "paseka-install.record"
TAG_KEEP = "canary"
DAYS = ("mon", "tue", "wed", "thu", "fri", "sat", "sun")
UNITS = ("paseka-canary.service", "paseka-canary.timer", "paseka-canary-report.service",
         "paseka-canary-report.timer")

# The Hive's runs, each a transient unit.
RUNS = "hive-run-*.service"

DEFAULTS = {
    "enabled": False,
    "repository": "",
    "bootstrap": "root",
    "bootstrap_url": "https://raw.githubusercontent.com/pasekahq/paseka/main/deploy/bootstrap.sh",
    "bootstrap_args": [],
    "github_api": "https://api.github.com",
    "github_repo": "pasekahq/paseka",
    "candidate_days": ["fri", "sat"],
    "doctor": [],
    "doctor_wait": 180,
    # From 04:00 to 07:30: the nightlies of 2026-12-22 to 12-25 were there by 06:05 in Nicosia.
    "nightly_wait": 12600,
}

# An install over this many seconds is stopped and counts as failed.
BOOTSTRAP_SECONDS = 3600
# The limits of a run's other long steps. TimeoutStartSec of paseka-canary.service is above their sum.
BACKUP_SECONDS = 7200
STOP_SECONDS = 900
RESTIC_SECONDS = 1800
RESTORE_SECONDS = 7200
START_SECONDS = 900
DOCTOR_SECONDS = 300

# When nightly.yml is due, in UTC.
NIGHTLY_AT = datetime.timedelta(hours=23, minutes=17)

TAG = re.compile(r"^v(0|[1-9]\d*)\.(0|[1-9]\d*)\.(0|[1-9]\d*)(?:-([0-9A-Za-z.-]+))?$")


class CanaryError(Exception):
    """A step that stops the run, one line."""


class Stopped(Exception):
    """SIGTERM: the run ends now. No step's failure, so none of FAILURES."""


# How a step of a run fails: every one of them ends in a report, never in a traceback that leaves
# the install as it is.
FAILURES = (CanaryError, OSError, ValueError, sqlite3.Error)


# ---------------------------------------------------------------------------------------------
# Versions


def parse(tag: str) -> tuple[tuple[int, int, int], str | None] | None:
    m = TAG.match(tag)
    if not m:
        return None
    return (int(m[1]), int(m[2]), int(m[3])), m[4]


def sort_key(tag: str) -> tuple:
    """Semver precedence of a tag ``vX.Y.Z[-PRE]``; a release after its pre-releases."""
    parsed = parse(tag)
    if parsed is None:
        raise CanaryError(f"{tag} is not a version tag")
    core, pre = parsed
    if pre is None:
        return (core, 1, ())
    return (core, 0, tuple((0, int(p), "") if p.isdigit() else (1, 0, p) for p in pre.split(".")))


def newer(a: str, b: str) -> bool:
    """Whether tag ``a`` is newer than tag ``b`` by semver."""
    return sort_key(a) > sort_key(b)


def installed_tag() -> str:
    """The tag of the installed release, from the identity line of the install record. A build
    between two releases (``<tag>-<commits>-g<hash>``) has none."""
    try:
        text = RECORD.read_text(encoding="utf-8")
    except OSError as e:
        raise CanaryError(f"{RECORD}: {e}") from e
    for line in text.splitlines():
        if line.startswith("identity "):
            identity = line.removeprefix("identity ").strip()
            tag = re.sub(r"-0-g[0-9a-f]+$", "", identity)
            if parse(tag) and not re.search(r"-\d+-g[0-9a-f]+(-dirty)?$", tag):
                return tag
            raise CanaryError(f"the installed build {identity} is no release, so a rollback could not install "
                              "it again; install a release that has its code first")
    raise CanaryError(f"{RECORD} has no identity line")


def choose(releases: list[str], mode: str) -> str | None:
    """Tonight's release from GitHub's listing, newest first: in mode ``candidate`` the newest
    open candidate (``-rc.N`` of a version without its release), in mode ``nightly`` the newest
    release GitHub lists that is no candidate (a nightly, a release, or an alpha of before the
    nightlies): a candidate made by a backport lacks the commits of main the nightlies have.
    None when there is none."""
    tags = [t for t in releases if parse(t)]
    if mode == "candidate":
        released = {parse(t)[0] for t in tags if parse(t)[1] is None}
        open_rcs = [t for t in tags if re.fullmatch(r"rc\.[1-9]\d*", parse(t)[1] or "")
                    and parse(t)[0] not in released]
        return max(open_rcs, key=sort_key) if open_rcs else None
    for t in tags:
        if not re.fullmatch(r"rc\.[1-9]\d*", parse(t)[1] or ""):
            return t
    return None


def mode_of(now: datetime.datetime, candidate_days: list[str]) -> str:
    return "candidate" if DAYS[now.weekday()] in candidate_days else "nightly"


# ---------------------------------------------------------------------------------------------
# Config


def load_config(path: Path = CANARY_TOML) -> dict:
    """``[canary]`` of ``canary.toml`` over the defaults; an absent file is a canary that is off."""
    config = dict(DEFAULTS)
    try:
        with path.open("rb") as f:
            table = tomllib.load(f).get("canary", {})
    except FileNotFoundError:
        return config
    except (OSError, tomllib.TOMLDecodeError) as e:
        raise CanaryError(f"{path}: {e}") from e
    if not isinstance(table, dict):
        raise CanaryError(f"{path}: [canary] is not a table")
    for key, value in table.items():
        if key not in DEFAULTS:
            raise CanaryError(f"{path}: unknown key canary.{key}")
        if type(value) is not type(DEFAULTS[key]):
            raise CanaryError(f"{path}: canary.{key} must be a {type(DEFAULTS[key]).__name__}")
        config[key] = value
    if config["bootstrap"] not in ("root", "account"):
        raise CanaryError(f"{path}: canary.bootstrap must be root or account")
    for day in config["candidate_days"]:
        if day not in DAYS:
            raise CanaryError(f"{path}: canary.candidate_days names {day!r}, not one of {', '.join(DAYS)}")
    if not all(isinstance(a, str) for a in config["bootstrap_args"] + config["doctor"]):
        raise CanaryError(f"{path}: canary.bootstrap_args and canary.doctor hold strings only")
    return config


def expand(value: str) -> Path:
    if value == "~" or value.startswith("~/"):
        return HOME / value[2:]
    return Path(value)


def backup_config() -> dict:
    """What the canary needs of ``backup.toml``: host, password file, spool, repositories (name to
    url) and the retention's ``keep_tags``, with paseka-backup's defaults."""
    path = PASEKA_CONF / "backup.toml"
    try:
        with path.open("rb") as f:
            doc = tomllib.load(f)
    except FileNotFoundError:
        doc = {}
    except (OSError, tomllib.TOMLDecodeError) as e:
        raise CanaryError(f"{path}: {e}") from e
    backup = doc.get("backup", {})
    data = HOME / ".local/share/paseka-backup"
    repos = {r.get("name", ""): r.get("url", "") for r in doc.get("repository", []) if isinstance(r, dict)}
    if not repos:
        repos = {"local": str(data / "repo")}
    return {
        "host": backup.get("host", "paseka"),
        "password_file": expand(backup.get("password_file", str(data / "password"))),
        "spool": expand(backup.get("spool", str(CACHE_HOME / "paseka-backup/spool"))),
        "repositories": repos,
        "keep_tags": doc.get("retention", {}).get("keep_tags", []),
        "replication": doc.get("replication", {}).get("enabled", False),
    }


def paseka_toml() -> dict:
    path = PASEKA_CONF / "paseka.toml"
    try:
        with path.open("rb") as f:
            return tomllib.load(f)
    except (OSError, tomllib.TOMLDecodeError) as e:
        raise CanaryError(f"{path}: {e}") from e


# ---------------------------------------------------------------------------------------------
# Commands of the host


def log(text: str) -> None:
    print(text, flush=True)


def run(command: list[str], timeout: float, stdin: bytes | None = None,
        check: bool = False) -> subprocess.CompletedProcess[str]:
    try:
        # Not subprocess.run: it waits for the command's end also after SIGTERM or the timeout, and
        # this account cannot kill root's.
        process = subprocess.Popen(command, stdin=None if stdin is None else subprocess.PIPE,
                                   stdout=subprocess.PIPE, stderr=subprocess.PIPE)
        try:
            out, err = process.communicate(stdin, timeout)
        except BaseException:
            with contextlib.suppress(PermissionError):
                process.kill()
                process.wait()
            raise
    except (OSError, subprocess.TimeoutExpired) as e:
        raise CanaryError(f"{' '.join(command[:3])}: {e}") from e
    result = subprocess.CompletedProcess(command, process.returncode, out.decode("utf-8", "replace"),
                                         err.decode("utf-8", "replace"))
    if check and result.returncode != 0:
        tail = (result.stderr.strip() or result.stdout.strip()).splitlines()[-1:] or [""]
        raise CanaryError(f"{' '.join(command[:3])}: exit {result.returncode}: {tail[0]}")
    return result


def systemctl(*args: str, timeout: float = 600, check: bool = True) -> subprocess.CompletedProcess[str]:
    return run(["systemctl", "--user", *args], timeout, check=check)


def restic(backup: dict, repository: str, *args: str, timeout: float = RESTIC_SECONDS) -> str:
    url = backup["repositories"][repository]
    if url.startswith("~/"):
        url = str(HOME / url[2:])
    done = run(["restic", "-r", url, "--password-file", str(backup["password_file"]),
                "--retry-lock", "5m", *args], timeout)
    if done.returncode != 0:
        tail = done.stderr.strip().splitlines()[-1:] or [""]
        raise CanaryError(f"restic {args[0]} of {repository}: exit {done.returncode}: {tail[0]}")
    return done.stdout


def github(config: dict, path: str) -> object:
    url = f"{config['github_api'].rstrip('/')}/repos/{config['github_repo']}/{path}"
    request = urllib.request.Request(url, headers={"Accept": "application/vnd.github+json",
                                                   "User-Agent": "paseka-canary"})
    # A comparison now and then answers 504 and is there a moment later.
    for left in (2, 1, 0):
        try:
            with urllib.request.urlopen(request, timeout=60) as answer:
                return json.load(answer)
        except (OSError, ValueError) as e:
            if not left:
                raise CanaryError(f"cannot read {url}: {e}") from e
            time.sleep(10)


def github_releases(config: dict) -> list[str]:
    listed = github(config, "releases?per_page=30")
    return [r["tag_name"] for r in listed if isinstance(r, dict) and isinstance(r.get("tag_name"), str)]


def nightly_due(now: datetime.datetime) -> str:
    """The date in the tag of the nightly that is due at ``now`` (UTC): Nicosia's when
    ``nightly.yml`` starts, where the next day has begun by then."""
    return (now - NIGHTLY_AT + datetime.timedelta(days=1)).strftime("%Y%m%d")


def missing_nightly(config: dict, releases: list[str]) -> str:
    """Says that the nightly that is due is not listed. Empty when it is, or when ``main`` has
    nothing newer than the newest release, so that none is made."""
    due = nightly_due(datetime.datetime.now(datetime.UTC))
    dates = [m[1] for t in releases if (m := re.search(r"-nightly\.(\d{8})$", t))]
    newest = choose(releases, "nightly")
    if newest is None or max(dates, default="") >= due:
        return ""
    try:
        if github(config, f"compare/{newest}...main?per_page=1")["ahead_by"] == 0:
            return ""
    except (KeyError, TypeError) as e:
        raise CanaryError(f"GitHub's comparison of {newest} and main lacks {e}") from e
    return f"the nightly of {due} is not published, the newest is {newest}"


def await_nightly(config: dict) -> tuple[list[str], str]:
    """GitHub's releases once the nightly that is due is among them, or after ``nightly_wait``
    seconds, and then what `missing_nightly` says."""
    if not config["nightly_wait"]:
        return github_releases(config), ""
    deadline = time.monotonic() + config["nightly_wait"]
    while True:
        left = deadline - time.monotonic()
        try:
            releases = github_releases(config)
            missing = missing_nightly(config, releases)
            if not missing or left <= 0:
                return releases, missing
            log(f"{missing}: waiting for up to {left / 60:.0f} min")
        except CanaryError as e:
            if left <= 0:
                raise
            log(f"{e}: trying again")
        time.sleep(max(1, min(600, left)))


def contains(config: dict, target: str, installed: str) -> bool:
    """Whether ``target`` has the code of main that ``installed`` has: main's newest commit in
    ``installed`` is in ``target`` too. A candidate's own commits do not count: they are merges of
    the cut and backports of main, which no nightly has under the same hash."""
    try:
        cut = github(config, f"compare/main...{installed}?per_page=1")["merge_base_commit"]["sha"]
        return github(config, f"compare/{cut}...{target}?per_page=1")["behind_by"] == 0
    except (KeyError, TypeError) as e:
        raise CanaryError(f"GitHub's comparison of {installed} and {target} lacks {e}") from e


def fetch_bootstrap(config: dict) -> bytes:
    """The install script of ``bootstrap_url``, downloaded before anything changes: the update and
    the return to the previous release run the same bytes."""
    request = urllib.request.Request(config["bootstrap_url"], headers={"User-Agent": "paseka-canary"})
    try:
        with urllib.request.urlopen(request, timeout=60) as answer:
            return answer.read()
    except OSError as e:
        raise CanaryError(f"cannot download {config['bootstrap_url']}: {e}") from e


def bootstrap(config: dict, tag: str, script: bytes) -> subprocess.CompletedProcess[str]:
    """The install command of the README with ``--channel nightly --tag TAG``, ``script`` on its
    stdin, as root for this account or as the account itself; stopped after `BOOTSTRAP_SECONDS`."""
    args = ["--channel", "nightly", "--tag", tag, *config["bootstrap_args"]]
    # timeout(1) runs as the install's own user and ends its whole process group. A kill from here
    # would end sudo only, and root's install would go on under the restore.
    limited = ["timeout", "-k", "60", str(BOOTSTRAP_SECONDS), "sh", "-s", "--"]
    if config["bootstrap"] == "root":
        command = ["sudo", "-n", *limited, "--user", ACCOUNT, *args]
    else:
        command = [*limited, *args]
    log(f"$ {' '.join(command)} < {config['bootstrap_url']}")
    done = run(command, BOOTSTRAP_SECONDS + 180, stdin=script)
    for line in (done.stdout + done.stderr).splitlines()[-15:]:
        log(f"  {line}")
    return done


def exit_text(done: subprocess.CompletedProcess[str]) -> str:
    """How an install ended, for the report; 124 is timeout(1)'s."""
    over = f", stopped after {BOOTSTRAP_SECONDS} s" if done.returncode == 124 else ""
    return f"exit {done.returncode}{over}"


def doctor(config: dict) -> tuple[bool, list[str]]:
    """``paseka doctor`` (or ``canary.doctor``) until it passes or ``doctor_wait`` seconds pass:
    whether it passed, and its lines that are not ``ok``. One that does not end within
    `DOCTOR_SECONDS` is red."""
    command = config["doctor"] or [str(BIN / "paseka"), "doctor"]
    deadline = time.monotonic() + config["doctor_wait"]
    while True:
        try:
            done = run(command, DOCTOR_SECONDS)
        except CanaryError as e:
            passed, bad = False, [f"FAIL {e}"]
        else:
            passed = done.returncode == 0
            bad = [line for line in (done.stdout + done.stderr).splitlines() if line and not line.startswith("ok ")]
            if not passed and not bad:
                bad = [f"exit {done.returncode}"]
        if passed or time.monotonic() >= deadline:
            return passed, bad
        time.sleep(15)


# ---------------------------------------------------------------------------------------------
# Snapshot and rollback


def restic_time(text: str) -> float:
    """The POSIX time of restic's ``2026-12-09T04:01:02.123456789+02:00``."""
    m = re.fullmatch(r"(\d{4}-\d\d-\d\dT\d\d:\d\d:\d\d)(?:\.(\d+))?(Z|[+-]\d\d:\d\d)", text)
    if not m:
        raise CanaryError(f"restic names the snapshot time {text!r}")
    zone = "+00:00" if m[3] == "Z" else m[3]
    return datetime.datetime.fromisoformat(f"{m[1]}{zone}").timestamp() + float(f"0.{m[2] or 0}")


def take_snapshot(backup: dict, repository: str, run_tag: str) -> dict:
    """A backup run now, its snapshot of ``repository`` tagged ``canary`` and ``RUN_TAG``
    (``canary-<local time>``): restic's listing of it (``id``, ``short_id``, ``time``,
    ``paths``). A change of tags gives a snapshot a new id, so it is listed again by its run tag."""
    deadline = time.monotonic() + BACKUP_SECONDS
    if "paseka-backup.service" in units_in("activating"):
        log("snapshot: waiting for the backup run that is under way, which a start would only join")
        systemctl("start", "paseka-backup.service", timeout=BACKUP_SECONDS, check=False)
    log("snapshot: systemctl --user start paseka-backup.service")
    started = time.time()
    systemctl("start", "paseka-backup.service", timeout=max(1, deadline - time.monotonic()), check=False)
    result = systemctl("show", "-p", "Result", "--value", "paseka-backup.service").stdout.strip()
    if result != "success":
        raise CanaryError(f"the backup run before the update ended with Result={result}; "
                          "journalctl --user -u paseka-backup -n 50 says why")
    listed = json.loads(restic(backup, repository, "snapshots", "--json", "--host", backup["host"],
                               "--tag", "nightly", "--latest", "1") or "[]")
    if not listed:
        raise CanaryError(f"{repository} has no snapshot of host {backup['host']} after the backup run")
    snap = max(listed, key=lambda s: s.get("time", ""))
    if restic_time(snap["time"]) < started:
        raise CanaryError(f"the newest snapshot {snap['short_id']} of {repository} is from {snap['time']}, "
                          "before the backup run: it made none")
    restic(backup, repository, "tag", "--add", f"{TAG_KEEP},{run_tag}", snap["id"])
    tagged = json.loads(restic(backup, repository, "snapshots", "--json", "--tag", run_tag) or "[]")
    if len(tagged) != 1:
        raise CanaryError(f"{len(tagged)} snapshots of {repository} carry the tag {run_tag} after tagging, not 1")
    log(f"snapshot: {tagged[0]['short_id']} of {repository} (was {snap['short_id']}), tagged {TAG_KEEP} "
        f"and {run_tag}")
    return tagged[0]


def release_older(backup: dict, repository: str, run_tag: str) -> None:
    """Gives every snapshot tagged ``canary`` but this run's back to the retention."""
    listed = json.loads(restic(backup, repository, "snapshots", "--json", "--tag", TAG_KEEP) or "[]")
    for snap in listed:
        if run_tag not in (snap.get("tags") or []):
            restic(backup, repository, "tag", "--remove", TAG_KEEP, snap["id"])
            log(f"snapshot {snap['short_id']}: tag {TAG_KEEP} removed")


def units_in(states: str, *more: str) -> list[str]:
    """The account's units of paseka and qb, and of the patterns ``more``, in ``states`` but the
    canary's own, timers first."""
    done = systemctl("list-units", f"--state={states}", "--plain", "--no-legend", "--type=service,timer",
                     "paseka-*", "qb-*", *more)
    names = [line.split()[0] for line in done.stdout.splitlines() if line.strip()]
    names = [n for n in names if not n.startswith("paseka-canary") and not n.startswith("paseka-alert@")]
    return sorted(names, key=lambda n: (not n.endswith(".timer"), n))


def stop_units() -> None:
    """Stops every unit that could write to what `roll_back` replaces, the Hive's runs too, timers
    first so that none starts another. Raises when one still runs."""
    running = "active,activating,deactivating,reloading"
    # Listed again for what was started meanwhile. The list says what runs, not the exit code: a
    # transient unit that ended since it was listed is gone, and its stop fails.
    for _ in range(5):
        units = units_in(running, RUNS)
        if not units:
            return
        timers = [u for u in units if u.endswith(".timer")]
        for group in (timers, units[len(timers):]):
            if group:
                systemctl("stop", *group, timeout=STOP_SECONDS, check=False)
    if units := units_in(running, RUNS):
        raise CanaryError(f"nothing was put back, since these units still run: {', '.join(units)}")


def schema(db: Path) -> tuple[int, list[str]] | None:
    """What a migration changes of a database: ``user_version`` and the schema's statements (the
    Hive's database keeps no version). None when it cannot be read."""
    try:
        with contextlib.closing(sqlite3.connect(f"{db.as_uri()}?mode=ro", uri=True, timeout=30)) as c:
            return c.execute("PRAGMA user_version").fetchone()[0], sorted(
                sql for (sql,) in c.execute("SELECT sql FROM sqlite_master WHERE sql IS NOT NULL "
                                            "AND name NOT LIKE 'sqlite_%'"))
    except sqlite3.Error:
        return None


def replicated(backup: dict) -> list[Path]:
    """The databases Litestream ships, which the backup run therefore leaves out, from the config
    paseka-backup writes for it."""
    if not backup["replication"]:
        return []
    path = CACHE_HOME / "paseka-backup/litestream.yml"
    found = re.findall(r'^  - path: (".*")$', path.read_text(encoding="utf-8"), re.MULTILINE)
    if not found:
        raise CanaryError(f"{path} names no database, but replication is on")
    return [Path(json.loads(p)) for p in found]


def keep_previous(backup: dict) -> dict[Path, tuple]:
    """Keeps in ``previous`` what `roll_back` needs: the config directory and a
    copy of each database, the one the backup run just made or, of a replicated one, its own: a
    restore from the replica takes every WAL since its last snapshot, many times the database's
    size. Returns each database's schema and its copy."""
    shutil.rmtree(PREVIOUS, ignore_errors=True)
    PREVIOUS.mkdir(parents=True, mode=0o700)
    shutil.copytree(PASEKA_CONF, PREVIOUS / "config", symlinks=True)
    shipped = replicated(backup)
    files = [f for db in shipped for f in (db, db.with_name(f"{db.name}-wal")) if f.exists()]
    need = sum(f.stat().st_size for f in files) + SPARE_BYTES
    free = shutil.disk_usage(PREVIOUS).free
    if free < need:
        raise CanaryError(f"the copies for a rollback and the update need {need >> 20} MiB, {free >> 20} are free")
    copies: dict[Path, Path] = {}
    for n, db in enumerate(shipped):
        if db.exists():
            copies[db] = PREVIOUS / f"replicated-{n}.pages"
            with (contextlib.closing(sqlite3.connect(f"{db.as_uri()}?mode=ro", uri=True, timeout=30)) as live,
                  contextlib.closing(sqlite3.connect(copies[db])) as copy):
                copy.execute("PRAGMA synchronous = OFF")  # else an fsync every 2 MiB, on a slow disk
                live.backup(copy)
    manifest = backup["spool"] / "manifest.json"
    try:
        files = json.loads(manifest.read_text(encoding="utf-8"))["files"]
        for n, file in enumerate(files):
            if file["kind"] == "sqlite":
                copy = PREVIOUS / f"{n}.{file.get('copy', 'pages')}"
                # A later backup run renames its new copy over the old one: a link keeps this one.
                try:
                    os.link(backup["spool"] / file["spool"], copy)
                except OSError:
                    shutil.copy2(backup["spool"] / file["spool"], copy)
                copies[Path(file["source"])] = copy
    except (KeyError, TypeError) as e:
        raise CanaryError(f"{manifest} lacks {e}") from e
    return {db: (was, copy) for db, copy in copies.items() if (was := schema(db)) is not None}


@contextlib.contextmanager
def whole() -> Iterator[None]:
    """Holds SIGTERM back until the end of the block. Nothing is started in it: a command would
    inherit that."""
    try:
        signal.pthread_sigmask(signal.SIG_BLOCK, {signal.SIGTERM})
        yield
    finally:
        signal.pthread_sigmask(signal.SIG_UNBLOCK, {signal.SIGTERM})


def put_back(db: Path, copy: Path, stamp: str) -> None:
    """``db`` as it was before the update; the replaced one and its companions stay beside it."""
    part = db.with_name(f"{db.name}.canary-part")
    part.unlink(missing_ok=True)
    if copy.suffix == ".rows":
        run(["sqlite3", "-bail", str(part), f'.read "{copy}"'], RESTORE_SECONDS, check=True)
    elif copy.stat().st_nlink == 1:
        shutil.move(copy, part)  # not the backup's too: no room for another copy is needed
    else:
        shutil.copy2(copy, part)
    if schema(part) is None:
        raise CanaryError(f"the copy of before the update, {part}, cannot be read")
    for made in ("-wal", "-shm"):  # by that look at it
        part.with_name(part.name + made).unlink(missing_ok=True)
    if db.exists():
        shutil.copymode(db, part)
    with whole():
        for old in (db, *(db.with_name(db.name + s) for s in ("-wal", "-shm", "-journal")),
                    db.with_name(f".{db.name}-litestream")):
            if old.exists():
                old.rename(old.with_name(f"{old.name}.before-restore-{stamp}"))
        part.rename(db)


def roll_back(kept: dict[Path, tuple]) -> tuple[bool, list[str]]:
    """The config directory, then each database whose schema changed since `keep_previous`, as they
    were before the update; the units are stopped. A database that cannot be put back does not
    keep the others from it. Whether all went well, and what it did, one line each."""
    stamp = datetime.datetime.now(datetime.UTC).strftime("%Y%m%dT%H%M%SZ")
    part = PASEKA_CONF.with_name(f"{PASEKA_CONF.name}.canary-part")
    shutil.rmtree(part, ignore_errors=True)
    shutil.copytree(PREVIOUS / "config", part, symlinks=True)
    with whole():
        PASEKA_CONF.rename(PASEKA_CONF.with_name(f"{PASEKA_CONF.name}.before-restore-{stamp}"))
        part.rename(PASEKA_CONF)
    well, done = True, [f"put back {PASEKA_CONF}, what it replaced kept as <path>.before-restore-{stamp}"]
    for db, (was, copy) in kept.items():
        if schema(db) == was:
            continue
        try:
            put_back(db, copy, stamp)
            done.append(f"put back {db}, whose schema the update changed")
        except FAILURES as e:
            well = False
            done.append(f"could not put back {db}: {e}")
    return well, done


def start_units(units: list[str]) -> None:
    services = [u for u in units if not u.endswith(".timer")]
    timers = [u for u in units if u.endswith(".timer")]
    for group in (services, timers):
        if group:
            systemctl("start", *group, timeout=START_SECONDS, check=False)


# ---------------------------------------------------------------------------------------------
# The run


def unsent(report: dict) -> bool:
    """Whether ``report`` has yet to go to the owner: a night that changed nothing goes only when
    its nightly was missing."""
    quiet = report.get("outcome") in ("unchanged", "dry-run") and not report.get("missing")
    return not report.get("published") and not quiet


def save(report: dict) -> None:
    STATE.mkdir(parents=True, exist_ok=True, mode=0o700)
    # An earlier run's report that has not gone out waits beside this one's for `command_report`.
    with contextlib.suppress(FileNotFoundError, ValueError):
        earlier = json.loads((STATE / "last.json").read_text(encoding="utf-8"))
        if unsent(earlier):
            stamp = re.sub(r"[^0-9]", "", earlier["started"])
            (STATE / "last.json").replace(STATE / f"unsent-{stamp}.json")
    partial = STATE / "last.json.part"
    partial.write_text(json.dumps(report, indent=1, ensure_ascii=False) + "\n", encoding="utf-8")
    partial.replace(STATE / "last.json")
    with (STATE / "history.log").open("a", encoding="utf-8") as f:
        f.write(f"{report['started']} {report['outcome']} {report['summary']}\n")


def command_run(config: dict, mode: str | None, dry_run: bool) -> int:
    if not config["enabled"]:
        log(f"the canary is off: no canary.enabled = true in {CANARY_TOML}")
        return 0
    now = datetime.datetime.now()
    mode = mode or mode_of(now, config["candidate_days"])
    report: dict = {"source": "canary", "host": socket.gethostname(), "started": now.isoformat(timespec="seconds"),
                    "mode": mode, "outcome": "failed", "previous": None, "release": None, "snapshot": None,
                    "doctor": [], "steps": [], "summary": "no update: the run was stopped",
                    "missing": "", "published": False}
    units: list[str] = []

    def finish(outcome: str, summary: str, code: int) -> int:
        report["outcome"], report["summary"] = outcome, summary
        report["finished"] = datetime.datetime.now().isoformat(timespec="seconds")
        log(f"canary: {outcome}: {summary}")
        if not dry_run:
            save(report)
        return code

    def stop(*_: object) -> None:
        signal.signal(signal.SIGTERM, signal.SIG_IGN)  # systemd kills what is left soon after
        raise Stopped

    signal.signal(signal.SIGTERM, stop)
    try:
        return update(config, mode, dry_run, now, report, units, finish)
    except Stopped:
        # The report first: there may be no time left for the units.
        report["steps"].append("stopped by SIGTERM")
        code = finish(report["outcome"], report["summary"], 1)
        if units:
            systemctl("start", "--no-block", *units, check=False)
        return code


def update(config: dict, mode: str, dry_run: bool, now: datetime.datetime, report: dict, units: list[str],
           finish: Callable[[str, str, int], int]) -> int:
    """The run itself. ``report`` always holds the outcome and the summary of a run that is stopped
    at that point, and ``units`` what has to run again then."""
    try:
        previous = installed_tag()
        report["previous"] = previous
        if mode == "nightly" and not dry_run:
            releases, report["missing"] = await_nightly(config)
        else:
            releases = github_releases(config)
        target = choose(releases, mode)
        if target is None:
            return finish("unchanged", f"runs {previous}; there is no {'open release candidate' if mode == 'candidate' else 'nightly'} to take", 0)
        if not newer(target, previous):
            return finish("unchanged", f"runs {previous}; the {mode} {target} is not newer", 0)
        if not contains(config, target, previous):
            return finish("unchanged", f"runs {previous}; the {mode} {target} lacks code of main it has", 0)
        report["release"] = target
        backup = backup_config()
        repository = config["repository"] or next(iter(backup["repositories"]))
        if repository not in backup["repositories"]:
            raise CanaryError(f"canary.repository {repository} is no repository of backup.toml")
        if TAG_KEEP not in backup["keep_tags"]:
            raise CanaryError(f"backup.toml's [retention] keep_tags lacks {TAG_KEEP!r}: the retention "
                              "could forget the canary's snapshot")
        if dry_run:
            return finish("dry-run", f"would update {previous} -> {target} after a snapshot of {repository}", 0)
        script = fetch_bootstrap(config)
        before = units_in("active")
        run_tag = f"{TAG_KEEP}-{now.strftime('%Y%m%dT%H%M%S')}"
        snap = take_snapshot(backup, repository, run_tag)
        report["snapshot"] = snap["id"]
        try:
            kept = keep_previous(backup)
        except FAILURES:
            shutil.rmtree(PREVIOUS, ignore_errors=True)
            raise
    except FAILURES as e:
        return finish("failed", f"no update: {e}", 1)

    units += before
    report["outcome"] = "restore-failed"
    report["summary"] = f"stopped during the update {previous} -> {target} or its rollback; the install needs a hand"
    try:
        updated = bootstrap(config, target, script)
        report["steps"].append(f"bootstrap --tag {target}: {exit_text(updated)}")
        why = "" if updated.returncode == 0 else "its install failed"
    except FAILURES as e:
        report["steps"].append(f"bootstrap --tag {target}: {e}")
        why = "its install failed"
    if not why:
        ok, report["doctor"] = doctor(config)
        if ok:
            units.clear()
            report["outcome"], report["summary"] = "updated", f"updated {previous} -> {target}; paseka doctor passed"
            shutil.rmtree(PREVIOUS, ignore_errors=True)
            try:
                release_older(backup, repository, run_tag)
            except FAILURES as e:
                report["steps"].append(f"the older canary snapshots keep their tag: {e}")
            return finish(report["outcome"], report["summary"], 0)
        report["steps"].append(f"paseka doctor failed on {target}")
        why = "paseka doctor failed"
    # Red: what was before the update. An install cut short may have left units stopped, so those of
    # before the update are started too; one that restarts in a loop is activating, not active.
    try:
        units += [u for u in units_in("active") if u not in before]
        stop_units()
        well, steps = roll_back(kept)
        report["steps"] += steps
        again = bootstrap(config, previous, script)
        report["steps"].append(f"bootstrap --tag {previous}: {exit_text(again)}")
        start_units(units)
        ok, lines = doctor(config)
        report["steps"].append(f"paseka doctor after the rollback: {'ok' if ok else 'FAIL'}")
        report["doctor_after_restore"] = lines
    except FAILURES as e:
        report["steps"].append(f"the rollback failed: {e}")
        # Whatever the rollback left, the units run again rather than stay stopped.
        try:
            start_units(units)
        except FAILURES as again_e:
            report["steps"].append(f"the units could not be started again: {again_e}")
        return finish("restore-failed", f"{target} failed ({why}) and the rollback to {previous} failed too "
                      f"({e}); the install needs a hand", 1)
    if again.returncode != 0 or not ok or not well:
        return finish("restore-failed", f"{target} failed ({why}); {previous} is installed again but not "
                      "healthy; the install needs a hand", 1)
    shutil.rmtree(PREVIOUS, ignore_errors=True)
    return finish("restored", f"{target} failed ({why}); back on {previous}, whose doctor passes", 0)


# ---------------------------------------------------------------------------------------------
# The morning report


def sign(key: bytes, packet: dict) -> str:
    signed = {k: packet[k] for k in ("id", "kind", "payload", "source_ts", "trust", "version")}
    text = json.dumps(signed, sort_keys=True, separators=(",", ":"), ensure_ascii=False)
    return hmac.new(key, text.encode("utf-8"), hashlib.sha256).hexdigest()


def publish(inbox_root: Path, inbox_socket: Path, packet: dict) -> None:
    key_file = inbox_root / "producer.key"
    try:
        key = key_file.read_bytes()
    except OSError as e:
        raise CanaryError(f"{key_file}: {e}") from e
    if len(key) != 32:
        raise CanaryError(f"{key_file} holds {len(key)} bytes, not 32")
    packet = {**packet, "mac": ""}
    packet["mac"] = sign(key, packet)
    body = json.dumps({"packet": packet}, ensure_ascii=False).encode("utf-8")
    head = (f"POST /v1/publish HTTP/1.1\r\nHost: localhost\r\nContent-Type: application/json\r\n"
            f"Content-Length: {len(body)}\r\nConnection: close\r\n\r\n").encode()
    try:
        with socket.socket(socket.AF_UNIX, socket.SOCK_STREAM) as s:
            s.settimeout(10)
            s.connect(str(inbox_socket))
            s.sendall(head + body)
            answer = b""
            while chunk := s.recv(65536):
                answer += chunk
    except OSError as e:
        raise CanaryError(f"inbox {inbox_socket} unreachable: {e}") from e
    status = answer[9:12].decode("ascii", "replace")
    # 409: it has this event already, from a try whose answer was lost.
    if not answer.startswith(b"HTTP/1.1 ") or status not in ("200", "409"):
        rest = answer.split(b"\r\n\r\n", 1)[-1][:200]
        raise CanaryError(f"inbox {inbox_socket} answered {status}: {rest!r}")


def report_text(report: dict) -> str:
    lines = [f"The canary update of {report['host']} on {report['started']} ({report['mode']}): "
             f"{report['outcome']}. {report['summary']}"]
    if report.get("snapshot"):
        lines.append(f"Snapshot: {report['snapshot'][:8]}.")
    if report.get("missing"):
        lines.append(f"The canary waited, but {report['missing']}.")
    bad = [line for line in report.get("doctor", []) if line.startswith("FAIL")]
    if bad and report["outcome"] != "updated":
        lines.append("Doctor: " + "; ".join(bad[:8]))
    if report["outcome"] in ("restored", "restore-failed", "failed"):
        lines.append("Steps: " + "; ".join(report.get("steps", [])[:12]))
    return "\n".join(lines)


def command_report() -> int:
    """Publishes the reports of earlier runs that have not gone out, then the last run's."""
    earlier = sorted(STATE.glob("unsent-*.json"))
    code = 0
    for path in (*earlier, STATE / "last.json"):
        failed = publish_report(path)
        if path in earlier and not failed:
            path.unlink()
        code = code or failed
    return code


def publish_report(path: Path) -> int:
    try:
        report = json.loads(path.read_text(encoding="utf-8"))
    except FileNotFoundError:
        log("no canary run to report")
        return 0
    except OSError as e:
        log(f"paseka-canary: report: {path}: {e}")
        return 1
    except ValueError as e:
        aside = path.replace(path.with_name(f"{path.name}.invalid"))
        log(f"paseka-canary: report: {path} is no report, moved to {aside}: {e}")
        return 1
    if report.get("published"):
        log(f"the run of {report['started']} is reported already")
        return 0
    if not unsent(report):
        log(f"the run of {report['started']} changed nothing: no report")
        return 0
    try:
        inbox = paseka_toml().get("inbox", {})
        root, sock = inbox.get("root"), inbox.get("socket")
        if not isinstance(root, str) or not isinstance(sock, str):
            raise CanaryError("paseka.toml has no inbox.root and inbox.socket")
        stamp = re.sub(r"[^0-9]", "", report["started"])[:14]
        payload = {k: report.get(k) for k in ("source", "host", "mode", "outcome", "previous", "release",
                                               "summary")}
        payload["text"] = report_text(report)
        packet = {"version": 1, "kind": "task_result", "id": f"canary:{report['host'][:40]}:{stamp}",
                  "payload": json.dumps(payload, ensure_ascii=False, separators=(",", ":")),
                  "source_ts": float(int(time.time())), "trust": "untrusted-source-data"}
        packet["id"] = re.sub(r"[^a-zA-Z0-9:_-]", "-", packet["id"])[:96]
        publish(expand(root), expand(sock), packet)
    except CanaryError as e:
        log(f"paseka-canary: report: {e}")
        return 1
    report["published"] = True
    partial = path.with_name(f"{path.name}.part")
    partial.write_text(json.dumps(report, indent=1, ensure_ascii=False) + "\n", encoding="utf-8")
    partial.replace(path)
    log(f"published {packet['id']} to the owner inbox: {payload['text'].splitlines()[0]}")
    return 0


def command_install() -> int:
    here = Path(__file__).resolve().parent
    units = CONFIG_HOME / "systemd/user"
    BIN.mkdir(parents=True, exist_ok=True)
    units.mkdir(parents=True, exist_ok=True)
    shutil.copyfile(Path(__file__).resolve(), BIN / "paseka-canary.part")
    os.chmod(BIN / "paseka-canary.part", 0o755)
    (BIN / "paseka-canary.part").replace(BIN / "paseka-canary")
    log(f"installed {BIN / 'paseka-canary'}")
    for name in UNITS:
        shutil.copyfile(here / name, units / name)
        os.chmod(units / name, 0o644)
        log(f"installed {units / name}")
    systemctl("daemon-reload", check=False)
    log("enabled nothing: write canary.toml, then systemctl --user enable --now paseka-canary.timer "
        "paseka-canary-report.timer (docs/runbooks/canary.md)")
    return 0


def command_status(config: dict) -> int:
    log(f"config {CANARY_TOML}: {'enabled' if config['enabled'] else 'off'}")
    path = STATE / "last.json"
    if path.exists():
        report = json.loads(path.read_text(encoding="utf-8"))
        log(f"last run {report['started']}: {report['outcome']}: {report['summary']}"
            f"{' (reported)' if report.get('published') else ''}")
    else:
        log("no run yet")
    return 0


def main(argv: list[str]) -> int:
    parser = argparse.ArgumentParser(prog="paseka-canary", description=__doc__.splitlines()[0])
    parser.add_argument("--config", type=Path, default=CANARY_TOML, help="canary.toml to read")
    sub = parser.add_subparsers(dest="command", required=True)
    one = sub.add_parser("run")
    one.add_argument("--mode", choices=("nightly", "candidate"))
    one.add_argument("--dry-run", action="store_true")
    sub.add_parser("report")
    sub.add_parser("install")
    sub.add_parser("status")
    args = parser.parse_args(argv)
    # What the canary runs (restic with its rclone config, paseka doctor, systemctl --user, the
    # install command) sees the account's own home, name and manager.
    # ~/.local/bin first, where paseka and an account's own restic or rclone live.
    runtime = f"/run/user/{os.getuid()}"
    for name, default in (("XDG_CONFIG_HOME", CONFIG_HOME), ("XDG_STATE_HOME", STATE_HOME),
                          ("XDG_CACHE_HOME", CACHE_HOME), ("XDG_DATA_HOME", xdg("XDG_DATA_HOME", ".local/share"))):
        os.environ[name] = str(default)
    os.environ.update({"HOME": str(HOME), "USER": ACCOUNT, "LOGNAME": ACCOUNT, "XDG_RUNTIME_DIR": runtime,
                       "DBUS_SESSION_BUS_ADDRESS": f"unix:path={runtime}/bus",
                       "PATH": f"{BIN}:{os.environ.get('PATH') or '/usr/local/bin:/usr/bin:/bin'}"})
    if args.command == "install":
        return command_install()
    if args.command == "report":
        return command_report()
    try:
        config = load_config(args.config)
    except CanaryError as e:
        log(f"paseka-canary: {e}")
        return 1
    if args.command == "status":
        return command_status(config)
    return command_run(config, args.mode, args.dry_run)


if __name__ == "__main__":
    sys.exit(main(sys.argv[1:]))
