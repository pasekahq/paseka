"""Unit tests of ci/ummanu_chat.py's parts that need no stand: `python3 -m unittest ci.test_ummanu_chat`."""

import contextlib
import io
import sqlite3
import sys
import tempfile
import unittest
from pathlib import Path
from types import SimpleNamespace

sys.path.insert(0, str(Path(__file__).resolve().parent))

import ummanu_chat  # noqa: E402
import ummanu_run  # noqa: E402
import upgrade_run  # noqa: E402
from inbox_load import Failure  # noqa: E402


class ToolCalls(unittest.TestCase):
    def test_each_call_has_its_own_result_and_one_without_a_result_says_so(self):
        def use(number):
            return {"type": "tool_use", "id": f"c{number}", "name": "ummanu", "input": {"n": number}}

        messages = [
            {"role": "user", "content": [{"type": "text", "text": "Synthetic"}]},
            {"role": "assistant", "content": [use(1), use(2), use(3)]},
            {"role": "user", "content": [
                {"type": "tool_result", "id": "c2", "content": "refused", "is_error": True},
                {"type": "tool_result", "id": "c1", "content": "done"}]}]
        self.assertEqual(
            [(c["input"]["n"], c["result"], c["is_error"]) for c in ummanu_chat.tool_calls(messages)],
            [(1, "done", False), (2, "refused", True), (3, None, False)])


class ByClient(unittest.TestCase):
    def find(self, *events):
        return ummanu_chat.by_client(list(events), "stand-1", "paseka", lambda e: e["kind"] == "moved")

    def test_the_event_of_the_client_on_the_card_is_found(self):
        mine = {"ref": "stand-1", "kind": "moved", "actor": {"role": "po", "id": "paseka"}}
        others = [mine | {"ref": "stand-2"}, mine | {"kind": "commented"}]
        self.assertEqual(self.find(*others, mine), mine)

    def test_another_writer_and_a_missing_event_fail(self):
        foreign = {"ref": "stand-1", "kind": "moved", "actor": {"role": "observer", "id": "observer"}}
        for events in ([foreign], []):
            with self.subTest(events), self.assertRaises(Failure):
                self.find(*events)


class Records(unittest.TestCase):
    """A chat on a stand whose daemons never start."""

    def setUp(self):
        made = tempfile.TemporaryDirectory()
        self.addCleanup(made.cleanup)
        root = Path(made.name)
        self.on = ummanu_run.Stand(root, root / "work")
        self.on.hidden = {"the token": "s3cret-token"}
        self.model = SimpleNamespace(
            socket=root / "qb.sock", turn_s=1.0, logs={"qb-gateway": root / "gateway.log"},
            problem=lambda: "", last_request=lambda: "synthetic request", stop=lambda: None)
        self.chat = ummanu_chat.Chat(self.on, root, self.model)
        self.addCleanup(self.chat.stop)

    def test_a_failed_step_shows_every_log_without_a_secret(self):
        with self.chat.log("paseka-engine") as log:
            log.write(b"engine line with s3cret-token\n")
        self.model.logs["qb-gateway"].write_text("gateway line with s3cret-token\n", encoding="utf-8")
        (self.on.records / "server.log").write_text("server line\n", encoding="utf-8")

        def fails():
            raise Failure("synthetic")

        said = io.StringIO()
        with contextlib.redirect_stdout(said):
            self.assertFalse(self.chat.step(upgrade_run.Checks(), "a step", fails))
        for part in ("engine line with <the token>", "gateway line with <the token>", "server line",
                     "synthetic request"):
            self.assertIn(part, said.getvalue())
        self.assertNotIn("s3cret", said.getvalue())

    def test_the_requests_and_tokens_of_the_journal_are_summed(self):
        journal = self.chat.root / "engine/state/journal.sqlite3"
        journal.parent.mkdir(parents=True)
        with contextlib.closing(sqlite3.connect(journal)) as db, db:
            db.execute("CREATE TABLE steps (usage TEXT)")
            db.executemany("INSERT INTO steps VALUES (?)",
                           [('{"input": 5, "output": 2}',), (None,), ('{"input": 1, "output": 3}',)])
        self.assertEqual(self.chat.spent(), "3 requests; input 6, output 5")


class FakeChat:
    """The owner's chat with an assistant that gives ``answers`` in turn and has a sprint open from the
    answer number ``opens`` on."""

    GOAL = "the page shows the temperature"
    ITEMS = ("It is in °C.", "It has the time of the reading.")
    SHOWN = " ".join((GOAL, *ITEMS))

    def __init__(self, answers, opens, launches=True):
        self.answers, self.opens, self.launches = list(answers), opens, launches
        self.sprint, self.said, self.kept = "", [], []
        self.records = Path("chat")
        self.on = self
        self.actor = "paseka"

    def step(self, checks, title, probe):
        return checks.run(title, probe)

    def say(self, words):
        self.said.append(words)
        return len(self.said), self.answers[len(self.said) - 1]

    def open_sprints(self):
        return ["sprint:1"] if len(self.said) >= self.opens else []

    def call(self, _tool, ref):
        return {"goal": self.GOAL, "definition_of_done": {"items": [{"text": x} for x in self.ITEMS]}}

    def board(self, sprint):
        return {"events": [{"ref": sprint, "kind": "created", "actor": {"role": "po", "id": self.actor}}]}

    def tick(self, _label):
        pass

    def bring_up_observer(self, _sprint):
        if not self.launches:
            raise Failure("the observer is deferred")
        return "launched"

    def keep_board(self, sprint, record):
        self.kept.append((sprint, record))
        return "kept"


class Opening(unittest.TestCase):
    def opened(self, chat):
        checks = upgrade_run.Checks()
        with contextlib.redirect_stdout(io.StringIO()):
            return ummanu_chat.open_in_chat(chat, checks), len(checks.failed)

    def test_a_sprint_shown_first_opens_with_one_agreement(self):
        chat = FakeChat([FakeChat.SHOWN, "It is open."], opens=2)
        self.assertEqual(self.opened(chat), (True, 0))
        self.assertEqual(chat.said, [ummanu_chat.OPENING, ummanu_chat.AGREEMENT])

    def test_two_questions_before_the_opening_are_answered_and_a_third_is_not(self):
        asks = [FakeChat.SHOWN, "Which product?", "Which project?", "It is open.", "Never asked for."]
        self.assertEqual(self.opened(FakeChat(asks, opens=4)), (True, 0))
        chat = FakeChat(asks, opens=5)
        self.assertEqual(self.opened(chat), (False, 1))
        self.assertEqual(len(chat.said), 4)

    def test_a_sprint_opened_at_once_fails_its_check_and_the_scenario_goes_on(self):
        chat = FakeChat(["It is open."], opens=1)
        self.assertEqual(self.opened(chat), (True, 1))
        self.assertEqual((chat.said, chat.sprint), ([ummanu_chat.OPENING], "sprint:1"))

    def test_the_board_is_kept_when_the_observer_does_not_start(self):
        chat = FakeChat([FakeChat.SHOWN, "It is open."], opens=2, launches=False)
        with contextlib.redirect_stdout(io.StringIO()):
            ummanu_chat.take_sprint(chat, upgrade_run.Checks())
        self.assertEqual(chat.kept, [("sprint:1", "chat/board.json")])


class ToldOnce(unittest.TestCase):
    def told(self, *runs):
        """What `told_once` gives when each run brings the messages of its entry."""
        sent, left = [], list(runs)
        chat = SimpleNamespace(
            count=lambda: 0, run=lambda _label: sent.extend(left.pop(0)), answer=lambda _since: sent[0],
            rest=lambda: None, api=SimpleNamespace(answers=lambda _since: list(sent)))
        return ummanu_chat.Chat.told_once(chat, "first", "second", ummanu_chat.SCOPE_WORDS)

    def test_a_message_in_two_parts_is_one_text(self):
        self.assertEqual(self.told(["A weekly Report?", "I say no."], []), "A weekly Report? I say no.")

    def test_a_message_told_again_or_about_something_else_fails(self):
        for runs in ((["A report?"], ["A report?"]), (["A report?", "A report?"], []), (["Hello."], [])):
            with self.subTest(runs), self.assertRaises(Failure):
                self.told(*runs)


if __name__ == "__main__":
    unittest.main()
