"""What the CI drivers share of GitHub: one REST client and the workflow annotation.

Stdlib only and no other module of ``ci/``, so a driver imports it however it is started: as
``github_api`` beside its own file or as ``ci.github_api`` from the package.
"""

from __future__ import annotations

import http.client
import json
import re
import urllib.error
import urllib.request

API = "https://api.github.com"
NEXT_LINK = re.compile(r'<([^>]+)>;\s*rel="next"')
# Workflow command escapes: the data escapes `%` and line ends, a property also `:` and `,`.
DATA = (("%", "%25"), ("\r", "%0D"), ("\n", "%0A"))
PROPERTY = (*DATA, (":", "%3A"), (",", "%2C"))


def _escape(text: str, escapes: tuple[tuple[str, str], ...]) -> str:
    for raw, escaped in escapes:
        text = text.replace(raw, escaped)
    return text


def annotate(level: str, title: str, message: str) -> None:
    """One annotation of ``level`` with ``title`` and ``message``."""
    print(f"::{level} title={_escape(title, PROPERTY)}::{_escape(message, DATA)}", flush=True)


class ApiError(Exception):
    """A failed request; ``status`` is its HTTP status, None when no answer came."""

    def __init__(self, message: str, status: int | None = None):
        super().__init__(message)
        self.status = status


class Rest:
    """The REST API for the repository ``repo``, with ``token`` when there is one."""

    def __init__(self, repo: str, token: str | None, agent: str, api: str = API,
                 timeout: float = 120):
        self.repo = repo
        self.token = token
        self.agent = agent
        self.api = api.rstrip("/")
        self.timeout = timeout

    def send(self, method: str, url: str, data: bytes | None = None,
              headers: dict[str, str] | None = None) -> tuple[bytes, str | None]:
        """The body and the ``Link`` header of one request; ``url`` is absolute or relative to the
        repository. `ApiError` on any failure."""
        if not url.startswith(("https://", "http://")):
            url = f"{self.api}/repos/{self.repo}/{url}"
        req = urllib.request.Request(url, data=data, method=method)
        req.add_header("Accept", "application/vnd.github+json")
        req.add_header("X-GitHub-Api-Version", "2022-11-28")
        req.add_header("User-Agent", self.agent)
        for key, value in (headers or {}).items():
            req.add_header(key, value)
        if self.token:
            # Unredirected: downloads redirect to signed storage URLs, which refuse a second
            # credential.
            req.add_unredirected_header("Authorization", f"Bearer {self.token}")
        try:
            with urllib.request.urlopen(req, timeout=self.timeout) as resp:
                return resp.read(), resp.headers.get("Link")
        except urllib.error.HTTPError as e:
            raise ApiError(f"{method} {url}: HTTP {e.code} {_detail(e)}".rstrip(), e.code) from e
        except (OSError, http.client.HTTPException) as e:  # the second: a body cut short
            raise ApiError(f"{method} {url}: {getattr(e, 'reason', e)}") from e

    def pages(self, path: str, key: str | None) -> list[dict]:
        """Every item of a listing, following its ``next`` links; ``key`` names the item array of
        an object page, None a page that is the array itself."""
        url: str | None = f"{path}{'&' if '?' in path else '?'}per_page=100"
        items: list[dict] = []
        while url:
            body, link = self.send("GET", url)
            try:
                page = json.loads(body)
                items += page if key is None else page[key]
            except (ValueError, KeyError, TypeError) as e:
                raise ApiError(f"GET {url}: unexpected answer") from e
            found = NEXT_LINK.search(link or "")
            url = found.group(1) if found else None
        return items


def _detail(error: urllib.error.HTTPError) -> str:
    """What GitHub says of a refused request: its ``message`` and ``errors``, or the start of
    another body."""
    try:
        text = error.read().decode("utf-8", "replace")
    except (OSError, http.client.HTTPException):
        return ""
    try:
        said = json.loads(text)
        causes = f" {json.dumps(said['errors'])}" if said.get("errors") else ""
        return (said["message"] + causes)[:300]
    except (ValueError, KeyError, TypeError, AttributeError):
        return text[:300]
