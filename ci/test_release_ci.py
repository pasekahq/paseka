"""Unit tests of ci/release_ci.py: `python3 -m unittest ci.test_release_ci`."""

import os
import re
import subprocess
import tempfile
import unittest
from pathlib import Path

from ci.release_ci import POLL_S, WAIT_S, ApiError, await_pass, decide, same_tree

WORKFLOWS = Path(__file__).resolve().parent.parent / ".github/workflows"
HEAD, OTHER = "b" * 40, "c" * 40


def run(conclusion="success", sha=HEAD, event="push", run_id=1) -> dict:
    return {"id": run_id, "head_sha": sha, "event": event, "html_url": f"run/{run_id}",
            "status": "completed" if conclusion else "in_progress", "conclusion": conclusion}


def job(workflow: str, name: str) -> str:
    """The text of one job, without its comment lines."""
    text = (WORKFLOWS / workflow).read_text(encoding="utf-8")
    found = re.search(rf"(?m)^  {name}:\n((?:    .*\n|\n)+)", re.sub(r"(?m)^ *#.*\n", "", text))
    return found[1] if found else ""


class Wait:
    """`await_pass` over the answers of one poll after another, on a clock that only sleep moves;
    the last answer repeats."""

    def __init__(self, *answers, start=True):
        self.answers, self.now, self.starts = list(answers), 0.0, 0
        self.passed, self.text = await_pass(
            [HEAD], self.runs_of, self.start if start else None, lambda: self.now, self.sleep)

    def runs_of(self, sha):
        answer = self.answers.pop(0) if len(self.answers) > 1 else self.answers[0]
        if isinstance(answer, Exception):
            raise answer
        return answer

    def start(self):
        self.starts += 1

    def sleep(self, seconds):
        self.now += seconds


class ReleaseCi(unittest.TestCase):
    def test_only_a_green_full_run_of_this_tree_passes(self):
        for name, runs, state in (
            ("no run", [], "none"),
            ("a red run", [run("failure")], "failed"),
            ("a cancelled run", [run("cancelled")], "failed"),
            ("a run in progress", [run(None)], "running"),
            ("a green run of another tree", [run(sha=OTHER)], "none"),
            ("a green run of a pull request", [run(event="pull_request")], "none"),
            ("a green run of this tree", [run()], "passed"),
            ("a green run after a red one", [run("failure"), run(run_id=2)], "passed"),
        ):
            with self.subTest(name):
                self.assertEqual(decide([HEAD], runs)[0], state)
        self.assertEqual(decide([HEAD, OTHER], [run(sha=OTHER)])[0], "passed")

    def test_without_start_the_answer_is_the_one_of_now(self):
        self.assertTrue(Wait([run()], start=False).passed)
        for runs in ([], [run("failure")], [run(None)]):
            wait = Wait(runs, start=False)
            self.assertEqual((wait.passed, wait.now), (False, 0))

    def test_a_run_is_started_once_when_none_passed(self):
        wait = Wait([run()])
        self.assertEqual((wait.passed, wait.starts), (True, 0))
        red, new = run("failure"), run(event="workflow_dispatch", run_id=2)
        # The run that was red before is listed alone until GitHub shows the one just started.
        wait = Wait([red], [red], [red, run(None, run_id=2)], [red, new])
        self.assertEqual((wait.passed, wait.starts), (True, 1))
        wait = Wait([run(None)], [red], [red], [red, {**new, "conclusion": "failure"}])
        self.assertEqual((wait.passed, wait.starts), (False, 1))
        self.assertIn("run/2", wait.text)

    def test_the_wait_ends(self):
        wait = Wait([])
        self.assertEqual((wait.passed, wait.starts), (False, 1))
        self.assertLessEqual(wait.now, WAIT_S + POLL_S)

    def test_a_wait_outlives_a_failed_request_but_no_refusal(self):
        wait = Wait([run(None)], ApiError("cut short"), ApiError("bad", 502), [run()])
        self.assertTrue(wait.passed)
        with self.assertRaises(ApiError):
            Wait([run(None)], ApiError("forbidden", 403))
        with self.assertRaises(ApiError):
            Wait(ApiError("bad", 502), start=False)

    def test_the_merge_of_a_cut_has_its_parent_s_tree_and_a_second_backport_has_none(self):
        def git(*args):
            identity = ("-c", "user.name=t", "-c", "user.email=t@example.org")
            return subprocess.run(["git", *identity, *args], check=True, capture_output=True,
                                  text=True).stdout.strip()

        def commit(name):
            Path(name).touch()
            git("add", name)
            git("commit", "-q", "-m", name)
            return git("rev-parse", "HEAD")

        self.addCleanup(os.chdir, os.getcwd())
        folder = tempfile.TemporaryDirectory()
        self.addCleanup(folder.cleanup)
        os.chdir(folder.name)
        git("init", "-q", "-b", "main")
        commit("a")
        git("branch", "release")
        cut = commit("b")
        git("checkout", "-q", "release")
        git("merge", "-q", "--no-ff", "-m", "cut", "main")
        self.assertEqual(same_tree("HEAD"), [git("rev-parse", "HEAD"), cut])
        git("checkout", "-q", "-b", "backport")
        commit("c")
        git("checkout", "-q", "release")
        commit("d")
        git("merge", "-q", "--no-ff", "-m", "second backport", "backport")
        self.assertEqual(same_tree("HEAD"), [git("rev-parse", "HEAD")])

    def test_no_candidate_and_no_release_without_it(self):
        self.assertRegex(job("release-gate.yml", "candidate"), r"needs: \[(\w+, )*ci\b")
        self.assertIn("ci/release_ci.py", job("release-gate.yml", "ci"))
        self.assertIn("ci/release_ci.py", job("release.yml", "assurance"))


if __name__ == "__main__":
    unittest.main()
