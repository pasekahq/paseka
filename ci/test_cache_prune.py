"""Unit tests of ci/cache_prune.py: `python3 -m unittest ci.test_cache_prune`."""

import unittest

from ci.cache_prune import plan


def cache(cid: int, ref: str, key: str = "rust-abc-1", created: str = "2026-01-01T00:00:00Z") -> dict:
    return {"id": cid, "ref": ref, "key": key, "created_at": created, "size_in_bytes": 1}


class PlanBranches(unittest.TestCase):
    def test_caches_of_a_deleted_branch_go_and_those_of_live_branches_stay(self):
        gone = cache(1, "refs/heads/backport/1106-to-0.1")
        live = cache(2, "refs/heads/feature/x")
        main = cache(3, "refs/heads/main")
        doomed = plan([gone, live, main], set(), {"main", "feature/x"})
        self.assertEqual([entry[0]["id"] for entry in doomed], [1])
        self.assertIn("branch backport/1106-to-0.1 is deleted", doomed[0][1])


if __name__ == "__main__":
    unittest.main()
