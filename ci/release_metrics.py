"""The eval metrics of a published release: its table in the notes, its files as assets (ADR-0125,
ADR-0180).

``python3 -m ci.release_metrics --repo OWNER/NAME --tag TAG --commit SHA --evals DIR --work DIR
[--dry-run]``, with the token in ``GH_TOKEN``; job ``metrics`` of ``release.yml`` runs it after
``publish``. ``DIR`` of ``--evals`` is the paseka-evals checkout at ``ci/paseka-evals.pin``; its
runner gets no token. docs/dev/release.md ("Provenance and the eval metrics") says which release,
reports and records are taken. Writes:

- the asset ``paseka-evals-release-metrics.json`` and the table in the notes, which replaces the
  table of an earlier attempt;
- the asset ``paseka-metrics.jsonl``, one ``paseka-metric`` version 1.x record per line, when there
  is a record.

``--dry-run`` reads and downloads the same, then prints the notes instead of writing anything.
Exit 1 with an ``::error`` naming the failed step; the release and its notes stay as they were.
"""

from __future__ import annotations

import argparse
import hashlib
import io
import json
import os
import subprocess
import sys
import urllib.parse
import zipfile
from contextlib import contextmanager
from pathlib import Path

from ci.github_api import API, ApiError, Rest, annotate
from ci.release_cycle import parse, sort_key

ASSET = "paseka-evals-release-metrics.json"
RECORDS_ASSET = "paseka-metrics.jsonl"
# ADR-0180 section 5: the artifacts of the eval jobs of ci.yml and assurance.yml.
RECORD_ARTIFACTS = ("metrics-evals-fast", "metrics-evals-long", "metrics-evals-snapshot",
                    "metrics-night-replay")
RECORDS = "records.jsonl"
EVALS_REPO = "pasekahq/paseka-evals"
EVALS_PIN = "ci/paseka-evals.pin"
EVALS_RECORDS = "results/metrics"
FAST = ("ci.yml", "evals-fast")
LONG = ("assurance.yml", "evals-long")
REPORT = "report.json"
# Everything from the marker on is this driver's section, so a rerun replaces it.
MARKER = "<!-- paseka-evals release metrics -->"
HEADING = "## Eval metrics"
TITLE = "release metrics"


class Failed(Exception):
    def __init__(self, step: str, message: str):
        super().__init__(f"{step}: {message}")
        self.step = step


@contextmanager
def _step(name: str):
    try:
        yield
    except (ApiError, OSError, ValueError, KeyError, zipfile.BadZipFile) as e:
        raise Failed(name, str(e)) from e


class GitHub(Rest):
    """The REST calls of the driver, the one seam its tests replace."""

    def __init__(self, repo: str, token: str | None, api: str = API):
        super().__init__(repo, token, "paseka-release-metrics", api)

    def releases(self) -> list[dict]:
        return self.pages("releases", None)

    def runs(self, workflow: str, query: dict[str, str]) -> list[dict]:
        return self.pages(f"actions/workflows/{workflow}/runs?{urllib.parse.urlencode(query)}",
                          "workflow_runs")

    def artifacts(self, name: str) -> list[dict]:
        return self.pages(f"actions/artifacts?{urllib.parse.urlencode({'name': name})}",
                          "artifacts")

    def is_ancestor(self, ancestor: str, commit: str) -> bool:
        try:
            body, _ = self.send("GET", f"compare/{ancestor}...{commit}?per_page=1")
        except ApiError as e:
            if e.status == 404:  # a commit the repository does not have
                return False
            raise
        return json.loads(body)["status"] in ("ahead", "identical")

    def file(self, repo: str, path: str, ref: str) -> str | None:
        """The text of the file ``path`` of ``repo`` at ``ref``; None when it has none there."""
        url = f"{self.api}/repos/{repo}/contents/{path}?{urllib.parse.urlencode({'ref': ref})}"
        try:
            body, _ = self.send("GET", url, headers={"Accept": "application/vnd.github.raw+json"})
        except ApiError as e:
            if e.status == 404:
                return None
            raise
        return body.decode("utf-8")

    def files(self, repo: str, path: str, ref: str) -> dict[str, str]:
        """The git blob id of each file of the directory ``path`` of ``repo`` at ``ref``, by name;
        none when it has no such directory there."""
        url = f"{self.api}/repos/{repo}/contents/{path}?{urllib.parse.urlencode({'ref': ref})}"
        try:
            body, _ = self.send("GET", url)
        except ApiError as e:
            if e.status == 404:
                return {}
            raise
        return {f["name"]: f["sha"] for f in json.loads(body) if f["type"] == "file"}

    def download_asset(self, asset: dict, dest: Path) -> None:
        body, _ = self.send("GET", f"releases/assets/{asset['id']}",
                            headers={"Accept": "application/octet-stream"})
        dest.write_bytes(body)

    def download_artifact(self, artifact: dict, dest: Path) -> None:
        body, _ = self.send("GET", f"actions/artifacts/{artifact['id']}/zip")
        with zipfile.ZipFile(io.BytesIO(body)) as zf:
            zf.extractall(dest)

    def upload_asset(self, release: dict, path: Path) -> None:
        for asset in release["assets"]:
            if asset["name"] == path.name:
                self.send("DELETE", f"releases/assets/{asset['id']}")
        url = release["upload_url"].split("{", 1)[0]
        self.send("POST", f"{url}?{urllib.parse.urlencode({'name': path.name})}",
                  data=path.read_bytes(), headers={"Content-Type": "application/octet-stream"})

    def edit_notes(self, release: dict, body: str) -> None:
        self.send("PATCH", f"releases/{release['id']}", data=json.dumps({"body": body}).encode(),
                  headers={"Content-Type": "application/json"})


def previous_release(releases: list[dict], tag: str) -> dict | None:
    """The newest published release before ``tag`` in semver order; stable only for a stable tag."""
    parsed = parse(tag)
    if parsed is None:
        raise ValueError(f"{tag} is not a version tag vX.Y.Z[-PRE]")
    stable = parsed[1] is None
    earlier = [
        r for r in releases
        if not r["draft"] and (p := parse(r["tag_name"])) is not None
        and (not stable or p[1] is None) and sort_key(r["tag_name"]) < sort_key(tag)
    ]
    return max(earlier, key=lambda r: sort_key(r["tag_name"]), default=None)


def _newest_first(runs: list[dict]) -> list[dict]:
    return sorted(runs, key=lambda r: (r["created_at"], r["id"]), reverse=True)


def profile_artifact(gh, source: tuple[str, str], commit: str) -> dict | None:
    """The live artifact of the newest successful run, of any event, whose head is ``commit`` or
    an ancestor of it."""
    workflow, name = source
    live = {a["workflow_run"]["id"]: a for a in gh.artifacts(name) if not a["expired"]}
    if not live:
        return None
    for run in _newest_first(gh.runs(workflow, {"status": "success"})):
        if run["id"] not in live:
            continue
        if run["head_sha"] == commit or gh.is_ancestor(run["head_sha"], commit):
            return live[run["id"]]
    return None


def previous_run_at(previous: Path | None, profile: str) -> str | None:
    """When the run of ``profile`` in the previous release's metrics file was made, if it has one."""
    if previous is None:
        return None
    data = json.loads(previous.read_text("utf-8"))
    profiles = data.get("profiles") if isinstance(data, dict) else None
    entry = profiles.get(profile) if isinstance(profiles, dict) else None
    return entry.get("run_at") if isinstance(entry, dict) else None


def records_artifact(gh, name: str, commit: str) -> dict | None:
    """The newest live artifact ``name``, of any workflow and run, whose run's head is ``commit`` or
    an ancestor of it. The eval jobs are informational, so the run's conclusion does not count."""
    live = sorted((a for a in gh.artifacts(name) if not a["expired"]),
                  key=lambda a: (a["created_at"], a["id"]), reverse=True)
    for art in live:
        head = art["workflow_run"]["head_sha"]
        if head == commit or gh.is_ancestor(head, commit):
            return art
    return None


def _is_version_1(version) -> bool:
    """Whether a record's ``version`` is 1 or an additive 1.x, a JSON number."""
    return (isinstance(version, (int, float)) and not isinstance(version, bool)
            and 1 <= version < 2)


def parse_records(text: str) -> list[dict]:
    """The records of one JSON Lines text."""
    out = []
    for number, line in enumerate(text.splitlines(), 1):
        if not line.strip():
            continue
        try:
            record = json.loads(line)
        except ValueError as e:
            raise ValueError(f"line {number} is not JSON: {e}") from None
        if (not isinstance(record, dict) or record.get("kind") != "paseka-metric"
                or not _is_version_1(record.get("version"))):
            raise ValueError(f"line {number} is no paseka-metric version 1 record")
        out.append(record)
    return out


def _compact(record: dict) -> str:
    return json.dumps(record, ensure_ascii=False, separators=(",", ":"))


def read_records(path: Path, head: str) -> list[str]:
    """The records of one ``records.jsonl`` as compact JSON lines, ``subject.commit`` filled."""
    out = []
    for record in parse_records(path.read_text("utf-8")):
        subject = record.get("subject")
        if isinstance(subject, dict) and subject.get("commit") is None:
            subject["commit"] = head
        out.append(_compact(record))
    return out


def _known_lines(text: str) -> set[str]:
    """The JSON lines of an earlier version of a file, compact; a broken one, since corrected, is
    none."""
    out = set()
    for line in text.splitlines():
        try:
            out.add(_compact(json.loads(line)))
        except ValueError:
            continue
    return out


def _blob_id(data: bytes) -> str:
    """The git object id of a file's content."""
    return hashlib.sha1(b"blob %d\0" % len(data) + data, usedforsecurity=False).hexdigest()


def evals_records(gh, evals: Path, commit: str, previous_tag: str | None) -> list[str]:
    """The records of runs outside CI that the pinned paseka-evals checkout has and the one the
    previous release pinned has not, as compact JSON lines; prints what each file gave."""
    pin = gh.file(gh.repo, EVALS_PIN, previous_tag) if previous_tag else None
    pin = pin.strip() if pin else None
    before = gh.files(EVALS_REPO, EVALS_RECORDS, pin) if pin else {}
    measured: dict[str, bool] = {}
    out = []
    for path in sorted((evals / EVALS_RECORDS).glob("*.jsonl")):
        data = path.read_bytes()
        if before.get(path.name) == _blob_id(data):
            continue
        old: set[str] = set()
        try:
            if path.name in before:
                text = gh.file(EVALS_REPO, f"{EVALS_RECORDS}/{path.name}", pin) or ""
                old = _known_lines(text)
            records = [r for r in parse_records(data.decode("utf-8")) if _compact(r) not in old]
        except ValueError as e:
            raise ValueError(f"{EVALS_RECORDS}/{path.name}: {e}") from None
        taken = []
        for record in records:
            subject = record.get("subject")
            of = subject.get("commit") if isinstance(subject, dict) else None
            if of and of not in measured:
                measured[of] = of == commit or gh.is_ancestor(of, commit)
            if of and measured[of]:
                taken.append(_compact(record))
        left = len(records) - len(taken)
        print(f"records: {len(taken)} of {path.name} of paseka-evals"
              + (f", {left} left out: no subject.commit in this release's history" if left else ""))
        out += taken
    return out


def table_argv(evals: Path, tag: str, reports: list[Path], previous: Path | None,
               out_metrics: Path, out_md: Path) -> list[str]:
    argv = [str(evals / "paseka-evals"), "table", "--release", tag]
    for report in reports:
        argv += ["--report", str(report)]
    if previous is not None:
        argv += ["--previous", str(previous)]
    return argv + ["--out-metrics", str(out_metrics), "--out-md", str(out_md)]


def runner_env() -> dict[str, str]:
    """The environment of the paseka-evals runner: this one without the token, which may write the
    repository's contents."""
    return {k: v for k, v in os.environ.items() if k not in ("GH_TOKEN", "GITHUB_TOKEN")}


def compose_notes(old: str | None, table: str) -> str:
    """The notes with the table appended after the marker; an earlier table is replaced."""
    kept = (old or "").split(MARKER, 1)[0].rstrip()
    head = f"{kept}\n\n" if kept else ""
    return f"{head}{MARKER}\n{HEADING}\n\n{table.rstrip()}\n"


def run(gh, tag: str, commit: str, evals: Path, work: Path, dry_run: bool) -> None:
    work.mkdir(parents=True, exist_ok=True)
    with _step("previous release"):
        releases = gh.releases()
        this = next((r for r in releases if r["tag_name"] == tag and not r["draft"]), None)
        if this is None:
            raise Failed("previous release", f"no published release {tag}")
        prev = previous_release(releases, tag)
        previous = None
        asset = next((a for a in prev["assets"] if a["name"] == ASSET), None) if prev else None
        if asset is not None:
            previous = work / "previous" / ASSET
            previous.parent.mkdir(exist_ok=True)
            gh.download_asset(asset, previous)
        print(f"previous release: {prev['tag_name'] if prev else 'none'}, "
              f"metrics file: {'yes' if previous else 'no'}")
    reports, older = [], []
    for step, source in (("fast report", FAST), ("long report", LONG)):
        with _step(step):
            artifact = profile_artifact(gh, source, commit)
            if artifact is None:
                print(f"{step}: no {source[1]} artifact; the runner carries the profile")
                continue
            dest = work / source[1]
            gh.download_artifact(artifact, dest)
            if not (dest / REPORT).is_file():
                raise Failed(step, f"artifact {source[1]} of run {artifact['workflow_run']['id']} "
                                   f"holds no {REPORT}")
            profile = source[1].removeprefix("evals-")
            head = artifact["workflow_run"]["head_sha"]
            if head != commit:
                last = previous_run_at(previous, profile)
                if last is not None:
                    run_at = json.loads((dest / REPORT).read_text("utf-8"))["run_at"]
                    if run_at <= last:
                        print(f"{step}: no run since the previous release's of {last}; "
                              "the runner carries the profile")
                        continue
                older.append(f"Profile `{profile}` was measured on {artifact['created_at'][:10]} at the "
                             f"earlier commit {head[:12]}.")
            print(f"{step}: {source[1]} of run {artifact['workflow_run']['id']}")
            reports.append(dest / REPORT)
    records = []
    with _step("records"):
        for name in RECORD_ARTIFACTS:
            art = records_artifact(gh, name, commit)
            if art is None:
                print(f"records: no {name} artifact")
                continue
            dest = work / name
            gh.download_artifact(art, dest)
            run_id = art["workflow_run"]["id"]
            if not (dest / RECORDS).is_file():
                raise Failed("records", f"artifact {name} of run {run_id} holds no {RECORDS}")
            try:
                found = read_records(dest / RECORDS, art["workflow_run"]["head_sha"])
            except ValueError as e:
                raise Failed("records", f"{RECORDS} of {name} of run {run_id}: {e}") from None
            print(f"records: {len(found)} of {name} of run {run_id}")
            records += found
        done = [r for r in releases if any(a["name"] == ASSET for a in r["assets"])]
        base = previous_release(done, tag)
        records += evals_records(gh, evals, commit, base["tag_name"] if base else None)
        records = list(dict.fromkeys(records))
    out_records = work / RECORDS_ASSET
    if records:
        out_records.write_text("\n".join(records) + "\n", "utf-8")
    out_metrics, out_md = work / ASSET, work / "release-table.md"
    argv = table_argv(evals, tag, reports, previous, out_metrics, out_md)
    with _step("table"):
        done = subprocess.run(argv, env=runner_env(), capture_output=True, text=True,
                              check=False)
        sys.stdout.write(done.stdout)
        if done.returncode != 0:
            raise Failed("table", f"paseka-evals table exited {done.returncode}: "
                                  f"{done.stderr.strip()}")
        table = "\n\n".join([out_md.read_text("utf-8").rstrip(), *older])
        notes = compose_notes(this["body"], table)
    if dry_run:
        upload = f"{out_metrics}" + (f" and {out_records}" if records else "")
        print(f"dry run: would upload {upload} and set the notes of {tag} to:\n{notes}")
        return
    with _step("upload"):
        # The metrics file last: a release that has it has its records too (`evals_records`).
        if records:
            gh.upload_asset(this, out_records)
        gh.upload_asset(this, out_metrics)
    with _step("notes"):
        gh.edit_notes(this, notes)
    print(f"{tag}: table appended to the notes, {ASSET} uploaded, "
          f"{len(records)} records in {RECORDS_ASSET if records else 'no asset'}")


def main(argv: list[str], gh=None) -> int:
    parser = argparse.ArgumentParser(prog="release_metrics.py")
    parser.add_argument("--repo", required=True)
    parser.add_argument("--tag", required=True)
    parser.add_argument("--commit", required=True)
    parser.add_argument("--evals", required=True, type=Path, help="the paseka-evals checkout")
    parser.add_argument("--work", required=True, type=Path)
    parser.add_argument("--dry-run", action="store_true")
    args = parser.parse_args(argv)
    if gh is None:
        token = os.environ.get("GH_TOKEN")
        if not token and not args.dry_run:
            annotate("error", TITLE, "GH_TOKEN is not set")
            return 1
        gh = GitHub(args.repo, token, os.environ.get("GITHUB_API_URL", API))
    try:
        run(gh, args.tag, args.commit, args.evals, args.work, args.dry_run)
    except Failed as e:
        annotate("error", f"{TITLE} {e.step}", str(e))
        return 1
    return 0


if __name__ == "__main__":
    sys.exit(main(sys.argv[1:]))
