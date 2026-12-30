"""Unit tests of deploy/canary/paseka-canary.py's choices and of how its run ends when a step
fails: `python3 -m unittest ci.test_canary`."""

import datetime
import fnmatch
import hashlib
import hmac
import importlib.util
import json
import os
import re
import shutil
import signal
import socket
import sqlite3
import subprocess
import tempfile
import threading
import time
import unittest
from pathlib import Path
from unittest import mock

SCRIPT = Path(__file__).resolve().parent.parent / "deploy/canary/paseka-canary.py"
_spec = importlib.util.spec_from_file_location("paseka_canary", SCRIPT)
canary = importlib.util.module_from_spec(_spec)
_spec.loader.exec_module(canary)


class Choose(unittest.TestCase):
    LISTED = ["v0.1.1-nightly.20261211", "v0.1.0-rc.2", "v0.1.0-rc.1", "v0.1.0-nightly.20261210",
              "v0.1.0-alpha.12"]

    def test_nightly_takes_the_newest_listed_that_is_no_candidate(self):
        self.assertEqual(canary.choose(self.LISTED, "nightly"), "v0.1.1-nightly.20261211")
        self.assertEqual(canary.choose(self.LISTED[1:], "nightly"), "v0.1.0-nightly.20261210")
        self.assertEqual(canary.choose(["v0.1.0-alpha.12", "v0.1.0-alpha.11"], "nightly"), "v0.1.0-alpha.12")

    def test_candidate_takes_the_newest_open_candidate(self):
        self.assertEqual(canary.choose(self.LISTED, "candidate"), "v0.1.0-rc.2")
        self.assertIsNone(canary.choose(["v0.1.0", "v0.1.0-rc.2"], "candidate"))
        self.assertEqual(canary.choose(["v0.1.0-rc.9", "v0.1.0-rc.10"], "candidate"), "v0.1.0-rc.10")

    def test_nothing_listed(self):
        self.assertIsNone(canary.choose([], "nightly"))
        self.assertIsNone(canary.choose(["junk"], "candidate"))

    def test_newer_is_semver(self):
        self.assertTrue(canary.newer("v0.1.0-rc.1", "v0.1.0-nightly.20261210"))
        self.assertTrue(canary.newer("v0.1.1-nightly.20261213", "v0.1.0"))
        self.assertFalse(canary.newer("v0.1.0", "v0.1.1-nightly.20261212"))
        self.assertFalse(canary.newer("v0.1.0-alpha.12", "v0.1.0-alpha.12"))


class Installed(unittest.TestCase):
    def tag_of(self, identity: str) -> str:
        with tempfile.TemporaryDirectory() as d, mock.patch.object(canary, "RECORD", Path(d) / "record"):
            canary.RECORD.write_text(f"identity {identity}\n")
            return canary.installed_tag()

    def test_only_a_release_is_updated(self):
        self.assertEqual(self.tag_of("v0.1.4-rc.1-0-g65d86a7b"), "v0.1.4-rc.1")
        self.assertEqual(self.tag_of("v0.1.3"), "v0.1.3")
        # The build of 2026-12-26: its cut tag would have been an older release.
        for build in ("v0.1.4-nightly.20261225-156-g420b1b16", "v0.1.3-0-g65d86a7b-dirty"):
            with self.assertRaisesRegex(canary.CanaryError, "is no release"):
                self.tag_of(build)


class Contains(unittest.TestCase):
    def test_by_the_newest_commit_of_main_in_the_installed_one(self):
        behind = {"v0.1.4-rc.1": 27, "v0.1.5-nightly.20261227": 0}

        def github(config, path):
            if path == "compare/main...installed?per_page=1":
                return {"merge_base_commit": {"sha": "c0"}, "behind_by": 99}
            return {"behind_by": behind[path.removeprefix("compare/c0...").removesuffix("?per_page=1")]}

        with mock.patch.object(canary, "github", github):
            self.assertFalse(canary.contains({}, "v0.1.4-rc.1", "installed"))
            self.assertTrue(canary.contains({}, "v0.1.5-nightly.20261227", "installed"))
        with mock.patch.object(canary, "github", return_value={}), self.assertRaises(canary.CanaryError):
            canary.contains({}, "v0.1.4-rc.1", "installed")


class Mode(unittest.TestCase):
    def test_friday_and_saturday_take_the_candidate(self):
        days = ["fri", "sat"]
        # 2026-12-10 is a Thursday: its 04:00 run comes before the cut and takes the nightly.
        expected = {10: "nightly", 11: "candidate", 12: "candidate", 13: "nightly", 14: "nightly"}
        for day, mode in expected.items():
            self.assertEqual(canary.mode_of(datetime.datetime(2026, 12, day, 4, 0), days), mode, day)
        self.assertEqual(canary.mode_of(datetime.datetime(2026, 12, 11, 4, 0), []), "nightly")


class Nightly(unittest.TestCase):
    """The wait for a nightly that GitHub starts late."""

    LATE = ["v0.1.5-nightly.20261225", "v0.1.4"]

    def wait(self, listings: list, ahead: int = 3) -> tuple[list[str], str, list[float]]:
        """``await_nightly`` at 02:00 UTC of 2026-12-26 with a clock that only its sleeps move;
        the last listing stays."""
        clock, slept = [0.0], []

        def sleep(seconds):
            slept.append(seconds)
            clock[0] += seconds

        def listed(config):
            found = listings.pop(0) if len(listings) > 1 else listings[0]
            if isinstance(found, Exception):
                raise found
            return found

        now = mock.Mock(wraps=datetime.datetime)
        now.now.return_value = datetime.datetime(2026, 12, 26, 2, 0, tzinfo=datetime.UTC)
        with (mock.patch.object(canary, "github_releases", listed), mock.patch.object(canary, "log"),
              mock.patch.object(canary, "github", return_value={"ahead_by": ahead}),
              mock.patch.object(canary.time, "sleep", sleep),
              mock.patch.object(canary.time, "monotonic", lambda: clock[0]),
              mock.patch.object(canary.datetime, "datetime", now)):
            releases, missing = canary.await_nightly({"nightly_wait": 3600})
        return releases, missing, slept

    def test_the_date_that_is_due(self):
        for now, due in ((datetime.datetime(2026, 12, 25, 23, 16), "20261225"),
                         (datetime.datetime(2026, 12, 25, 23, 17), "20261226"),
                         (datetime.datetime(2026, 12, 26, 2, 0), "20261226")):
            self.assertEqual(canary.nightly_due(now), due, now)

    def test_it_waits_for_the_nightly_that_is_due(self):
        tonight = ["v0.1.5-nightly.20261226", *self.LATE]
        releases, missing, slept = self.wait([self.LATE, canary.CanaryError("504"), self.LATE, tonight])
        self.assertEqual((releases, missing, len(slept)), (tonight, "", 3))

    def test_the_lag_is_said_after_the_limit(self):
        releases, missing, slept = self.wait([self.LATE])
        self.assertEqual((releases, sum(slept)), (self.LATE, 3600))
        self.assertEqual(missing, "the nightly of 20261226 is not published, the newest is v0.1.5-nightly.20261225")

    def test_no_wait_when_main_did_not_change(self):
        self.assertEqual(self.wait([self.LATE], ahead=0), (self.LATE, "", []))


class Limits(unittest.TestCase):
    def test_the_unit_outlasts_the_limits_of_the_steps(self):
        unit = (SCRIPT.parent / "paseka-canary.service").read_text()
        limit = int(re.search(r"^TimeoutStartSec=(\d+)h$", unit, re.MULTILINE)[1]) * 3600
        steps = (canary.DEFAULTS["nightly_wait"] + canary.BACKUP_SECONDS + 3 * canary.RESTIC_SECONDS
                 + canary.RESTORE_SECONDS
                 + 2 * (canary.BOOTSTRAP_SECONDS + canary.STOP_SECONDS + canary.START_SECONDS
                        + canary.DEFAULTS["doctor_wait"] + canary.DOCTOR_SECONDS))
        self.assertGreater(limit, steps)


class Snapshot(unittest.TestCase):
    BACKUP = {"host": "h", "repositories": {"local": "repo"}}

    def take(self, made: list, under_way: bool = False) -> tuple[dict, int]:
        """``take_snapshot`` where the n-th start of the backup makes the snapshot ``made[n]``: its
        age in seconds, None for no snapshot. Its result, and how often the backup was started."""
        now = [1_000_000.0]
        starts, snaps = [], [{"id": "old", "short_id": "old", "time": now[0] - 86400}]

        def systemctl(verb, *args, **kwargs):
            if verb == "start":
                now[0] += 100
                age = made[len(starts)]
                starts.append(args)
                if age is not None:
                    snaps.append({"id": f"s{len(starts)}", "short_id": f"s{len(starts)}", "time": now[0] - age})
            return subprocess.CompletedProcess([], 0, "success\n", "")

        def restic(backup, repository, *args):
            return json.dumps([snaps[-1]]) if args[0] == "snapshots" else ""

        with (mock.patch.object(canary, "systemctl", systemctl), mock.patch.object(canary, "restic", restic),
              mock.patch.object(canary, "restic_time", float), mock.patch.object(canary, "log"),
              mock.patch.object(canary.time, "time", lambda: now[0]),
              mock.patch.object(canary, "units_in", lambda states: ["paseka-backup.service"] if under_way else [])):
            return canary.take_snapshot(self.BACKUP, "local", "canary-x"), len(starts)

    def test_only_a_snapshot_of_its_own_backup_run_counts(self):
        self.assertEqual(self.take([99])[0]["id"], "s1")
        # 101 s: just before the start, as the one of paseka-backup.timer during the wait.
        for made in (101, 3600, None):
            with self.subTest(made=made), self.assertRaisesRegex(canary.CanaryError, "it made none"):
                self.take([made])

    def test_a_backup_run_that_is_under_way_is_not_joined(self):
        snap, starts = self.take([5000, 50], under_way=True)
        self.assertEqual((snap["id"], starts), ("s2", 2))


class Report(unittest.TestCase):
    def test_the_mac_is_the_inbox_canonical_json(self):
        key = bytes(range(32))
        packet = {"version": 1, "kind": "task_result", "id": "canary:host:202612090400",
                  "payload": json.dumps({"text": "ok"}), "source_ts": 1765245600.0,
                  "trust": "untrusted-source-data"}
        canonical = ('{"id":"canary:host:202612090400","kind":"task_result","payload":"{\\"text\\": \\"ok\\"}",'
                     '"source_ts":1765245600.0,"trust":"untrusted-source-data","version":1}')
        self.assertEqual(canary.sign(key, packet), hmac.new(key, canonical.encode(), hashlib.sha256).hexdigest())

    def test_restic_time(self):
        self.assertAlmostEqual(canary.restic_time("2026-12-09T04:01:02.5+02:00"),
                               datetime.datetime(2026, 12, 9, 2, 1, 2, 500000, datetime.UTC).timestamp())
        with self.assertRaises(canary.CanaryError):
            canary.restic_time("yesterday")


class Config(unittest.TestCase):
    def test_absent_is_off_and_unknown_keys_are_refused(self):
        self.assertFalse(canary.load_config(Path("/nonexistent/canary.toml"))["enabled"])
        with tempfile.TemporaryDirectory() as d:
            path = Path(d) / "canary.toml"
            path.write_text('[canary]\nenabled = true\nrepositry = "x"\n')
            with self.assertRaises(canary.CanaryError):
                canary.load_config(path)
            path.write_text('[canary]\nenabled = true\nbootstrap = "sudo"\n')
            with self.assertRaises(canary.CanaryError):
                canary.load_config(path)
            path.write_text('[canary]\nenabled = true\ncandidate_days = ["thu"]\n')
            self.assertEqual(canary.load_config(path)["candidate_days"], ["thu"])


class Bootstrap(unittest.TestCase):
    CONFIG = {"bootstrap": "account", "bootstrap_args": [], "bootstrap_url": "http://127.0.0.1/bootstrap.sh"}

    def test_an_install_over_its_limit_ends_with_everything_it_started(self):
        with tempfile.TemporaryDirectory() as d:
            script = f"sleep 300 & echo $! > {d}/child; echo $3 $4; wait\n".encode()
            with mock.patch.object(canary, "BOOTSTRAP_SECONDS", 1):
                done = canary.bootstrap(self.CONFIG, "v0.1.1", script)
                self.assertEqual(canary.exit_text(done), "exit 124, stopped after 1 s")
            self.assertEqual(done.stdout, "--tag v0.1.1\n")
            child = int((Path(d) / "child").read_text())
            deadline = time.monotonic() + 10
            while self.runs(child) and time.monotonic() < deadline:
                time.sleep(0.05)
            self.assertFalse(self.runs(child))

    @staticmethod
    def runs(pid: int) -> bool:
        try:
            stat = Path(f"/proc/{pid}/stat").read_text()
        except OSError:
            return False
        return stat.rsplit(")", 1)[1].split()[0] != "Z"

    def test_as_root_the_limit_runs_under_sudo(self):
        done = subprocess.CompletedProcess([], 0, "", "")
        with mock.patch.object(canary, "run", return_value=done) as run:
            canary.bootstrap({**self.CONFIG, "bootstrap": "root"}, "v0.1.1", b"")
        self.assertEqual(run.call_args.args[0][:9],
                         ["sudo", "-n", "timeout", "-k", "60", "3600", "sh", "-s", "--"])


class Doctor(unittest.TestCase):
    CONFIG = {"doctor": ["doctor"], "doctor_wait": 0}

    def test_a_doctor_that_does_not_end_is_red(self):
        with mock.patch.object(canary, "run", side_effect=canary.CanaryError("doctor: timed out")):
            self.assertEqual(canary.doctor(self.CONFIG), (False, ["FAIL doctor: timed out"]))

    def test_the_lines_that_are_not_ok(self):
        for code, out, expected in ((0, "ok a\n", (True, [])), (0, "ok a\nnote b\n", (True, ["note b"])),
                                    (1, "ok a\nFAIL b\n", (False, ["FAIL b"])), (1, "", (False, ["exit 1"]))):
            done = subprocess.CompletedProcess([], code, out, "")
            with mock.patch.object(canary, "run", return_value=done):
                self.assertEqual(canary.doctor(self.CONFIG), expected)


def make(db: Path, version: int, text: str) -> None:
    with sqlite3.connect(db) as c:
        c.executescript(f"DROP TABLE IF EXISTS t; CREATE TABLE t(v{version}); INSERT INTO t VALUES('{text}'); "
                        f"PRAGMA user_version = {version};")
    c.close()


def text(db: Path) -> str:
    c = sqlite3.connect(db)
    try:
        return c.execute("SELECT * FROM t").fetchone()[0]
    finally:
        c.close()


class Night(unittest.TestCase):
    """``command_run`` with the host's commands replaced and the real files of the rollback: a new
    release that refuses the config, and changes the schema of the databases ``self.migrates``."""

    def setUp(self):
        temp = tempfile.TemporaryDirectory()
        self.addCleanup(temp.cleanup)
        self.home = Path(temp.name)
        self.conf, spool = self.home / "conf/paseka", self.home / "cache/paseka-backup/spool"
        for directory in (self.conf, spool, self.home / "bin", self.home / "data"):
            directory.mkdir(parents=True)
        (self.conf / "paseka.toml").write_text("old = 1\n")
        self.pages, self.rows, self.shipped = (self.home / "data" / n for n in ("pages.db", "rows.db", "shipped.db"))
        for db in (self.pages, self.rows, self.shipped):
            make(db, 1, "before")
        # As Litestream has it: in WAL mode.
        with sqlite3.connect(self.shipped) as c:
            c.execute("PRAGMA journal_mode = WAL")
        c.close()
        shutil.copy(self.pages, spool / "pages.db")
        (spool / "rows.db.sql").write_text("CREATE TABLE t(v1);\nINSERT INTO t VALUES('before');\nPRAGMA user_version=1;\n")
        (spool / "manifest.json").write_text(json.dumps({"files": [
            {"kind": "sqlite", "source": str(self.pages), "spool": "pages.db"},
            {"kind": "sqlite", "source": str(self.rows), "spool": "rows.db.sql", "copy": "rows"},
            {"kind": "command", "source": "x", "spool": "x"}]}))
        (spool.parent / "litestream.yml").write_text(f'dbs:\n  - path: "{self.shipped}"\n    replicas:\n'
                                                     '      - type: s3\n        path: "x/shipped"\n')
        self.migrates = [self.pages, self.rows, self.shipped]
        self.installs: list[str] = []
        self.install_codes = {"v0.2.0": 0, "v0.1.0": 0}
        self.doctors = [(False, ["FAIL synthetic"]), (True, [])]
        self.systemctl = mock.Mock(side_effect=self.manager)
        self.units = {"paseka-night.timer": "active", "paseka-engine.service": "active",
                      "paseka-canary.service": "activating"}
        # A cut-short install left the engine restarting in a loop: active before the update, not after it.
        self.after_update = {"paseka-engine.service": "activating"}
        self.started_by_stop: dict[str, str] = {}
        self.unstoppable: set[str] = set()
        self.has_code = True
        self.config = {**canary.DEFAULTS, "enabled": True, "repository": "local", "nightly_wait": 0}
        self.addCleanup(signal.signal, signal.SIGTERM, signal.getsignal(signal.SIGTERM))
        backup = {"repositories": {"local": "repo"}, "keep_tags": ["canary"], "spool": spool, "replication": True}
        self.real_run = real_run = canary.run

        def run(command, timeout, **kwargs):
            if command[0] == "sqlite3":
                return real_run(command, timeout, **kwargs)
            raise AssertionError(f"the rollback runs {command}")

        for name, value in {
            "HOME": self.home, "STATE": self.home / "canary", "PREVIOUS": self.home / "canary/previous",
            "BIN": self.home / "bin", "PASEKA_CONF": self.conf, "CACHE_HOME": self.home / "cache",
            "systemctl": self.systemctl, "run": run, "bootstrap": self.bootstrap, "log": lambda text: None,
            "installed_tag": lambda: "v0.1.0", "github_releases": lambda config: ["v0.2.0"],
            "contains": lambda config, target, installed: self.has_code,
            "backup_config": lambda: backup, "fetch_bootstrap": lambda config: b"",
            "doctor": lambda config: self.doctors.pop(0),
            "take_snapshot": lambda *args: {"id": "0123456789"}, "release_older": lambda *args: None,
        }.items():
            patch = mock.patch.object(canary, name, value)
            patch.start()
            self.addCleanup(patch.stop)

    def manager(self, verb, *args, timeout=600, check=True):
        """systemctl on ``self.units``, each unit's state by its name."""
        names = [a for a in args if not a.startswith("--")]
        code, out = 0, ""
        if verb == "list-units":
            states = next(a for a in args if a.startswith("--state=")).removeprefix("--state=").split(",")
            out = "".join(f"{u} loaded {state} x {u}\n" for u, state in self.units.items()
                          if state in states and any(fnmatch.fnmatch(u, n) for n in names))
        elif verb == "stop":
            code = 0 if self.units.keys() >= set(names) else 5
            for unit in set(names) - self.unstoppable:
                self.units.pop(unit, None)
            self.units |= self.started_by_stop
            self.started_by_stop = {}
        else:
            self.units |= dict.fromkeys(names, "active")
        if check and code:
            raise canary.CanaryError(f"systemctl {verb}: exit {code}")
        return subprocess.CompletedProcess([], code, out, "")

    def bootstrap(self, config, tag, script):
        self.installs.append(tag)
        if tag == "v0.2.0":
            self.units |= self.after_update
            (self.conf / "paseka.toml").write_text("old = 1\nnew = 2\n")
            for db in (self.pages, self.rows, self.shipped):
                make(db, 2 if db in self.migrates else 1, "after")
        code = self.install_codes[tag]
        if isinstance(code, Exception):
            raise code
        return subprocess.CompletedProcess([], code, "", "")

    def night(self) -> tuple[int, dict]:
        code = canary.command_run(self.config, "nightly", False)
        return code, json.loads((self.home / "canary/last.json").read_text())

    def calls(self, verb: str) -> list[str]:
        return [u for call in self.systemctl.call_args_list if call.args[0] == verb for u in call.args[1:]]

    def texts(self) -> list[str]:
        return [text(db) for db in (self.pages, self.rows, self.shipped)]

    def test_a_release_without_the_installed_code_is_not_installed(self):
        self.has_code = False
        code, report = self.night()
        self.assertEqual((code, report["outcome"], self.installs), (0, "unchanged", []), report)

    def test_a_red_doctor_rolls_back(self):
        code, report = self.night()
        self.assertEqual((code, report["outcome"]), (0, "restored"), report)
        self.assertEqual(self.installs, ["v0.2.0", "v0.1.0"])
        self.assertEqual((self.conf / "paseka.toml").read_text(), "old = 1\n")
        self.assertEqual(self.texts(), ["before"] * 3)
        self.assertEqual([text(p) for p in sorted(self.home.glob("data/*.db.before-restore-*"))], ["after"] * 3)
        self.assertEqual(len(list(self.home.glob("conf/paseka.before-restore-*"))), 1)
        self.assertEqual(list(self.home.glob("data/*.canary-part*")), [])
        self.assertFalse((self.home / "canary/previous").exists())
        self.assertEqual(self.calls("stop"), ["paseka-night.timer", "paseka-engine.service"])
        self.assertEqual(self.calls("start"), ["paseka-engine.service", "paseka-night.timer"])

    def test_everything_that_could_write_is_stopped_before_the_rollback(self):
        self.after_update |= {"paseka-backup.service": "activating", "paseka-tg.service": "deactivating",
                              "paseka-garden.service": "reloading", "qb-gateway.service": "active",
                              "hive-run-7.service": "active"}
        # The Hive claimed a card just before its own stop.
        self.started_by_stop = {"hive-run-8.service": "activating"}
        real, left = canary.roll_back, []

        def roll_back(kept):
            left.append(dict(self.units))
            return real(kept)

        with mock.patch.object(canary, "roll_back", roll_back):
            code, report = self.night()
        self.assertEqual((code, report["outcome"]), (0, "restored"), report)
        self.assertEqual(left, [{"paseka-canary.service": "activating"}])
        self.assertEqual(self.calls("stop")[0], "paseka-night.timer")
        self.assertEqual([u for u in self.calls("start") if u.startswith("hive-run-")], [])

    def test_nothing_is_put_back_while_a_unit_still_runs(self):
        for unit in ("paseka-engine.service", "paseka-backup.service", "hive-run-7.service"):
            with self.subTest(unit=unit):
                self.setUp()
                self.after_update[unit] = "activating"
                self.unstoppable = {unit}
                code, report = self.night()
                self.assertEqual((code, report["outcome"]), (1, "restore-failed"), report)
                self.assertIn(unit, report["summary"])
                self.assertEqual((self.conf / "paseka.toml").read_text(), "old = 1\nnew = 2\n")
                self.assertEqual((self.texts(), self.installs), (["after"] * 3, ["v0.2.0"]))
                self.assertEqual(self.units["paseka-night.timer"], "active")

    def test_a_database_whose_schema_stayed_keeps_what_was_written_since(self):
        self.migrates = [self.shipped]
        code, report = self.night()
        self.assertEqual((code, report["outcome"]), (0, "restored"), report)
        self.assertEqual(self.texts(), ["after", "after", "before"])

    def test_an_install_that_fails_or_does_not_end_rolls_back(self):
        for failure in (1, 124, canary.CanaryError("sudo: timed out")):
            with self.subTest(failure=failure):
                self.setUp()
                self.install_codes["v0.2.0"] = failure
                self.doctors = [(True, [])]
                code, report = self.night()
                self.assertEqual((code, report["outcome"]), (0, "restored"), report)
                self.assertIn("its install failed", report["summary"])
                self.assertEqual(self.installs, ["v0.2.0", "v0.1.0"])

    def test_a_database_that_cannot_be_put_back_leaves_the_rest_rolled_back(self):
        with mock.patch.object(canary.shutil, "move", side_effect=OSError("no space left")):
            code, report = self.night()
        self.assertEqual((code, report["outcome"]), (1, "restore-failed"), report)
        self.assertEqual(self.installs, ["v0.2.0", "v0.1.0"])
        self.assertEqual(self.texts(), ["before", "before", "after"])
        self.assertTrue([s for s in report["steps"] if s.startswith(f"could not put back {self.shipped}")])

    def test_a_green_update_keeps_nothing(self):
        self.doctors = [(True, [])]
        code, report = self.night()
        self.assertEqual((code, report["outcome"], self.installs), (0, "updated", ["v0.2.0"]), report)
        self.assertFalse((self.home / "canary/previous").exists())

    def test_a_run_that_is_stopped_leaves_a_report_and_starts_the_units(self):
        with mock.patch.object(canary, "put_back", lambda *args: os.kill(os.getpid(), signal.SIGTERM)):
            code, report = self.night()
        self.assertEqual((code, report["outcome"], report["steps"][-1]), (1, "restore-failed", "stopped by SIGTERM"))
        self.assertEqual(self.installs, ["v0.2.0"])
        self.assertEqual({u: self.units[u] for u in ("paseka-night.timer", "paseka-engine.service")},
                         {"paseka-night.timer": "active", "paseka-engine.service": "active"})

    def test_a_run_that_is_stopped_before_the_update_changed_nothing(self):
        with mock.patch.object(canary, "take_snapshot", lambda *args: os.kill(os.getpid(), signal.SIGTERM)):
            code, report = self.night()
        self.assertEqual((code, report["outcome"], self.installs, self.calls("start")), (1, "failed", [], []))

    def test_a_stop_does_not_wait_for_an_install_that_cannot_be_killed(self):
        started, kill = self.home / "pid", subprocess.Popen.kill
        installs: list[subprocess.Popen] = []

        def install(config, tag, script):
            return self.real_run(["sh", "-c", f"echo $$ > {started}.part; mv {started}.part {started}; exec sleep 60"], 90)

        def refused(process):
            installs.append(process)
            raise PermissionError("root's")

        def stop():
            while not started.exists():
                time.sleep(0.01)
            os.kill(os.getpid(), signal.SIGTERM)

        with (mock.patch.object(canary, "bootstrap", install),
              mock.patch.object(canary.subprocess.Popen, "kill", refused)):
            threading.Thread(target=stop, daemon=True).start()
            code, report = self.night()
        try:
            self.assertEqual((code, report["outcome"], report["steps"]), (1, "restore-failed", ["stopped by SIGTERM"]))
            self.assertEqual(self.calls("start"), ["--no-block", "paseka-night.timer", "paseka-engine.service"])
            self.assertIsNone(installs[0].poll(), "the run waited for the install's end")
        finally:
            kill(installs[0])
            installs[0].communicate()

    def test_a_stop_at_any_rename_leaves_a_config_and_every_database(self):
        rename, at, stopped = Path.rename, 0, True
        while stopped:
            at += 1
            with self.subTest(at=at):
                self.setUp()
                renames = 0

                def then_stop(path, target):
                    nonlocal renames
                    done = rename(path, target)
                    renames += 1
                    if renames == at:
                        os.kill(os.getpid(), signal.SIGTERM)
                    return done

                with mock.patch.object(canary.Path, "rename", then_stop):
                    code, report = self.night()
                stopped = renames >= at
                self.assertEqual(report["outcome"], "restore-failed" if stopped else "restored", report)
                self.assertEqual((self.conf / "paseka.toml").read_text(), "old = 1\n")
                self.assertLessEqual(set(self.texts()), {"before", "after"})
        self.assertGreater(at, 8, "two renames for the config and for each of three databases")

    def test_every_report_goes_out_once(self):
        (self.conf / "paseka.toml").write_text('[inbox]\nroot = "/x"\nsocket = "/x/s"\n')
        sent: list[str] = []
        ids: set[str] = set()
        down = [True]

        def publish(root, sock, packet):
            if down[0]:
                raise canary.CanaryError("inbox unreachable")
            sent.append(json.loads(packet["payload"])["outcome"])
            ids.add(packet["id"])

        for outcome, started in (("restored", "2026-12-24T04:00:00"), ("unchanged", "2026-12-24T04:00:20"),
                                 ("updated", "2026-12-24T04:00:40")):
            canary.save({"host": "h", "mode": "nightly", "started": started, "outcome": outcome, "summary": ""})
        with mock.patch.object(canary, "publish", publish):
            self.assertEqual((canary.command_report(), sent), (1, []))
            down[0] = False
            self.assertEqual((canary.command_report(), sent), (0, ["restored", "updated"]))
            self.assertEqual((canary.command_report(), len(sent)), (0, 2))
        self.assertEqual(len(ids), 2, "the inbox takes two reports with one id as one event")

    def test_a_report_the_inbox_has_already_is_published(self):
        (self.conf / "paseka.toml").write_text(f'[inbox]\nroot = "{self.home}"\nsocket = "{self.home}/s"\n')
        (self.home / "producer.key").write_bytes(bytes(32))
        answers = [500, 409]
        inbox = socket.socket(socket.AF_UNIX)
        self.addCleanup(inbox.close)
        inbox.bind(f"{self.home}/s")
        inbox.listen()

        def answer():
            for status in answers:
                taken = inbox.accept()[0]
                with taken:
                    taken.recv(65536)
                    taken.sendall(f"HTTP/1.1 {status} x\r\n\r\n".encode())

        server = threading.Thread(target=answer, daemon=True)
        server.start()
        canary.save({"host": "h", "mode": "nightly", "started": "2026-12-24T04:00:00", "outcome": "restored",
                     "summary": ""})
        self.assertEqual([canary.command_report() for _ in range(3)], [1, 0, 0])
        server.join(10)

    def test_a_report_file_that_is_no_json_fails_once(self):
        state = self.home / "canary"
        state.mkdir()
        for name in ("last.json", "unsent-20261224040000.json"):
            (state / name).write_text('{"started": "2026-12-2')
        self.assertEqual([canary.command_report() for _ in range(2)], [1, 0])
        self.assertEqual(sorted(p.name for p in state.iterdir()),
                         ["last.json.invalid", "unsent-20261224040000.json.invalid"])

    def test_a_missing_nightly_is_reported(self):
        quiet = {"outcome": "unchanged", "missing": ""}
        self.assertFalse(canary.unsent(quiet))
        self.assertTrue(canary.unsent({**quiet, "missing": "the nightly of 20261226 is not published"}))

    def test_what_a_rollback_would_lack_stops_the_update(self):
        for where, name, fake in ((shutil, "disk_usage", mock.Mock(return_value=mock.Mock(free=0))),
                                  (canary, "fetch_bootstrap", mock.Mock(side_effect=canary.CanaryError("no answer")))):
            with self.subTest(name=name):
                self.setUp()
                with mock.patch.object(where, name, fake):
                    code, report = self.night()
                self.assertEqual((code, report["outcome"], self.installs), (1, "failed", []), report)
                self.assertFalse((self.home / "canary/previous").exists())


if __name__ == "__main__":
    unittest.main()
