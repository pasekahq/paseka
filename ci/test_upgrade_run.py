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


class TheMealIsKept(unittest.TestCase):
    """Any meal of the day once passed for the one written before the upgrade (#1296)."""

    def read(self, **changed):
        # Every nutrient is named, an unknown one null.
        items = [{**i, "pos": 1, "values": {**i["values"], "caffeine_mg": None}} for i in upgrade_run.MEAL["items"]]
        meal = {"meal_id": 7, "revision": 1, "words": upgrade_run.MEAL["words"], "items": items, **changed}
        with mock.patch.object(upgrade_run, "plugin", return_value={"meals": [{"meal_id": 6}, meal]}):
            return upgrade_run.day_meal("socket", "2026-12-28", 7)

    def test_the_same_meal_passes(self):
        self.assertIn("meal 7", self.read())

    def test_another_meal_other_words_and_other_values_fail(self):
        soup = upgrade_run.MEAL["items"][0]
        for changed in ({"meal_id": 8}, {"words": "a synthetic stew"}, {"items": []},
                        {"items": [{"description": "soup", "values": {}}]},
                        {"items": [{**soup, "values": {**soup["values"], "energy_kcal": 320}}]}):
            with self.subTest(changed), self.assertRaises(upgrade_run.Failure):
                self.read(**changed)


class TheNewEngineReadsTheOldTurn(unittest.TestCase):
    """The check once asked C6 for the status of a journal id, which it answers `unknown` (#1296)."""

    OLD = {"role": "user", "content": [{"type": "text", "text": f"[12:00] {upgrade_run.FIRST_TURN}"}]}
    ANSWER = {"role": "assistant", "content": [{"type": "text", "text": "noted"}]}
    NEW = {"role": "user", "content": upgrade_run.SECOND_TURN}

    def check(self, *calls):
        """The gate's own check of the new turn, for which the engine makes ``calls``."""
        def answered(_api, _text):
            upgrade_run.Vendor.asked.extend(calls)
            return "an answer"
        earlier = [[self.OLD, self.ANSWER, self.NEW]]  # a call before the turn proves nothing
        with mock.patch.object(upgrade_run.Vendor, "asked", earlier), \
                mock.patch.object(upgrade_run, "owner_turn", answered), \
                mock.patch.object(upgrade_run, "config", return_value={}), \
                mock.patch.object(upgrade_run, "journal_turn", return_value=("s1-t2", [])):
            checks = upgrade_run.upgrade_checks(BEFORE, {"turn": "s1-t1"}, None, None, Path("/nonexistent"))
            return dict(checks)["upgrade: a new owner turn answered in the session of the old one"]()

    def test_a_call_with_the_old_turn_before_the_new_one_passes(self):
        self.assertIn("s1-t1", self.check([self.NEW], [self.OLD, self.ANSWER, self.NEW]))

    def test_calls_without_the_old_turn_fail(self):
        for calls in ([], [[self.NEW]], [[self.NEW, self.ANSWER, self.OLD]],
                      [[{"role": "assistant", "content": upgrade_run.FIRST_TURN}, self.NEW]]):
            with self.subTest(calls), self.assertRaises(upgrade_run.Failure):
                self.check(*calls)


if __name__ == "__main__":
    unittest.main()
