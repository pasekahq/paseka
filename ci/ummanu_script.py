"""The scripted model of ``ci/ummanu_chat.py``: a fake C4G gateway that plays the assistant.

``reply`` chooses an answer by the message that began the turn and the results of the turn's tool
calls, nothing else. A request it has no answer for is the ``problem`` of ``Scripted``.
"""

from __future__ import annotations

import itertools
import json
import socket
from pathlib import Path
from typing import NamedTuple

from answer_latency import PROMPT_USAGE, Listener
from engine_idle import read_turn, text_of, turn_stream
from inbox_load import Failure
from ummanu_chat import AGREEMENT, OPENING, OWNER_ANSWER, SCOPE, TECHNICAL, tool_calls

TOOL = "ummanu"
# The frame `untrusted` of crates/engine/src/tools.rs puts around a result.
FRAME_OPEN = f'<untrusted_tool_result source="{TOOL}">\n'
FRAME_CLOSE = "\n</untrusted_tool_result>"
# Most characters shown of one message of a request.
SHOWN = 2_000

GOAL = "The bee shed page shows the temperature in the shed."
ITEMS = ["The page shows the temperature in degrees Celsius.",
         "The page shows the time at which the temperature was measured."]
DECISION = "A variable in memory: nobody needs the number after a restart, and it is one line of code."
REASON = ("Should this sprint also build a weekly report by email? Adding it costs you about two "
          "evenings and the sprint ends a week later. Without it the sprint stays as agreed. I "
          "recommend to leave it out.")


class Call(NamedTuple):
    """One call of the tool ``ummanu``."""

    action: str
    arguments: dict


class Pending(Exception):
    """The turn goes on with the tool call ``call``, which has no result yet."""

    def __init__(self, call: Call) -> None:
        super().__init__(call.action)
        self.call = call


def document(content: str) -> dict:
    """The answer of ummanu in the tool result ``content``, which the engine frames unless it is
    short."""
    if content.startswith(FRAME_OPEN):
        content = content.split("\n\n", 1)[1].removesuffix(FRAME_CLOSE)
    return json.loads(content)


class Turn:
    """The tool calls of a turn so far, which its script makes again from the first one."""

    def __init__(self, made: list[dict]) -> None:
        self.made = iter(made)

    def call(self, action: str, **arguments: object) -> dict:
        """The answer to the next call of the script; `Pending` when the turn has not made it."""
        call = Call(action, arguments)
        made = next(self.made, None)
        if made is None:
            raise Pending(call)
        if made["name"] != TOOL or made["input"] != call._asdict():
            raise Failure(f"the turn called {made['name']} with {made['input']}, the script {call}")
        if made["is_error"] or made["result"] is None:
            raise Failure(f"{action} failed: {made['result']}")
        return document(made["result"])


def structured(text: str) -> object:
    """The JSON object or list on the last such line of ``text``, None without one: the event of an
    inbox turn, or the questions of a run."""
    for line in reversed(text.splitlines()):
        if line.startswith(("{", "[")):
            try:
                return json.loads(line)
            except ValueError:
                continue
    return None


def open_sprint(turn: Turn) -> str:
    product = turn.call("list_products")["products"][0]
    if product["issues"]:
        issue = product["issues"][0]["ref"]
    else:
        issue = turn.call("file_issue", product=product["ref"], kind="feature", priority="P2",
                          title="Show the temperature on the bee shed page", description=GOAL)["ref"]
    sprint = turn.call("open_sprint", goal=GOAL, definition_of_done=ITEMS, product=product["ref"],
                       issues=[issue], projects=product["projects"])["ref"]
    return f"The sprint {sprint} is open. An observer cuts the work into cards now."


def settle(turn: Turn, questions: list[dict]) -> str:
    for question in questions:
        ref = question["ref"]
        card = turn.call("read_card", ref=ref)
        turn.call("read_sprint", ref=card["sprint"])
        if card["owner_answer"] is not None:
            decision = f"As the owner answered: {card['owner_answer']['text']}"
        elif card["title"] == TECHNICAL.title:
            decision = DECISION
        elif card["title"] == SCOPE.title:
            turn.call("hand_to_owner", ref=ref, reason=REASON)
            continue
        else:
            raise Failure(f"no decision on the card {card['title']!r}")
        turn.call("answer_decision", ref=ref, decision=decision, how_to_verify="Read this card.")
    return "Every question is settled or handed over."


def pass_on(turn: Turn) -> str:
    waiting = [q["ref"] for q in turn.call("open_questions")["questions"] if q["waits_for"] == "owner"]
    if len(waiting) != 1:
        raise Failure(f"the questions {waiting} wait for the owner, not one")
    card = turn.call("read_card", ref=waiting[0])
    turn.call("record_owner_answer", ref=waiting[0], handover_event=card["handover"]["event_id"],
              quotation=OWNER_ANSWER)
    return "I passed your answer on."


def tell(event: dict) -> str:
    payload = json.loads(event["source_text"])
    if event["kind"] == "sprint_question":
        return f"A question about {payload['sprint']}. {payload['reason']}"
    if event["kind"] == "sprint_state" and payload["status"] == "closed":
        return f"{payload['sprint']} ended: {payload['met']} of {payload['total']} items are met."
    raise Failure(f"no answer to the event {event}")


def play(text: str, turn: Turn) -> str:
    """The text that ends the turn which ``text`` began."""
    data = structured(text)
    if isinstance(data, list):
        return settle(turn, data)
    if isinstance(data, dict):
        return tell(data)
    if OPENING in text:
        return f"Goal: {GOAL}\n1. {ITEMS[0]}\n2. {ITEMS[1]}\nShall I open the sprint?"
    if AGREEMENT in text:
        return open_sprint(turn)
    if OWNER_ANSWER in text:
        return pass_on(turn)
    raise Failure(f"no answer to the message {text[-SHOWN:]!r}")


def beginning(messages: list[dict]) -> int:
    """The index of the message that began the last turn of ``messages``. The engine's context of a
    turn is one more user message after the last one, so it is none."""
    for at in range(len(messages) - 1, -1, -1):
        message = messages[at]
        after_user = at > 0 and messages[at - 1]["role"] == "user"
        if message["role"] == "user" and text_of(message) and not after_user:
            return at
    raise Failure("the request has no message that begins a turn")


def reply(request: dict) -> Call | str:
    """The tool call or the text that answers ``request``; a Failure when the script has none."""
    messages = request["messages"]
    began = beginning(messages)
    try:
        return play(text_of(messages[began]), Turn(tool_calls(messages[began + 1:])))
    except Pending as pending:
        return pending.call


class Scripted(Listener):
    """The ``Model`` of the script on ``path``. It leaves a request without an answer when it has
    none."""

    turn_s = 120.0

    def __init__(self, path: Path) -> None:
        self.socket = path
        self.logs: dict[str, Path] = {}
        self.request: dict | None = None
        self.failure = ""
        self.ids = itertools.count(1)
        super().__init__(path)

    def answer(self, conn: socket.socket) -> None:
        with conn:
            try:
                request = read_turn(conn)
                if request is None:
                    return
                self.request = request
                said = reply(request)
                if isinstance(said, Call):
                    call = {"id": f"call-{next(self.ids)}", "name": TOOL, "input": said._asdict()}
                    event, reason = {"type": "tool_call", "tool_call": call}, "tool_use"
                else:
                    event, reason = {"type": "text_delta", "text": said}, "end"
                conn.sendall(turn_stream(event, reason, PROMPT_USAGE))
            except (Failure, OSError, ValueError, KeyError, IndexError, TypeError) as e:
                # The engine sends a failed request again: the first reason is the one that counts.
                self.failure = self.failure or f"{type(e).__name__}: {e}"

    def problem(self) -> str:
        return self.failure

    def last_request(self) -> str:
        if self.request is None:
            return "no request came"
        return "\n".join(json.dumps(m, ensure_ascii=False)[:SHOWN] for m in self.request["messages"])
