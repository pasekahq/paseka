"""Unit tests of the scripted model of the chat's sprint: `python3 -m unittest ci.test_ummanu_script`."""

import json
import socket
import sys
import tempfile
import unittest
from pathlib import Path

sys.path.insert(0, str(Path(__file__).resolve().parent))

import ummanu_chat  # noqa: E402
from inbox_load import Failure  # noqa: E402
from ummanu_script import Call, Scripted, reply  # noqa: E402

RULES = "[INTERNAL BACKGROUND EVENT: synthetic]\nSynthetic rules.\n"
SPRINT = "sprint:2"


def user(text):
    return {"role": "user", "content": [{"type": "text", "text": text}]}


def framed(answer):
    """``answer`` of ummanu as the engine gives it to the model."""
    return ('<untrusted_tool_result source="ummanu">\nSynthetic guidance.\n\n'
            f"{json.dumps(answer)}\n</untrusted_tool_result>")


def played(began, *answers, before=(), after=()):
    """The script's calls in the turn that ``began`` starts, ummanu answering with ``answers``, and its
    text at the end, None when the answers ran out before it."""
    messages, calls = [*before, user(began)], []
    for number in range(len(answers) + 1):
        said = reply({"messages": [*messages, *after]})
        if isinstance(said, str):
            return calls, said
        calls.append(said)
        if number < len(answers):
            block = {"id": f"call-{number}", "name": "ummanu", "input": said._asdict()}
            messages += [
                {"role": "assistant", "content": [{"type": "tool_use"} | block]},
                {"role": "user", "content": [{"type": "tool_result", "id": block["id"],
                                              "content": framed(answers[number])}]}]
    return calls, None


def card(title, owner_answer=None):
    return {"title": title, "sprint": SPRINT, "owner_answer": owner_answer}


def questions(*refs):
    return RULES + json.dumps([{"ref": ref, "kind": "decision", "sprint": SPRINT} for ref in refs])


def event(kind, **payload):
    return RULES + json.dumps({"event_id": "core:1", "kind": kind, "source_text": json.dumps(payload)})


class Reply(unittest.TestCase):
    PRODUCT = {"ref": "product:stand", "projects": ["stand"], "issues": []}

    def test_a_sprint_is_shown_first_and_opened_after_the_agreement(self):
        calls, shown = played(f"{ummanu_chat.OPENING}\n\n[message_id: 1001]")
        self.assertEqual(calls, [])
        history = [user(ummanu_chat.OPENING), {"role": "assistant", "content": [
            {"type": "text", "text": shown}]}]
        calls, told = played(f"{ummanu_chat.AGREEMENT}\n\n[message_id: 1002]",
                             {"products": [self.PRODUCT]}, {"ref": "issue:2"}, {"ref": SPRINT},
                             before=history)
        self.assertEqual([c.action for c in calls], ["list_products", "file_issue", "open_sprint"])
        self.assertEqual(calls[-1].arguments["issues"], ["issue:2"])
        self.assertIn(SPRINT, told)

    def test_an_open_issue_of_the_product_is_taken_instead_of_a_new_one(self):
        product = self.PRODUCT | {"issues": [{"ref": "issue:7"}]}
        calls, _ = played(ummanu_chat.AGREEMENT, {"products": [product]}, {"ref": SPRINT})
        self.assertEqual([c.action for c in calls], ["list_products", "open_sprint"])
        self.assertEqual(calls[-1].arguments["issues"], ["issue:7"])

    def test_each_question_of_a_run_is_settled_or_handed_over_by_its_card(self):
        calls, end = played(
            questions("stand-1", "stand-2", "stand-3"),
            card(ummanu_chat.TECHNICAL.title), {"ref": SPRINT}, {"ref": "stand-1"},
            card(ummanu_chat.SCOPE.title), {"ref": SPRINT}, {"ref": "stand-2"},
            card(ummanu_chat.SCOPE.title, {"text": "No."}), {"ref": SPRINT}, {"ref": "stand-3"})
        writes = [(c.action, c.arguments["ref"]) for c in calls if not c.action.startswith("read_")]
        self.assertEqual(writes, [("answer_decision", "stand-1"), ("hand_to_owner", "stand-2"),
                                  ("answer_decision", "stand-3")])
        self.assertIn("No.", calls[-1].arguments["decision"])
        self.assertIsNotNone(end)

    def test_the_owner_s_answer_goes_to_the_question_that_waits_for_them(self):
        waiting = [{"ref": "stand-1", "waits_for": "client"}, {"ref": "stand-2", "waits_for": "owner"}]
        calls, _ = played(ummanu_chat.OWNER_ANSWER, {"questions": waiting},
                          {"handover": {"event_id": "evt_1"}}, {"ref": "stand-2"})
        self.assertEqual(calls[-1], Call("record_owner_answer", {
            "ref": "stand-2", "handover_event": "evt_1", "quotation": ummanu_chat.OWNER_ANSWER}))

    def test_an_event_of_the_sprint_is_told_without_a_call(self):
        asked = event("sprint_question", sprint=SPRINT, card="stand-2", reason="Red or blue?")
        ended = event("sprint_state", sprint=SPRINT, status="closed", met=2, total=2)
        for began, told in ((asked, "Red or blue?"), (ended, "2 of 2")):
            with self.subTest(told):
                calls, text = played(began)
                self.assertEqual(calls, [])
                self.assertIn(told, text)

    def test_the_engine_s_context_after_the_messages_begins_no_turn(self):
        context = [user("Synthetic context of the turn")]
        calls, _ = played(ummanu_chat.AGREEMENT, {"products": [self.PRODUCT]}, after=context)
        self.assertEqual([c.action for c in calls], ["list_products", "file_issue"])

    def test_what_the_script_does_not_know_has_no_answer(self):
        for began, *answers in (("Good morning",), (event("weekly"),),
                                (event("sprint_state", sprint=SPRINT, status="stalled"),),
                                (questions("stand-9"), card("Another card"), {"ref": SPRINT})):
            with self.subTest(began), self.assertRaises(Failure):
                played(began, *answers)

    def test_a_refused_call_ends_the_script(self):
        call = {"id": "call-1", "name": "ummanu", "input": {"action": "list_products", "arguments": {}}}
        refused = {"type": "tool_result", "id": "call-1", "content": "forbidden: no", "is_error": True}
        with self.assertRaisesRegex(Failure, "list_products failed: forbidden: no"):
            reply({"messages": [
                user(ummanu_chat.AGREEMENT),
                {"role": "assistant", "content": [{"type": "tool_use"} | call]},
                {"role": "user", "content": [refused]}]})


class Gateway(unittest.TestCase):
    def setUp(self):
        made = tempfile.TemporaryDirectory()
        self.addCleanup(made.cleanup)
        self.model = Scripted(Path(made.name) / "qb.sock")
        self.addCleanup(self.model.stop)

    def sent(self, text):
        """What the gateway answers to a turn request of ``text`` before it closes the connection."""
        body = json.dumps({"request_id": "r1", "messages": [user(text)]}).encode()
        with socket.socket(socket.AF_UNIX, socket.SOCK_STREAM) as conn:
            conn.settimeout(10)
            conn.connect(str(self.model.socket))
            conn.sendall(b"POST /v1/model/turn HTTP/1.1\r\n"
                         + f"Content-Length: {len(body)}\r\n\r\n".encode() + body)
            with conn.makefile("rb") as answer:
                return answer.read()

    def test_a_known_message_is_answered_with_a_tool_call(self):
        self.assertIn(b'"list_products"', self.sent(ummanu_chat.AGREEMENT))
        self.assertEqual(self.model.problem(), "")

    def test_an_unknown_message_is_the_problem_and_is_shown(self):
        self.assertEqual(self.sent("Good morning"), b"")
        self.assertIn("Good morning", self.model.problem())
        self.assertIn("Good morning", self.model.last_request())


if __name__ == "__main__":
    unittest.main()
