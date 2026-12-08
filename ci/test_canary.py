"""Unit tests of deploy/canary/paseka-canary.py's choices: `python3 -m unittest ci.test_canary`."""

import datetime
import hashlib
import hmac
import importlib.util
import json
import tempfile
import unittest
from pathlib import Path

SCRIPT = Path(__file__).resolve().parent.parent / "deploy/canary/paseka-canary.py"
_spec = importlib.util.spec_from_file_location("paseka_canary", SCRIPT)
canary = importlib.util.module_from_spec(_spec)
_spec.loader.exec_module(canary)


class Choose(unittest.TestCase):
    LISTED = ["v0.1.1-nightly.20261211", "v0.1.0-rc.2", "v0.1.0-rc.1", "v0.1.0-nightly.20261210",
              "v0.1.0-alpha.12"]

    def test_nightly_takes_the_newest_listed_that_is_no_candidate(self):
        self.assertEqual(canary.choose(self.LISTED, "nightly"), "v0.1.1-nightly.20261211")
        self.assertEqual(canary.choose(self.LISTED[1:], "nightly"), "v0.1.0-nightly.20261210")
        self.assertEqual(canary.choose(["v0.1.0-alpha.12", "v0.1.0-alpha.11"], "nightly"), "v0.1.0-alpha.12")

    def test_candidate_takes_the_newest_open_candidate(self):
        self.assertEqual(canary.choose(self.LISTED, "candidate"), "v0.1.0-rc.2")
        self.assertIsNone(canary.choose(["v0.1.0", "v0.1.0-rc.2"], "candidate"))
        self.assertEqual(canary.choose(["v0.1.0-rc.9", "v0.1.0-rc.10"], "candidate"), "v0.1.0-rc.10")

    def test_nothing_listed(self):
        self.assertIsNone(canary.choose([], "nightly"))
        self.assertIsNone(canary.choose(["junk"], "candidate"))

    def test_newer_is_semver(self):
        self.assertTrue(canary.newer("v0.1.0-rc.1", "v0.1.0-nightly.20261210"))
        self.assertTrue(canary.newer("v0.1.1-nightly.20261213", "v0.1.0"))
        self.assertFalse(canary.newer("v0.1.0", "v0.1.1-nightly.20261212"))
        self.assertFalse(canary.newer("v0.1.0-alpha.12", "v0.1.0-alpha.12"))


class Mode(unittest.TestCase):
    def test_friday_and_saturday_take_the_candidate(self):
        days = ["fri", "sat"]
        # 2026-12-10 is a Thursday: its 04:00 run comes before the cut and takes the nightly.
        expected = {10: "nightly", 11: "candidate", 12: "candidate", 13: "nightly", 14: "nightly"}
        for day, mode in expected.items():
            self.assertEqual(canary.mode_of(datetime.datetime(2026, 12, day, 4, 0), days), mode, day)
        self.assertEqual(canary.mode_of(datetime.datetime(2026, 12, 11, 4, 0), []), "nightly")


class Report(unittest.TestCase):
    def test_the_mac_is_the_inbox_canonical_json(self):
        key = bytes(range(32))
        packet = {"version": 1, "kind": "task_result", "id": "canary:host:202612090400",
                  "payload": json.dumps({"text": "ok"}), "source_ts": 1765245600.0,
                  "trust": "untrusted-source-data"}
        canonical = ('{"id":"canary:host:202612090400","kind":"task_result","payload":"{\\"text\\": \\"ok\\"}",'
                     '"source_ts":1765245600.0,"trust":"untrusted-source-data","version":1}')
        self.assertEqual(canary.sign(key, packet), hmac.new(key, canonical.encode(), hashlib.sha256).hexdigest())

    def test_restic_time(self):
        self.assertAlmostEqual(canary.restic_time("2026-12-09T04:01:02.5+02:00"),
                               datetime.datetime(2026, 12, 9, 2, 1, 2, 500000, datetime.UTC).timestamp())
        with self.assertRaises(canary.CanaryError):
            canary.restic_time("yesterday")


class Config(unittest.TestCase):
    def test_absent_is_off_and_unknown_keys_are_refused(self):
        self.assertFalse(canary.load_config(Path("/nonexistent/canary.toml"))["enabled"])
        with tempfile.TemporaryDirectory() as d:
            path = Path(d) / "canary.toml"
            path.write_text('[canary]\nenabled = true\nrepositry = "x"\n')
            with self.assertRaises(canary.CanaryError):
                canary.load_config(path)
            path.write_text('[canary]\nenabled = true\nbootstrap = "sudo"\n')
            with self.assertRaises(canary.CanaryError):
                canary.load_config(path)
            path.write_text('[canary]\nenabled = true\ncandidate_days = ["thu"]\n')
            self.assertEqual(canary.load_config(path)["candidate_days"], ["thu"])


if __name__ == "__main__":
    unittest.main()
