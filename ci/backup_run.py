"""Round trip of the backup ``paseka-backup`` (ADR-0118) under the runner's user manager.

``python3 ci/backup_run.py WORKDIR`` needs a user manager with ``paseka-backup.service`` and the
binary ``~/.local/bin/paseka-backup`` that ``deploy/install.sh`` installs, restic on PATH, and no
default repository directory, spool, ``backup.toml``, ``backup.d``, ``backup.env`` or drop-in of
the unit yet. Under WORKDIR it fills a synthetic paseka state, config and model directory and a qb
config and data directory, names them as ``dir`` states with ``scan_sqlite`` in a module manifest
under ``backup.d`` beside a ``backup.toml`` that leaves the core's manifest out, and the state
directory in a drop-in's ``ReadWritePaths=``. While a thread commits rows to a WAL-mode database
of the state directory, the installed service must end ``Result=success`` with one snapshot of
exactly those directories, the spool copies of both databases and the spool's ``manifest.json``
in the default repository, its key of mode 0600. The directories are then deleted,
``paseka-backup restore local TARGET`` puts them into a fresh directory, moving each database copy
to its source path there, and they are moved back: every plain file has its bytes and mode, no
``-wal`` or ``-shm`` file comes back, the restored spool holds only ``manifest.json``, both
databases pass ``integrity_check``, and the WAL database holds every row committed before the
start and no row past the last commit before the end. A second and a third start each add a
snapshot, and the default retention leaves exactly the snapshots restic's policy keeps: the newest
of each day, week and month and the oldest while its buckets have counts left, so the third run
removes the second's on one day. A run without restic on PATH and a restore into a non-empty
directory each fail with one stderr line naming their step, and a start with a ``backup.env``
fails with the one config line refusing it. The passed checks fold into one notice, a failed check
is an error of its own; the config files, the drop-in, the repository and the cache are removed at
the end.
"""

from __future__ import annotations

import hashlib
import json
import os
import shutil
import sqlite3
import subprocess
import sys
import threading
import time
from datetime import date
from pathlib import Path

from annotations import Notices, annotate
from inbox_load import Failure
from install_run import path_without
from units_run import journal_cause, show, systemctl

UNIT = "paseka-backup.service"
HOME = Path.home()
BINARY = HOME / ".local/bin/paseka-backup"
BACKUP_DIR = HOME / ".local/share/paseka-backup"
REPOSITORY = BACKUP_DIR / "repo"
KEY = BACKUP_DIR / "password"
CONFIG = HOME / ".config"
BACKUP_TOML = CONFIG / "paseka/backup.toml"
MANIFEST_DIR = CONFIG / "paseka/backup.d"
ENV_FILE = CONFIG / "paseka/backup.env"
DROPIN_DIR = CONFIG / "systemd/user" / f"{UNIT}.d"
CACHE = HOME / ".cache/paseka-backup"
SPOOL = CACHE / "spool"
SPOOL_MANIFEST = SPOOL / "manifest.json"
# The directories the unit gives the binary, so that a run by hand reads the same files.
UNIT_ENV = {"XDG_CONFIG_HOME": str(CONFIG), "XDG_STATE_HOME": str(HOME / ".local/state"),
            "XDG_CACHE_HOME": str(HOME / ".cache")}
ROWS_BEFORE = 1000
INBOX_ROWS = 100
TIMEOUT = 300.0
FOLD = "local backup round trip"


def payload(n: int) -> str:
    return hashlib.sha256(str(n).encode()).hexdigest() * 3


class Writer(threading.Thread):
    """Commits one row at a time to the WAL database at ``path`` until halted; ``committed`` is
    the id of the last committed row."""

    def __init__(self, path: Path) -> None:
        super().__init__(daemon=True)
        self.path = path
        self.committed = ROWS_BEFORE
        self.error = ""
        self.halted = threading.Event()

    def run(self) -> None:
        try:
            conn = sqlite3.connect(self.path, isolation_level=None)
            conn.execute("PRAGMA busy_timeout = 5000")
            n = self.committed
            while not self.halted.is_set():
                n += 1
                conn.execute("INSERT INTO rows (id, payload) VALUES (?, ?)", (n, payload(n)))
                self.committed = n
                time.sleep(0.002)
            conn.close()
        except sqlite3.Error as e:
            self.error = str(e)

    def halt(self) -> None:
        self.halted.set()
        self.join(timeout=30)


def synthetic(work: Path) -> tuple[dict[str, Path], dict[Path, tuple[bytes, int]], dict[str, Path]]:
    """The directories, the plain files with their bytes and modes, and the two databases."""
    dirs = {
        "state": work / "state/paseka", "config": work / "config/paseka",
        "models": work / "share/paseka", "qb": work / "qb-config", "qb_data": work / "qb-data",
    }
    data = dirs["qb_data"]
    gateway = (
        "# Synthetic gateway config of the backup round trip.\n"
        'socket = "/run/example/qb-gateway/gateway.sock"\n'
        f'spend_file = "{data}/spend.json"\n\n'
        "[[logins]]\n"
        'name = "login-1"\n'
        'kind = "oauth_anthropic"\n'
        f'credentials = "{data}/credentials/login-1.json"\n\n'
        "[usage]\n"
        f'file = "{data}/usage/usage.jsonl"\n'
    )
    files = {
        dirs["state"] / "engine/memory.md": (b"# Synthetic memory\n" * 50, 0o600),
        dirs["state"] / "telegram/attachments/photo.bin": (os.urandom(65536), 0o600),
        dirs["state"] / "night/runs/run.jsonl": (b'{"type": "total"}\n', 0o644),
        dirs["config"] / "paseka.toml": (b"# Synthetic config of the backup round trip.\n", 0o600),
        dirs["config"] / "secrets/telegram.token": (b"synthetic-token-0123456789\n", 0o600),
        dirs["models"] / "models/e5-small/weights.bin": (os.urandom(4 << 20), 0o644),
        dirs["qb"] / "gateway.toml": (gateway.encode(), 0o600),
        data / "credentials/login-1.json": (b'{"access_token": "synthetic"}\n', 0o600),
        data / "spend.json": (b"{}\n", 0o600),
        data / "usage/usage.jsonl": (b'{"usd": 0}\n', 0o600),
    }
    for path, (content, mode) in files.items():
        path.parent.mkdir(mode=0o700, parents=True, exist_ok=True)
        path.write_bytes(content)
        path.chmod(mode)
    dbs = {
        "garden": dirs["state"] / "garden/garden.sqlite3",
        "inbox": dirs["state"] / "inbox/events.sqlite3",
    }
    for name, path in dbs.items():
        path.parent.mkdir(mode=0o700, parents=True, exist_ok=True)
        conn = sqlite3.connect(path, isolation_level=None)
        conn.execute(f"PRAGMA journal_mode = {'WAL' if name == 'garden' else 'DELETE'}")
        conn.execute("CREATE TABLE rows (id INTEGER PRIMARY KEY, payload TEXT NOT NULL)")
        count = ROWS_BEFORE if name == "garden" else INBOX_ROWS
        conn.execute("BEGIN")
        conn.executemany("INSERT INTO rows VALUES (?, ?)",
                         ((n, payload(n)) for n in range(1, count + 1)))
        conn.execute("COMMIT")
        conn.close()
    return dirs, files, dbs


def configure(dirs: dict[str, Path]) -> None:
    """``backup.toml`` without the core's manifest and one module manifest naming ``dirs``."""
    BACKUP_TOML.parent.mkdir(mode=0o700, parents=True, exist_ok=True)
    BACKUP_TOML.write_text(
        "# Synthetic config of the backup round trip: its manifest under backup.d names the core's\n"
        "# states.\n"
        "[backup]\ncore = false\n", encoding="utf-8")
    MANIFEST_DIR.mkdir(mode=0o700)
    states = "".join(
        f'[[state]]\nmodule = "{"qb" if name.startswith("qb") else "paseka"}"\n'
        f'path = "{path}"\nkind = "dir"\nscan_sqlite = true\n\n'
        for name, path in dirs.items())
    (MANIFEST_DIR / "round-trip.toml").write_text(
        "# Synthetic module manifest of the backup round trip.\n" + states, encoding="utf-8")


def spool_copy(db: Path) -> Path:
    """The spool path of the copy of ``db``, a database found under a ``paseka`` dir state."""
    return SPOOL / "paseka/.found" / db.relative_to("/")


def snapshots() -> list[dict]:
    """The repository's snapshots, oldest first."""
    done = subprocess.run(
        ["restic", "--repo", str(REPOSITORY), "--password-file", str(KEY), "--no-cache",
         "snapshots", "--json"],
        capture_output=True, text=True, check=False, timeout=60,
    )
    if done.returncode != 0:
        raise Failure(f"restic snapshots: exit {done.returncode}: {done.stderr.strip()}")
    try:
        return sorted(json.loads(done.stdout), key=lambda s: s["time"])
    except ValueError as e:
        raise Failure(f"restic snapshots --json: {e}: {done.stdout[:200]!r}") from e


def started() -> str:
    """Starts the unit and waits for its end, which must be ``Result=success`` and exit 0."""
    done = systemctl("start", UNIT)
    state = show(UNIT, "Result", "ExecMainStatus")
    if done.returncode != 0 or state["Result"] != "success" or state["ExecMainStatus"] != "0":
        raise Failure(
            f"systemctl --user start {UNIT}: exit {done.returncode} {done.stderr.strip()}; "
            f"{state}; journal: {journal_cause(UNIT)}"
        )
    return f"Result=success, exit {state['ExecMainStatus']}"


def one_line(done: subprocess.CompletedProcess, step: str) -> str:
    """Exit 1 with one stderr line of ``step``; returns the line."""
    lines = done.stderr.strip().splitlines()
    one = len(lines) == 1 and lines[0].startswith(f"paseka-backup: {step}: ")
    if done.returncode != 1 or not one:
        raise Failure(f"exit {done.returncode}, stderr is not one {step} line: {done.stderr!r}")
    return lines[0]


def binary(*args: str, path: str | None = None) -> subprocess.CompletedProcess:
    """The installed binary run by hand with the unit's directories and ``path`` as PATH."""
    env = {**os.environ, **UNIT_ENV, "PATH": path or os.environ["PATH"]}
    return subprocess.run(
        [str(BINARY), *args], capture_output=True, text=True, check=False, timeout=TIMEOUT,
        env=env,
    )


def preconditions() -> str:
    for path in (BACKUP_DIR, BACKUP_TOML, MANIFEST_DIR, ENV_FILE, DROPIN_DIR, CACHE):
        if path.exists():
            raise Failure(f"{path} exists; the round trip needs an account without a backup")
    if not os.access(BINARY, os.X_OK):
        raise Failure(f"{BINARY} is not installed")
    versions = []
    for tool in ([str(BINARY), "--version"], ["restic", "version"]):
        done = subprocess.run(tool, capture_output=True, text=True, check=False, timeout=30)
        if done.returncode != 0:
            raise Failure(f"{' '.join(tool)}: exit {done.returncode}: {done.stderr.strip()}")
        versions.append(done.stdout.strip())
    if not versions[0].startswith("paseka-backup "):
        raise Failure(f"{BINARY} --version answers {versions[0]!r}")
    return "; ".join(versions)


def first_run(writer: Writer, dirs: dict[str, Path], dbs: dict[str, Path], seen: dict) -> str:
    """The service's first run under the writer: success, one snapshot of the expected paths."""
    deadline = time.monotonic() + 10
    while writer.committed < ROWS_BEFORE + 10:
        if writer.error or time.monotonic() > deadline:
            raise Failure(f"the writer committed no rows: {writer.error or 'timeout'}")
        time.sleep(0.01)
    before = writer.committed
    result = started()
    after = writer.committed
    if writer.error or after <= before:
        raise Failure(f"the writer committed rows {before} to {after} during the run: "
                      f"{writer.error}")
    seen.update(before=before, after=after)
    found = snapshots()
    if len(found) != 1:
        raise Failure(f"{len(found)} snapshots after the first run, not 1")
    want = sorted([str(d) for d in dirs.values()] + [str(spool_copy(db)) for db in dbs.values()]
                  + [str(SPOOL_MANIFEST)])
    if sorted(found[0]["paths"]) != want:
        raise Failure(f"the snapshot holds {sorted(found[0]['paths'])}, not {want}")
    mode = KEY.stat().st_mode & 0o7777
    if mode != 0o600:
        raise Failure(f"the repository key {KEY} has mode {mode:o}, not 600")
    seen.update(first=found[0], config=(REPOSITORY / "config").read_bytes())
    return (f"{result} while rows {before + 1} to {after} were committed; one snapshot "
            f"{found[0]['short_id']} of {len(want)} paths: {len(dirs)} directories, "
            f"{len(dbs)} database copies and manifest.json of the spool; key mode 0600")


def restored(
    work: Path, dirs: dict[str, Path], files: dict[Path, tuple[bytes, int]],
    dbs: dict[str, Path], seen: dict,
) -> str:
    """Deletes the directories, restores the latest snapshot into a fresh directory, moves them
    back and checks every file and both databases."""
    for path in dirs.values():
        shutil.rmtree(path)
    target = work / "restored"
    done = binary("restore", "local", str(target))
    if done.returncode != 0:
        raise Failure(f"paseka-backup restore: exit {done.returncode}: {done.stderr.strip()}")
    moved = {line for line in done.stdout.splitlines() if line.startswith("moved ")}
    want_moved = {
        f"moved {target / spool_copy(db).relative_to('/')} -> {target / db.relative_to('/')}: "
        "integrity_check ok" for db in dbs.values()}
    if moved != want_moved:
        raise Failure(f"restore moved {sorted(moved)}, not {sorted(want_moved)}: {done.stdout!r}")
    spool = target / SPOOL.relative_to("/")
    left = sorted(str(p.relative_to(spool)) for p in spool.rglob("*") if not p.is_dir())
    if left != [SPOOL_MANIFEST.name]:
        raise Failure(f"the restored spool holds {left}, not only {SPOOL_MANIFEST.name}")
    for path in dirs.values():
        (target / path.relative_to("/")).rename(path)
    want = set(files) | set(dbs.values())
    got = {p for d in dirs.values() for p in d.rglob("*") if not p.is_dir()}
    if got != want:
        raise Failure(f"restored files differ: {sorted(map(str, got ^ want))}")
    for path, (content, mode) in files.items():
        if path.read_bytes() != content:
            raise Failure(f"{path} has other bytes")
        if path.stat().st_mode & 0o7777 != mode:
            raise Failure(f"{path} has mode {path.stat().st_mode & 0o7777:o}, not {mode:o}")
    counts = {}
    for name, path in dbs.items():
        try:
            conn = sqlite3.connect(f"file:{path}?mode=ro", uri=True)
            try:
                check = conn.execute("PRAGMA integrity_check").fetchall()
                rows = conn.execute("SELECT id, payload FROM rows ORDER BY id").fetchall()
            finally:
                conn.close()
        except sqlite3.Error as e:
            raise Failure(f"{path}: {e}") from e
        if check != [("ok",)]:
            raise Failure(f"{path}: integrity_check {check}")
        if rows != [(n, payload(n)) for n in range(1, len(rows) + 1)]:
            raise Failure(f"{path}: the rows are not 1 to {len(rows)} with their payloads")
        counts[name] = len(rows)
    if not seen["before"] <= counts["garden"] <= seen["after"]:
        raise Failure(f"the WAL database holds {counts['garden']} rows, outside "
                      f"{seen['before']} to {seen['after']}")
    if counts["inbox"] != INBOX_ROWS:
        raise Failure(f"the rollback-mode database holds {counts['inbox']} rows, not {INBOX_ROWS}")
    return (f"{len(files)} plain files with their bytes and modes, no -wal or -shm file, the "
            f"{len(dbs)} database copies moved out of the restored spool; "
            f"integrity_check ok; the WAL database holds rows 1 to {counts['garden']}, every row "
            f"committed before the start ({seen['before']}) and none past the end "
            f"({seen['after']}); the rollback-mode one its {INBOX_ROWS}")


def kept_by_default(found: list[dict]) -> set[str]:
    """The ids that restic 0.16's ``forget --keep-daily 7 --keep-weekly 4 --keep-monthly 6`` keeps
    of ``found`` (oldest first): per bucket the newest snapshot of each day, ISO week or month while
    the bucket has counts left, and the oldest snapshot too while it has."""
    def day(snap: dict) -> str:
        return snap["time"][:10]

    def week(snap: dict) -> tuple[int, int]:
        return date.fromisoformat(day(snap)).isocalendar()[:2]

    def month(snap: dict) -> str:
        return snap["time"][:7]

    buckets = [[7, None, day], [4, None, week], [6, None, month]]
    newest_first = list(reversed(found))
    kept = set()
    for nr, snap in enumerate(newest_first):
        for bucket in buckets:
            if bucket[0] <= 0:
                continue
            value = bucket[2](snap)
            if value != bucket[1] or nr == len(newest_first) - 1:
                kept.add(snap["id"])
                bucket[1] = value
                bucket[0] -= 1
    return kept


def next_run(seen: dict, which: str) -> str:
    """A further run adds a snapshot, and the default retention leaves exactly the snapshots its
    policy keeps of those made so far."""
    result = started()
    found = snapshots()
    made = seen.setdefault("made", [seen["first"]])
    last = found[-1]
    if last["id"] in {snap["id"] for snap in made}:
        raise Failure(f"the {which} run made no new snapshot")
    made.append(last)
    want = kept_by_default(made)
    got = {snap["id"] for snap in found}
    if got != want:
        raise Failure(f"the {which} run left {len(got)} snapshots {sorted(got)}, not the "
                      f"{len(want)} the retention keeps of {len(made)}: {sorted(want)}")
    if (REPOSITORY / "config").read_bytes() != seen["config"]:
        raise Failure(f"the {which} run initialised the repository again")
    removed = [snap["short_id"] for snap in made if snap["id"] not in want]
    return (f"{result}; snapshot {last['short_id']} added, {len(found)} of {len(made)} left by "
            f"--keep-daily 7 --keep-weekly 4 --keep-monthly 6 (removed: {', '.join(removed) or 'none'}); the "
            "repository config unchanged")


def without_restic(work: Path) -> str:
    """The binary with every tool of PATH but restic fails with one restic line."""
    fake = path_without(work / "path-without-restic", ("restic",), os.environ["PATH"])
    return one_line(binary("backup", path=str(fake)), "restic")


def restore_refused(work: Path) -> str:
    return one_line(binary("restore", "local", str(work)), "restore")


def refused_env() -> str:
    """A start while ``backup.env`` exists fails, its journal holding the one config line that
    refuses it."""
    ENV_FILE.write_text("# Synthetic env-file of the backup round trip.\n", encoding="utf-8")
    try:
        done = systemctl("start", UNIT)
        state = show(UNIT, "Result")
    finally:
        ENV_FILE.unlink()
        systemctl("reset-failed", UNIT)
    if done.returncode == 0 or state["Result"] != "exit-code":
        raise Failure(f"start exit {done.returncode}, {state}, not a failed start")
    deadline = time.monotonic() + 10
    while True:
        journal = subprocess.run(
            ["sudo", "-n", "journalctl", "--no-pager", "-o", "cat", "-n", "50",
             f"_SYSTEMD_USER_UNIT={UNIT}"],
            capture_output=True, text=True, check=False, timeout=30,
        ).stdout.splitlines()
        lines = [line for line in journal if line.startswith("paseka-backup: config: ")]
        if lines or time.monotonic() > deadline:
            break
        time.sleep(0.5)
    want = (f"paseka-backup: config: {ENV_FILE} is the format of ADR-0115; write its values into "
            "backup.toml (ADR-0118) and remove it")
    if not lines or lines[-1] != want:
        raise Failure(f"no journal line {want!r}: {journal[-5:]}")
    return f"Result=exit-code; {lines[-1]}"


def cleanup() -> None:
    for path in (ENV_FILE, BACKUP_TOML, MANIFEST_DIR / "round-trip.toml",
                 DROPIN_DIR / "50-backup-run.conf"):
        path.unlink(missing_ok=True)
    for path in (MANIFEST_DIR, DROPIN_DIR):
        if path.exists():
            path.rmdir()
    systemctl("daemon-reload")
    for path in (BACKUP_DIR, CACHE):
        shutil.rmtree(path, ignore_errors=True)


def round_trip(notices: Notices, work: Path) -> bool:
    dirs, files, dbs = synthetic(work)
    configure(dirs)
    DROPIN_DIR.mkdir(parents=True)
    (DROPIN_DIR / "50-backup-run.conf").write_text(
        f"[Service]\nReadWritePaths={dirs['state']}\n", encoding="utf-8"
    )
    reload = systemctl("daemon-reload")
    if reload.returncode != 0:
        raise Failure(f"systemctl --user daemon-reload: {reload.stderr.strip()}")
    seen: dict = {}
    writer = Writer(dbs["garden"])
    writer.start()
    try:
        ok = notices.check(FOLD, "first run", lambda: first_run(writer, dirs, dbs, seen))
    finally:
        writer.halt()
    ok = ok and notices.check(FOLD, "restore", lambda: restored(work, dirs, files, dbs, seen))
    ok = ok and notices.check(FOLD, "second run", lambda: next_run(seen, "second"))
    ok = ok and notices.check(FOLD, "third run", lambda: next_run(seen, "third"))
    ok = notices.check(FOLD, "no restic", lambda: without_restic(work)) and ok
    ok = notices.check(FOLD, "restore refused", lambda: restore_refused(work)) and ok
    return notices.check(FOLD, "backup.env refused", refused_env) and ok


def run(work: Path) -> bool:
    notices = Notices()
    ok = notices.check(FOLD, "preconditions", preconditions)
    if ok:
        try:
            ok = round_trip(notices, work)
        except (Failure, OSError, subprocess.SubprocessError, sqlite3.Error) as e:
            annotate("error", "local backup setup", str(e))
            ok = False
        finally:
            cleanup()
    notices.write()
    return ok


def main(argv: list[str]) -> int:
    if len(argv) != 2:
        print("usage: python3 ci/backup_run.py WORKDIR", file=sys.stderr)
        return 2
    return 0 if run(Path(argv[1]).resolve()) else 1


if __name__ == "__main__":
    sys.exit(main(sys.argv))
