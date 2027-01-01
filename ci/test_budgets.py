"""Unit tests of the helpers of ci/budgets.sh: `python3 -m unittest ci.test_budgets`.

The static check once passed whenever file(1) did not print "dynamically linked", so a failing
file(1) or a missing binary passed it silently; `measured` gave an empty value for a key the
driver did not report, which `[ "" -gt N ]` let pass. Each such case here must fail. `drive` measures
a noisy figure that is over its budget once more, and nothing else."""

import os
import pathlib
import re
import subprocess
import tempfile
import unittest

SCRIPT = pathlib.Path(__file__).with_name("budgets.sh").read_text()
HELPER = re.search(r"^static_or_fail\(\) \{\n.*?^\}\n", SCRIPT, re.S | re.M).group(0)
MEASURED = re.search(r"^measured\(\) \{\n.*?^\}\n", SCRIPT, re.S | re.M).group(0)
VERSION_RUN = re.search(r"^version_run\(\) \{\n.*?^\}\n", SCRIPT, re.S | re.M).group(0)
DRIVE = re.search(r"^twice=.*?^drive\(\) \{\n.*?^\}\n", SCRIPT, re.S | re.M).group(0)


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


class Measured(unittest.TestCase):
    def run_measured(self, key: str) -> tuple[str, str]:
        with tempfile.TemporaryDirectory() as work:
            value = subprocess.run(
                ["bash", "-c", MEASURED + 'run=$(printf "rss_kb 812\\nready_us 40\\n"); measured "$1"',
                 "bash", key], capture_output=True, text=True, check=True, env={"work": work},
            ).stdout.strip()
            missing = pathlib.Path(work, "missing")
            return value, missing.read_text() if missing.exists() else ""

    def test_a_reported_key_gives_its_value(self):
        self.assertEqual(self.run_measured("ready_us"), ("40", ""))

    def test_a_missing_key_is_noted_for_the_run_to_fail(self):
        self.assertEqual(self.run_measured("p99_us"), ("", "p99_us\n"))

    def test_the_run_fails_on_a_noted_key(self):
        self.assertIn('if [ -s "$work/missing" ]', SCRIPT)


class Drive(unittest.TestCase):
    """`drive` on a driver that prints the next of a list of outputs each time it runs."""

    NOISY = "rss_kb=100 ready_us=50"

    def drive(self, *outputs: str) -> tuple[int, list[str], int]:
        """The exit status, the output lines (the final $run, then the notice, last) and the driver runs."""
        with tempfile.TemporaryDirectory() as work:
            for i, output in enumerate(outputs, 1):
                pathlib.Path(work, f"out-{i}").write_text(output)
            driver = ('driver() { local n; [ -z "$(ls -A "$1")" ] || return 1; touch "$1/used"\n'
                      'n=$(($(cat "$work/n" 2>/dev/null || echo 0) + 1)); echo "$n" >"$work/n"; cat "$work/out-$n"; }\n')
            done = subprocess.run(
                ["bash", "-c", "set -euo pipefail\n" + DRIVE + driver
                 + 'drive probe "$1" driver @work; echo "$run"; notice probe figures', "bash", self.NOISY],
                capture_output=True, text=True, env={"work": work, "PATH": os.environ["PATH"]},
            )
            count = pathlib.Path(work, "n")
            return done.returncode, done.stdout.splitlines(), int(count.read_text()) if count.exists() else 0

    def test_a_run_within_its_budgets_is_not_repeated(self):
        self.assertEqual(self.drive("rss_kb 100\nready_us 50\nwakeups 0\n"),
                         (0, ["rss_kb 100", "ready_us 50", "wakeups 0", "::notice title=probe budgets::figures"], 1))

    def test_over_then_within_passes_and_names_both_values(self):
        status, lines, runs = self.drive("rss_kb 104\nready_us 40\n", "rss_kb 96\nready_us 45\n")
        self.assertEqual((status, runs), (0, 2), lines)
        self.assertEqual(lines[-3:], ["rss_kb 96", "ready_us 40",
                                      "::notice title=probe budgets::figures; measured twice: rss_kb 104, then 96 (budget 100)"])
        self.assertIn("::warning title=probe budgets::within budget only when measured again: "
                      "rss_kb 104, then 96 (budget 100)", lines)
        self.assertFalse([line for line in lines if line.startswith("::error")], lines)

    def test_over_twice_stays_over_and_names_both_values(self):
        for first, second, lower in ((104, 108, 104), (108, 104, 104)):
            status, lines, runs = self.drive(f"rss_kb {first}\n", f"rss_kb {second}\n")
            self.assertEqual((status, runs), (0, 2), lines)
            self.assertEqual(lines[-2], f"rss_kb {lower}")
            self.assertIn(f"measured twice: rss_kb {first}, then {second} (budget 100)", lines[-1])
            self.assertIn(f"::error title=probe budgets::over budget twice: rss_kb {first}, then {second} (budget 100)",
                          lines)

    def test_a_notice_names_only_what_its_own_section_measured_twice(self):
        out = subprocess.run(["bash", "-c", DRIVE + 'twice="rss_kb 104, then 96 (budget 100)"; notice a x; notice b y'],
                             capture_output=True, text=True, check=True).stdout.splitlines()
        self.assertEqual(out, ["::notice title=a budgets::x; measured twice: rss_kb 104, then 96 (budget 100)",
                               "::notice title=b budgets::y"])

    def test_a_figure_missing_from_the_second_run_is_noted_for_the_run_to_fail(self):
        with tempfile.TemporaryDirectory() as work:
            driver = 'driver() { [ -e "$work/n" ] && echo "wakeups 0" || { touch "$work/n"; echo "rss_kb 104"; }; }; '
            subprocess.run(["bash", "-c", "set -euo pipefail\n" + DRIVE + driver + 'drive probe rss_kb=100 driver'],
                           capture_output=True, check=True, env={"work": work, "PATH": os.environ["PATH"]})
            self.assertEqual(pathlib.Path(work, "missing").read_text(), "rss_kb\n")

    def test_a_version_run_whose_measurement_fails_ends_the_run(self):
        """The first call, the one under time(1), exits 3; the later ones exit 0."""
        with tempfile.TemporaryDirectory() as work:
            binary = pathlib.Path(work, "paseka")
            binary.write_text(f'#!/bin/sh\n[ -e {work}/n ] && exit 0\ntouch {work}/n\nexit 3\n')
            binary.chmod(0o755)
            done = subprocess.run(["bash", "-c", "set -euo pipefail\n" + DRIVE + VERSION_RUN
                                   + 'drive probe "rss_kb=1 start_us=1" version_run "$1"', "bash", str(binary)],
                                  capture_output=True, text=True, env={"work": work, "PATH": os.environ["PATH"]})
            self.assertEqual((done.returncode, done.stdout), (1, "::error::probe run failed\n"), done.stderr)

    def test_other_figures_are_not_measured_again(self):
        status, lines, runs = self.drive("rss_kb 90\nready_us 40\nwakeups 7\nwrite_bytes 900\n")
        self.assertEqual((status, runs), (0, 1), lines)

    def test_other_figures_keep_their_first_value_when_a_noisy_one_is_repeated(self):
        _, lines, runs = self.drive("rss_kb 104\nwakeups 7\n", "rss_kb 96\nwakeups 0\n")
        self.assertEqual((lines[-3:-1], runs), (["rss_kb 96", "wakeups 7"], 2))

    def test_a_failed_driver_ends_the_run(self):
        for outputs in ((), ("rss_kb 104\n",)):
            status, lines, _ = self.drive(*outputs)
            self.assertEqual((status, lines[-1]), (1, "::error::probe run failed"), lines)

    def test_no_deterministic_budget_is_repeated(self):
        """The script names only peak RSS, private memory, times and a ratio of times to `drive`."""
        named = re.findall(r'^  drive "?[^"=]*?"? "([^"]+)"', SCRIPT, re.M)
        self.assertEqual(len(named), SCRIPT.count("\n  drive "), named)
        for noisy in named:
            for key, limit in (pair.split("=") for pair in noisy.split()):
                self.assertEqual(key.rsplit("_", 1)[1], limit.rsplit("_", 1)[1], f"{key} against {limit}")
        keys = {pair.split("=")[0] for noisy in named for pair in noisy.split()}
        self.assertEqual([key for key in keys if not re.search(r"(rss_kb|vmhwm_kb|private_kb|_us|_done_percent)$", key)], [])


if __name__ == "__main__":
    unittest.main()
