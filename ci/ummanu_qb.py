"""The real model of ``ci/ummanu_chat.py``: Claude behind qb, with qb's release binary at the pin.

``Qb`` runs qbd and the gateway on the templates of ``deploy/qb``, signed in with one token of
``claude setup-token`` as "Headless sign-in" of ``docs/install.md`` says. ``gateway_check`` proves it
without a model call: a synthetic token, and the login pointed at the fake vendor on loopback.
"""

from __future__ import annotations

import contextlib
import hashlib
import http.server
import json
import re
import secrets
import subprocess
import threading
import time
from collections.abc import Iterator
from pathlib import Path
from typing import TYPE_CHECKING

import upgrade_run as up
from answer_latency import Exited, secret
from inbox_load import Failure, stop
from ummanu_chat import Chat

if TYPE_CHECKING:
    from ummanu_run import Stand

# How long the token is taken for valid, as docs/install.md writes it.
TOKEN_LIFE_S = 31_536_000
READY_S = 30.0
# The line of qb's gateway at the end of each turn.
ENDED = re.compile(r"info: gateway: turn \S+ of \S+: (.+)")
ANSWERED = re.compile(r"(end|tool_use|max_tokens) on ")
# The engine left the turn.
LEFT = ("cancelled", "client gone")
# The errors that stay when the step is sent again. An end like `no login left` does not name the
# class that the engine gets, which may be a passing overload.
FINAL = re.compile(r"(auth|no_route|no_login_for_tag)\b")
# How often the engine sends a step again (`MAX_STEP_RETRIES` of crates/engine/src/agent.rs).
RESENDS = 3


def unanswered(log: str) -> str:
    """The line of the gateway's ``log`` that ends the scenario, empty without one: an error that stays
    when sent again, or the failed turn that follows ``RESENDS`` others without an answer between."""
    failed = 0
    for line in log.splitlines():
        if line.startswith("error: "):
            return line
        ended = ENDED.match(line)
        if ended is None or ended[1] in LEFT:
            continue
        if ANSWERED.match(ended[1]):
            failed = 0
            continue
        failed += 1
        if failed > RESENDS or FINAL.match(ended[1]):
            return line
    return ""


class Qb:
    """The ``Model`` of qb's ``binary`` on the stand ``on``, its files in the directory ``qb`` there. Its
    login has ``token`` and, with ``base_url``, another vendor than Anthropic."""

    # A turn of the real model may take three minutes.
    turn_s = 240.0

    def __init__(self, on: Stand, binary: Path, token: str, base_url: str = "") -> None:
        root = on.work / "qb"
        self.on, self.binary, self.token, self.base_url = on, binary, token, base_url
        # The gateway's sandbox opens the directory of each of its files.
        self.where = {"gateway": str(root / "config/gateway.toml"), "creds": str(root / "credentials"),
                      "usage": str(root / "usage"), "runtime": str(root / "run")}
        self.qbd_config = root / "qbd.toml"
        self.qbd_socket = root / "run/qbd.sock"
        self.socket = root / "run/qb-gateway/gateway.sock"
        self.logs = {name: root / f"{name}.log" for name in ("qbd", "qb-gateway")}
        self.processes: dict[str, subprocess.Popen] = {}

    def start(self) -> str:
        """Writes the configuration, signs the login in and starts both processes; a Failure with the
        last lines of their logs when one does not come."""
        self.configure()
        self.sign_in()
        self.serve("qbd", self.qbd_socket, "--socket", self.qbd_socket, "daemon", "--config", self.qbd_config)
        self.serve("qb-gateway", self.socket, "gateway", "--config", self.where["gateway"])
        return self.on.run("qb's version", self.binary, "--version").strip()

    def configure(self) -> None:
        creds = Path(self.where["creds"])
        for directory in (creds, Path(self.where["usage"]), Path(self.where["gateway"]).parent,
                          self.socket.parent):
            directory.mkdir(mode=0o700, parents=True)
        bearer, front = secrets.token_hex(32), secrets.token_hex(32)
        self.on.hidden |= {"the Claude token": self.token, "qb's bearer": bearer,
                           "the token of qb's HTTP front": front}
        secret(creds / "qbd-bearer", bearer)
        secret(creds / "hive-front.token", front)
        login = {"base_url": self.base_url} if self.base_url else {}
        files = up.qb_files(up.qb_template, self.where, login, hashlib.sha256(bearer.encode()).hexdigest())
        system = 'qbd_socket = "/run/qb/qb.sock"'
        gateway = files[self.where["gateway"]]
        if system not in gateway:
            raise Failure(f"deploy/qb/gateway.toml.in has no line {system}")
        Path(self.where["gateway"]).write_text(
            gateway.replace(system, f'qbd_socket = "{self.qbd_socket}"'), encoding="utf-8")
        self.qbd_config.write_text(files[up.QBD_TOML], encoding="utf-8")

    def sign_in(self) -> None:
        """Imports the token from a file of Claude Code's credential format, which does not stay."""
        source = self.on.work / "qb/claude-token.json"
        expires = int((time.time() + TOKEN_LIFE_S) * 1000)
        secret(source, json.dumps({"claudeAiOauth": {"accessToken": self.token, "expiresAt": expires}}))
        try:
            self.on.run("qb login import", self.binary, "login", "import", "--config", self.where["gateway"],
                        "--from", "claude-code", "--source", source, up.QB_LOGIN)
        finally:
            source.unlink()

    def serve(self, name: str, listens: Path, *args: str | Path) -> None:
        """Starts the process ``name`` and waits until it answers on the socket ``listens``."""
        self.processes[name] = self.on.spawn(self.logs[name], self.binary, *args)

        def answers() -> str:
            if problem := self.problem():
                raise Exited(problem)
            return self.on.run(f"{name} answers", self.binary, "--socket", listens, "health")

        try:
            up.poll(f"{name} answers", READY_S, answers)
        except (Failure, Exited) as e:
            logs = [path.read_text(encoding="utf-8", errors="replace")
                    for path in self.logs.values() if path.is_file()]
            raise Failure(f"{e}: {self.on.tail(*logs)}") from e

    def problem(self) -> str:
        for name, process in self.processes.items():
            if process.poll() is not None:
                return f"{name} ended with {process.returncode}"
        log = self.logs["qb-gateway"]
        return unanswered(log.read_text(encoding="utf-8", errors="replace")) if log.is_file() else ""

    def last_request(self) -> str:
        """The last line of the gateway's usage ledger: qb keeps no text of a request."""
        ledger = Path(self.where["usage"]) / "usage.jsonl"
        lines = ledger.read_text(encoding="utf-8").splitlines() if ledger.is_file() else []
        return lines[-1] if lines else "no request reached the vendor"

    def stop(self) -> None:
        for process in self.processes.values():
            stop(process)


@contextlib.contextmanager
def signed_in(on: Stand, checks: up.Checks, binary: Path, token: str,
              base_url: str = "") -> Iterator[Qb | None]:
    """A started ``Qb``, None when it did not start; it is stopped at the end, on every outcome."""
    model = Qb(on, binary, token, base_url)
    try:
        yield model if checks.run("qb starts with its login signed in", model.start) else None
    finally:
        model.stop()


@contextlib.contextmanager
def fake_vendor(checks: up.Checks) -> Iterator[str]:
    """The base URL of a running ``up.Vendor``, empty when it cannot listen. The sandbox of qb's
    gateway connects to port 443 only, which the host must let this account bind."""
    servers: list[http.server.ThreadingHTTPServer] = []
    url = f"http://{up.VENDOR[0]}:{up.VENDOR[1]}"

    def listens() -> str:
        servers.append(http.server.ThreadingHTTPServer(up.VENDOR, up.Vendor))
        threading.Thread(target=servers[0].serve_forever, daemon=True).start()
        return url

    try:
        yield url if checks.run("the fake vendor listens", listens) else ""
    finally:
        for server in servers:
            server.shutdown()
            server.server_close()


def gateway_check(on: Stand, checks: up.Checks, programs: Path, binary: Path) -> None:
    """One message of the owner through the engine of ``programs``, qb's ``binary`` and the fake vendor,
    which answers it and sees the synthetic token of the login."""
    token = f"synthetic-{secrets.token_hex(24)}"
    with fake_vendor(checks) as url:
        if not url:
            return
        with signed_in(on, checks, binary, token, url) as model:
            if model is None:
                return
            chat = Chat(on, programs, model, "gateway")

            def answered() -> str:
                _, answer = chat.say("Synthetic message: is the bee shed warm?")
                if up.ANSWER not in answer:
                    raise Failure(f"the bot answered: {answer}")
                if f"Bearer {token}" not in up.Vendor.authorized:
                    raise Failure(f"none of {len(up.Vendor.authorized)} calls had the synthetic token")
                return answer

            try:
                if chat.step(checks, "the engine, the inbox and the front of Paseka start on qb", chat.setup):
                    chat.step(checks, "the vendor answers the owner through qb and sees the login's token",
                              answered)
            finally:
                chat.finish(checks)
