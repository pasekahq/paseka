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
import os
import re
import sys
from datetime import datetime
from pathlib import Path

# `python3 -I` leaves the script's own directory out of the path.
sys.path.insert(0, str(Path(__file__).resolve().parent))
from github_api import API, ApiError, Rest, annotate  # noqa: E402

TITLE = "cache prune"
PULL_REF = re.compile(r"refs/pull/([0-9]+)/merge")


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
        annotate("error", TITLE, "needs --repo OWNER/NAME (or GITHUB_REPOSITORY) "
                                 "and a token in GH_TOKEN or GITHUB_TOKEN")
        return 2
    gh = Rest(args.repo, token, "paseka-cache-prune", os.environ.get("GITHUB_API_URL", API),
              timeout=30)

    try:
        listed = gh.pages("actions/caches?sort=created_at", "actions_caches")
        # A cache created during the listing shifts its pages: one listed twice is one cache.
        caches = list({cache["id"]: cache for cache in listed}.values())
        open_pulls: set[int] = set()
        if any(pull_number(cache["ref"]) is not None for cache in caches):
            open_pulls = {pull["number"] for pull in
                          gh.pages("pulls?state=open", None)}
        branches = {branch["name"] for branch in gh.pages("branches", None)}
    except ApiError as exc:
        annotate("error", TITLE, str(exc))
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
                gh.send("DELETE", f"actions/caches/{cache['id']}")
            except ApiError as exc:
                if exc.status != 404:  # 404: evicted or deleted since the listing
                    annotate("error", TITLE, str(exc))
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
            out.write(f"### Cache prune of {args.repo}\n\n{summary}\n\n")
            if lines:
                out.write("```\n" + "\n".join(lines) + "\n```\n")
    return 1 if failed else 0


if __name__ == "__main__":
    sys.exit(main())
