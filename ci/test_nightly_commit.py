"""Unit tests of ci/nightly_commit.py: `python3 -m unittest ci.test_nightly_commit`."""

import contextlib
import io
import os
import subprocess
import tempfile
import unittest
from pathlib import Path

from ci.nightly_commit import POLL_S, WAIT_S, ApiError, NoCommit, choose, reachable

NIGHTLY = Path(__file__).resolve().parent.parent / ".github/workflows/nightly.yml"
GREEN, RED, RUNS = ("completed", "success"), ("completed", "failure"), ("in_progress", None)


class Night:
    """`choose` over one look after another, each the commits in reach (newest first) with their CI
    states, on a clock that only sleep moves; the last look repeats."""

    def __init__(self, *looks, wait=True):
        self.looks, self.now, self.seen = list(looks), 0.0, {}
        self.commit = self.error = None
        with contextlib.redirect_stderr(io.StringIO()):
            try:
                self.commit = choose(self.state_of, wait, self.update, lambda: list(self.seen),
                                     lambda: self.now, self.sleep)
            except NoCommit as exc:
                self.error = str(exc)

    def update(self):
        self.seen = self.looks.pop(0) if len(self.looks) > 1 else self.looks[0]

    def state_of(self, commit):
        state = self.seen[commit]
        if isinstance(state, Exception):
            raise state
        return state

    def sleep(self, seconds):
        self.now += seconds


class NightlyCommit(unittest.TestCase):
    def test_the_newest_green_commit_is_taken_at_once(self):
        night = Night({"c": RUNS, "b": RED, "a": GREEN})
        self.assertEqual((night.commit, night.now), ("a", 0))

    def test_it_waits_for_the_first_commit_with_new_workflows(self):
        # 2027-01-01: the head had changed the workflows and its CI still ran.
        night = Night({"b": RUNS}, {"b": RUNS}, {"b": GREEN})
        self.assertEqual((night.commit, night.now), ("b", 2 * POLL_S))
        # Main moves on meanwhile, and the run of a push is listed a moment after it.
        night = Night({"b": None}, {"c": None, "b": RUNS}, {"c": RUNS, "b": GREEN})
        self.assertEqual(night.commit, "b")

    def test_it_does_not_wait_when_nothing_can_become_green(self):
        for states in ({"b": RED}, {"b": RED, "a": None}):
            night = Night(states)
            self.assertEqual((night.commit, night.now), (None, 0))
            self.assertIn("none of main's last", night.error)

    def test_a_dry_run_does_not_wait_and_a_wait_ends(self):
        self.assertEqual(Night({"b": RUNS}, wait=False).now, 0)
        night = Night({"b": RUNS})
        self.assertIsNone(night.commit)
        self.assertLessEqual(night.now, WAIT_S + POLL_S)

    def test_a_wait_outlives_a_failed_request_but_no_refusal(self):
        self.assertEqual(Night({"b": ApiError("bad", 502)}, {"b": GREEN}).commit, "b")
        with self.assertRaises(ApiError):
            Night({"b": ApiError("forbidden", 403)})

    def test_only_commits_with_the_workflows_of_the_head_are_in_reach(self):
        def git(*args):
            identity = ("-c", "user.name=t", "-c", "user.email=t@example.org")
            return subprocess.run(["git", *identity, *args], check=True, capture_output=True,
                                  text=True).stdout.strip()

        def commit(path, text):
            Path(path).write_text(text, encoding="utf-8")
            git("add", path)
            git("commit", "-q", "-m", text)
            return git("rev-parse", "HEAD")

        self.addCleanup(os.chdir, os.getcwd())
        folder = tempfile.TemporaryDirectory()
        self.addCleanup(folder.cleanup)
        os.chdir(folder.name)
        git("init", "-q", "-b", "main")
        Path(".github/workflows").mkdir(parents=True)
        old = [commit(".github/workflows/ci.yml", "one"), commit("code", "two")]
        self.assertEqual(reachable("main"), old[::-1])
        new = commit(".github/workflows/ci.yml", "three")
        self.assertEqual(reachable("main"), [new])
        head = commit("code", "four")
        self.assertEqual(reachable("main"), [head, new])

    def test_the_nightly_tags_this_commit(self):
        self.assertIn("python3 -I ci/nightly_commit.py", NIGHTLY.read_text(encoding="utf-8"))


if __name__ == "__main__":
    unittest.main()
