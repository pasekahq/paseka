"""Unit tests of ci/release_bins.py: `python3 -m unittest ci.test_release_bins`."""

import os
import re
import shutil
import subprocess
import tempfile
import unittest
from pathlib import Path

from ci.release_bins import NOT_RELEASED, bash_array, check, install_bins, python_tuple

ROOT = Path(__file__).resolve().parent.parent

BINS = ["paseka", "paseka-connectors", "paseka-connectors-https", "paseka-priv"]
CONNECTORS = ["test", "gmail"]
BUILT = sorted([*BINS, "paseka-connector-test", "paseka-connector-gmail", *NOT_RELEASED])
LISTS = {
    "deploy/install.sh": ["paseka", "paseka-connectors", "paseka-connectors-https"],
    "ci/install_run.py": ["paseka", "paseka-connectors", "paseka-connectors-https"],
    "ci/release_assets_run.py": list(BINS),
}


class Check(unittest.TestCase):
    def test_every_binary_released_or_excused_passes(self):
        self.assertEqual(check(BUILT, BINS, CONNECTORS, LISTS), [])

    def test_a_new_bin_in_no_list_fails_naming_it(self):
        errors = check(sorted([*BUILT, "paseka-connector-calendar"]), BINS, CONNECTORS, LISTS)
        self.assertEqual([title for title, _ in errors], ["unreleased paseka-connector-calendar"])

    def test_a_listed_name_no_bin_builds_fails(self):
        errors = check([name for name in BUILT if name != "paseka-connector-gmail"], BINS,
                       CONNECTORS, LISTS)
        self.assertEqual([title for title, _ in errors], ["no [[bin]] paseka-connector-gmail"])

    def test_an_install_list_without_a_released_binary_fails(self):
        lists = dict(LISTS, **{"deploy/install.sh": ["paseka", "paseka-connectors"]})
        errors = check(BUILT, BINS, CONNECTORS, lists)
        self.assertEqual(len(errors), 1)
        self.assertIn("missing paseka-connectors-https", errors[0][1])

    def test_the_root_helper_is_in_no_install_list(self):
        lists = dict(LISTS, **{"ci/install_run.py": [*LISTS["ci/install_run.py"], "paseka-priv"]})
        errors = check(BUILT, BINS, CONNECTORS, lists)
        self.assertEqual([title for title, _ in errors], ["binaries of ci/install_run.py"])


class Parse(unittest.TestCase):
    def test_the_lists_of_this_checkout_parse_and_ship_the_google_connectors(self):
        release = (ROOT / "ci/release.sh").read_text()
        bins = bash_array(release, "BINS")
        self.assertIn("paseka-connectors-https", bins)
        self.assertIn("paseka-connector-custom", bins)
        self.assertEqual(bash_array(release, "CONNECTORS"), ["test", "gmail", "calendar"])
        installed = install_bins((ROOT / "deploy/install.sh").read_text())
        self.assertEqual(installed, [name for name in bins if name != "paseka-priv"])
        self.assertEqual(python_tuple((ROOT / "ci/install_run.py").read_text(), "BINS"), installed)
        self.assertEqual(
            python_tuple((ROOT / "ci/release_assets_run.py").read_text(), "BINARIES"), bins)


class BuildDate(unittest.TestCase):
    """ci/release.sh in a scratch repository, with a cargo that notes the date it gets and fails."""

    COMMIT_TIME = "1600000000"

    def setUp(self):
        # The script ends while its second lane may still write: that must not fail the cleanup.
        tmp = tempfile.TemporaryDirectory(ignore_cleanup_errors=True)
        self.addCleanup(tmp.cleanup)
        self.tmp = Path(tmp.name)
        self.repo = self.tmp / "repo"
        (self.repo / "ci").mkdir(parents=True)
        for name in ("release.sh", "annotations.sh"):
            shutil.copy(ROOT / "ci" / name, self.repo / "ci" / name)
        (self.repo / "plugins").mkdir()
        (self.repo / "hive-py").mkdir()
        (self.repo / "hive-py/requirements.lock").write_text("")
        cargo = self.tmp / "bin/cargo"
        cargo.parent.mkdir()
        cargo.write_text(f'#!/bin/sh\necho "$SOURCE_DATE_EPOCH" >> "{self.tmp}/dates"\nexit 1\n')
        cargo.chmod(0o755)
        self.env = {k: v for k, v in os.environ.items()
                    if k != "SOURCE_DATE_EPOCH" and not k.startswith("GIT_")}
        self.env.update(PATH=f"{cargo.parent}:{os.environ['PATH']}", HOME=str(self.tmp), TMPDIR=str(self.tmp),
                        CARGO_HOME=str(self.tmp / "cargo"),
                        GIT_COMMITTER_DATE=f"{self.COMMIT_TIME} +0000")
        git = ["git", "-C", str(self.repo), "-c", "user.name=t", "-c", "user.email=t@example.com"]
        for args in (["init", "-q"], ["add", "-A"], ["commit", "-q", "-m", "one"]):
            subprocess.run([*git, *args], env=self.env, check=True)

    def dates(self, *args, **env):
        """The dates the builds got, and the script's output."""
        done = subprocess.run([str(self.repo / "ci/release.sh"), str(self.tmp / "out"), *args],
                              env={**self.env, **env}, capture_output=True, text=True, check=False)
        self.assertNotEqual(done.returncode, 0)
        noted = self.tmp / "dates"
        dates = set(noted.read_text().split()) if noted.exists() else set()
        return dates, done.stdout + done.stderr

    def test_a_build_takes_the_time_of_its_commit(self):
        self.assertEqual(self.dates()[0], {self.COMMIT_TIME})
        self.assertEqual(self.dates(SOURCE_DATE_EPOCH="")[0], {self.COMMIT_TIME})

    def test_a_build_that_is_never_shipped_keeps_the_date_it_is_given(self):
        self.assertEqual(self.dates(SOURCE_DATE_EPOCH="1700000000")[0], {"1700000000"})

    def test_a_release_build_refuses_a_given_date(self):
        dates, out = self.dates(str(self.tmp / "rebuild"), SOURCE_DATE_EPOCH="1700000000")
        self.assertEqual(dates, set())
        self.assertIn("SOURCE_DATE_EPOCH is set to 1700000000", out)

    def test_a_date_that_is_no_number_fails(self):
        dates, out = self.dates(SOURCE_DATE_EPOCH="yesterday")
        self.assertEqual(dates, set())
        self.assertIn("not a number of seconds: yesterday", out)

    def test_only_the_jobs_with_the_faster_profile_set_a_date_and_it_is_one(self):
        workflows = ROOT / ".github/workflows"
        found = {path.name: re.findall(r"SOURCE_DATE_EPOCH: (.*?)(?: #.*)?\n", path.read_text())
                 for path in sorted(workflows.glob("*.yml"))}
        self.assertEqual({name: dates for name, dates in found.items() if dates},
                         {"ci.yml": ['"1700000000"', '"1700000000"']})
        jobs = re.split(r"\n  (?=[a-z0-9-]+:\n)", (workflows / "ci.yml").read_text())
        self.assertEqual([job.split(":", 1)[0] for job in jobs if "SOURCE_DATE_EPOCH: " in job],
                         ["systemd-units", "upgrade"])


if __name__ == "__main__":
    unittest.main()
