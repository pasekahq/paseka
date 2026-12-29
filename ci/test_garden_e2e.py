"""Unit tests of the checks of ci/garden_e2e.py: `python3 -m unittest ci.test_garden_e2e`.

The scenarios run on the release's binaries in assurance.yml only; here a stub stands for the
daemon. Checks that passed without testing what they name (#1259, #1299): dense "back" read before
the daemon noticed the kill, a fallen helper taken for a corrupted file, a memory peak of no sample,
and a daemon killed only between two requests. ci.yml names its test modules one by one, so
ci/test_inbox_load.py, whose client these scenarios use, runs these too."""

import contextlib
import io
import itertools
import sys
import tempfile
import threading
import types
import unittest
from pathlib import Path
from unittest import mock

sys.path.insert(0, str(Path(__file__).resolve().parent))

import garden_e2e as G  # noqa: E402

C = G.C
SOUND = {"integrity_check": "ok", "foreign_key_violations": 0}


class Clock:
    """Time that passes only while the scenario sleeps."""

    def __init__(self):
        self.now = 1_000.0

    def time(self) -> float:
        return self.now

    def sleep(self, seconds: float) -> None:
        self.now += seconds


class HelperDaemon(C.Daemon):
    """A daemon whose helper is killed or falls. Its `health` says ``ready`` for a second after
    that, as the daemon does until it notices; a new helper comes ``restart`` seconds after, never
    with None."""

    def __init__(self, clock: Clock, restart: float | None = 5.0, health: dict | None = None):
        super().__init__(Path("garden"), Path("/nonexistent"), Path("garden.toml"))
        self.clock, self.restart, self.down_health = clock, restart, health or {"dense": "down"}
        self.pids = itertools.count(100)
        self.pid, self.fell_at = next(self.pids), None

    def start(self, *_args, **_kwargs) -> float:
        return 0.0

    def stop(self) -> None:
        pass

    def alive(self) -> bool:
        return True

    def stderr(self) -> str:
        return ""

    def fall(self, pid: int) -> bool:
        if pid != self.helper_pid():
            return False
        self.pid, self.fell_at = None, self.clock.now
        return True

    def helper_pid(self) -> int | None:
        if self.pid is None and self.restart is not None and self.clock.now >= self.fell_at + self.restart:
            self.pid, self.fell_at = next(self.pids), None
        return self.pid

    def health(self) -> dict:
        if self.helper_pid() or self.clock.now < self.fell_at + 1:
            return {"dense": "ready"}
        return self.down_health


class Quiet(unittest.TestCase):
    def setUp(self):
        out = contextlib.redirect_stdout(io.StringIO())
        out.__enter__()
        self.addCleanup(out.__exit__, None, None, None)

    def failed(self, res: C.Result) -> list[str]:
        return [c["name"] for c in res.checks if not c["pass"]]


class HelperKills(Quiet):
    def scenario(self, restart: float | None = 5.0, killed: bool = True) -> list[str]:
        clock = Clock()
        d = HelperDaemon(clock, restart)
        ctx = types.SimpleNamespace(seed=1, passages=[], queries=[{"text": "q"}],
                                    model_dir=lambda _name: None)
        load = mock.Mock(rows=[])
        with mock.patch.object(G, "new_daemon", return_value=d), mock.patch.object(G, "fill"), \
                mock.patch.object(G, "Load", return_value=load), \
                mock.patch.object(G, "wait_indexed", return_value=1.0), \
                mock.patch.object(G, "reference_check"), \
                mock.patch.object(G, "kill9", side_effect=d.fall if killed else lambda _pid: False), \
                mock.patch.object(C, "store_copy"), mock.patch.object(C, "q", return_value=[]), \
                mock.patch.object(C, "timed_search", return_value=({}, 0.01, None)), \
                mock.patch.object(G.time, "sleep", clock.sleep), mock.patch.object(G.time, "time", clock.time):
            return self.failed(G.helper_kills(ctx))

    def test_a_helper_that_comes_back_passes(self):
        self.assertEqual(self.scenario(), [])

    def test_a_helper_never_restarted_fails(self):
        self.assertIn("a new helper ready after every kill (90 s)", self.scenario(restart=None))

    def test_no_kill_fails(self):
        self.assertEqual(self.scenario(killed=False), ["every kill hit a running helper"])


class CorruptedFile(unittest.TestCase):
    def found(self, health: dict) -> float | None:
        clock = Clock()
        d = HelperDaemon(clock, None, health)
        d.fall(d.pid)
        with mock.patch.object(C.time, "sleep", clock.sleep), mock.patch.object(C.time, "time", clock.time):
            return d.wait_corrupted(60)

    def test_a_helper_that_only_falls_is_no_detection(self):
        self.assertIsNone(self.found({"dense": "down", "dense_error": "helper pipe: the helper closed it",
                                      "model_check": {"at": 1, "result": "passed"}}))

    def test_a_start_refused_before_the_content_check_is_none_either(self):
        self.assertIsNone(self.found({"dense": "down", "dense_error": "model file corrupted: too short",
                                      "model_check": {"at": 1, "result": "passed"}}))

    def test_the_verdict_of_the_content_check_is(self):
        self.assertIsNotNone(self.found({"dense": "down", "dense_error": "model file corrupted: too short",
                                         "model_check": {"at": 1, "result": "corrupted"}}))


class TruncateInPlace(Quiet):
    """The scenario's wait for the content check, before the sound file is put back."""

    CHECK = "the content check finds the file corrupted, dense down"

    def scenario(self, health: dict) -> list[str]:
        clock = Clock()
        d = HelperDaemon(clock, None, health)
        with tempfile.TemporaryDirectory() as tmp:
            model = Path(tmp) / "model.paseka-infer"
            model.write_bytes(bytes(8192))
            ctx = types.SimpleNamespace(seed=1, passages=[], queries=[], models={G.E5: model},
                                        model_dir=lambda _name: Path(tmp))

            def truncated(_path, _size) -> None:
                d.fall(d.pid)

            def renamed(_new, _path) -> None:
                d.restart = 0.0

            with mock.patch.object(G, "new_daemon", return_value=d), mock.patch.object(G, "fill"), \
                    mock.patch.object(G, "Load", return_value=mock.Mock(rows=[])), \
                    mock.patch.object(G, "wait_indexed", return_value=1.0), \
                    mock.patch.object(G, "reference_check"), \
                    mock.patch.object(G.os, "truncate", truncated), mock.patch.object(G.os, "rename", renamed), \
                    mock.patch.object(G.time, "sleep", clock.sleep), mock.patch.object(G.time, "time", clock.time):
                return self.failed(G.truncate_inplace(ctx))

    def test_a_helper_that_only_falls_fails(self):
        self.assertEqual(self.scenario({"dense": "down", "dense_error": "helper pipe: the helper closed it",
                                        "model_check": {"at": 1, "result": "passed"}}), [self.CHECK])

    def test_a_file_the_content_check_finds_corrupted_passes(self):
        self.assertEqual(self.scenario({"dense": "down", "dense_error": "model file corrupted: too short",
                                        "model_check": {"at": 1, "result": "corrupted"}}), [])


class HelperMemory(Quiet):
    BUDGET = G.BUDGET[G.E5]

    def test_a_sampler_that_never_saw_the_helper_fails(self):
        sampler = G.Sampler(None)
        sampler.rows = [{"daemon": {"dirty_kb": 1, "clean_kb": 1}, "helper": None}]
        res = C.Result("memory")
        G.memory_checks(res, sampler, self.BUDGET)
        self.assertEqual(len(self.failed(res)), 2)
        sampler.rows.append({"daemon": None, "helper": {"dirty_kb": 1, "clean_kb": 1}})
        res = C.Result("memory")
        G.memory_checks(res, sampler, self.BUDGET)
        self.assertEqual((len(res.checks), self.failed(res)), (2, []))

    def test_an_idle_without_the_helper_at_both_ends_fails(self):
        daemon, helper = {"switches": 5}, {"switches": 7, "dirty_kb": 1}
        for before, after, failed in ((helper, helper, 0), (helper, None, 2), (None, helper, 2), (None, None, 2)):
            res = C.Result("idle")
            G.idle_checks(res, (daemon, before), (daemon, after), self.BUDGET)
            self.assertEqual((len(res.checks), len(self.failed(res))), (3, failed))


class RequestDaemon:
    """A daemon that answers a request after ``answer_s``, unless it ends first: by the kill, or by
    itself as soon as it serves with ``falls``."""

    root, sock = Path("/nonexistent"), "garden.sock"

    def __init__(self, answer_s: float = 0.0, falls: bool = False, broken: bool = False):
        self.answer_s, self.falls, self.broken = answer_s, falls, broken
        self.gone = threading.Event()
        self.proc = types.SimpleNamespace(returncode=None)

    def start(self) -> None:
        self.gone.clear()
        self.proc.returncode = None
        if self.falls:
            self.end(-6)

    def end(self, code: int) -> None:
        if self.alive():
            self.proc.returncode = code
            self.gone.set()

    def alive(self) -> bool:
        return self.proc.returncode is None

    def kill(self) -> None:
        self.end(-9)

    def stop(self) -> None:
        pass

    def request(self, *_args, **_kwargs) -> dict:
        if not self.alive():
            raise ConnectionRefusedError("nobody at the socket")
        if self.broken:
            raise C.Failure("propose: HTTP/1.1 500")
        if self.gone.wait(self.answer_s):
            raise C.Failure("propose: connection closed after 0 bytes")
        return {"status": "seeded"}


class DaemonKills(Quiet):
    kill_during = staticmethod(G.kill_during)

    def scenario(self, d: RequestDaemon) -> list[str]:
        ctx = types.SimpleNamespace(seed=1, passages=[{"entity": "e", "text": "t"}] * 4000,
                                    model_dir=lambda _name: None)
        rng = mock.Mock(uniform=lambda _a, _b: 0.05, choice=lambda _whats: "propose")
        with mock.patch.object(G, "new_daemon", return_value=d), \
                mock.patch.object(G, "wait_indexed", return_value=1.0), \
                mock.patch.object(G, "reference_check"), mock.patch.object(C, "rng", return_value=rng), \
                mock.patch.object(C, "propose", d.request), mock.patch.object(C, "night", return_value={}), \
                mock.patch.object(C, "store_copy"), mock.patch.object(C, "integrity", return_value=SOUND), \
                mock.patch.object(C, "q", side_effect=[[(1000, 1000)], [(0,)], [(1000,)]]):
            return self.failed(self.run_scenario(ctx, d))

    def run_scenario(self, ctx, d: RequestDaemon) -> C.Result:
        kill_during = self.kill_during

        def last_kill(*args):
            """After the kills the daemon answers at once and stays up."""
            try:
                return kill_during(*args)
            finally:
                self.rounds += 1
                if self.rounds == G.DAEMON_KILLS:
                    d.answer_s, d.falls, d.broken = 0.0, False, False

        self.rounds = 0
        with mock.patch.object(G, "kill_during", last_kill):
            return G.daemon_kills(ctx)

    def test_kills_during_requests_pass(self):
        self.assertEqual(self.scenario(RequestDaemon(answer_s=10)), [])

    def test_kills_that_hit_no_request_fail(self):
        missed = {"killed": True, "exit": -9, "failed_before": False, "in_request": False, "answered": 9, "error": None}
        self.kill_during = lambda *_args: dict(missed)
        self.assertEqual(self.scenario(RequestDaemon()), ["a kill hit a request before its answer"])

    def test_a_daemon_that_ends_by_itself_fails(self):
        self.assertIn("the daemon ran until every kill", self.scenario(RequestDaemon(falls=True)))

    def test_a_request_refused_before_the_kill_fails(self):
        self.assertIn("no request failed before its kill", self.scenario(RequestDaemon(broken=True)))

    def test_a_kill_between_two_requests_is_no_hit(self):
        d = RequestDaemon()
        answered = threading.Event()

        def send() -> None:
            d.request()
            answered.set()
            d.gone.wait(10)

        kill = d.kill
        d.kill = lambda: (answered.wait(10), kill())
        got = G.kill_during(d, send, 0.01)
        self.assertEqual((got["killed"], got["in_request"], got["failed_before"]), (True, False, False), got)


if __name__ == "__main__":
    unittest.main()
