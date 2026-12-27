"""Unit tests of ci/upgrade_run.py: `python3 -m unittest ci.test_upgrade_run`.

An upgrade that ends normally and changes nothing once passed every check of the gate (#1266)."""

import subprocess
import sys
import unittest
from pathlib import Path
from unittest import mock

sys.path.insert(0, str(Path(__file__).resolve().parent))

import upgrade_run  # noqa: E402

OLD, NEW = "paseka v0.1.0-0-gaaaaaaaa", "paseka v0.1.1-0-gbbbbbbbb"
TITLE = "upgrade: the new build installed and every service started on it"


def install(version, engine, inbox, at=0):
    """A snapshot of an install: its version, the start of two services, when it was taken."""
    return {"version": version, "at": at,
            "enabled": ["paseka-engine.service", "paseka-inbox.service", "paseka-night.timer"],
            "started": {"qb-gateway.service": 10, "paseka-engine.service": engine,
                        "paseka-inbox.service": inbox}}


BEFORE = install(OLD, 20, 21, at=100)


class TheUpgradeChangedTheInstall(unittest.TestCase):
    def check(self, after):
        """The gate's own check after an upgrade that ended normally and left ``after``."""
        done = subprocess.CompletedProcess([], 0, "", "")
        with mock.patch.object(upgrade_run, "snapshot", return_value=after), \
                mock.patch.object(upgrade_run, "release_version", return_value=NEW):
            return dict(upgrade_run.upgrade_checks(BEFORE, {}, None, done, Path("/nonexistent")))[TITLE]()

    def fails(self, after, *words):
        with self.assertRaises(upgrade_run.Failure) as raised:
            self.check(after)
        for word in words:
            self.assertIn(word, str(raised.exception))

    def test_an_upgrade_that_changed_nothing_fails(self):
        self.fails(BEFORE, OLD, NEW)

    def test_new_programs_under_services_that_still_run_fail(self):
        self.fails(install(NEW, 20, 21), "paseka-engine.service", "paseka-inbox.service")

    def test_one_service_left_running_fails_and_is_named(self):
        self.fails(install(NEW, 150, 21), "['paseka-inbox.service']")

    def test_a_restart_on_the_old_programs_fails(self):
        self.fails(install(OLD, 150, 151), OLD, NEW)

    def test_the_new_build_with_every_service_restarted_passes(self):
        self.assertIn("2 services", self.check(install(NEW, 150, 151)))

    def test_the_starts_are_read_of_the_gateway_and_each_enabled_service(self):
        shown = "Id=qb-gateway.service\nExecMainStartTimestampMonotonic=10\n\n" \
                "Id=paseka-inbox.service\nExecMainStartTimestampMonotonic=21\n"
        done = subprocess.CompletedProcess([], 0, shown, "")
        with mock.patch.object(upgrade_run, "as_account", return_value=done) as asked:
            found = upgrade_run.start_times(["paseka-inbox.service", "paseka-night.timer"])
        self.assertEqual(found, {"qb-gateway.service": 10, "paseka-inbox.service": 21})
        self.assertEqual(asked.call_args.args[-2:], ("qb-gateway.service", "paseka-inbox.service"))


if __name__ == "__main__":
    unittest.main()
