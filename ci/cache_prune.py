"""Prune of the repository's GitHub Actions caches, which share a limit of 10 GB per repository.

``python3 -I ci/cache_prune.py [--dry-run] [--repo OWNER/NAME]`` lists every cache and deletes

- all but the newest by ``created_at`` of each group of caches of one ref whose keys differ only in
  their last ``-``-separated segment (rust-cache's lockfile hash, a commit, a run id), so a ref
  keeps one generation of each cache;
- every cache of ``refs/pull/<N>/merge`` whose pull request is no longer open;
- every cache of ``refs/heads/<name>`` whose branch no longer exists (a deleted backport branch).

Stdlib only. The REST API with the token of ``GH_TOKEN`` or ``GITHUB_TOKEN`` (``actions: write``,
and ``pull-requests: read`` for the list of open pull requests) on the repository of ``--repo`` or
``GITHUB_REPOSITORY``. ``--dry-run`` lists the caches it would delete and deletes nothing. Prints
one line per cache it deletes and the totals, also to ``GITHUB_STEP_SUMMARY`` when that is set;
exits 1 when a request fails (a cache already gone at its deletion is no failure).
"""

from __future__ import annotations

import argparse
import json
import os
import re
import sys
import urllib.error
import urllib.request
from datetime import datetime

API = os.environ.get("GITHUB_API_URL", "https://api.github.com")
PULL_REF = re.compile(r"refs/pull/([0-9]+)/merge")
NEXT_LINK = re.compile(r'<([^>]+)>;\s*rel="next"')


class ApiError(RuntimeError):
    def __init__(self, message: str, status: int = 0) -> None:
        super().__init__(message)
        self.status = status


def request(method: str, url: str, token: str) -> tuple[bytes, str]:
    """The body and the `Link` header of one API request; `ApiError` on any failure."""
    req = urllib.request.Request(url, method=method, headers={
        "Accept": "application/vnd.github+json",
        "Authorization": f"Bearer {token}",
        "User-Agent": "paseka-cache-prune",
        "X-GitHub-Api-Version": "2022-11-28",
    })
    try:
        with urllib.request.urlopen(req, timeout=30) as resp:
            return resp.read(), resp.headers.get("Link", "")
    except urllib.error.HTTPError as exc:
        try:
            message = json.loads(exc.read()).get("message", "")
        except (ValueError, AttributeError, OSError):
            message = ""
        raise ApiError(f"{method} {url}: HTTP {exc.code} {message}".rstrip(), exc.code) from exc
    except (urllib.error.URLError, OSError) as exc:
        raise ApiError(f"{method} {url}: {exc}") from exc


def paginate(path: str, field: str | None, token: str) -> list[dict]:
    """Every item of a listing, following its `next` links; `field` names the item array of an
    object page, None a page that is the array itself."""
    items: list[dict] = []
    url: str | None = f"{API}{path}{'&' if '?' in path else '?'}per_page=100"
    while url:
        body, link = request("GET", url, token)
        try:
            page = json.loads(body)
            items.extend(page[field] if field else page)
        except (ValueError, KeyError, TypeError) as exc:
            raise ApiError(f"GET {url}: unexpected answer") from exc
        found = NEXT_LINK.search(link)
        url = found.group(1) if found else None
    return items


def created(cache: dict) -> tuple[datetime, int]:
    return datetime.fromisoformat(cache["created_at"].replace("Z", "+00:00")), cache["id"]


def pull_number(ref: str) -> int | None:
    found = PULL_REF.fullmatch(ref)
    return int(found.group(1)) if found else None


def plan(caches: list[dict], open_pulls: set[int], branches: set[str]) -> list[tuple[dict, str]]:
    """The caches to delete, each with its reason, oldest first."""
    doomed: list[tuple[dict, str]] = []
    groups: dict[tuple[str, str], list[dict]] = {}
    for cache in caches:
        number = pull_number(cache["ref"])
        if number is not None and number not in open_pulls:
            doomed.append((cache, f"pull request #{number} is closed"))
            continue
        if cache["ref"].startswith("refs/heads/") and cache["ref"][len("refs/heads/"):] not in branches:
            doomed.append((cache, f"branch {cache['ref'][len('refs/heads/'):]} is deleted"))
            continue
        groups.setdefault((cache["ref"], cache["key"].rsplit("-", 1)[0]), []).append(cache)
    for group in groups.values():
        group.sort(key=created)
        newest = group[-1]
        doomed.extend((cache, f"older than {newest['key']}") for cache in group[:-1])
    doomed.sort(key=lambda entry: created(entry[0]))
    return doomed


def megabytes(size: int) -> str:
    return f"{size / 1e6:,.0f} MB"


def main() -> int:
    parser = argparse.ArgumentParser(description=__doc__.split("\n\n", 1)[0])
    parser.add_argument("--repo", default=os.environ.get("GITHUB_REPOSITORY", ""))
    parser.add_argument("--dry-run", action="store_true", help="list, delete nothing")
    args = parser.parse_args()
    token = os.environ.get("GH_TOKEN") or os.environ.get("GITHUB_TOKEN") or ""
    if not re.fullmatch(r"[A-Za-z0-9_.-]+/[A-Za-z0-9_.-]+", args.repo) or not token:
        print("::error title=cache prune::needs --repo OWNER/NAME (or GITHUB_REPOSITORY) "
              "and a token in GH_TOKEN or GITHUB_TOKEN")
        return 2
    repo = args.repo

    try:
        listed = paginate(f"/repos/{repo}/actions/caches?sort=created_at", "actions_caches", token)
        # A cache created during the listing shifts its pages: one listed twice is one cache.
        caches = list({cache["id"]: cache for cache in listed}.values())
        open_pulls: set[int] = set()
        if any(pull_number(cache["ref"]) is not None for cache in caches):
            open_pulls = {pull["number"] for pull in
                          paginate(f"/repos/{repo}/pulls?state=open", None, token)}
        branches = {branch["name"] for branch in
                    paginate(f"/repos/{repo}/branches", None, token)}
    except ApiError as exc:
        print(f"::error title=cache prune::{exc}")
        return 1

    doomed = plan(caches, open_pulls, branches)
    verb = "would delete" if args.dry_run else "deleted"
    lines: list[str] = []
    failed = 0
    freed = 0
    for cache, reason in doomed:
        line = (f"{verb} {megabytes(cache['size_in_bytes']):>8}  {cache['ref']}  {cache['key']}  "
                f"created {cache['created_at']}  ({reason})")
        if not args.dry_run:
            try:
                request("DELETE", f"{API}/repos/{repo}/actions/caches/{cache['id']}", token)
            except ApiError as exc:
                if exc.status != 404:  # 404: evicted or deleted since the listing
                    print(f"::error title=cache prune::{exc}")
                    failed += 1
                    continue
        freed += cache["size_in_bytes"]
        lines.append(line)
        print(line, flush=True)

    total = sum(cache["size_in_bytes"] for cache in caches)
    summary = (f"{verb}: {len(lines)} of {len(caches)} caches, {megabytes(freed)} of "
               f"{megabytes(total)}; {len(caches) - len(lines)} caches, "
               f"{megabytes(total - freed)} left" + (f"; {failed} deletions failed" if failed else ""))
    print(summary)
    if os.environ.get("GITHUB_STEP_SUMMARY"):
        with open(os.environ["GITHUB_STEP_SUMMARY"], "a", encoding="utf-8") as out:
            out.write(f"### Cache prune of {repo}\n\n{summary}\n\n")
            if lines:
                out.write("```\n" + "\n".join(lines) + "\n```\n")
    return 1 if failed else 0


if __name__ == "__main__":
    sys.exit(main())
