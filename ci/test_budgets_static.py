"""Unit tests of `static_or_fail` in ci/budgets.sh: `python3 -m unittest ci.test_budgets_static`.

The check once passed whenever file(1) did not print "dynamically linked", so a failing file(1)
or a missing binary passed it silently. Each case here must fail it."""

import pathlib
import re
import subprocess
import tempfile
import unittest

SCRIPT = pathlib.Path(__file__).with_name("budgets.sh").read_text()
HELPER = re.search(r"^static_or_fail\(\) \{\n.*?^\}\n", SCRIPT, re.S | re.M).group(0)


def check(path: str) -> tuple[str, str]:
    """The `fail` flag and the output of `static_or_fail <path> probe`."""
    out = subprocess.run(
        ["bash", "-c", HELPER + 'fail=0; static_or_fail "$1" probe; echo "fail=$fail"', "bash", path],
        capture_output=True, text=True, check=True,
    ).stdout
    return out.splitlines()[-1], out


class StaticOrFail(unittest.TestCase):
    def test_a_dynamic_executable_fails(self):
        flag, out = check("/bin/sh")
        self.assertEqual(flag, "fail=1", out)

    def test_a_missing_binary_fails(self):
        flag, out = check("/nonexistent/paseka")
        self.assertEqual(flag, "fail=1", out)
        self.assertIn("not a static executable", out)

    def test_a_file_that_is_no_executable_fails(self):
        with tempfile.NamedTemporaryFile("w", suffix=".txt") as f:
            f.write("text\n")
            f.flush()
            flag, out = check(f.name)
        self.assertEqual(flag, "fail=1", out)

    def test_every_static_check_goes_through_the_helper(self):
        silent = [line for line in SCRIPT.splitlines()
                  if "grep -q 'dynamically linked'" in line and "if !" not in line]
        self.assertEqual(silent, [])


if __name__ == "__main__":
    unittest.main()
