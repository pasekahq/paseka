"""Check that the install command installs the newest release of each channel (ADR-0153).

``python3 ci/channel_check.py`` runs this checkout's ``deploy/bootstrap.sh`` as the README's
command runs it, read from a pipe outside a checkout in a HOME without an install, with
``--print-tag`` and then with ``--channel nightly --print-tag``. It compares the tags against the
real GitHub API. The default must name the release GitHub marks latest, or the newest release while
there is none (HTTP 404). Channel nightly must name the newest release, pre-releases included. The
script's API calls go through a loopback proxy that forwards each GET to GitHub's API with
``GH_TOKEN``, because the unauthenticated rate limit of a shared runner address answers 403. The
answers stay GitHub's own. Run by workflow ``channels.yml``; exit 0 when both tags match.
"""

from __future__ import annotations

import http.server
import json
import os
import subprocess
import sys
import tempfile
import threading
import urllib.error
import urllib.request
from pathlib import Path

ROOT = Path(__file__).resolve().parent.parent
REPO = "pasekahq/paseka"
API = "https://api.github.com"


def get(path: str) -> tuple[int, bytes]:
    """GitHub's API answer to a GET of ``path``, with ``GH_TOKEN`` when set: status and body."""
    headers = {"User-Agent": "paseka-ci", "Accept": "application/vnd.github+json"}
    if os.environ.get("GH_TOKEN"):
        headers["Authorization"] = f"Bearer {os.environ['GH_TOKEN']}"
    try:
        with urllib.request.urlopen(urllib.request.Request(API + path, headers=headers),
                                    timeout=30) as answer:
            return answer.status, answer.read()
    except urllib.error.HTTPError as e:
        return e.code, e.read()


class Proxy(http.server.BaseHTTPRequestHandler):
    """GitHub's API, each GET forwarded with the token."""

    def do_GET(self) -> None:  # noqa: N802 - the handler's name is fixed by http.server
        status, body = get(self.path)
        self.send_response(status)
        self.send_header("Content-Length", str(len(body)))
        self.end_headers()
        self.wfile.write(body)

    def log_message(self, *_: object) -> None:
        return


def print_tag(base: str, *args: str) -> str:
    """The tag the piped script prints for ``args``; a SystemExit naming its error on a failure."""
    with tempfile.TemporaryDirectory() as home, (ROOT / "deploy/bootstrap.sh").open("rb") as script:
        env = {"HOME": home, "PATH": os.environ["PATH"], "LANG": "C.UTF-8",
               "PASEKA_GITHUB_API": base}
        done = subprocess.run(["sh", "-s", "--", *args, "--print-tag"], stdin=script, cwd=home,
                              env=env, capture_output=True, check=False, timeout=120)
    if done.returncode != 0:
        raise SystemExit(f"bootstrap.sh {' '.join(args)} --print-tag: exit {done.returncode}: "
                         f"{done.stderr.decode(errors='replace').strip()}")
    return done.stdout.decode().strip()


def main() -> int:
    status, body = get(f"/repos/{REPO}/releases?per_page=1")
    listed = json.loads(body) if status == 200 else None
    if not isinstance(listed, list) or not listed:
        print(f"::error title=channels::cannot list the releases of {REPO}: HTTP {status}")
        return 1
    newest = listed[0]["tag_name"]
    status, body = get(f"/repos/{REPO}/releases/latest")
    if status == 200:
        stable, note = json.loads(body)["tag_name"], "the release GitHub marks latest"
    elif status == 404:
        stable, note = newest, "the newest release: there is no stable release yet"
    else:
        print(f"::error title=channels::cannot read the latest release of {REPO}: HTTP {status}")
        return 1
    server = http.server.ThreadingHTTPServer(("127.0.0.1", 0), Proxy)
    threading.Thread(target=server.serve_forever, daemon=True).start()
    base = f"http://127.0.0.1:{server.server_port}"
    try:
        said = print_tag(base)
        nightly = print_tag(base, "--channel", "nightly")
    except SystemExit as e:
        print(f"::error title=channels::{e}")
        return 1
    finally:
        server.shutdown()
    failed = False
    if said != stable:
        print(f"::error title=channels::bootstrap.sh installs {said} by default, not {stable}, {note}")
        failed = True
    if nightly != newest:
        print(f"::error title=channels::bootstrap.sh --channel nightly installs {nightly}, not "
              f"{newest}, the newest release")
        failed = True
    if not failed:
        print(f"default: {stable}, {note}; --channel nightly: {newest}")
    return 1 if failed else 0


if __name__ == "__main__":
    sys.exit(main())
