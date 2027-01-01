"""The commit of `main` that tonight's nightly tags (`nightly.yml`, ADR-0153).

It is the newest of `main`'s last 30 commits whose CI (`ci.yml` on its push) passed and whose
`.github/workflows` are those of `main`'s head. GitHub refuses the workflow token a ref at a
commit with other workflows than `main`'s ("Resource not accessible by integration", HTTP 403),
and no `permissions:` of a workflow can allow it. So when a merge has just changed the workflows,
the older green commits are out of reach: the run waits for the CI of a commit that has the new
ones. On 2027-01-01 it did not, and there was no nightly.

Usage: `python3 -I ci/nightly_commit.py [--no-wait]`, with `GITHUB_REPOSITORY` and `GH_TOKEN`
(`actions: read`), in a checkout with the history of `main`; `main` is fetched before every look.
Prints the commit on stdout and what it skipped on stderr. Exit 1 with an error annotation on
stderr when there is none. Stdlib only.
"""

from __future__ import annotations

import argparse
import contextlib
import json
import os
import subprocess
import sys
import time
from pathlib import Path

# `-I` leaves the script's own folder out of the module path.
sys.path.insert(0, str(Path(__file__).resolve().parent))
from github_api import API, ApiError, Rest, annotate  # noqa: E402

MAIN = "refs/remotes/origin/main"
COMMITS = 30
WAIT_S = 75 * 60  # as ci/release_ci.py: the longest job of ci.yml may take 45 minutes
POLL_S = 30


class NoCommit(Exception):
    pass


def git(*args: str) -> str:
    return subprocess.run(["git", *args], check=True, stdout=subprocess.PIPE,
                          text=True).stdout.strip()


def fetch() -> None:
    git("fetch", "-q", "--no-tags", "origin", f"+refs/heads/main:{MAIN}")


def reachable(ref: str = MAIN) -> list[str]:
    """The last commits of `ref`, newest first, that have the workflows of its head."""
    commits = git("rev-list", "--first-parent", "-n", str(COMMITS), ref).split()
    trees = [git("rev-parse", f"{commit}:.github/workflows") for commit in commits]
    return [commit for commit, tree in zip(commits, trees) if tree == trees[0]]


def look(commits: list[str], state_of) -> tuple[str | None, bool]:
    """The newest green one of `commits`, and whether one may still become green. `state_of` gives
    the status and the conclusion of a commit's latest CI run, None when it has no run."""
    pending = False
    for commit in commits:
        try:
            state = state_of(commit)
        except ApiError as exc:
            # A long wait outlives a request that got no answer; a refusal (4xx) stays one.
            if exc.status is not None and exc.status < 500:
                raise
            print(f"skipped {commit}: {exc}", file=sys.stderr, flush=True)
            pending = True
            continue
        if state == ("completed", "success"):
            return commit, pending
        # GitHub lists the run of a push some seconds after it; only the head can be that new.
        pending |= commit == commits[0] if state is None else state[0] != "completed"
        said = "no run" if state is None else "/".join(map(str, state))
        print(f"skipped {commit}: CI {said}", file=sys.stderr, flush=True)
    return None, pending


def choose(state_of, wait: bool = True, update=fetch, commits_of=reachable,
           clock=time.monotonic, sleep=time.sleep) -> str:
    deadline = clock() + WAIT_S
    while True:
        update()
        commits = commits_of()
        green, pending = look(commits, state_of)
        if green:
            return green
        none = (f"none of main's last {COMMITS} commits with the workflows of its head "
                f"{commits[0]} has a green CI run of its push")
        if not pending:
            raise NoCommit(f"{none}; the workflow token cannot tag a commit with other workflows")
        if not wait:
            raise NoCommit(f"{none} yet; a run that is no dry run waits for it")
        if clock() >= deadline:
            raise NoCommit(f"{none} after {WAIT_S // 60} minutes")
        sleep(POLL_S)


def main() -> int:
    parser = argparse.ArgumentParser(description=__doc__.split("\n\n", 1)[0])
    parser.add_argument("--no-wait", action="store_true")
    args = parser.parse_args()
    gh = Rest(os.environ["GITHUB_REPOSITORY"], os.environ["GH_TOKEN"], "paseka-nightly",
              os.environ.get("GITHUB_API_URL", API), timeout=30)

    def state_of(commit: str) -> tuple[str, str | None] | None:
        body, _ = gh.send("GET", "actions/workflows/ci.yml/runs?event=push&branch=main&per_page=1"
                                 f"&head_sha={commit}")
        runs = json.loads(body)["workflow_runs"]
        return (runs[0]["status"], runs[0]["conclusion"]) if runs else None

    try:
        print(choose(state_of, wait=not args.no_wait))
    except (NoCommit, ApiError) as exc:
        with contextlib.redirect_stdout(sys.stderr):
            annotate("error", "nightly", str(exc))
        return 1
    return 0


if __name__ == "__main__":
    sys.exit(main())
