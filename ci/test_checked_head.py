"""Unit tests of ci/checked_head.py: `python3 -m unittest ci.test_checked_head`."""

import unittest

from ci.checked_head import decide

HEAD = "b" * 40
TREE = "t" * 40


def trees(merged: str = TREE, head: str = TREE):
    return lambda rev: merged if rev == "HEAD" else head


def run(event: str = "push", conclusion: str = "success", sha: str = HEAD) -> dict:
    return {"event": event, "conclusion": conclusion, "head_sha": sha, "id": 1}


def verdict(*found: dict, event="pull_request", base="release/0.1", head=HEAD, tree_of=None):
    return decide(event, base, head, "ci.yml", tree_of or trees(), lambda wf, sha: list(found))


class CheckedHead(unittest.TestCase):
    def test_a_release_pull_request_whose_head_passed_on_push_is_checked(self):
        self.assertTrue(verdict(run())["checked"])
        self.assertTrue(verdict(run("workflow_dispatch"))["checked"])

    def test_only_a_pull_request_into_a_release_branch(self):
        self.assertFalse(verdict(run(), base="main")["checked"])
        self.assertFalse(verdict(run(), base="")["checked"])
        for event in ("push", "workflow_dispatch", "schedule", ""):
            with self.subTest(event):
                self.assertFalse(verdict(run(), event=event)["checked"])

    def test_a_merge_that_changes_the_tree_runs_in_full(self):
        self.assertFalse(verdict(run(), tree_of=trees(merged="m" * 40))["checked"])
        self.assertFalse(verdict(run(), tree_of=trees(merged="", head=""))["checked"])

    def test_no_successful_push_or_manual_run_runs_in_full(self):
        self.assertFalse(verdict()["checked"])
        self.assertFalse(verdict(run("pull_request"))["checked"])
        self.assertFalse(verdict(run(conclusion="failure"))["checked"])
        self.assertFalse(verdict(run(sha="c" * 40))["checked"])

    def test_no_exact_head_sha_runs_in_full(self):
        self.assertFalse(verdict(run(), head="main")["checked"])
        self.assertFalse(verdict(run(), head="")["checked"])


if __name__ == "__main__":
    unittest.main()
