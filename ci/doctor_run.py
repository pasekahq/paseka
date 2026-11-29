"""Check of ``paseka doctor`` of the static musl release build in job ``budgets``.

``python3 ci/doctor_run.py PASEKA WORKDIR`` serves the fake C1, C6 and C4G daemons of
``ci/status_run.py`` on Unix sockets under WORKDIR, a loopback fake Bot API and a fake
``systemctl`` first on ``PATH``, writes a synthetic ``paseka.toml`` naming them, and runs
``PASEKA doctor --config`` twice: all ok with exit 0, then with the fake gateway stopped (its
socket file left) and ``getMe`` answered 401, which must give exactly the ``qb`` and ``bot`` FAIL
lines and exit 1. The token must appear in no output.
"""

from __future__ import annotations

import json
import os
import socket
import subprocess
import sys
import threading
from http.server import BaseHTTPRequestHandler, ThreadingHTTPServer
from pathlib import Path

from annotations import annotate
from status_run import ANSWERS, Failure, serve

TOKEN = "123456:synthetic-doctor-token"
CHECKS = ["kernel", "systemd", "units", "sockets", "qb", "bot"]
SYSTEMCTL = """#!/bin/sh
case "$*" in
  --version) echo 'systemd 255 (255.4-1ubuntu8)'; echo '+PAM +AUDIT' ;;
  '--user list-unit-files --no-legend --no-pager')
    echo 'paseka-inbox.service enabled enabled'
    echo 'paseka-engine.service enabled enabled'
    echo 'paseka-night.service static -' ;;
  '--user is-active paseka-inbox.service paseka-engine.service') echo active; echo active ;;
  *) echo "fake systemctl: unexpected arguments: $*" >&2; exit 64 ;;
esac
"""


class BotApi(BaseHTTPRequestHandler):
    """Answers ``getMe`` of ``TOKEN`` with the bot, or 401 once ``refuse`` is set."""

    refuse = False

    def answer(self) -> None:
        length = int(self.headers.get("Content-Length") or 0)
        self.rfile.read(length)
        if self.path != f"/bot{TOKEN}/getMe":
            status, body = 404, {"ok": False, "error_code": 404, "description": "Not Found"}
        elif BotApi.refuse:
            status, body = 401, {"ok": False, "error_code": 401, "description": "Unauthorized"}
        else:
            status, body = 200, {"ok": True,
                                 "result": {"id": 7, "is_bot": True, "username": "doctor_bot"}}
        data = json.dumps(body).encode()
        self.send_response(status)
        self.send_header("Content-Type", "application/json")
        self.send_header("Content-Length", str(len(data)))
        self.end_headers()
        self.wfile.write(data)

    do_GET = answer
    do_POST = answer

    def log_message(self, *args: object) -> None:
        pass


def check_of(line: str) -> str:
    """The check a doctor line names: the word after ``ok`` or ``FAIL``."""
    words = line.split(" ", 2)
    if len(words) < 2 or words[0] not in ("ok", "FAIL") or not words[1].endswith(":"):
        raise Failure(f"not a doctor line: {line!r}")
    return words[1][:-1]


def doctor(paseka: str, config: Path, env: dict[str, str]) -> tuple[int, list[str]]:
    """The exit status and stdout lines of one ``paseka doctor``; no token in any output."""
    done = subprocess.run([paseka, "doctor", "--config", str(config)], capture_output=True,
                          text=True, check=False, timeout=120, env=env)
    for name, text in (("stdout", done.stdout), ("stderr", done.stderr)):
        if TOKEN in text or TOKEN.split(":", 1)[1] in text:
            raise Failure(f"the token is in the {name} of paseka doctor")
    if done.stderr:
        raise Failure(f"paseka doctor wrote to stderr: {done.stderr.strip()}")
    lines = done.stdout.splitlines()
    names = [check_of(line) for line in lines]
    if names != CHECKS:
        raise Failure(f"checks {names}, expected {CHECKS}: {done.stdout}")
    return done.returncode, lines


def check(paseka: str, work: Path) -> tuple[list[str], list[str]]:
    paths = {name: str(work / f"doctor-{name}.sock") for name in ANSWERS}
    bin_dir = work / "bin"
    bin_dir.mkdir()
    systemctl = bin_dir / "systemctl"
    systemctl.write_text(SYSTEMCTL, encoding="ascii")
    systemctl.chmod(0o755)
    token = work / "token"
    token.touch(mode=0o600)
    token.write_text(TOKEN + "\n", encoding="ascii")
    bot = ThreadingHTTPServer(("127.0.0.1", 0), BotApi)
    threading.Thread(target=bot.serve_forever, daemon=True).start()
    config = work / "doctor.toml"
    config.write_text(
        f'[inbox]\nsocket = "{paths["inbox"]}"\n\n'
        f'[engine]\nc6_socket = "{paths["engine"]}"\nowner_session = "doctor-session"\n\n'
        f'[qb]\nsocket = "{paths["qb"]}"\n\n'
        f'[telegram]\ntoken_file = "{token}"\n'
        f'base_url = "http://127.0.0.1:{bot.server_address[1]}/bot"\n',
        encoding="utf-8",
    )
    env = dict(os.environ, PATH=f"{bin_dir}:{os.environ.get('PATH', '/usr/bin:/bin')}")
    listeners = {}
    try:
        for name, answers in ANSWERS.items():
            listener = socket.socket(socket.AF_UNIX, socket.SOCK_STREAM)
            listeners[name] = listener
            listener.bind(paths[name])
            listener.listen(8)
            threading.Thread(target=serve, args=(listener, answers), daemon=True).start()
        code, green = doctor(paseka, config, env)
        failed = [line for line in green if not line.startswith("ok ")]
        if code != 0 or failed:
            raise Failure(f"the healthy run exited {code} with {failed}")
        if green[-1] != "ok bot: getMe @doctor_bot":
            raise Failure(f"the bot line of the healthy run is {green[-1]!r}")
        # A shutdown stops the listening; a bare close would leave a blocked accept holding it.
        stopped = listeners.pop("qb")
        stopped.shutdown(socket.SHUT_RDWR)
        stopped.close()
        BotApi.refuse = True
        code, red = doctor(paseka, config, env)
        failed = [check_of(line) for line in red if line.startswith("FAIL ")]
        if code != 1 or failed != ["qb", "bot"]:
            raise Failure(f"the run without qb and with a refused token exited {code} "
                          f"with FAIL lines of {failed}: {red}")
    finally:
        for listener in listeners.values():
            listener.close()
        bot.shutdown()
        bot.server_close()
    return green, red


def main(argv: list[str]) -> int:
    if len(argv) != 2:
        print("usage: doctor_run.py PASEKA WORKDIR", file=sys.stderr)
        return 2
    try:
        green, red = check(argv[0], Path(argv[1]))
    except (Failure, OSError, subprocess.SubprocessError) as e:
        annotate("error", "paseka doctor", str(e))
        return 1
    annotate("notice", "paseka doctor",
             "healthy, exit 0:\n" + "\n".join(green)
             + "\n\ngateway stopped and token refused, exit 1:\n" + "\n".join(red))
    return 0


if __name__ == "__main__":
    sys.exit(main(sys.argv[1:]))
