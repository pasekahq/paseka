"""Whether CI (`ci.yml`) passed on the tree of a release branch's head or of its tag (issue #1262).

Two backports into `release/0.M` are each tested alone, so the branch after the second merge can
hold a tree no run saw. `release-gate.yml` asks this before it tags a candidate, `release.yml`
before it publishes a release of the branch.

What counts is a successful run of `ci.yml` of a push or a manual run, which run every job, on the
commit itself or on a parent with the same tree: the merge of the cut has the tree of `main`'s
commit, which passed on its push. A pull request's run never counts, since it may skip jobs
(`ci/ci_selection.py`, `ci/checked_head.py`) and is listed under its head, not the merge it tests.

With `--start BRANCH` a run in progress is waited for, and one is started at the branch by
`workflow_dispatch` when none passed. The branch's push does not start `ci.yml` itself: zizmor
takes a trigger on a release branch for publishing, and each cached step of the workflow would be
a finding (cache-poisoning). Without `--start` the answer is the one of now.

Usage: `python3 -I ci/release_ci.py COMMIT [--start BRANCH]`, with `GITHUB_REPOSITORY` and
`GH_TOKEN` (`actions: read`, with `--start` `actions: write`), in a checkout that has the commit's
parents. Exit 0 when CI passed, 1 when it did not. Stdlib only.
"""

from __future__ import annotations

import argparse
import json
import os
import subprocess
import sys
import time
from pathlib import Path

# `-I` leaves the script's own folder out of the module path.
sys.path.insert(0, str(Path(__file__).resolve().parent))
from github_api import API, ApiError, Rest, annotate  # noqa: E402

TITLE = "release CI"
WORKFLOW = "actions/workflows/ci.yml"
FULL_EVENTS = ("push", "workflow_dispatch")
WAIT_S = 75 * 60  # the longest job of ci.yml may take 45 minutes, after two short ones
POLL_S = 30


def same_tree(rev: str) -> list[str]:
    """The commit `rev` and its parents with the same tree."""

    def show(commit: str, fields: str) -> list[str]:
        return subprocess.run(["git", "show", "-s", f"--format={fields}", f"{commit}^{{commit}}"],
                              capture_output=True, check=True, text=True).stdout.split()

    commit, tree, *parents = show(rev, "%H %T %P")
    return [commit, *(parent for parent in parents if show(parent, "%T") == [tree])]


def decide(commits: list[str], runs: list[dict]) -> tuple[str, str]:
    """`passed`, `running`, `failed` or `none`, and the run that says so."""
    found = [run for run in runs
             if run["head_sha"] in commits and run["event"] in FULL_EVENTS]
    for state, those in (
        ("passed", [run for run in found if run["conclusion"] == "success"]),
        ("running", [run for run in found if run["status"] != "completed"]),
        ("failed", found),
    ):
        if those:
            return state, those[0]["html_url"]
    return "none", ""


def await_pass(commits: list[str], runs_of, start=None, clock=time.monotonic,
               sleep=time.sleep) -> tuple[bool, str]:
    """Whether CI passed on one of `commits`, and why. `start` starts a run; it is called at most
    once, and after it only a run that ends later can refuse."""
    deadline = clock() + WAIT_S
    started = False
    ended: set[int] = set()
    while True:
        try:
            runs = [run for sha in commits for run in runs_of(sha)]
            state, url = decide(commits, [run for run in runs if run["id"] not in ended])
        except ApiError as exc:
            # A long wait outlives a request that got no answer; a refusal (4xx) stays one.
            if start is None or (exc.status is not None and exc.status < 500):
                raise
            state, url = "running", str(exc)
        if state == "passed":
            return True, f"CI passed on the tree of {commits[0]}: {url}"
        if start is None or (started and state == "failed"):
            said = {"none": "no full CI run", "running": f"CI still runs ({url})",
                    "failed": f"CI did not pass ({url})"}[state]
            return False, f"{said} on the tree of {commits[0]}"
        if state != "running" and not started:
            ended = {run["id"] for run in runs}
            start()
            started = True
        elif clock() >= deadline:
            return False, f"no CI run ended in {WAIT_S // 60} minutes on the tree of {commits[0]}"
        sleep(POLL_S)


def main() -> int:
    parser = argparse.ArgumentParser(description=__doc__.split("\n\n", 1)[0])
    parser.add_argument("commit")
    parser.add_argument("--start", metavar="BRANCH")
    args = parser.parse_args()
    gh = Rest(os.environ["GITHUB_REPOSITORY"], os.environ["GH_TOKEN"], "paseka-release-ci",
              os.environ.get("GITHUB_API_URL", API), timeout=30)

    def start() -> None:
        print(f"starting ci.yml at {args.start}", flush=True)
        gh.send("POST", f"{WORKFLOW}/dispatches", json.dumps({"ref": args.start}).encode())

    try:
        passed, text = await_pass(
            same_tree(args.commit),
            lambda sha: gh.pages(f"{WORKFLOW}/runs?head_sha={sha}", "workflow_runs"),
            start if args.start else None,
        )
    except ApiError as exc:
        passed, text = False, str(exc)
    if passed:
        print(text)
    else:
        annotate("error", TITLE, f"{text}; let ci.yml pass at this commit, then re-run this job")
    if os.environ.get("GITHUB_STEP_SUMMARY"):
        with open(os.environ["GITHUB_STEP_SUMMARY"], "a", encoding="utf-8") as out:
            out.write(f"{text}\n")
    return 0 if passed else 1


if __name__ == "__main__":
    sys.exit(main())
