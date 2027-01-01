"""What the path-filtered workflows encoder.yml, canary.yml and ummanu.yml run starts them, and the
cache key of the converted model holds the converter's sources: `python3 -m unittest ci.test_path_filters`."""

import ast
import re
import unittest
from pathlib import Path

ROOT = Path(__file__).resolve().parent.parent
WORKFLOWS = ROOT / ".github/workflows"
# Helpers of most drivers: ci.yml runs them on every pull request.
SHARED = {"ci/annotations.py", "ci/github_api.py", "ci/inbox_load.py"}


def text(workflow: str) -> str:
    """The workflow without its comment lines."""
    lines = (WORKFLOWS / workflow).read_text(encoding="utf-8").splitlines(keepends=True)
    return "".join(x for x in lines if not x.lstrip().startswith("#"))


def files(patterns: list[str]) -> set[str]:
    """The files of the checkout under the globs of a path filter or of hashFiles."""
    globs = [f"{p}/*" if p.endswith("**") else p for p in patterns]
    return {str(p.relative_to(ROOT)) for g in globs for p in ROOT.glob(g) if p.is_file()}


def path_filters(workflow: str) -> list[list[str]]:
    blocks = re.findall(r"(?m)^    paths:\n((?:      - .*\n)+)", text(workflow))
    return [re.findall(r'- "(.+)"', block) for block in blocks]


def hashed(workflow: str) -> list[str]:
    """The files in the key of the converted model's cache."""
    [key] = re.findall(r"key: encoder-e5-\$\{\{ hashFiles\((.+)\) \}\}", text(workflow))
    return re.findall(r"'([^']+)'", key)


def with_imports(script: str, found: set[str]) -> set[str]:
    """``script`` and the modules of ci/ that it imports, theirs included, added to ``found``."""
    if script not in found and (ROOT / script).is_file():
        found.add(script)
        for node in ast.walk(ast.parse((ROOT / script).read_text(encoding="utf-8"))):
            names = [a.name for a in node.names] if isinstance(node, ast.Import) else \
                [node.module or ""] if isinstance(node, ast.ImportFrom) else []
            for name in names:
                with_imports(f"ci/{name.removeprefix('ci.')}.py", found)
    return found


class PathFilters(unittest.TestCase):
    def test_a_change_of_what_the_workflow_runs_starts_it(self):
        for workflow in ("encoder.yml", "canary.yml", "ummanu.yml"):
            needed: set[str] = set()
            for script in re.findall(r"\bci/\w+\.py\b", text(workflow).split("\njobs:\n")[1]):
                with_imports(script, needed)
            self.assertTrue(needed, workflow)
            filters = path_filters(workflow)
            self.assertTrue(filters, workflow)
            for patterns in filters:
                self.assertEqual(needed - SHARED - files(patterns), set(), workflow)

    def test_a_change_of_the_integration_or_of_its_stand_starts_the_ummanu_workflow(self):
        needed = files(["crates/engine/src/ummanu*.rs", "crates/engine/src/tools/ummanu.rs",
                        "crates/engine/src/bin/paseka-ummanu.rs", "ci/ummanu.pin",
                        "crates/core/src/plugins/core_skills/ummanu-sprints/SKILL.md",
                        "crates/core/src/prompt.rs",
                        "ci/ummanu_inside.py", ".github/workflows/ummanu.yml", "ecosystem.lock",
                        "deploy/qb/gateway.toml.in", "deploy/qb/qbd.toml.in"])
        self.assertLessEqual({"ci/ummanu.pin", "crates/engine/src/ummanu_run.rs",
                              "crates/engine/src/ummanu_owner.rs", "crates/core/src/prompt.rs",
                              "crates/core/src/plugins/core_skills/ummanu-sprints/SKILL.md",
                              "ecosystem.lock", "deploy/qb/gateway.toml.in", "deploy/qb/qbd.toml.in"},
                             needed)
        filters = path_filters("ummanu.yml")
        self.assertEqual(len(filters), 2, "pull requests and pushes")
        for patterns in filters:
            self.assertEqual(needed - files(patterns), set())

    def test_a_change_of_the_model_s_sources_starts_the_encoder_workflow(self):
        for patterns in path_filters("encoder.yml"):
            self.assertEqual(files(hashed("encoder.yml")) - files(patterns), set())

    def test_the_cache_key_holds_all_sources_of_the_converter(self):
        self.assertEqual(hashed("encoder.yml"), hashed("assurance.yml"))
        sources = files(["crates/infer/src/**", "crates/garden-embed/src/**"])
        self.assertIn("crates/infer/src/bert/convert.rs", sources)
        self.assertEqual(sources - files(hashed("encoder.yml")), set())


if __name__ == "__main__":
    unittest.main()
