"""Unit tests of ci/miri_tests.py: `python3 -m unittest ci.test_miri_tests`.

Tests marked `#[ignore]` once counted as passed (#1296). ci.yml names its test modules one by one;
ci/test_units_run.py runs these too."""

import sys
import unittest
from pathlib import Path

sys.path.insert(0, str(Path(__file__).resolve().parent))

from miri_tests import classify  # noqa: E402


def output(passed: int, ignored: int) -> str:
    return (f"\nrunning {passed + ignored} test\ntest a::b ... done\n\ntest result: ok. {passed} passed; 0 failed; "
            f"{ignored} ignored; 0 measured; 53 filtered out; finished in 0.10s\n\n")


class Classify(unittest.TestCase):
    def test_a_test_that_ran_passed(self):
        self.assertEqual(classify(0, output(1, 0)), "passed")

    def test_an_ignored_test_did_not_pass(self):
        self.assertEqual(classify(0, output(0, 1)), "ignored")

    def test_a_name_that_matches_no_test_fails(self):
        self.assertEqual(classify(0, output(0, 0)), "failed")

    def test_the_other_verdicts(self):
        self.assertEqual([classify(None, ""), classify(1, "error: Undefined Behavior: x"),
                          classify(1, "error: unsupported operation: mmap"), classify(101, "panicked")],
                         ["timeout", "ub", "unsupported", "failed"])


if __name__ == "__main__":
    unittest.main()
