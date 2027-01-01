"""What the stand of ``ci/ummanu_run.py`` needs from ummanu's own functions, run by the interpreter
with ummanu's dependencies and its ``src`` on ``PYTHONPATH``.

``prepare INSTANCE DATA CHECKOUT`` brings a new instance to a working one: the board's schema, the
layout of the data directory and the installed head registry. ``observer STATE SPRINT`` is the
process of the sprint's scripted observer: it publishes the launch identity the dispatcher recorded
in STATE, prints ``ready`` and lives until its stdin ends. ``board INSTANCE SPRINT`` prints the
sprint, its cards and their events as one JSON document.
"""

from __future__ import annotations

import json
import sys
from pathlib import Path


def prepare(instance: Path, data: Path, checkout: Path) -> None:
    from ummanu.board.migrate import migrate_instance
    from ummanu.data import init_layout
    from ummanu.head_registry import materialize_snapshot, record_source

    revisions = migrate_instance(instance)
    init_layout(data)
    materialize_snapshot(instance, checkout)
    record_source(instance, checkout)
    print(f"{len(revisions)} migrations applied")


def observer(state: Path, sprint: str) -> None:
    from ummanu.dispatch.heartbeat import run_heartbeat_identity, sprint_task
    from ummanu.dispatch.observer_state import load_observers
    from ummanu.runtime.head.identity import publish_heartbeat

    record = load_observers(json.loads(state.read_text(encoding="utf-8")))[sprint]
    identity = run_heartbeat_identity(record.head_run, role="observer", task=sprint_task(sprint),
                                      leaf=record.leaf)
    publish_heartbeat(record.pid_file, identity)
    print("ready", flush=True)
    sys.stdin.read()


def board(instance: Path, sprint: str) -> None:
    from ummanu.board.backend import CARD, SPRINT, board_client
    from ummanu.sprints import SprintReader
    from ummanu.tasks import TaskReader, task_audit_for

    client = board_client(instance, serves=(CARD, SPRINT))
    sprints, cards = SprintReader(client), TaskReader(client)
    refs = [card["ref"] for card in sprints.linked_cards(sprints={sprint}).get(sprint, [])]
    print(json.dumps({"sprint": sprints.show(sprint), "cards": [cards.show(ref) for ref in refs],
                      "events": task_audit_for(client).events(references=[sprint, *refs])},
                     ensure_ascii=False, indent=1, default=str))


def main(argv: list[str]) -> int:
    match argv:
        case ["prepare", instance, data, checkout]:
            prepare(Path(instance), Path(data), Path(checkout))
        case ["observer", state, sprint]:
            observer(Path(state), sprint)
        case ["board", instance, sprint]:
            board(Path(instance), sprint)
        case _:
            print(__doc__, file=sys.stderr)
            return 2
    return 0


if __name__ == "__main__":
    sys.exit(main(sys.argv[1:]))
