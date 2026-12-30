"""Unit tests of ci/release_metrics.py: `python3 -m unittest ci.test_release_metrics`.

With ``PASEKA_EVALS_DIR`` naming a paseka-evals checkout at ``ci/paseka-evals.pin``, the tests of
``RealRunner`` run its ``./paseka-evals table``; without it they are skipped.
"""

import io
import json
import os
import subprocess
import sys
import tempfile
import unittest
from contextlib import redirect_stdout
from pathlib import Path
from unittest import mock

from ci.github_api import ApiError
from ci.release_metrics import (ASSET, EVALS_PIN, EVALS_RECORDS, EVALS_REPO, MARKER, RECORD_ARTIFACTS,
                                RECORDS_ASSET, GitHub, _blob_id, main)

ROOT = Path(__file__).resolve().parent.parent
SHA = "c" * 40
PARENT = "b" * 40
OTHER = "e" * 40
OLD_PIN = "d" * 40

# ------------------------------------------------------------------ fakes and builders


def release(tag, rid, assets=(), body="old notes", draft=False):
    return {
        "id": rid, "tag_name": tag, "draft": draft, "prerelease": "-" in tag, "body": body,
        "upload_url": f"https://uploads.example/releases/{rid}/assets{{?name,label}}",
        "assets": [{"id": aid, "name": name} for aid, name in assets],
    }


def run_of(rid, head, created, event="push", conclusion="success"):
    return {"id": rid, "head_sha": head, "created_at": created, "event": event,
            "conclusion": conclusion}


def artifact(aid, name, run_id, files, expired=False, head=SHA, created="2026-01-01T00:00:00Z"):
    return {"id": aid, "name": name, "expired": expired, "created_at": created,
            "workflow_run": {"id": run_id, "head_sha": head}, "files": files}


def record(metric, value, commit=None, version=1):
    """One ``paseka-metric`` record as a snapshot eval job writes it."""
    return json.dumps({"kind": "paseka-metric", "version": version, "metric": metric, "value": value,
                       "unit": "share", "n": 10, "subject": {"release": "unreleased",
                                                             "commit": commit}})


class FakeGitHub:
    """In-memory releases, runs and artifacts; records the writes."""

    repo = "o/r"

    def __init__(self, releases, runs=None, artifacts=(), ancestors=(), assets=None, fail=None,
                 texts=None):
        self._releases = releases
        self._runs = runs or {}
        self._artifacts = list(artifacts)
        self._ancestors = set(ancestors)
        self._assets = assets or {}
        self._fail = fail
        self._texts = texts or {}  # (repo, ref, path) -> text
        self.uploads = []
        self.notes = []

    def _check(self, call):
        if self._fail == call:
            raise ApiError(f"{call}: HTTP 502 bad gateway")

    def releases(self):
        self._check("releases")
        return self._releases

    def runs(self, workflow, query):
        self._check("runs")
        found = self._runs.get(workflow, [])
        if "event" in query:
            found = [r for r in found if r["event"] == query["event"]]
        if "head_sha" in query:
            found = [r for r in found if r["head_sha"] == query["head_sha"]]
        if query.get("status") == "success":
            found = [r for r in found if r["conclusion"] == "success"]
        return found

    def artifacts(self, name):
        self._check("artifacts")
        return [a for a in self._artifacts if a["name"] == name]

    def is_ancestor(self, ancestor, commit):
        self._check("is_ancestor")
        return (ancestor, commit) in self._ancestors

    def file(self, repo, path, ref):
        self._check("file")
        return self._texts.get((repo, ref, path))

    def files(self, repo, path, ref):
        self._check("files")
        return {p.removeprefix(f"{path}/"): _blob_id(text.encode())
                for (r, at, p), text in self._texts.items()
                if (r, at) == (repo, ref) and p.startswith(f"{path}/")}

    def download_asset(self, asset, dest):
        self._check("download_asset")
        dest.write_bytes(self._assets[asset["id"]])

    def download_artifact(self, art, dest):
        self._check("download_artifact")
        dest.mkdir(parents=True)
        for name, text in art["files"].items():
            (dest / name).write_text(text, "utf-8")

    def upload_asset(self, rel, path):
        self._check("upload_asset")
        self.uploads.append((rel["tag_name"], path.name, path.read_bytes()))

    def edit_notes(self, rel, body):
        self._check("edit_notes")
        self.notes.append((rel["tag_name"], body))


FAKE_RUNNER = """\
import json, pathlib, sys
args = sys.argv[1:]
pathlib.Path({log!r}).write_text(json.dumps(args))
inputs = {{"reports": [], "previous": None}}
for i, a in enumerate(args):
    if a == "--report":
        inputs["reports"].append(pathlib.Path(args[i + 1]).read_text())
    if a == "--previous":
        inputs["previous"] = pathlib.Path(args[i + 1]).read_text()
pathlib.Path({log!r} + ".inputs").write_text(json.dumps(inputs))
if {code}:
    print("paseka-evals: error: two reports of profile long", file=sys.stderr)
    sys.exit({code})
pathlib.Path(args[args.index("--out-metrics") + 1]).write_text('{{"release": "fake"}}')
pathlib.Path(args[args.index("--out-md") + 1]).write_text("Eval metrics of fake.\\n")
"""


def fake_evals(root: Path, code: int = 0) -> Path:
    """A directory whose ``paseka-evals`` logs its argv and inputs and exits ``code``."""
    evals = root / "evals"
    evals.mkdir()
    script = evals / "paseka-evals"
    script.write_text(f"#!{sys.executable}\n" + FAKE_RUNNER.format(log=str(root / "argv.json"),
                                                                    code=code))
    script.chmod(0o755)
    return evals


def drive(gh, tag, evals, work, commit=SHA, dry_run=False):
    out = io.StringIO()
    argv = ["--repo", "o/r", "--tag", tag, "--commit", commit, "--evals", str(evals),
            "--work", str(work)] + (["--dry-run"] if dry_run else [])
    with redirect_stdout(out):
        code = main(argv, gh=gh)
    return code, out.getvalue()


def runner_inputs(root: Path) -> dict:
    return json.loads((root / "argv.json.inputs").read_text())


GROUPS = ["e2e_errors", "retrieval", "preload", "gardener", "false_premise", "zero_violations",
          "speed", "tokens"]


def profile_report(profile: str, run_at: str, recall: float) -> str:
    """A ``paseka-evals-profile-report`` version 1 with one synthetic dataset."""
    metrics = {g: {"value": None, "reason": f"not produced by profile {profile}"} for g in GROUPS}
    metrics["retrieval"] = {"reason": None, "value": {"datasets": {"synthetic": {
        "mode": "hybrid", "embedder": "e5", "n": 4, "recall@3": recall, "mrr": recall,
        "per_category": {}}}}}
    metrics["speed"] = {"reason": "turn_ms: no turn ran", "value": {
        "datasets": {"synthetic": {"search_p50_ms": 5.0, "search_p95_ms": 9.0}}, "turn_ms": None}}
    return json.dumps({
        "kind": "paseka-evals-profile-report", "version": 1, "profile": profile,
        "run_at": run_at, "inputs": [], "thresholds_file": {"path": "t.toml", "sha256": "0"},
        "metrics": metrics, "thresholds": [],
    })


# ------------------------------------------------------------------ tests


class Case(unittest.TestCase):
    def setUp(self):
        tmp = tempfile.TemporaryDirectory()
        self.addCleanup(tmp.cleanup)
        self.root = Path(tmp.name)
        self.work = self.root / "work"


class PreviousRelease(Case):
    RELEASES = [
        release("v0.1.1-nightly.20261213", 7, [(70, ASSET)]),
        release("v0.1.1-rc.1", 6, [(60, ASSET)]),
        release("v0.1.0", 5, [(50, ASSET)]),
        release("v0.1.0-rc.2", 4, [(40, ASSET)]),
        release("v0.0.9", 3, [(30, ASSET)]),
        release("v0.1.1-nightly.20261211", 8, [(80, ASSET)], draft=True),
    ]
    ASSETS = {aid: f"metrics of asset {aid}".encode() for aid in (30, 40, 50, 60, 70, 80)}

    def previous_of(self, tag, releases=None):
        root = self.root / tag
        root.mkdir()
        gh = FakeGitHub(releases or self.RELEASES, assets=self.ASSETS)
        code, out = drive(gh, tag, fake_evals(root), root / "work")
        self.assertEqual(code, 0, out)
        self.argv = json.loads((root / "argv.json").read_text())
        return runner_inputs(root)["previous"]

    def test_a_stable_tag_compares_with_the_newest_earlier_stable_release(self):
        rels = self.RELEASES + [release("v0.1.1", 9)]
        self.assertEqual(self.previous_of("v0.1.1", rels), "metrics of asset 50")

    def test_a_pre_release_compares_with_the_newest_earlier_release_of_any_kind(self):
        rels = self.RELEASES + [release("v0.1.1-nightly.20261212", 9)]
        self.assertEqual(self.previous_of("v0.1.1-nightly.20261212", rels), "metrics of asset 50")
        self.assertEqual(self.previous_of("v0.1.1-rc.1"), "metrics of asset 70")

    def test_a_previous_release_without_the_asset_means_no_previous_file(self):
        rels = [release("v0.1.0", 5, [(51, "paseka-x86_64-unknown-linux-musl.tar.gz")]),
                release("v0.0.9", 3, [(30, ASSET)]), release("v0.1.1", 9)]
        self.assertIsNone(self.previous_of("v0.1.1", rels))
        self.assertNotIn("--previous", self.argv)

    def test_the_first_release_has_no_previous_file(self):
        self.assertIsNone(self.previous_of("v0.0.9", [release("v0.0.9", 3)]))

    def test_an_unpublished_tag_fails(self):
        gh = FakeGitHub(self.RELEASES, assets=self.ASSETS)
        code, out = drive(gh, "v0.3.0", fake_evals(self.root), self.work)
        self.assertEqual(code, 1)
        self.assertIn("::error title=release metrics previous release::", out)


class ProfileReports(Case):
    RELEASES = [release("v0.1.0", 5)]

    def reports_of(self, runs, artifacts, ancestors=()):
        gh = FakeGitHub(self.RELEASES, runs=runs, artifacts=artifacts, ancestors=ancestors)
        code, out = drive(gh, "v0.1.0", fake_evals(self.root), self.work)
        self.assertEqual(code, 0, out)
        return runner_inputs(self.root)["reports"]

    def test_long_is_the_newest_successful_run_of_the_commit_or_an_ancestor(self):
        runs = {"assurance.yml": [
            run_of(1, PARENT, "2026-01-01T00:00:00Z", "pull_request"),
            run_of(2, PARENT, "2026-01-02T00:00:00Z", "workflow_dispatch"),
            run_of(3, OTHER, "2026-01-03T00:00:00Z", "workflow_dispatch"),
            run_of(4, SHA, "2026-01-04T00:00:00Z", "pull_request", conclusion="failure"),
        ]}
        artifacts = [artifact(10 + n, "evals-long", n, {"report.json": f"long of run {n}"})
                     for n in (1, 2, 3, 4)]
        reports = self.reports_of(runs, artifacts, ancestors={(PARENT, SHA)})
        self.assertEqual(reports, ["long of run 2"])

    def test_long_skips_a_run_whose_artifact_expired_or_never_existed(self):
        runs = {"assurance.yml": [
            run_of(1, PARENT, "2026-01-01T00:00:00Z", "pull_request"),
            run_of(2, SHA, "2026-01-02T00:00:00Z", "workflow_dispatch"),
            run_of(3, SHA, "2026-01-03T00:00:00Z", "workflow_dispatch"),
        ]}
        artifacts = [artifact(11, "evals-long", 1, {"report.json": "long of run 1"}),
                     artifact(13, "evals-long", 3, {"report.json": "long of run 3"},
                              expired=True)]
        reports = self.reports_of(runs, artifacts, ancestors={(PARENT, SHA)})
        self.assertEqual(reports, ["long of run 1"])

    def test_fast_is_the_artifact_of_the_newest_ci_run_of_the_commit(self):
        runs = {"ci.yml": [run_of(1, SHA, "2026-01-01T00:00:00Z", "pull_request"),
                           run_of(2, OTHER, "2026-01-02T00:00:00Z"),
                           run_of(3, SHA, "2026-01-03T00:00:00Z"),
                           run_of(4, SHA, "2026-01-04T00:00:00Z", conclusion="failure")]}
        artifacts = [artifact(10 + n, "evals-fast", n, {"report.json": f"fast of run {n}"})
                     for n in (1, 2, 3, 4)]
        self.assertEqual(self.reports_of(runs, artifacts), ["fast of run 3"])

    def test_fast_of_a_release_branch_tag_comes_from_the_main_run_of_an_ancestor(self):
        # ci.yml runs on a push only to main: a tag on a release/* commit has no push run of its
        # own, so its fast report is the newest run of the commit it was cut from.
        runs = {"ci.yml": [run_of(1, OTHER, "2026-01-01T00:00:00Z"),
                           run_of(2, PARENT, "2026-01-02T00:00:00Z"),
                           run_of(3, OTHER, "2026-01-03T00:00:00Z", "pull_request")]}
        artifacts = [artifact(10 + n, "evals-fast", n, {"report.json": f"fast of run {n}"})
                     for n in (1, 2, 3)]
        reports = self.reports_of(runs, artifacts, ancestors={(PARENT, SHA)})
        self.assertEqual(reports, ["fast of run 2"])

    def test_fast_of_a_release_branch_tag_without_an_ancestor_run_is_carried(self):
        runs = {"ci.yml": [run_of(1, OTHER, "2026-01-01T00:00:00Z")]}
        artifacts = [artifact(11, "evals-fast", 1, {"report.json": "fast of another line"})]
        gh = FakeGitHub(self.RELEASES, runs=runs, artifacts=artifacts)
        code, out = drive(gh, "v0.1.0", fake_evals(self.root), self.work)
        self.assertEqual(code, 0, out)
        self.assertIn("fast report: no evals-fast artifact; the runner carries the profile", out)
        self.assertEqual(runner_inputs(self.root)["reports"], [])

    def test_both_reports_go_to_the_runner(self):
        runs = {"ci.yml": [run_of(1, SHA, "2026-01-01T00:00:00Z")],
                "assurance.yml": [run_of(2, SHA, "2026-01-01T00:00:00Z", "pull_request")]}
        artifacts = [artifact(11, "evals-fast", 1, {"report.json": "fast"}),
                     artifact(12, "evals-long", 2, {"report.json": "long"})]
        self.assertEqual(self.reports_of(runs, artifacts), ["fast", "long"])

    def test_missing_fast_and_long_are_carried_and_the_release_still_gets_its_table(self):
        runs = {"assurance.yml": [run_of(1, OTHER, "2026-01-01T00:00:00Z", "pull_request")]}
        artifacts = [artifact(11, "evals-long", 1, {"report.json": "long of another line"})]
        gh = FakeGitHub(self.RELEASES, runs=runs, artifacts=artifacts)
        code, out = drive(gh, "v0.1.0", fake_evals(self.root), self.work)
        self.assertEqual(code, 0, out)
        self.assertEqual(runner_inputs(self.root)["reports"], [])
        self.assertEqual([u[:2] for u in gh.uploads], [("v0.1.0", ASSET)])
        self.assertEqual(len(gh.notes), 1)

    def second_release(self, runs, artifacts, ancestors=()):
        """The driver's run for v0.1.1, whose previous release measured ``long`` on 2 January."""
        previous = json.dumps({"profiles": {"long": {"run_at": "2026-01-02T00:00:00Z"}}})
        gh = FakeGitHub([release("v0.1.1", 6), release("v0.1.0", 5, [(50, ASSET)])], runs=runs,
                        artifacts=artifacts, ancestors=ancestors, assets={50: previous.encode()})
        code, out = drive(gh, "v0.1.1", fake_evals(self.root), self.work)
        self.assertEqual(code, 0, out)
        return runner_inputs(self.root)["reports"], gh.notes[0][1], out

    def long_run(self, head, day):
        at = f"2026-01-{day:02}T00:00:00Z"
        report = json.dumps({"run_at": at})
        return ({"assurance.yml": [run_of(1, head, at, "workflow_dispatch")]},
                [artifact(11, "evals-long", 1, {"report.json": report}, head=head, created=at)],
                report)

    def test_a_run_the_previous_release_had_already_is_carried(self):
        runs, artifacts, _ = self.long_run(PARENT, 2)
        reports, notes, out = self.second_release(runs, artifacts, {(PARENT, SHA)})
        self.assertEqual(reports, [])
        self.assertNotIn("earlier commit", notes)
        self.assertIn("long report: no run since the previous release's of 2026-01-02T00:00:00Z",
                      out)

    def test_a_newer_run_of_an_ancestor_is_taken_and_named(self):
        runs, artifacts, report = self.long_run(PARENT, 3)
        reports, notes, _ = self.second_release(runs, artifacts, {(PARENT, SHA)})
        self.assertEqual(reports, [report])
        self.assertTrue(notes.endswith("Eval metrics of fake.\n\nProfile `long` was measured on "
                                       "2026-01-03 at the earlier commit bbbbbbbbbbbb.\n"), notes)

    def test_a_run_of_the_releases_own_commit_is_its_own_whatever_its_date(self):
        runs, artifacts, report = self.long_run(SHA, 2)
        reports, notes, _ = self.second_release(runs, artifacts)
        self.assertEqual(reports, [report])
        self.assertNotIn("earlier commit", notes)

    def test_without_a_previous_file_an_ancestors_run_is_named_with_its_date_and_commit(self):
        runs, artifacts, _ = self.long_run(PARENT, 1)
        gh = FakeGitHub(self.RELEASES, runs=runs, artifacts=artifacts, ancestors={(PARENT, SHA)})
        code, out = drive(gh, "v0.1.0", fake_evals(self.root), self.work)
        self.assertEqual(code, 0, out)
        self.assertIn("Profile `long` was measured on 2026-01-01 at the earlier commit "
                      "bbbbbbbbbbbb.", gh.notes[0][1])

    def test_an_artifact_without_its_report_fails(self):
        runs = {"ci.yml": [run_of(1, SHA, "2026-01-01T00:00:00Z")]}
        artifacts = [artifact(11, "evals-fast", 1, {"other.json": "{}"})]
        gh = FakeGitHub(self.RELEASES, runs=runs, artifacts=artifacts)
        code, out = drive(gh, "v0.1.0", fake_evals(self.root), self.work)
        self.assertEqual(code, 1)
        self.assertIn("::error title=release metrics fast report::", out)
        self.assertEqual((gh.uploads, gh.notes), ([], []))


class Notes(Case):
    def test_the_table_is_appended_and_the_old_notes_stay(self):
        old = "The static release of `v0.1.0`.\n\n## What's changed\n\n- fix things\n"
        gh = FakeGitHub([release("v0.1.0", 5, body=old)])
        code, out = drive(gh, "v0.1.0", fake_evals(self.root), self.work)
        self.assertEqual(code, 0, out)
        [(tag, body)] = gh.notes
        self.assertEqual(tag, "v0.1.0")
        self.assertTrue(body.startswith(old.rstrip() + "\n\n"))
        self.assertTrue(body.endswith(f"{MARKER}\n## Eval metrics\n\nEval metrics of fake.\n"))
        [(_, name, data)] = gh.uploads
        self.assertEqual((name, data), (ASSET, b'{"release": "fake"}'))

    def test_a_rerun_replaces_its_own_table_only(self):
        old = f"Notes.\n\n{MARKER}\n## Eval metrics\n\nan older table\n"
        gh = FakeGitHub([release("v0.1.0", 5, body=old)])
        code, out = drive(gh, "v0.1.0", fake_evals(self.root), self.work)
        self.assertEqual(code, 0, out)
        self.assertEqual(gh.notes[0][1],
                         f"Notes.\n\n{MARKER}\n## Eval metrics\n\nEval metrics of fake.\n")

    def test_a_dry_run_prints_the_notes_and_writes_nothing(self):
        gh = FakeGitHub([release("v0.1.0", 5, body="Notes.")])
        code, out = drive(gh, "v0.1.0", fake_evals(self.root), self.work, dry_run=True)
        self.assertEqual(code, 0, out)
        self.assertIn(f"Notes.\n\n{MARKER}\n## Eval metrics\n\nEval metrics of fake.\n", out)
        self.assertEqual((gh.uploads, gh.notes), ([], []))


class Records(Case):
    RELEASES = [release("v0.1.0", 5)]

    def drive_records(self, artifacts, ancestors=(), dry_run=False):
        gh = FakeGitHub(self.RELEASES, artifacts=artifacts, ancestors=ancestors)
        code, out = drive(gh, "v0.1.0", fake_evals(self.root), self.work, dry_run=dry_run)
        return gh, code, out

    def uploaded_records(self, gh):
        found = [data for _, name, data in gh.uploads if name == RECORDS_ASSET]
        return [json.loads(line) for line in found[0].decode().splitlines()] if found else None

    def test_the_records_of_both_jobs_become_one_asset(self):
        artifacts = [
            artifact(11, "metrics-evals-snapshot", 1, {"records.jsonl": record("retrieval.mrr", 0.5)
                                                       + "\n" + record("retrieval.hit@1", 0.4)
                                                       + "\n\n"}),
            artifact(12, "metrics-night-replay", 2,
                     {"records.jsonl": record("gardener.accepted_facts", 7, commit=OTHER)}),
        ]
        gh, code, out = self.drive_records(artifacts)
        self.assertEqual(code, 0, out)
        self.assertEqual([u[1] for u in gh.uploads], [RECORDS_ASSET, ASSET])
        got = self.uploaded_records(gh)
        self.assertEqual([r["metric"] for r in got],
                         ["retrieval.mrr", "retrieval.hit@1", "gardener.accepted_facts"])
        # A record without a commit gets its run's head; a record with one keeps it.
        self.assertEqual([r["subject"]["commit"] for r in got], [SHA, SHA, OTHER])
        self.assertIn("3 records in paseka-metrics.jsonl", out)

    def test_the_records_of_the_profiles_reach_the_asset(self):
        gh, code, out = self.drive_records(
            [artifact(11, "metrics-evals-fast", 1, {"records.jsonl": record("retrieval.recall@3", 0.5)}),
             artifact(12, "metrics-evals-long", 2, {"records.jsonl": record("retrieval.recall@10", 0.7)})])
        self.assertEqual(code, 0, out)
        got = self.uploaded_records(gh)
        self.assertEqual([(r["metric"], r["value"], r["subject"]["commit"]) for r in got],
                         [("retrieval.recall@3", 0.5, SHA), ("retrieval.recall@10", 0.7, SHA)])

    def test_the_workflows_upload_the_records_of_both_profiles(self):
        for workflow, name in (("ci.yml", "metrics-evals-fast"), ("assurance.yml", "metrics-evals-long")):
            with self.subTest(name=name):
                self.assertIn(name, RECORD_ARTIFACTS)
                text = (ROOT / ".github/workflows" / workflow).read_text("utf-8")
                self.assertIn(f"          name: {name}\n", text)
                self.assertIn(f"--records {name}/records.jsonl", text)

    def test_the_newest_live_artifact_of_the_commit_or_an_ancestor_is_taken(self):
        name = "metrics-evals-snapshot"
        artifacts = [
            artifact(11, name, 1, {"records.jsonl": record("retrieval.mrr", 0.1)},
                     head=PARENT, created="2026-01-01T00:00:00Z"),
            artifact(12, name, 2, {"records.jsonl": record("retrieval.mrr", 0.2)},
                     head=PARENT, created="2026-01-02T00:00:00Z"),
            artifact(13, name, 3, {"records.jsonl": record("retrieval.mrr", 0.3)},
                     head=OTHER, created="2026-01-03T00:00:00Z"),
            artifact(14, name, 4, {"records.jsonl": record("retrieval.mrr", 0.4)},
                     head=SHA, created="2026-01-04T00:00:00Z", expired=True),
        ]
        gh, code, out = self.drive_records(artifacts, ancestors={(PARENT, SHA)})
        self.assertEqual(code, 0, out)
        got = self.uploaded_records(gh)
        self.assertEqual([(r["value"], r["subject"]["commit"]) for r in got], [(0.2, PARENT)])

    def test_no_artifact_means_no_asset_and_the_table_still_goes_out(self):
        artifacts = [artifact(11, "metrics-evals-snapshot", 1,
                              {"records.jsonl": record("retrieval.mrr", 0.1)}, head=OTHER)]
        gh, code, out = self.drive_records(artifacts)
        self.assertEqual(code, 0, out)
        self.assertEqual([u[1] for u in gh.uploads], [ASSET])
        self.assertEqual(len(gh.notes), 1)
        self.assertIn("records: no metrics-night-replay artifact", out)

    def test_a_line_that_is_no_metric_record_fails_before_any_write(self):
        for text in ('{"kind": "paseka-evals-profile-report", "version": 1}', "not json"):
            with self.subTest(text=text):
                root = self.root / str(len(text))
                root.mkdir()
                gh = FakeGitHub(self.RELEASES, artifacts=[artifact(
                    11, "metrics-evals-snapshot", 1,
                    {"records.jsonl": record("retrieval.mrr", 0.1) + "\n" + text})])
                code, out = drive(gh, "v0.1.0", fake_evals(root), root / "work")
                self.assertEqual(code, 1)
                self.assertIn("::error title=release metrics records::records: records.jsonl of "
                              "metrics-evals-snapshot of run 1: line 2", out)
                self.assertEqual((gh.uploads, gh.notes), ([], []))

    def test_an_artifact_without_records_fails(self):
        gh, code, out = self.drive_records(
            [artifact(11, "metrics-night-replay", 1, {"other.json": "{}"})])
        self.assertEqual(code, 1)
        self.assertIn("artifact metrics-night-replay of run 1 holds no records.jsonl", out)

    def test_a_dry_run_names_the_records_asset_and_writes_nothing(self):
        gh, code, out = self.drive_records(
            [artifact(11, "metrics-evals-snapshot", 1,
                      {"records.jsonl": record("retrieval.mrr", 0.1)})], dry_run=True)
        self.assertEqual(code, 0, out)
        self.assertIn("paseka-metrics.jsonl and set the notes", out)
        self.assertEqual((gh.uploads, gh.notes), ([], []))


class EvalsRecords(Case):
    """The records of runs outside CI, committed to paseka-evals."""

    RELEASES = [release("v0.1.1", 6), release("v0.1.0", 5, [(50, ASSET)])]

    def drive_evals(self, now, before=None, artifacts=(), ancestors=((PARENT, SHA),), fail=None,
                    tag="v0.1.1", releases=None, more_texts=None):
        """Drives a release whose pinned paseka-evals has the files ``now``; the pin of the
        previous release v0.1.0 has ``before``, None: v0.1.0 has no pin."""
        texts = {}
        if before is not None:
            texts[("o/r", "v0.1.0", EVALS_PIN)] = f"{OLD_PIN}\n"
            for name, text in before.items():
                texts[(EVALS_REPO, OLD_PIN, f"{EVALS_RECORDS}/{name}")] = text
        texts.update(more_texts or {})
        root = Path(tempfile.mkdtemp(dir=self.root))
        evals = fake_evals(root)
        (evals / EVALS_RECORDS).mkdir(parents=True)
        for name, text in now.items():
            (evals / EVALS_RECORDS / name).write_text(text, "utf-8")
        gh = FakeGitHub(releases or self.RELEASES, artifacts=artifacts, ancestors=ancestors,
                        texts=texts, fail=fail, assets={50: b"{}"})
        code, out = drive(gh, tag, evals, root / "work")
        found = [data for _, name, data in gh.uploads if name == RECORDS_ASSET]
        got = [json.loads(line) for line in found[0].decode().splitlines()] if found else []
        return got, code, out

    def test_the_records_added_since_the_previous_releases_pin_go_out(self):
        old = record("answer.accuracy", 0.5, commit=PARENT)
        got, code, out = self.drive_evals(
            {"old.jsonl": old, "new.jsonl": record("answer.accuracy", 0.7, commit=PARENT)},
            before={"old.jsonl": old})
        self.assertEqual(code, 0, out)
        self.assertEqual([r["value"] for r in got], [0.7])
        self.assertIn("records: 1 of new.jsonl of paseka-evals\n", out)
        self.assertNotIn("old.jsonl", out)

    def test_a_changed_file_gives_its_new_records_only(self):
        kept = record("answer.accuracy", 0.5, commit=PARENT)
        got, code, out = self.drive_evals(
            {"run.jsonl": kept + "\n" + record("answer.accuracy", 0.6, commit=PARENT) + "\n"},
            before={"run.jsonl": kept + "\n"})
        self.assertEqual(code, 0, out)
        self.assertEqual([r["value"] for r in got], [0.6])

    def test_a_line_corrected_since_the_previous_pin_does_not_fail_the_release(self):
        kept = record("answer.accuracy", 0.5, commit=PARENT)
        got, code, out = self.drive_evals(
            {"run.jsonl": kept + "\n" + record("answer.accuracy", 0.6, commit=PARENT)},
            before={"run.jsonl": kept + "\n{broken"})
        self.assertEqual((code, [r["value"] for r in got]), (0, [0.6]), out)

    def test_the_records_of_a_release_whose_job_failed_go_out_with_the_next(self):
        # v0.1.1 has the new pin, which holds the file, and no metrics file: its job failed.
        text, new_pin = record("answer.accuracy", 0.7, commit=PARENT), "a" * 40
        got, code, out = self.drive_evals(
            {"run.jsonl": text}, before={}, tag="v0.1.2",
            releases=[release("v0.1.2", 7)] + self.RELEASES,
            more_texts={("o/r", "v0.1.1", EVALS_PIN): new_pin,
                        (EVALS_REPO, new_pin, f"{EVALS_RECORDS}/run.jsonl"): text})
        self.assertEqual((code, [r["value"] for r in got]), (0, [0.7]), out)

    def test_without_an_earlier_pin_every_record_of_the_history_goes_out(self):
        files = {"a.jsonl": record("answer.accuracy", 0.5, commit=PARENT),
                 "b.jsonl": record("answer.accuracy", 0.6, commit=SHA)}
        got, code, out = self.drive_evals(files)
        self.assertEqual((code, [r["value"] for r in got]), (0, [0.5, 0.6]), out)
        # The first release of all has no previous one to compare with.
        got, code, out = self.drive_evals(files, tag="v0.1.0")
        self.assertEqual((code, [r["value"] for r in got]), (0, [0.5, 0.6]), out)

    def test_a_record_of_another_history_or_of_no_commit_is_left_out(self):
        text = "\n".join([record("answer.accuracy", 0.5, commit=OTHER),
                          record("answer.accuracy", 0.6),
                          record("answer.accuracy", 0.7, commit=PARENT)])
        got, code, out = self.drive_evals({"run.jsonl": text}, before={})
        self.assertEqual(code, 0, out)
        self.assertEqual([(r["value"], r["subject"]["commit"]) for r in got], [(0.7, PARENT)])
        self.assertIn("records: 1 of run.jsonl of paseka-evals, 2 left out: no subject.commit in "
                      "this release's history", out)

    def test_records_of_version_1_x_are_taken_as_they_are_and_2_fails(self):
        got, code, out = self.drive_evals(
            {"run.jsonl": record("answer.accuracy", 0.5, commit=PARENT, version=1.1)}, before={})
        self.assertEqual((code, [r["version"] for r in got]), (0, [1.1]), out)
        for version in (2, "1.1", True):
            with self.subTest(version=version):
                got, code, out = self.drive_evals(
                    {"run.jsonl": record("answer.accuracy", 0.5, commit=PARENT) + "\n"
                     + record("answer.accuracy", 0.5, commit=PARENT, version=version)}, before={})
                self.assertEqual((code, got), (1, []))
                self.assertIn("records: results/metrics/run.jsonl: line 2 is no paseka-metric "
                              "version 1 record", out)

    def test_a_record_a_ci_job_gave_too_appears_once(self):
        same = record("retrieval.mrr", 0.5, commit=PARENT)
        got, code, out = self.drive_evals(
            {"run.jsonl": same}, before={},
            artifacts=[artifact(11, "metrics-evals-snapshot", 1, {"records.jsonl": same})])
        self.assertEqual((code, len(got)), (0, 1), out)

    def test_an_api_error_fails_the_step_and_writes_nothing(self):
        for call in ("file", "files", "is_ancestor"):
            with self.subTest(call=call):
                got, code, out = self.drive_evals(
                    {"run.jsonl": record("answer.accuracy", 0.5, commit=PARENT)}, before={},
                    fail=call)
                self.assertEqual((code, got), (1, []))
                self.assertIn(f"::error title=release metrics records::records: {call}: HTTP 502",
                              out)


class Api(unittest.TestCase):
    """What the driver makes of a 404 of the REST API."""

    def github(self, status):
        class Answers(GitHub):
            def send(self, method, url, data=None, headers=None):
                raise ApiError(f"{method} {url}: HTTP {status}", status)

        return Answers("o/r", None)

    def test_a_missing_file_directory_or_commit_is_no_error(self):
        gh = self.github(404)
        self.assertIsNone(gh.file("o/r", "ci/x.pin", "v1"))
        self.assertEqual(gh.files("o/r", "results", "v1"), {})
        self.assertFalse(gh.is_ancestor(OTHER, SHA))

    def test_a_file_and_a_directory_are_read_at_the_ref(self):
        asked = []

        class Answers(GitHub):
            def send(self, method, url, data=None, headers=None):
                asked.append((method, url, (headers or {}).get("Accept")))
                if headers:
                    return b"pin\n", None
                return json.dumps([{"name": "a.jsonl", "sha": "1", "type": "file"},
                                   {"name": "sub", "sha": "2", "type": "dir"}]).encode(), None

        gh = Answers("o/r", None)
        self.assertEqual(gh.file("o/r", "ci/x.pin", "v1"), "pin\n")
        self.assertEqual(gh.files("o/e", "results/metrics", "abc"), {"a.jsonl": "1"})
        self.assertEqual(asked, [
            ("GET", "https://api.github.com/repos/o/r/contents/ci/x.pin?ref=v1",
             "application/vnd.github.raw+json"),
            ("GET", "https://api.github.com/repos/o/e/contents/results/metrics?ref=abc", None)])

    def test_any_other_status_is(self):
        gh = self.github(403)
        for call in (lambda: gh.file("o/r", "ci/x.pin", "v1"),
                     lambda: gh.files("o/r", "results", "v1"),
                     lambda: gh.is_ancestor(OTHER, SHA)):
            with self.assertRaises(ApiError):
                call()

    def test_a_blob_id_is_gits(self):
        self.assertEqual(_blob_id(b"hello\n"), "ce013625030ba8dba906f756967f9e9ca394464a")


class RunnerEnvironment(Case):
    def test_the_runner_gets_the_environment_without_the_token(self):
        script = fake_evals(self.root) / "paseka-evals"
        seen = self.root / "env.json"
        dump = f"import json, os, pathlib\npathlib.Path({str(seen)!r}).write_text("
        script.write_text(script.read_text("utf-8") + dump + "json.dumps(dict(os.environ)))\n")
        with mock.patch.dict(os.environ, GH_TOKEN="synthetic", GITHUB_TOKEN="synthetic", OTHER="kept"):
            code, out = drive(FakeGitHub([release("v0.1.0", 5)]), "v0.1.0", script.parent,
                              self.root / "work")
        self.assertEqual(code, 0, out)
        env = json.loads(seen.read_text("utf-8"))
        self.assertEqual(env.get("OTHER"), "kept")
        self.assertFalse({"GH_TOKEN", "GITHUB_TOKEN"} & env.keys())


class Failures(Case):
    def test_a_runner_exit_2_fails_and_leaves_the_release_alone(self):
        gh = FakeGitHub([release("v0.1.0", 5)])
        code, out = drive(gh, "v0.1.0", fake_evals(self.root, code=2), self.work)
        self.assertEqual(code, 1)
        self.assertIn("::error title=release metrics table::table: paseka-evals table exited 2: "
                      "paseka-evals: error: two reports of profile long", out)
        self.assertEqual((gh.uploads, gh.notes), ([], []))

    def test_an_api_error_names_its_step(self):
        for call, step in (("releases", "previous release"), ("artifacts", "fast report"),
                           ("upload_asset", "upload"), ("edit_notes", "notes")):
            with self.subTest(call=call):
                root = self.root / call
                root.mkdir()
                gh = FakeGitHub([release("v0.1.0", 5)], fail=call)
                code, out = drive(gh, "v0.1.0", fake_evals(root), root / "work")
                self.assertEqual(code, 1)
                self.assertIn(f"::error title=release metrics {step}::{step}: {call}: HTTP 502",
                              out)
                self.assertEqual(gh.notes, [])


def _pinned_evals() -> Path | None:
    found = os.environ.get("PASEKA_EVALS_DIR")
    return Path(found) if found else None


@unittest.skipIf(_pinned_evals() is None, "PASEKA_EVALS_DIR names no paseka-evals checkout")
class RealRunner(Case):
    def setUp(self):
        super().setUp()
        self.evals = _pinned_evals()
        pin = (ROOT / "ci" / "paseka-evals.pin").read_text().strip()
        head = subprocess.run(["git", "-C", str(self.evals), "rev-parse", "HEAD"],
                              capture_output=True, text=True, check=True).stdout.strip()
        self.assertEqual(head, pin, f"{self.evals} is not at ci/paseka-evals.pin")

    def test_a_release_without_reports_carries_the_previous_long_run(self):
        runs = {"assurance.yml": [run_of(1, SHA, "2026-01-01T00:00:00Z", "pull_request")]}
        artifacts = [artifact(11, "evals-long", 1, {
            "report.json": profile_report("long", "2026-01-01T00:00:00Z", 0.75)})]
        first = FakeGitHub([release("v0.1.0", 5)], runs=runs, artifacts=artifacts)
        code, out = drive(first, "v0.1.0", self.evals, self.work / "first")
        self.assertEqual(code, 0, out)
        self.assertIn("there is no earlier release to compare with", first.notes[0][1])
        [(_, _, metrics)] = first.uploads

        second = FakeGitHub([release("v0.1.1", 6), release("v0.1.0", 5, [(50, ASSET)])],
                            assets={50: metrics})
        code, out = drive(second, "v0.1.1", self.evals, self.work / "second", commit=OTHER)
        self.assertEqual(code, 0, out)
        notes = second.notes[0][1]
        self.assertTrue(notes.startswith("old notes\n\n"))
        self.assertIn("Eval metrics of v0.1.1 compared with v0.1.0.", notes)
        self.assertIn("| retrieval | recall@3 | synthetic | long | 0.750 | 0.750 | "
                      "last run 2026-01-01 (v0.1.0) |", notes)
        carried = json.loads(second.uploads[0][2])
        self.assertEqual(carried["release"], "v0.1.1")
        self.assertEqual(carried["profiles"]["long"]["release"], "v0.1.0")

    def test_two_releases_over_one_ancestor_run_show_it_as_the_last_run_in_the_second(self):
        runs = {"assurance.yml": [run_of(1, PARENT, "2026-01-01T00:00:00Z", "pull_request")]}
        artifacts = [artifact(11, "evals-long", 1, {
            "report.json": profile_report("long", "2026-01-01T00:00:00Z", 0.75)}, head=PARENT)]
        line = {"runs": runs, "artifacts": artifacts, "ancestors": {(PARENT, SHA), (PARENT, OTHER)}}
        first = FakeGitHub([release("v0.1.0", 5)], **line)
        code, out = drive(first, "v0.1.0", self.evals, self.work / "first")
        self.assertEqual(code, 0, out)
        [(_, _, metrics)] = first.uploads

        second = FakeGitHub([release("v0.1.1", 6), release("v0.1.0", 5, [(50, ASSET)])],
                            assets={50: metrics}, **line)
        code, out = drive(second, "v0.1.1", self.evals, self.work / "second", commit=OTHER)
        self.assertEqual(code, 0, out)
        self.assertIn("| retrieval | recall@3 | synthetic | long | 0.750 | 0.750 | "
                      "last run 2026-01-01 (v0.1.0) |", second.notes[0][1])

    def test_a_malformed_previous_file_is_exit_2_and_fails(self):
        gh = FakeGitHub([release("v0.1.1", 6), release("v0.1.0", 5, [(50, ASSET)])],
                        assets={50: b'{"kind": "something else"}'})
        code, out = drive(gh, "v0.1.1", self.evals, self.work)
        self.assertEqual(code, 1)
        self.assertIn("::error title=release metrics table::table: paseka-evals table exited 2",
                      out)
        self.assertEqual((gh.uploads, gh.notes), ([], []))


if __name__ == "__main__":
    unittest.main()
