"""Unit tests of ci/units_run.py's mode system and of the shipped units: `python3 -m unittest ci.test_units_run`.

A base revision without deploy/systemd/system/paseka-engine.service was once only noted on the
base line and the mode went on with the candidate, a silent skip of the base's run; it must fail
the mode before anything is installed. The failure alerts tell the owner of a dead engine, which
the inbox cannot (#1258)."""

import contextlib
import io
import os
import re
import shlex
import shutil
import socket
import subprocess
import sys
import tempfile
import unittest
from pathlib import Path
from unittest import mock

sys.path.insert(0, str(Path(__file__).resolve().parent))

import units_run  # noqa: E402

# ci.yml names each test module it runs; the tests of two scripts it does not name run here.
from test_backup_run import StopReplicator  # noqa: E402, F401
from test_miri_tests import Classify  # noqa: E402, F401

ROOT = Path(__file__).resolve().parents[1]


def installed(*_args, **_kwargs):
    raise AssertionError("installed units for a base without the engine's unit")


class BaseAndCandidate(unittest.TestCase):
    def test_a_base_without_the_engine_unit_fails_the_mode(self):
        base = ("0123456789abcdef", {"paseka-qb-proxy.service": "[Unit]\n"})
        with mock.patch.object(units_run, "base_units", return_value=base), \
                mock.patch.object(units_run, "install_system", installed), \
                mock.patch.object(units_run, "install_script", installed), \
                self.assertRaises(units_run.Failure) as raised:
            units_run.base_and_candidate(None, {}, Path("/nonexistent"))
        self.assertEqual(str(raised.exception),
                         "base 0123456789ab has no deploy/systemd/system/paseka-engine.service")


class IoLimits(unittest.TestCase):
    """Without a delegated io controller there is no io.max; that once read as no limit (#1296)."""

    def checked(self, **shown: str) -> str:
        with mock.patch.object(units_run, "show", return_value={"FragmentPath": "/x/paseka.slice", **shown}):
            return units_run.check_slice(units_run.ENGINE, "/no-such-cgroup/paseka.slice/paseka-engine.service")

    def test_a_missing_io_max_is_not_called_empty(self):
        self.assertNotIn("io.max empty", self.checked())

    def test_a_limit_of_the_slice_fails_without_io_max(self):
        with self.assertRaises(units_run.Failure) as raised:
            self.checked(IOWriteIOPSMax="/dev/sda 100")
        self.assertIn("IOWriteIOPSMax", str(raised.exception))

    def test_a_slice_without_its_unit_file_fails(self):
        with self.assertRaises(units_run.Failure):
            self.checked(FragmentPath="")


class OutsideCI(unittest.TestCase):
    """The test overwrites the account's paseka config and state (#934)."""

    def main(self, **env):
        with mock.patch.dict(os.environ, env), \
                mock.patch.object(units_run, "run", return_value=True) as run, \
                contextlib.redirect_stderr(io.StringIO()) as err:
            for name in {"GITHUB_ACTIONS", units_run.FORCE} - env.keys():
                os.environ.pop(name, None)
            status = units_run.main(["default", "/nonexistent", "/nonexistent"])
        return status, run.called, err.getvalue()

    def test_a_run_by_hand_is_refused_before_it_starts(self):
        for env in ({}, {"GITHUB_ACTIONS": "false"}, {units_run.FORCE: "0"}):
            with self.subTest(env):
                status, ran, err = self.main(**env)
                self.assertEqual((status, ran, err.count("\n")), (2, False, 1))
                self.assertIn(f"{units_run.FORCE}=1", err)

    def test_ci_and_the_override_run(self):
        for env in ({"GITHUB_ACTIONS": "true"}, {units_run.FORCE: "1"}):
            with self.subTest(env):
                self.assertEqual(self.main(**env), (0, True, ""))


class FakeGateway(unittest.TestCase):
    def test_it_answers_holds_and_refuses(self):
        tmp = tempfile.TemporaryDirectory()
        self.addCleanup(tmp.cleanup)
        qb = units_run.FakeQb(Path(tmp.name) / "qb-gateway/gateway.sock")
        qb.start()
        self.addCleanup(qb.close)

        def ask(target):
            conn = socket.socket(socket.AF_UNIX, socket.SOCK_STREAM)
            self.addCleanup(conn.close)
            conn.settimeout(10)
            conn.connect(str(qb.path))
            conn.sendall(f"{target} HTTP/1.1\r\nContent-Length: 0\r\n\r\n".encode())
            return conn

        def answer(target):
            with ask(target).makefile("rb") as response:
                return response.read()

        # A connect without a request, the probe of paseka doctor, does not end the server.
        with socket.socket(socket.AF_UNIX, socket.SOCK_STREAM) as probe:
            probe.connect(str(qb.path))
        self.assertIn(b"200 OK", answer("GET /v1/health"))
        with contextlib.redirect_stdout(io.StringIO()) as out:
            for _ in range(2):
                refused = answer("GET /v1/other")
                self.assertIn(b"404 Not Found", refused)
                self.assertIn(b"unknown request GET /v1/other", refused)
        self.assertEqual(out.getvalue().count("::notice"), 1)
        held = ask("POST /v1/model/turn")
        self.assertTrue(qb.turn.wait(10))
        qb.replies.append(b"one reply")
        self.assertEqual(answer("POST /v1/model/turn"), b"one reply")
        qb.answer = True
        self.assertIn(units_run.QB_TEXT.encode(), answer("POST /v1/model/turn"))
        held.setblocking(False)
        with self.assertRaises(BlockingIOError):
            held.recv(1)


class FailureAlert(unittest.TestCase):
    """The command of the two failure alerts (ADR-0097 section 6), run on stand-ins of `paseka`,
    `paseka-tg` and `sleep`."""

    UNITS = {"paseka-alert@.service": "journalctl --user -u",
             "system/paseka-system-alert@.service": "journalctl -u"}

    def setUp(self):
        tmp = tempfile.TemporaryDirectory()
        self.addCleanup(tmp.cleanup)
        self.root = Path(tmp.name)

    def stand_in(self, name, body):
        path = self.root / name
        path.write_text(f"#!/bin/sh\n{body}\n", encoding="utf-8")
        path.chmod(0o755)

    def alert(self, template, unit, result="exit-code", inbox=0, engine="up"):
        """Runs the alert of ``unit`` once: ``inbox`` is the exit of `unit-failed`, ``engine`` what
        `paseka status` says of the engine after the wait. Answers its exit status."""
        text = (ROOT / "deploy/systemd" / template).read_text(encoding="utf-8")
        [command] = re.findall(r"^ExecStart=(.*)$", text, re.M)
        argv = shlex.split(command.replace("$$", "$").replace("%%", "%"))
        self.assertEqual(argv[:2], ["/bin/sh", "-c"])
        self.stand_in("paseka", f"""case "$1" in
            inbox) echo event >> {self.root}/events; exit {inbox} ;;
            status) echo "engine: {engine} /run/engine.sock"; echo "channel: x"; exit 1 ;; esac""")
        self.stand_in("paseka-tg", f"cat >> {self.root}/sent")
        self.stand_in("sleep", f'echo "$1" >> {self.root}/slept')
        state = self.root / "state"
        state.mkdir(exist_ok=True)
        return subprocess.run(
            [*argv[:4], unit, "bee-host", str(self.root / "paseka-tg"), str(self.root / "paseka")],
            env={"PATH": f"{self.root}:/usr/bin:/bin", "RUNTIME_DIRECTORY": str(state),
                 "MONITOR_SERVICE_RESULT": result},
            capture_output=True, text=True, check=False, timeout=30).returncode

    def read(self, name):
        path = self.root / name
        text = path.read_text(encoding="utf-8") if path.exists() else ""
        path.unlink(missing_ok=True)
        return text

    def test_an_engine_that_stays_down_is_told_to_the_owner_once(self):
        for template, journal in self.UNITS.items():
            with self.subTest(template):
                shutil.rmtree(self.root / "state", ignore_errors=True)
                self.assertEqual(self.alert(template, "paseka-engine.service", engine="down"), 0)
                self.assertEqual(self.read("sent"), (
                    "paseka: paseka-engine.service failed on bee-host, Result exit-code.\n"
                    "The engine is still down, so the owner inbox cannot deliver its event.\n"
                    f"Its journal: {journal} paseka-engine.service -n 50 --no-pager\n"))
                # A crash loop starts the alert again and again; the inbox may be down for a while.
                for inbox in (0, 1, 0):
                    self.assertEqual(
                        self.alert(template, "paseka-engine.service", inbox=inbox, engine="down"), 0)
                self.assertEqual(self.read("sent"), "")
                self.assertEqual(self.read("slept"), "30\n" * 3)

    def test_an_engine_that_is_back_leaves_the_event_to_the_inbox(self):
        for template in self.UNITS:
            with self.subTest(template):
                self.assertEqual(self.alert(template, "paseka-engine.service"), 0)
                self.assertEqual((self.read("sent"), self.read("events")), ("", "event\n"))

    def test_another_unit_is_left_to_the_inbox_without_a_wait(self):
        for template in self.UNITS:
            with self.subTest(template):
                self.assertEqual(self.alert(template, "paseka-memory.service", engine="down"), 0)
                self.assertEqual((self.read("sent"), self.read("slept")), ("", ""))

    def test_an_inbox_that_refuses_is_named_at_once(self):
        for template in self.UNITS:
            with self.subTest(template):
                shutil.rmtree(self.root / "state", ignore_errors=True)
                self.assertEqual(self.alert(template, "paseka-engine.service", inbox=1), 0)
                self.assertIn(units_run.INBOX_DOWN_LINE, self.read("sent"))
                self.assertEqual(self.read("slept"), "")


class ShippedUnits(unittest.TestCase):
    def test_no_unit_slice_or_dropin_sets_io_weight(self):
        """ADR-0103 section 3."""
        root = Path(__file__).resolve().parents[1] / "deploy/systemd"
        files = [path for path in root.rglob("*") if path.is_file()]
        self.assertIn(root / "paseka-hive.service", files)
        weighted = [f"{path.relative_to(root)}: {line}" for path in files
                    for line in path.read_text(encoding="utf-8").splitlines()
                    if line.strip().startswith(("IOWeight", "StartupIOWeight"))]
        self.assertEqual(weighted, [])


if __name__ == "__main__":
    unittest.main()
