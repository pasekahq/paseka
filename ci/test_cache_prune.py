"""Unit tests of ci/cache_prune.py and of the REST client it shares, ci/github_api.py:
`python3 -m unittest ci.test_cache_prune`."""

import contextlib
import http.server
import io
import json
import os
import subprocess
import sys
import threading
import unittest
from pathlib import Path

from ci.cache_prune import plan
from ci.github_api import ApiError, Rest, annotate

ROOT = Path(__file__).resolve().parent.parent


def cache(cid: int, ref: str, key: str = "rust-abc-1", created: str = "2026-01-01T00:00:00Z") -> dict:
    return {"id": cid, "ref": ref, "key": key, "created_at": created, "size_in_bytes": 1}


class PlanBranches(unittest.TestCase):
    def test_caches_of_a_deleted_branch_go_and_those_of_live_branches_stay(self):
        gone = cache(1, "refs/heads/backport/1106-to-0.1")
        live = cache(2, "refs/heads/feature/x")
        main = cache(3, "refs/heads/main")
        doomed = plan([gone, live, main], set(), {"main", "feature/x"})
        self.assertEqual([entry[0]["id"] for entry in doomed], [1])
        self.assertIn("branch backport/1106-to-0.1 is deleted", doomed[0][1])


class Api(http.server.BaseHTTPRequestHandler):
    """A synthetic API: `answers` maps "METHOD path" to status, headers and body."""

    answers: dict[str, tuple[int, dict[str, str], bytes]] = {}
    asked: list[tuple[str, str | None]] = []

    def do_GET(self) -> None:
        call = f"{self.command} {self.path}"
        self.asked.append((call, self.headers.get("Authorization")))
        status, headers, body = self.answers.get(call, (404, {}, b'{"message": "Not Found"}'))
        self.send_response(status)
        for key, value in headers.items():
            self.send_header(key, value)
        if "Content-Length" not in headers:
            self.send_header("Content-Length", str(len(body)))
        self.end_headers()
        self.wfile.write(body)

    do_DELETE = do_GET

    def log_message(self, *_args) -> None:
        pass


class Client(unittest.TestCase):
    def setUp(self):
        self.server = http.server.ThreadingHTTPServer(("127.0.0.1", 0), Api)
        threading.Thread(target=self.server.serve_forever, daemon=True).start()
        self.addCleanup(self.server.server_close)
        self.addCleanup(self.server.shutdown)
        self.url = f"http://127.0.0.1:{self.server.server_port}"
        Api.answers, Api.asked = {}, []
        self.gh = Rest("o/r", "synthetic", "paseka-test", self.url, timeout=10)

    def test_a_listing_follows_its_next_links(self):
        more = f"{self.url}/repos/o/r/branches?per_page=100&page=2"
        Api.answers = {
            "GET /repos/o/r/branches?per_page=100": (
                200, {"Link": f'<{self.url}/x>; rel="last", <{more}>; rel="next"'}, b'[{"n": 1}]'),
            "GET /repos/o/r/branches?per_page=100&page=2": (
                200, {"Link": f'<{self.url}/x>; rel="first"'}, b'[{"n": 2}]'),
            "GET /repos/o/r/actions/caches?sort=x&per_page=100": (200, {}, b'{"caches": [{"n": 3}]}'),
        }
        self.assertEqual(self.gh.pages("branches", None), [{"n": 1}, {"n": 2}])
        self.assertEqual(self.gh.pages("actions/caches?sort=x", "caches"), [{"n": 3}])
        with self.assertRaisesRegex(ApiError, "unexpected answer"):
            self.gh.pages("actions/caches?sort=x", "other")

    def test_the_token_does_not_follow_a_redirect(self):
        Api.answers = {
            "GET /repos/o/r/file": (302, {"Location": f"{self.url}/storage?signed=1"}, b""),
            "GET /storage?signed=1": (200, {}, b"content"),
        }
        self.assertEqual(self.gh.send("GET", "file")[0], b"content")
        self.assertEqual(Api.asked, [("GET /repos/o/r/file", "Bearer synthetic"),
                                     ("GET /storage?signed=1", None)])

    def test_a_refusal_carries_its_status_and_github_message(self):
        Api.answers = {"GET /repos/o/r/busy": (502, {}, b"<html>bad gateway")}
        with self.assertRaisesRegex(ApiError, r"DELETE http://\S+/repos/o/r/gone: HTTP 404 Not Found$") as e:
            self.gh.send("DELETE", "gone")
        self.assertEqual(e.exception.status, 404)
        Api.answers["GET /repos/o/r/twice"] = (422, {}, json.dumps({
            "message": "Validation Failed", "errors": [{"code": "already_exists"}]}).encode())
        with self.assertRaisesRegex(ApiError, 'HTTP 422 Validation Failed .*"already_exists"'):
            self.gh.send("GET", "twice")
        with self.assertRaisesRegex(ApiError, "HTTP 502 <html>bad gateway"):
            self.gh.send("GET", "busy")

    def test_a_body_cut_short_is_an_api_error(self):
        Api.answers = {"GET /repos/o/r/cut": (200, {"Content-Length": "100"}, b"part")}
        with self.assertRaises(ApiError) as e:
            self.gh.send("GET", "cut")
        self.assertIsNone(e.exception.status)

    def test_without_a_token_no_credential_is_sent(self):
        Api.answers = {"GET /repos/o/r/open": (200, {}, b"{}")}
        Rest("o/r", None, "paseka-test", self.url, timeout=10).send("GET", "open")
        self.assertEqual(Api.asked, [("GET /repos/o/r/open", None)])

    def test_no_answer_is_an_api_error_without_a_status(self):
        with http.server.HTTPServer(("127.0.0.1", 0), Api) as closed:
            port = closed.server_port
        with self.assertRaises(ApiError) as e:
            Rest("o/r", None, "paseka-test", f"http://127.0.0.1:{port}", timeout=10).send("GET", "x")
        self.assertIsNone(e.exception.status)

    def test_the_prune_runs_isolated_as_its_workflow_starts_it(self):
        def item(cid, created):
            return cache(cid, "refs/heads/main", f"rust-{cid}", created) | {"size_in_bytes": 5000000}

        caches = {"actions_caches": [item(1, "2026-01-01T00:00:00Z"), item(2, "2026-01-02T00:00:00Z"),
                                     item(3, "2026-01-03T00:00:00Z")]}
        Api.answers = {
            "GET /repos/o/r/actions/caches?sort=created_at&per_page=100": (
                200, {}, json.dumps(caches).encode()),
            "GET /repos/o/r/branches?per_page=100": (200, {}, b'[{"name": "main"}]'),
            "DELETE /repos/o/r/actions/caches/2": (204, {}, b""),
        }
        env = {k: v for k, v in os.environ.items() if k != "GITHUB_STEP_SUMMARY"}
        env |= {"GH_TOKEN": "synthetic", "GITHUB_API_URL": self.url}
        done = subprocess.run(
            [sys.executable, "-I", str(ROOT / "ci/cache_prune.py"), "--repo", "o/r"],
            env=env, cwd="/", capture_output=True, text=True, timeout=60, check=False)
        # Cache 1 was gone already (404), which is no failure.
        self.assertEqual((done.returncode, done.stderr), (0, ""), done.stdout)
        self.assertIn("deleted: 2 of 3 caches", done.stdout)
        self.assertEqual([call for call, _ in Api.asked if call.startswith("DELETE")],
                         [f"DELETE /repos/o/r/actions/caches/{n}" for n in (1, 2)])


class Annotation(unittest.TestCase):
    def test_the_title_and_the_message_are_escaped_each_by_its_rule(self):
        out = io.StringIO()
        with contextlib.redirect_stdout(out):
            annotate("error", "a: b, 5%", "50%\r\nnext: a, b")
        self.assertEqual(out.getvalue(),
                         "::error title=a%3A b%2C 5%25::50%25%0D%0Anext: a, b\n")


if __name__ == "__main__":
    unittest.main()
