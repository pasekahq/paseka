"""Sprints through a real ummanu, from opening to close, over the MCP server Paseka uses.

``python3 ci/ummanu_run.py [--real-model] CHECKOUT PASEKA_UMMANU QB WORKDIR ARTIFACT`` needs Docker
and the network for ummanu's packages and the image ``postgres:16``. CHECKOUT is ummanu at
``ci/ummanu.pin``, which the run only reads, PASEKA_UMMANU this checkout's binary with
``paseka-engine``, ``paseka-inbox`` and ``paseka-tg`` beside it, QB qb's binary at the pin of
``ecosystem.lock``, WORKDIR an empty directory and ARTIFACT the directory for the records.
``python3 ci/ummanu_run.py --pin`` prints the pin of ummanu once its form is right.

``stand`` starts ummanu on loopback: a PostgreSQL container, an instance whose product owner is an
external client, one product with one project, a client's token and the MCP server. The dispatcher
works with ``--host-mode noop`` and the script writes as the sprints' observer. ``sprint_scenario``
takes one sprint with calls of the script, ``chat_scenario`` of ``ci/ummanu_chat.py`` one from the
owner's chat through Paseka's daemons, where ``ci/ummanu_script.py`` stands for the assistant's model,
and ``gateway_check`` of ``ci/ummanu_qb.py`` one message through qb to a fake vendor. No model runs.

With ``--real-model`` only ``chat_scenario`` runs, and Claude answers through qb with the token in
CLAUDE_CODE_OAUTH_TOKEN. The run ends itself after REAL_RUN_S.

One line per check, all of them also in the step's summary; exit 1 when one failed. The records are
the MCP answers in order (``mcp.jsonl``), the output of each tick, the sprint with its cards and
events (``board.json``), the server's log and, under ``chat`` and ``gateway``, what
``ci/ummanu_chat.py`` names. They reach ARTIFACT only after a check that no token or password is in
them.
"""

from __future__ import annotations

import contextlib
import json
import os
import re
import secrets
import select
import shutil
import signal
import socket
import subprocess
import sys
import tomllib
import urllib.request
import uuid
from collections.abc import Iterator
from pathlib import Path

import upgrade_run as up
from answer_latency import Exited
from inbox_load import Failure
from paseka_evals_pin_check import SHA, one_line
from stash_seal import write_stash
from ummanu_chat import chat_scenario
from ummanu_qb import gateway_check, signed_in
from ummanu_script import Scripted

ROOT = up.ROOT
PIN = ROOT / "ci/ummanu.pin"
INSIDE = ROOT / "ci/ummanu_inside.py"
IMAGE = "postgres:16"
# The roles of ummanu's board store, each with its own password.
DB_ROLES = ("owner", "app", "read")
TAIL_LINES = 30
# The observer's helper imports ummanu and reads one file before it is ready.
OBSERVER_READY_S = 60.0
NAME = "stand"
TOKEN_ENV = "CLAUDE_CODE_OAUTH_TOKEN"
# Longest a run with the real model takes before its teardown, below the limit of its workflow step.
REAL_RUN_S = 24 * 60

INSTANCE_YAML = """version: 1
name: {name}
data_dir: {data}
offsite:
  instance_remote: git@example.invalid:example/instance.git
po:
  executor: external
"""
PROJECT_YAML = """id: {name}
repo: {repo}
enabled: true
adapter: {name}
default_branch: main
"""
ADAPTER_YAML = """setup:
  commands: ["true"]
smoke:
  command: "true"
validation:
  ci: none
  missing: [tests]
artifact_policy:
  write_project_files: false
"""
# The probe answers for an account nobody has: no head process starts on this profile.
HEADS_TOML = """[resources.none]
account = "none"
probe = "true"

[profiles.scripted]
resource = "none"
adapter = "claude"

[role_defaults]
new_card = "scripted"
reviewer = "scripted"
observer = "scripted"
"""

NULL = type(None)
# What `Question::read` of crates/engine/src/ummanu_run.rs takes from `open_questions`.
QUESTION = {"ref": (str,), "kind": (str,), "sprint": (str, NULL), "touches_production": (str, NULL),
            "waiting_since": (str, NULL), "waits_for": (str,), "owner_answer_recorded": (bool,)}
# What `Handover::read` of crates/engine/src/ummanu_owner.rs and the quotation check of
# crates/engine/src/tools/ummanu.rs take from `handover` of `read_card`.
HANDOVER = {"event_id": (str,), "reason": (str,), "since": (str,)}
# The times `parse_utc` of crates/engine/src/zone.rs reads.
TIME = re.compile(r"\d{4}-\d\d-\d\d[Tt ]\d\d:\d\d:\d\d(\.\d+)?([Zz]|[+-]\d\d:\d\d)")


def read_pin(path: Path) -> str:
    """The commit of ummanu in ``path``; a ValueError unless it is one line of 40 hex digits."""
    line = one_line(path)
    if SHA.fullmatch(line) is None:
        raise ValueError(f"{line!r} is not a 40-character commit SHA")
    return line


def requirements(pyproject: str) -> list[str]:
    """The packages ummanu and its MCP server need, by the text of its ``pyproject.toml``."""
    project = tomllib.loads(pyproject)["project"]
    return project["dependencies"] + project["optional-dependencies"]["memory"]


def answer(content_type: str, body: str) -> dict:
    """The document a tool call answered with, as JSON or as an event stream; a Failure that names
    the code and the message of a refusal, or what came instead of an answer."""
    messages = [body]
    if content_type == "text/event-stream":
        messages = [line.removeprefix("data:") for line in body.splitlines()
                    if line.startswith("data:") and line.removeprefix("data:").strip()]
    replies = [m for m in map(json.loads, messages) if "result" in m or "error" in m]
    if len(replies) != 1:
        raise Failure(f"{len(replies)} answers to one call: {body[:300]}")
    if "error" in replies[0]:
        raise Failure(f"the server refused the request: {replies[0]['error']}")
    result = replies[0]["result"]
    document = result.get("structuredContent")
    if not isinstance(document, dict):
        raise Failure(f"no structuredContent in the answer: {str(result)[:300]}")
    if result.get("isError"):
        raise Failure(f"{document['code']}: {document['message']}")
    return document


def misfits(value: dict, fields: dict[str, tuple[type, ...]]) -> list[str]:
    """Each of ``fields`` that ``value`` lacks or holds with another type."""
    return [f"{name} is missing" if name not in value else f"{name} is {value[name]!r}"
            for name, types in fields.items()
            if name not in value or type(value[name]) not in types]


def expect(value: dict, fields: dict[str, tuple[type, ...]], wanted: dict) -> None:
    """A Failure that names every field of ``value`` that is not of ``fields`` or not as ``wanted``."""
    wrong = misfits(value, fields)
    wrong += [f"{name} is {value.get(name)!r}, not {want!r}" for name, want in wanted.items()
              if value.get(name) != want]
    if wrong:
        raise Failure("; ".join(wrong))


def leaks(records: Path, hidden: dict[str, str]) -> list[tuple[str, str]]:
    """Each file under ``records`` and the name of a value of ``hidden`` that it holds."""
    found = []
    for path in sorted(p for p in records.rglob("*") if p.is_file()):
        data = path.read_bytes()
        found += [(str(path.relative_to(records)), name) for name, value in hidden.items()
                  if value.encode() in data]
    return found


def masked(text: str, hidden: dict[str, str]) -> str:
    """``text`` with the name of each value of ``hidden`` in its place."""
    for name, value in hidden.items():
        text = text.replace(value, f"<{name}>")
    return text


def publish(records: Path, artifact: Path, hidden: dict[str, str]) -> str:
    """Copies the files of ``records`` to ``artifact`` without those that hold a value of
    ``hidden``; a Failure when there is such a file or nothing to copy."""
    found = leaks(records, hidden)
    withheld = {name for name, _ in found}
    files = sorted(str(p.relative_to(records)) for p in records.rglob("*") if p.is_file())
    artifact.mkdir(parents=True, exist_ok=True)
    for name in files:
        if name not in withheld:
            (artifact / name).parent.mkdir(parents=True, exist_ok=True)
            shutil.copyfile(records / name, artifact / name)
    if found:
        raise Failure("withheld from the artifact: "
                      + "; ".join(f"{name} holds {what}" for name, what in found))
    if not files:
        raise Failure("there are no records")
    return f"{len(files)} files, {len(hidden)} secrets looked for"


class Stand:
    """A real ummanu on loopback, all of it in ``work`` and one container. ``hidden`` names every
    secret it made, ``records`` is the directory of what the run keeps."""

    def __init__(self, checkout: Path, work: Path) -> None:
        self.checkout = checkout.resolve()
        self.work = work.resolve()
        self.instance = self.work / "instance"
        self.data = self.work / "data"
        self.home = self.work / "home"
        self.records = self.work / "records"
        self.python = self.work / "venv/bin/python"
        self.container = f"paseka-ummanu-{secrets.token_hex(4)}"
        self.passwords = {role: secrets.token_hex(24) for role in DB_ROLES}
        self.hidden = {f"the database password of {r}": p for r, p in self.passwords.items()}
        self.processes: list[subprocess.Popen] = []
        self.url = ""
        # The client whose token is `token`.
        self.actor = "paseka"
        self.token = ""
        self.generation = ""
        self.ticks = 0
        for directory in (self.instance, self.data, self.home, self.records, self.work / "run"):
            directory.mkdir(parents=True)
        self.env = {
            "PATH": os.environ["PATH"], "HOME": str(self.home), "LANG": "C.UTF-8",
            "PYTHONPATH": str(self.checkout / "src"), "PYTHONDONTWRITEBYTECODE": "1",
            "UMMANU_REPO": str(self.checkout), "UMMANU_INSTANCE": str(self.instance),
            "UMMANU_DATA_DIR": str(self.data),
            # The launch identities of heads, in /tmp by default.
            "UMMANU_DISPATCHER_BODY_DIR": str(self.work / "run"),
        }

    def tail(self, *outputs: str) -> str:
        """The last lines of ``outputs`` without a secret."""
        text = "\n".join("\n".join(o.strip().splitlines()[-TAIL_LINES:]) for o in outputs if o.strip())
        return masked(text, self.hidden) or "no output"

    def execute(self, title: str, *argv: str | Path, env: dict[str, str] | None = None,
                timeout: float = 120) -> subprocess.CompletedProcess[str]:
        """``argv`` run to its end, whatever its exit status."""
        try:
            return subprocess.run([str(a) for a in argv], env=self.env | (env or {}), cwd=self.work,
                                  stdin=subprocess.DEVNULL, capture_output=True, text=True,
                                  errors="replace", timeout=timeout, check=False)
        except subprocess.TimeoutExpired as e:
            outputs = [(o or b"").decode("utf-8", "replace") for o in (e.stdout, e.stderr)]
            raise Failure(f"{title}: no end within {timeout:.0f} s: {self.tail(*outputs)}") from None

    def run(self, title: str, *argv: str | Path, env: dict[str, str] | None = None,
            timeout: float = 120) -> str:
        """The stdout of ``argv``; a Failure with its last lines when it did not exit 0."""
        done = self.execute(title, *argv, env=env, timeout=timeout)
        if done.returncode != 0:
            raise Failure(f"{title}: exit {done.returncode}: {self.tail(done.stdout, done.stderr)}")
        up.info(title)
        return done.stdout

    def ummanu(self, *args: str | Path, env: dict[str, str] | None = None) -> str:
        """The stdout of the command ``args`` of ummanu's CLI."""
        return self.run(f"ummanu {' '.join(map(str, args[:2]))}", self.python, "-P", "-m", "ummanu",
                        *args, env=env)

    def observe(self, sprint: str, *args: str | Path) -> dict:
        """The answer to the command ``args``, written as the observer of ``sprint``."""
        binding = {"UMMANU_OBSERVER_SPRINT": sprint, "UMMANU_OBSERVER_GENERATION": self.generation}
        return json.loads(self.ummanu(*args, "--role", "observer", "--actor", "observer", env=binding))

    def spawn(self, log: Path, *argv: str | Path, **pipes: int) -> subprocess.Popen:
        """``argv`` started, its stderr in ``log``; ``stop`` ends it."""
        with log.open("ab") as out:
            process = subprocess.Popen([str(a) for a in argv], env=self.env, cwd=self.work,
                                       stderr=out, **{"stdin": subprocess.DEVNULL, "stdout": out} | pipes)
        self.processes.append(process)
        return process

    def ask(self, tool: str, arguments: dict) -> dict:
        """The document the MCP server answers the call of ``tool`` with."""
        call = {"jsonrpc": "2.0", "id": 1, "method": "tools/call",
                "params": {"name": tool, "arguments": arguments}}
        request = urllib.request.Request(self.url, json.dumps(call).encode(), {
            "Content-Type": "application/json", "Accept": "application/json, text/event-stream",
            "Authorization": f"Bearer {self.token}"})
        with urllib.request.urlopen(request, timeout=60) as response:
            return answer(response.headers.get_content_type(), response.read().decode())

    def call(self, tool: str, **arguments: object) -> dict:
        """``ask`` with the answer or the refusal kept in the records."""
        entry: dict = {"tool": tool, "arguments": arguments}
        try:
            entry["answer"] = self.ask(tool, arguments)
        except (Failure, OSError, ValueError) as e:
            entry["refusal"] = str(e)
            raise
        finally:
            with (self.records / "mcp.jsonl").open("a", encoding="utf-8") as out:
                out.write(json.dumps(entry, ensure_ascii=False) + "\n")
        return entry["answer"]

    def write(self, tool: str, **arguments: object) -> dict:
        """``call`` of a tool that writes, under a new request id."""
        return self.call(tool, **arguments, request_id=str(uuid.uuid4()))

    def recorded(self, title: str, record: str, *argv: str | Path) -> str:
        """The stdout of ``argv``, all its output kept in the records as ``record``; a Failure with its
        last lines when it did not exit 0."""
        done = self.execute(title, *argv, timeout=300)
        (self.records / record).write_text(
            f"exit {done.returncode}\n--- stdout\n{done.stdout}\n--- stderr\n{done.stderr}",
            encoding="utf-8")
        if done.returncode != 0:
            raise Failure(f"{title}: exit {done.returncode}: {self.tail(done.stdout, done.stderr)}")
        return done.stdout

    def tick(self, label: str) -> dict:
        """The result of one dispatcher tick, its output kept in the records under ``label``."""
        self.ticks += 1
        result = json.loads(self.recorded(
            f"the tick {label}", f"tick-{self.ticks}-{label}.txt", self.python, "-P", "-m", "ummanu",
            "dispatcher", "production-tick", "--host-mode", "noop"))
        up.info(f"tick {self.ticks} ({label}): {result['status']}")
        return result

    def state(self) -> dict:
        """What the dispatcher keeps between ticks."""
        path = self.data / "dispatcher/production-state.json"
        return json.loads(path.read_text(encoding="utf-8"))

    def issue_token(self, actor: str) -> tuple[str, str]:
        """The client id and the token of a new client of the MCP server."""
        client = json.loads(self.ummanu("po-client", "add", "--actor", actor, "--json"))
        # The part before the dot is the client id, which the server logs.
        self.hidden[f"the token of {actor}"] = client["token"].split(".", 1)[1]
        return client["client_id"], client["token"]

    def start(self) -> None:
        """Brings every part up; a Failure names the part that did not come."""
        pin = read_pin(PIN)
        head = self.run("the checkout's commit", "git", "-C", self.checkout, "rev-parse", "HEAD").strip()
        if head != pin:
            raise Failure(f"the checkout of ummanu is at {head}, the pin is {pin}")
        self.install()
        port = self.start_database()
        self.make_instance(port)
        self.token = self.issue_token(self.actor)[1]
        self.serve()

    def install(self) -> None:
        self.run("a virtual environment", sys.executable, "-m", "venv", self.work / "venv")
        packages = requirements((self.checkout / "pyproject.toml").read_text(encoding="utf-8"))
        self.run("ummanu's packages installed", self.python, "-m", "pip", "install", "--quiet",
                 "--no-input", "--no-cache-dir", "--disable-pip-version-check", *packages, timeout=600)

    def start_database(self) -> int:
        """The loopback port of a new PostgreSQL that takes connections."""
        up.poll(f"{IMAGE} pulled", 180,
                lambda: self.run(f"docker pull {IMAGE}", "docker", "pull", "--quiet", IMAGE, timeout=180))
        self.run(f"{IMAGE} started", "docker", "run", "--rm", "--detach", "--pull", "never",
                 "--name", self.container, "--env", "POSTGRES_DB=ummanu",
                 "--env", "POSTGRES_USER=ummanu_owner", "--env", "POSTGRES_PASSWORD",
                 "--tmpfs", "/var/lib/postgresql/data:rw,size=1g", "--publish", "127.0.0.1::5432", IMAGE,
                 env={"POSTGRES_PASSWORD": self.passwords["owner"]})
        # Over TCP: the server that sets the database up listens on its Unix socket only.
        up.poll("PostgreSQL takes connections", 90, lambda: self.run(
            "PostgreSQL takes connections", "docker", "exec", self.container, "pg_isready",
            "--host", "127.0.0.1", "--username", "ummanu_owner", "--dbname", "ummanu"))
        published = self.run("the port of PostgreSQL", "docker", "port", self.container, "5432/tcp")
        return int(published.splitlines()[0].rsplit(":", 1)[1])

    def make_instance(self, port: int) -> None:
        """An instance with one product and its project, on the database at ``port``."""
        repo = self.work / "project"
        self.run("the project's repository", "git", "init", "--quiet", "--initial-branch", "main", repo)
        files = {"instance.yaml": INSTANCE_YAML.format(name=NAME, data=self.data),
                 f"projects/{NAME}.yaml": PROJECT_YAML.format(name=NAME, repo=repo),
                 f"adapters/{NAME}.yaml": ADAPTER_YAML, "heads/heads.toml": HEADS_TOML}
        for name, text in files.items():
            (self.instance / name).parent.mkdir(exist_ok=True)
            (self.instance / name).write_text(text, encoding="utf-8")
        store = {"HOST": "127.0.0.1", "PORT": port, "NAME": "ummanu"}
        for role, password in self.passwords.items():
            store |= {f"{role.upper()}_USER": f"ummanu_{role}", f"{role.upper()}_PASSWORD": password}
        path = self.instance / "board-store.env"
        path.touch(mode=0o600)
        path.write_text("".join(f"UMMANU_DB_{k}={v}\n" for k, v in store.items()), encoding="utf-8")
        self.run("the board and the head registry", self.python, "-P", INSIDE, "prepare", self.instance,
                 self.data, self.checkout, timeout=300)
        # The dispatcher launches no observer whose shell lacks the role's skill.
        self.ummanu("role-skills", "sync", "--product-root", self.checkout,
                    "--targets", "claude-ummanu-observer")
        self.ummanu("product", "create", "--role", "po", "--actor", NAME, "--id", NAME, "--project", NAME,
                    "--title", "Stand")

    def serve(self) -> None:
        with socket.create_server(("127.0.0.1", 0)) as free:
            port = free.getsockname()[1]
        self.url = f"http://127.0.0.1:{port}/mcp"
        log = self.records / "server.log"
        server = self.spawn(log, self.python, "-P", "-m", "ummanu", "po-mcp-serve", "--port", str(port))

        def probe() -> str:
            if server.poll() is not None:
                raise Exited(f"the MCP server ended with {server.returncode}")
            return f"{len(self.ask('list_products', {})['products'])} product"

        try:
            up.info(f"the MCP server answers: {up.poll('the MCP server answers', 60, probe)}")
        except (Failure, Exited) as e:
            raise Failure(f"{e}: {self.tail(log.read_text(encoding='utf-8', errors='replace'))}") from e

    def bring_up_observer(self, sprint: str) -> str:
        """Starts the process that stands for the observer the last tick launched for ``sprint``;
        until the dispatcher sees it alive it holds the sprint's cards back."""
        record = self.state()["observers"][sprint]
        if record["state"] != "running":
            raise Failure(f"the observer is {record['state']}: {record['deferred_reason']}")
        log = self.work / "observer.log"
        observer = self.spawn(log, self.python, "-P", INSIDE, "observer",
                              self.data / "dispatcher/production-state.json", sprint,
                              stdin=subprocess.PIPE, stdout=subprocess.PIPE)
        readable, _, _ = select.select([observer.stdout], [], [], OBSERVER_READY_S)
        if not readable:
            raise Failure(f"no line `ready` of the observer's process within {OBSERVER_READY_S:.0f} s: "
                          f"{self.tail(log.read_text(encoding='utf-8'))}")
        if observer.stdout.readline() != b"ready\n":
            raise Failure(f"the observer's process: {self.tail(log.read_text(encoding='utf-8'))}")
        self.generation = record["generation"]
        return f"launch {record['launches']} of {record['head']}"

    def cut_decision(self, sprint: str, item: str, title: str, body: str) -> str:
        """The decision card the observer of ``sprint`` cuts for ``item``."""
        return self.observe(
            sprint, "task", "create", "--project", NAME, "--type", "decision", "--sprint", sprint,
            "--dod-item", item, "--title", title, "--description", body)["task"]["ref"]

    def close_sprint(self, sprint: str, items: list[str], issues: list[str], evidence: str,
                     closeout: str) -> str:
        """Meets ``items`` with ``evidence`` and closes ``sprint`` with its ``issues`` resolved, as its
        observer; the event of the close."""
        for item in items:
            self.observe(sprint, "sprint", "dod", "meet", "--ref", sprint, "--item", item,
                         "--evidence", evidence)
        decisions, text = self.work / "decisions.yaml", self.work / "closeout.md"
        # JSON is YAML.
        decisions.write_text(json.dumps({"issues": [
            {"ref": issue, "verdict": "resolved", "reason": "The sprint passed."}
            for issue in issues]}), encoding="utf-8")
        text.write_text(closeout, encoding="utf-8")
        closed = self.observe(sprint, "sprint", "close", "--ref", sprint, "--reason",
                              "The goal is reached", "--decisions-file", decisions,
                              "--closeout-file", text)
        return closed["event_id"]

    def board(self, sprint: str) -> dict:
        """``sprint``, its cards and their events."""
        return json.loads(self.run("the sprint's cards and events", self.python, "-P", INSIDE, "board",
                                   self.instance, sprint))

    def keep_board(self, sprint: str, record: str = "board.json") -> str:
        """Writes the ``board`` of ``sprint`` to the records as ``record``."""
        board = self.board(sprint)
        (self.records / record).write_text(json.dumps(board, ensure_ascii=False, indent=1),
                                           encoding="utf-8")
        if not board["events"]:
            raise Failure(f"{len(board['cards'])} cards, no event")
        return f"{len(board['cards'])} cards, {len(board['events'])} events"

    def stop(self) -> str:
        """Ends every process and the container, whatever part of the stand came up."""
        for process in reversed(self.processes):
            process.terminate()
            try:
                process.wait(timeout=15)
            except subprocess.TimeoutExpired:
                process.kill()
                process.wait()
        # Its exit status does not tell a container that never started from one that stays.
        self.execute("the container's removal", "docker", "rm", "--force", "--volumes", self.container)
        left = self.run("the containers left", "docker", "ps", "--all", "--quiet", "--filter",
                        f"name={self.container}")
        if left:
            raise Failure(f"the container {self.container} is still there")
        return f"{len(self.processes)} processes and the container ended"


@contextlib.contextmanager
def stand(checkout: Path, work: Path, artifact: Path, checks: up.Checks) -> Iterator[Stand | None]:
    """A started ``Stand``, None when it did not start. At the end it is stopped and its records are
    published to ``artifact``, on every outcome."""
    made = Stand(checkout, work)

    def started() -> str:
        made.start()
        return f"ummanu {read_pin(PIN)} at {made.url}"

    def unchanged() -> str:
        changed = made.run("the checkout's state", "git", "-C", made.checkout, "status", "--porcelain",
                           "--ignored")
        if changed:
            raise Failure(made.tail(changed))
        return "no file added, changed or removed"

    try:
        yield made if checks.run("the stand starts", started) else None
    finally:
        checks.run("the stand stops", made.stop)
        checks.run("the checkout of ummanu is untouched", unchanged)
        checks.run("no token or password is in the artifact",
                   lambda: publish(made.records, artifact, made.hidden))


def paseka_check(on: Stand, binary: Path, token: str, name: str) -> subprocess.CompletedProcess[str]:
    """``paseka-ummanu check`` against the stand with ``token`` in the stash of the owner ``name``."""
    home = on.work / f"paseka-{name}"
    write_stash(home / "stash", {"UMMANU_TOKEN": token})
    config = home / "paseka.toml"
    config.write_text(f'[ummanu]\nurl = "{on.url}"\n\n[stash]\ndir = "{home / "stash"}"\n', encoding="utf-8")
    return subprocess.run([binary, "check", "--config", config], capture_output=True, text=True,
                          env={"PATH": os.environ["PATH"], "HOME": str(home)}, timeout=60, check=False)


def connection_checks(on: Stand, checks: up.Checks, binary: Path) -> None:
    """Paseka's own check of the connection, with a token that works and with a revoked one."""

    def counted() -> str:
        done = paseka_check(on, binary, on.token, "live")
        line = f"ummanu answers at {on.url}: products 1, open sprints 0\n"
        if (done.returncode, done.stdout) != (0, line):
            raise Failure(f"exit {done.returncode}: {on.tail(done.stdout, done.stderr)}")
        return done.stdout.strip()

    def refused() -> str:
        client, token = on.issue_token("revoked")
        on.ummanu("po-client", "revoke", "--client", client)
        done = paseka_check(on, binary, token, "revoked")
        if done.returncode != 1 or "refused the token in UMMANU_TOKEN (401)" not in done.stderr:
            raise Failure(f"exit {done.returncode}: {on.tail(done.stdout, done.stderr)}")
        return on.tail(done.stderr)

    checks.run("paseka-ummanu check counts the board", counted)
    checks.run("paseka-ummanu check names a revoked token", refused)


def open_question(on: Stand, card: str) -> dict:
    """The entry of ``card`` among the open questions."""
    questions = on.call("open_questions")["questions"]
    for question in questions:
        if question["ref"] == card:
            return question
    raise Failure(f"{card} is not among the open questions {[q['ref'] for q in questions]}")


def sprint_scenario(on: Stand, checks: up.Checks, binary: Path) -> None:
    """One sprint: opened by the client, two questions of its observer, one of them for the owner,
    and the close. A check the later ones build on ends the scenario when it fails."""
    connection_checks(on, checks, binary)
    opened: dict[str, str] = {}

    def opens() -> str:
        on.ummanu("issue", "create", "--role", "po", "--actor", NAME, "--product", NAME, "--kind", "feature",
                  "--priority", "P2", "--title", "Take one sprint from opening to close")
        product = on.call("list_products")["products"][0]
        opened["issue"] = product["issues"][0]["ref"]
        opened["sprint"] = on.write(
            "open_sprint", goal="Show that one sprint passes", product=product["ref"],
            definition_of_done=["The client settles a question", "The owner settles a question"],
            issues=[opened["issue"]], projects=product["projects"])["ref"]
        listed = [s["ref"] for s in on.call("list_sprints", status="open")["sprints"]]
        if listed != [opened["sprint"]]:
            raise Failure(f"open_sprint answered {opened['sprint']}, list_sprints {listed}")
        return opened["sprint"]

    if not checks.run("open_sprint opens a sprint that list_sprints names", opens):
        return
    sprint = opened["sprint"]
    try:
        if settle_questions(on, checks, sprint):
            close_checks(on, checks, sprint, opened["issue"])
    finally:
        checks.run("the sprint's cards and events are kept", lambda: on.keep_board(sprint))


def settle_questions(on: Stand, checks: up.Checks, sprint: str) -> bool:
    """A question the client answers and one the owner answers; whether both cards are Done."""

    def launched() -> str:
        on.tick("launches-the-observer")
        return on.bring_up_observer(sprint)

    if not checks.run("the dispatcher launches the sprint's observer", launched):
        return False
    first = ask_question(on, checks, sprint, "d1", "client")
    if not first or not settle(on, checks, first, "client"):
        return False
    second = ask_question(on, checks, sprint, "d2", "owner")
    return bool(second) and owner_answers(on, checks, second) and settle(on, checks, second, "owner")


def ask_question(on: Stand, checks: up.Checks, sprint: str, item: str, whose: str) -> str:
    """The decision card the observer cuts for ``item``, once the dispatcher claimed it; empty when
    it is not among the open questions."""
    cut: dict[str, str] = {}

    def asked() -> str:
        cut["card"] = on.cut_decision(sprint, item, f"Which colour does the {whose} want?",
                                      "Red or blue. Nothing else depends on it.")
        on.tick(f"claims-the-{whose}-question")
        if cut["card"] not in on.state()["records"]:
            raise Failure(f"the dispatcher keeps no record of {cut['card']}")
        open_question(on, cut["card"])
        return cut["card"]

    def readable() -> str:
        question = open_question(on, cut["card"])
        expect(question, QUESTION, {"kind": "decision", "sprint": sprint, "waits_for": "client",
                                    "owner_answer_recorded": False})
        return ", ".join(QUESTION)

    if not checks.run(f"the {whose}'s question is open after a tick", asked):
        return ""
    checks.run(f"the {whose}'s question has the fields ummanu_run.rs reads", readable)
    return cut["card"]


def settle(on: Stand, checks: up.Checks, card: str, whose: str) -> bool:
    """``answer_decision`` on ``card`` and the tick that closes its record."""

    def settled() -> str:
        on.write("answer_decision", ref=card, decision="Blue.", how_to_verify="Read this card.")
        on.tick(f"closes-the-{whose}-question")
        if card in on.state()["records"]:
            raise Failure(f"the dispatcher still keeps a record of {card}")
        state = on.call("read_card", ref=card)["state"]
        if state != "done":
            raise Failure(f"{card} is {state}")
        return f"{card} is {state}"

    return checks.run(f"answer_decision settles the {whose}'s question", settled)


def owner_answers(on: Stand, checks: up.Checks, card: str) -> bool:
    """The handover of ``card`` and the owner's answer to it; whether the answer is on the card."""
    handed: dict[str, str] = {}
    reason = "Only the owner knows the colour: red or blue?"
    words, message = "Blue, please.", "https://chat.example.invalid/m/17"

    def hands_over() -> str:
        handed["event"] = on.write("hand_to_owner", ref=card, reason=reason)["event_id"]
        return handed["event"]

    def readable() -> str:
        read = on.call("read_card", ref=card)
        expect(read, {"title": (str,), "handover": (dict,)}, {})
        expect(read["handover"], HANDOVER, {"event_id": handed["event"], "reason": reason})
        if TIME.fullmatch(read["handover"]["since"]) is None:
            raise Failure(f"since is {read['handover']['since']!r}, no time")
        return ", ".join(HANDOVER)

    def waits() -> str:
        expect(open_question(on, card), QUESTION, {"waits_for": "owner", "owner_answer_recorded": False})
        return card

    def recorded() -> str:
        on.write("record_owner_answer", ref=card, handover_event=handed["event"], quotation=words,
                 message_ref=message)
        kept = on.call("read_card", ref=card)["owner_answer"]
        expect(kept, {"at": (str,), "relayed_by": (str,)}, {"text": words, "message_ref": message})
        return f"relayed by {kept['relayed_by']}"

    def listed_again() -> str:
        expect(open_question(on, card), QUESTION, {"waits_for": "client", "owner_answer_recorded": True})
        return card

    if not checks.run("hand_to_owner hands a question over", hands_over):
        return False
    checks.run("read_card shows the handover with the fields ummanu_owner.rs reads", readable)
    checks.run("open_questions says that the question waits for the owner", waits)
    if not checks.run("record_owner_answer puts the owner's words on the card", recorded):
        return False
    checks.run("open_questions lists the answered question again", listed_again)
    return True


def close_checks(on: Stand, checks: up.Checks, sprint: str, issue: str) -> None:
    """The observer's close of ``sprint`` and what ``read_sprint`` shows of it."""

    def closes() -> str:
        return on.close_sprint(sprint, ["d1", "d2"], [issue], "Its question is settled.",
                               "Both questions are settled. Nothing is left unfinished.\n")

    def shown() -> str:
        read = on.call("read_sprint", ref=sprint)
        expect(read, {"progress": (dict,)}, {"status": "closed"})
        expect(read["progress"], {}, {"met": 2, "total": 2})
        return "closed, 2 of 2 items met"

    if checks.run("the observer meets both items and closes the sprint", closes):
        checks.run("read_sprint shows the sprint closed", shown)


def summarize(checks: up.Checks, hidden: dict[str, str]) -> None:
    """Appends each check's line to the summary of the workflow's step, if it has one."""
    path = os.environ.get("GITHUB_STEP_SUMMARY")
    if path:
        # More backticks than a model's answer fences with.
        fence = "`" * 8
        lines = masked("\n".join(checks.lines), hidden)
        with open(path, "a", encoding="utf-8") as out:
            out.write(f"### Sprints through the real ummanu\n\n{fence}text\n{lines}\n{fence}\n")


def main(argv: list[str]) -> int:
    if argv == ["--pin"]:
        try:
            print(read_pin(PIN))
        except (OSError, ValueError) as e:
            print(f"{PIN.relative_to(ROOT)}: {e}", file=sys.stderr)
            return 1
        return 0
    real = argv[:1] == ["--real-model"]
    if real:
        argv = argv[1:]
    if len(argv) != 5:
        print(__doc__, file=sys.stderr)
        return 2
    checkout, binary, qb, work, artifact = (Path(a).resolve() for a in argv)
    # Out of the environment before a process starts that would inherit it.
    token = os.environ.pop(TOKEN_ENV, "").strip()
    if real and not token:
        print(f"{TOKEN_ENV} is empty", file=sys.stderr)
        return 2
    checks = up.Checks()
    hidden: dict[str, str] = {}
    signals = (signal.SIGINT, signal.SIGTERM, signal.SIGALRM)

    def cancelled(number: int, _: object) -> None:
        # Once: a second signal would cut the stand's teardown.
        for other in signals:
            signal.signal(other, signal.SIG_IGN)
        # No print: the signal may have come during one.
        checks.lines.append(f"FAIL  the run was ended by {signal.Signals(number).name}")
        sys.exit(1)

    for number in signals:
        signal.signal(number, cancelled)
    if real:
        signal.alarm(REAL_RUN_S)
    try:
        with stand(checkout, work, artifact, checks) as on:
            if on is not None:
                hidden = on.hidden
                if real:
                    with signed_in(on, checks, qb, token) as model:
                        if model is not None:
                            chat_scenario(on, checks, binary.parent, model)
                    signal.alarm(0)
                else:
                    sprint_scenario(on, checks, binary)
                    chat_scenario(on, checks, binary.parent, Scripted(on.work / "qb.sock"))
                    gateway_check(on, checks, binary.parent, qb)
    finally:
        summarize(checks, hidden)
    print(f"{len(checks.passed)} checks passed, {len(checks.failed)} failed", flush=True)
    return 1 if checks.failed else 0


if __name__ == "__main__":
    sys.exit(main(sys.argv[1:]))
