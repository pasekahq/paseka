"""Unit tests of ci/ummanu_run.py's parts that need no stand: `python3 -m unittest ci.test_ummanu_run`."""

import contextlib
import io
import json
import subprocess
import sys
import tempfile
import time
import unittest
from pathlib import Path
from unittest import mock

sys.path.insert(0, str(Path(__file__).resolve().parent))

import ummanu_run  # noqa: E402
import upgrade_run  # noqa: E402
from inbox_load import Failure  # noqa: E402


def reply(document, **result):
    """A server's message that answers a tool call with ``document``."""
    return json.dumps({"jsonrpc": "2.0", "id": 1, "result": {"structuredContent": document} | result})


class InADirectory(unittest.TestCase):
    def setUp(self):
        made = tempfile.TemporaryDirectory()
        self.addCleanup(made.cleanup)
        self.root = Path(made.name)


class Pin(InADirectory):
    def read(self, text):
        (self.root / "pin").write_text(text, encoding="utf-8")
        return ummanu_run.read_pin(self.root / "pin")

    def test_one_full_sha_is_read_without_its_line_end(self):
        self.assertEqual(self.read("0a" * 20 + "\n"), "0a" * 20)

    def test_anything_else_is_refused(self):
        for text in ("", "main\n", "0a" * 19 + "\n", "0A" * 20 + "\n", "0a" * 20 + " \n",
                     "0a" * 20 + "\n" + "0b" * 20 + "\n"):
            with self.subTest(text), self.assertRaises(ValueError):
                self.read(text)


class Answer(unittest.TestCase):
    def test_json_and_an_event_stream_give_the_same_document(self):
        message = reply({"ref": "card-1"})
        stream = f"event: message\r\ndata: {message}\r\n\r\n"
        self.assertEqual(ummanu_run.answer("application/json", message), {"ref": "card-1"})
        self.assertEqual(ummanu_run.answer("text/event-stream", stream), {"ref": "card-1"})

    def test_a_notification_before_the_answer_is_passed_over(self):
        note = json.dumps({"jsonrpc": "2.0", "method": "notifications/message", "params": {}})
        stream = f"data: {note}\n\ndata: {reply({'ref': 'card-1'})}\n\n"
        self.assertEqual(ummanu_run.answer("text/event-stream", stream), {"ref": "card-1"})

    def test_a_refusal_names_its_code_and_message(self):
        refused = reply({"code": "forbidden", "message": "the card waits for the owner"}, isError=True)
        with self.assertRaisesRegex(Failure, "forbidden: the card waits for the owner"):
            ummanu_run.answer("application/json", refused)

    def test_what_is_no_answer_of_a_tool_fails(self):
        for content_type, body in (
                ("application/json", '{"jsonrpc": "2.0", "id": 1, "error": {"code": -32602}}'),
                ("application/json", '{"jsonrpc": "2.0", "id": 1, "result": {"content": []}}'),
                ("text/event-stream", ": ping\n\n")):
            with self.subTest(body), self.assertRaises(Failure):
                ummanu_run.answer(content_type, body)


class Expect(unittest.TestCase):
    QUESTION = {"ref": "card-1", "kind": "decision", "sprint": None, "touches_production": None,
                "waiting_since": "2000-01-01T00:00:00Z", "waits_for": "client",
                "owner_answer_recorded": False}

    def test_a_question_with_every_field_passes(self):
        ummanu_run.expect(self.QUESTION, ummanu_run.QUESTION, {"waits_for": "client"})

    def test_every_missing_mistyped_and_unexpected_field_is_named(self):
        question = self.QUESTION | {"owner_answer_recorded": None, "waits_for": "owner"}
        del question["sprint"]
        with self.assertRaises(Failure) as raised:
            ummanu_run.expect(question, ummanu_run.QUESTION, {"waits_for": "client"})
        self.assertEqual(str(raised.exception), "sprint is missing; owner_answer_recorded is None; "
                                                "waits_for is 'owner', not 'client'")


class Publish(InADirectory):
    HIDDEN = {"the token of a client": "s3cret-token", "the password": "s3cret-password"}

    def setUp(self):
        super().setUp()
        self.records, self.artifact = self.root / "records", self.root / "artifact"
        self.records.mkdir()
        (self.records / "mcp.jsonl").write_text('{"tool": "list_sprints"}\n', encoding="utf-8")

    def published(self):
        return sorted(p.name for p in self.artifact.iterdir())

    def test_records_without_a_secret_are_all_published(self):
        ummanu_run.publish(self.records, self.artifact, self.HIDDEN)
        self.assertEqual(self.published(), ["mcp.jsonl"])

    def test_a_file_with_a_secret_is_withheld_and_named_without_the_secret(self):
        (self.records / "server.log").write_bytes(b"\xff Bearer s3cret-token\n")
        with self.assertRaises(Failure) as raised:
            ummanu_run.publish(self.records, self.artifact, self.HIDDEN)
        self.assertEqual(self.published(), ["mcp.jsonl"])
        self.assertIn("server.log holds the token of a client", str(raised.exception))
        self.assertNotIn("s3cret", str(raised.exception))


class Summary(InADirectory):
    def test_every_check_has_its_line_without_a_secret(self):
        checks = upgrade_run.Checks()

        def fails():
            raise Failure("the server said s3cret-token")

        with contextlib.redirect_stdout(io.StringIO()):
            checks.run("one", lambda: "fine")
            checks.run("two", fails)
        path = self.root / "summary"
        with mock.patch.dict("os.environ", {"GITHUB_STEP_SUMMARY": str(path)}):
            ummanu_run.summarize(checks, {"the token": "s3cret-token"})
        written = path.read_text(encoding="utf-8")
        self.assertIn("ok    one: fine\nFAIL  two: the server said <the token>\n", written)


class RealRun(InADirectory):
    def test_it_does_not_start_without_a_token(self):
        argv = ["--real-model", *(str(self.root / name) for name in ("a", "b", "c", "work", "artifact"))]
        with mock.patch.dict("os.environ", {ummanu_run.TOKEN_ENV: " \n"}), \
                contextlib.redirect_stderr(io.StringIO()):
            self.assertEqual(ummanu_run.main(argv), 2)
        self.assertFalse((self.root / "work").exists())


class Processes(InADirectory):
    """The waits of a stand whose interpreter is a shell script."""

    def setUp(self):
        super().setUp()
        self.on = ummanu_run.Stand(self.root, self.root / "work")

    def interpreter(self, script):
        self.on.python.parent.mkdir(parents=True)
        self.on.python.write_text(f"#!/bin/sh\n{script}\n", encoding="utf-8")
        self.on.python.chmod(0o755)

    def ended(self):
        for process in self.on.processes:
            process.kill()
            process.communicate()

    def test_an_mcp_server_that_ends_is_not_waited_for(self):
        self.interpreter("echo 'no board store' >&2; exit 3")
        self.addCleanup(self.ended)
        began = time.monotonic()
        with self.assertRaisesRegex(Failure, "(?s)ended with 3.*no board store"):
            self.on.serve()
        self.assertLess(time.monotonic() - began, 30)

    def test_an_observer_that_never_says_ready_fails_with_the_deadline(self):
        self.interpreter("echo 'still importing' >&2; exec sleep 60")
        self.addCleanup(self.ended)
        state = self.on.data / "dispatcher/production-state.json"
        state.parent.mkdir()
        state.write_text(json.dumps({"observers": {"sprint:1": {"state": "running"}}}), encoding="utf-8")
        with mock.patch.object(ummanu_run, "OBSERVER_READY_S", 1.0), \
                self.assertRaisesRegex(Failure, "(?s)no line `ready` .* within 1 s.*still importing"):
            self.on.bring_up_observer("sprint:1")


class Teardown(InADirectory):
    def test_a_stand_that_fails_to_start_is_stopped_and_its_records_published(self):
        made = []

        def start(stand):
            made.append(stand)
            stand.spawn(stand.records / "server.log", sys.executable, "-c", "import time; time.sleep(60)")
            raise Failure("the board did not come up")

        def execute(stand, title, *argv, **_):
            commands.append([str(a) for a in argv])
            return subprocess.CompletedProcess(argv, 0, "", "")

        commands = []
        checks = upgrade_run.Checks()
        with mock.patch.object(ummanu_run.Stand, "start", start), \
                mock.patch.object(ummanu_run.Stand, "execute", execute), \
                contextlib.redirect_stdout(io.StringIO()):
            with ummanu_run.stand(self.root, self.root / "work", self.root / "artifact", checks) as on:
                self.assertIsNone(on)
        self.assertEqual(checks.failed, ["the stand starts"])
        self.assertIsNotNone(made[0].processes[0].poll())
        self.assertIn(["docker", "rm", "--force", "--volumes", made[0].container], commands)
        self.assertTrue((self.root / "artifact/server.log").is_file())


if __name__ == "__main__":
    unittest.main()
