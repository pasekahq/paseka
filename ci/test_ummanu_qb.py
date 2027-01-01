"""Unit tests of ci/ummanu_qb.py on a fake qb: `python3 -m unittest ci.test_ummanu_qb`."""

import json
import sys
import tempfile
import time
import tomllib
import unittest
from pathlib import Path
from unittest import mock

sys.path.insert(0, str(Path(__file__).resolve().parent))

import ummanu_qb  # noqa: E402
import ummanu_run  # noqa: E402
from inbox_load import Failure  # noqa: E402

TOKEN = "synthetic-token-of-the-unit-test"
# `login import` keeps its source beside itself, `health` passes, and a process named in the file
# `broken` beside the program prints the token and ends.
FAKE_QB = """#!/bin/sh
here=$(dirname "$0")
case "$*" in
  *" health") exit 0 ;;
  --version) echo "qb 0.0.0 (synthetic)"; exit 0 ;;
  "login import"*) stat -c %a "$8" > "$here/mode"; cp "$8" "$here/imported"; exit 0 ;;
  *daemon*) name=qbd ;;
  *) name=qb-gateway ;;
esac
echo "info: $name is up" >&2
if grep -qsx "$name" "$here/broken"; then echo "error: $name has SYNTHETIC" >&2; exit 2; fi
exec sleep 60
""".replace("SYNTHETIC", TOKEN)


def turns(*ends):
    """The gateway's log of turns that ended so."""
    return "".join(f"info: gateway: turn t{n} of uid:1000: {end}\n" for n, end in enumerate(ends))


class Unanswered(unittest.TestCase):
    def test_answers_and_turns_the_engine_left_are_no_problem(self):
        log = turns("tool_use on anthropic-1", "cancelled", "client gone", "end on anthropic-1")
        self.assertEqual(ummanu_qb.unanswered("info: qb gateway: listening\n" + log), "")

    def test_an_error_that_stays_when_sent_again_is_a_problem_at_once(self):
        for end in ("auth", "auth (all_dead)", "no_route (all_dead)", "no_login_for_tag (all_dead)"):
            with self.subTest(end):
                log = turns("end on anthropic-1", end, "end on anthropic-1")
                self.assertTrue(ummanu_qb.unanswered(log).endswith(f": {end}"))

    def test_another_failed_end_is_a_problem_at_the_fourth_in_a_row(self):
        for end in ("no login left", "out of attempts", "overloaded", "unavailable (all_dead)",
                    "bad_request", "context_too_long", "quota_exhausted (all_exhausted)", "qbd failed",
                    "refusal on anthropic-1"):
            with self.subTest(end):
                self.assertEqual(ummanu_qb.unanswered(turns(end, "end on anthropic-1")), "")
                self.assertEqual(ummanu_qb.unanswered(turns(*[end] * 3, "tool_use on anthropic-1", end)), "")
                self.assertEqual(ummanu_qb.unanswered(turns(*[end] * 4)), turns(*[end] * 4).splitlines()[3])

    def test_failed_ends_of_different_kinds_count_together(self):
        mixed = ["no login left", "out of attempts", "no login left", "out of attempts"]
        self.assertEqual(ummanu_qb.unanswered(turns(*mixed[:2], "end on anthropic-1", *mixed[2:])), "")
        self.assertIn("out of attempts", ummanu_qb.unanswered(turns(*mixed)))

    def test_an_error_line_of_the_gateway_is_a_problem(self):
        self.assertEqual(ummanu_qb.unanswered("error: qb: no such file\n"), "error: qb: no such file")


class Processes(unittest.TestCase):
    def setUp(self):
        made = tempfile.TemporaryDirectory()
        self.addCleanup(made.cleanup)
        self.root = Path(made.name)
        self.binary = self.root / "qb"
        self.binary.write_text(FAKE_QB, encoding="utf-8")
        self.binary.chmod(0o755)
        self.on = ummanu_run.Stand(self.root, self.root / "work")
        self.model = ummanu_qb.Qb(self.on, self.binary, TOKEN, "http://127.0.0.1:443")
        self.addCleanup(self.model.stop)

    def test_the_token_is_imported_from_a_private_file_that_does_not_stay(self):
        self.model.start()
        imported = json.loads((self.root / "imported").read_text(encoding="utf-8"))
        self.assertEqual(imported["claudeAiOauth"]["accessToken"], TOKEN)
        self.assertEqual((self.root / "mode").read_text(encoding="utf-8"), "600\n")
        self.assertEqual(ummanu_run.leaks(self.on.work, {"the token": TOKEN}), [])

    def test_the_gateway_s_config_has_the_run_s_sockets_and_vendor(self):
        self.model.start()
        gateway = tomllib.loads(Path(self.model.where["gateway"]).read_text(encoding="utf-8"))
        self.assertEqual((gateway["socket"], gateway["qbd_socket"]),
                         (str(self.model.socket), str(self.model.qbd_socket)))
        self.assertEqual(gateway["logins"][0]["base_url"], "http://127.0.0.1:443")
        bearer = Path(gateway["qbd_bearer_file"])
        self.assertEqual(bearer.stat().st_mode & 0o777, 0o600)
        self.assertIn(bearer.read_text(encoding="utf-8"), self.on.hidden.values())

    def test_a_process_that_ends_is_the_problem_and_both_stop(self):
        self.model.start()
        self.assertEqual(self.model.problem(), "")
        self.model.processes["qbd"].kill()
        self.model.processes["qbd"].wait()
        self.assertIn("qbd ended", self.model.problem())
        self.model.stop()
        self.assertNotIn(None, [p.poll() for p in self.model.processes.values()])

    def test_a_gateway_that_does_not_start_fails_with_both_logs_without_the_token(self):
        (self.root / "broken").write_text("qb-gateway\n", encoding="utf-8")
        # `health` of the fake passes at once: the gateway has to be gone before it is asked.
        spawn = self.on.spawn

        def spawned(log, *argv, **pipes):
            process = spawn(log, *argv, **pipes)
            while not log.stat().st_size:
                time.sleep(0.01)
            if "gateway" in argv:
                process.wait(timeout=10)
            return process

        with mock.patch.object(self.on, "spawn", spawned), self.assertRaises(Failure) as raised:
            self.model.start()
        said = str(raised.exception)
        for part in ("qb-gateway ended with 2", "qbd is up", "qb-gateway has <the Claude token>"):
            self.assertIn(part, said)
        self.assertNotIn(TOKEN, said)


if __name__ == "__main__":
    unittest.main()
