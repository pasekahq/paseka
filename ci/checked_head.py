"""Whether a pull request into a release branch was checked already by the push of its head.

The pull request of `main` into `release/0.M` (the cut, RELEASING.md) has `main`'s commit as its
head, whose workflow ran on the push to `main`; running it again on the pull request checks the
same tree twice. A workflow calls this before its jobs and skips them when it prints
`checked=true`, which needs all of:

- the event is `pull_request` and its base branch is `release/*`;
- the pull request's merge commit (the checkout, `HEAD`) has the head commit's tree, so the
  merge changes nothing the earlier run did not see;
- a run of the same workflow file on the head commit, of a push or a manual run, succeeded.

Anything else, including any error of git or of the API, is `checked=false`: a full run, never a
skipped check. A backport (a new commit made by `git cherry-pick`) has no such run and runs in
full. Stdlib only. Usage: `python3 -I ci/checked_head.py <workflow file name>`, with the
environment of a workflow step plus `BASE_REF`, `HEAD_SHA` and `GH_TOKEN`. Writes
`checked=true|false` to `GITHUB_OUTPUT` and a line to `GITHUB_STEP_SUMMARY`.
"""

from __future__ import annotations

import json
import os
import re
import subprocess
import sys
import urllib.parse
import urllib.request

# The events whose successful run on a commit checks it as a push to main does.
CHECKING_EVENTS = ("push", "workflow_dispatch")
SHA = re.compile(r"[0-9a-f]{40}|[0-9a-f]{64}")


def tree(rev: str) -> str:
    return subprocess.run(
        ["git", "rev-parse", "--verify", "--quiet", f"{rev}^{{tree}}"],
        capture_output=True,
        check=True,
        text=True,
    ).stdout.strip()


def runs(api: str, repo: str, workflow: str, sha: str, token: str) -> list[dict]:
    """The successful runs of `workflow` on `sha`, newest first (one page of 100)."""
    query = urllib.parse.urlencode({"head_sha": sha, "status": "success", "per_page": 100})
    url = f"{api}/repos/{repo}/actions/workflows/{urllib.parse.quote(workflow)}/runs?{query}"
    request = urllib.request.Request(
        url,
        headers={
            "Accept": "application/vnd.github+json",
            "Authorization": f"Bearer {token}",
            "X-GitHub-Api-Version": "2022-11-28",
        },
    )
    with urllib.request.urlopen(request, timeout=30) as response:
        return json.load(response).get("workflow_runs", [])


def decide(event: str, base_ref: str, head_sha: str, workflow: str, tree_of, runs_of) -> dict:
    """The verdict: `checked` true only when every condition of the module docs holds."""
    verdict = {"checked": False, "run": None}
    if event != "pull_request" or not base_ref.startswith("release/"):
        verdict["reason"] = f"{event or 'unknown event'} into {base_ref or 'no base'}: full run"
        return verdict
    if not SHA.fullmatch(head_sha) or not workflow:
        verdict["reason"] = "no exact head SHA or workflow: full run"
        return verdict
    merged, head = tree_of("HEAD"), tree_of(head_sha)
    if not merged or merged != head:
        verdict["reason"] = "the merge into the release branch changes the head's tree: full run"
        return verdict
    for run in runs_of(workflow, head_sha):
        if (
            run.get("head_sha") == head_sha
            and run.get("event") in CHECKING_EVENTS
            and run.get("conclusion") == "success"
        ):
            verdict["checked"] = True
            verdict["run"] = run.get("html_url") or run.get("id")
            verdict["reason"] = f"{workflow} passed on {head_sha} ({run.get('event')}): skipped"
            return verdict
    verdict["reason"] = f"no successful push or manual run of {workflow} on {head_sha}: full run"
    return verdict


def main(argv: list[str]) -> int:
    env = os.environ
    workflow = argv[1] if len(argv) > 1 else ""
    try:
        verdict = decide(
            env.get("GITHUB_EVENT_NAME", ""),
            env.get("BASE_REF", ""),
            env.get("HEAD_SHA", ""),
            workflow,
            tree,
            lambda wf, sha: runs(
                env.get("GITHUB_API_URL", "https://api.github.com"),
                env.get("GITHUB_REPOSITORY", ""),
                wf,
                sha,
                env.get("GH_TOKEN", ""),
            ),
        )
    except Exception as exc:  # any surprise is a full run, never a skipped check
        verdict = {"checked": False, "reason": f"full run: {type(exc).__name__}: {exc}"}
    value = "true" if verdict["checked"] else "false"
    print(f"checked={value}: {verdict['reason']}")
    for name, text in (
        ("GITHUB_OUTPUT", f"checked={value}\n"),
        ("GITHUB_STEP_SUMMARY", f"- Checked head: {value}, {verdict['reason']}\n"),
    ):
        if env.get(name):
            with open(env[name], "a", encoding="utf-8") as f:
                f.write(text)
    return 0


if __name__ == "__main__":
    sys.exit(main(sys.argv))
