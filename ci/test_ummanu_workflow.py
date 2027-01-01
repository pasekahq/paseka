"""The rules of the job of ummanu.yml that runs the real model: `python3 -m unittest ci.test_ummanu_workflow`."""

import re
import subprocess
import sys
import textwrap
import unittest
from pathlib import Path

sys.path.insert(0, str(Path(__file__).resolve().parent))

import matrix_if_lint  # noqa: E402
import ummanu_run  # noqa: E402

WORKFLOWS = ummanu_run.ROOT / ".github/workflows"
TEXT = "".join(
    line for line in (WORKFLOWS / "ummanu.yml").read_text(
        encoding="utf-8").splitlines(keepends=True) if not line.lstrip().startswith("#"))
JOBS = {name: "\n".join(body) for name, _, body, _ in matrix_if_lint.jobs(TEXT)}
JOB = JOBS["real-model"]
STEPS = re.split(r"(?m)^      - ", JOB)[1:]
SECRET_NAME = "UMMANU_LIVE_CLAUDE_TOKEN"
SECRET = f"${{{{ secrets.{SECRET_NAME} }}}}"


def keys(block, indent):
    """The keys of ``block`` at ``indent`` with the values on their lines, without a comment."""
    return dict(re.findall(rf"(?m)^ {{{indent}}}([\w-]+):[ ]*(.*?)(?:\s+#.*)?$", block))


class RealModel(unittest.TestCase):
    def test_it_runs_only_for_a_dispatch_on_main_that_asks_for_it(self):
        self.assertEqual(
            keys(JOB, 4)["if"], "${{ github.event_name == 'workflow_dispatch' && inputs.real_model && "
                                "github.ref == 'refs/heads/main' }}")
        declared = keys(TEXT.split("      real_model:\n")[1].split("\n\n")[0], 8)
        self.assertEqual((declared["type"], declared["default"]), ("boolean", "false"))

    def test_only_this_job_names_the_environment_and_a_secret(self):
        self.assertEqual(keys(JOB, 4)["environment"], "ummanu-live")
        rest = TEXT.replace(JOB, "")
        self.assertNotEqual(rest, TEXT)
        for name in ("ummanu-live", "environment:", "CLAUDE_CODE_OAUTH_TOKEN", "secrets"):
            with self.subTest(name):
                self.assertNotIn(name, rest)

    def test_no_other_workflow_names_the_secret(self):
        named = [path.name for path in sorted(WORKFLOWS.iterdir())
                 if SECRET_NAME in path.read_text(encoding="utf-8").upper()]
        self.assertEqual(named, ["ummanu.yml"])

    def test_only_the_step_of_the_scenario_gets_the_secret(self):
        [scenario] = [step for step in STEPS if "ci/ummanu_run.py --real-model" in step]
        self.assertEqual(keys(scenario, 10)[ummanu_run.TOKEN_ENV], SECRET)
        self.assertEqual([step for step in STEPS if SECRET in step], [scenario])
        self.assertEqual(JOB.count("secrets"), 2, "the scenario's and the question whether it is there")

    def test_the_first_step_fails_without_the_secret(self):
        self.assertEqual(keys(STEPS[0], 10)["HAS_TOKEN"], f"${{{{ secrets.{SECRET_NAME} != '' }}}}")
        script = textwrap.dedent(STEPS[0].split("run: |\n")[1])
        for has, status in (("false", 1), ("true", 0)):
            with self.subTest(has):
                done = subprocess.run(["bash", "-e", "-c", script], env={"HAS_TOKEN": has},
                                      capture_output=True, check=False)
                self.assertEqual(done.returncode, status)

    def test_nothing_starts_it_again_or_cancels_it(self):
        self.assertNotIn("concurrency", keys(TEXT, 0))
        self.assertNotIn("strategy", keys(JOB, 4))
        mine = keys(JOB, 6)
        self.assertEqual(mine["cancel-in-progress"], "false")
        groups = [keys(body, 6)["group"] for body in JOBS.values()]
        self.assertEqual(groups.count(mine["group"]), 1)

    def test_the_driver_ends_before_its_step_and_the_steps_before_the_job(self):
        limits = [int(keys(step, 8).get("timeout-minutes", 0)) for step in STEPS]
        self.assertLess(ummanu_run.REAL_RUN_S, max(limits) * 60)
        self.assertLess(sum(limits), int(keys(JOB, 4)["timeout-minutes"]))
        self.assertLessEqual(int(keys(JOB, 4)["timeout-minutes"]), 45)


if __name__ == "__main__":
    unittest.main()
