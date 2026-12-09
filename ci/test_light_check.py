"""Unit tests of ci/light_check.py: `python3 -m unittest ci.test_light_check`."""

import unittest

from ci.light_check import plan

FMT = ["fmt", "--all", "--check"]


def planned(*changed: str) -> list[list[str]]:
    return [step.argv[1:] for step in plan(list(changed), "cargo")]


def metadata(manifest: str) -> list[str]:
    return ["metadata", "--locked", "--format-version", "1", "--manifest-path", manifest]


class Plan(unittest.TestCase):
    def test_code_docs_and_other_paths_plan_only_fmt(self):
        cases = {
            "one crate": ["crates/garden/src/lib.rs"],
            "two crates": ["crates/core/src/main.rs", "crates/garden-embed/Cargo.toml"],
            "docs only": ["docs/dev/roadmap.md", "README.md"],
            "outside every member": ["contracts/index.json", "deploy/bootstrap.sh", "ci/x.py",
                                     "fuzz/src/lib.rs", "Cargo.toml"],
        }
        for name, changed in cases.items():
            with self.subTest(name):
                self.assertEqual(planned(*changed), [FMT])

    def test_root_lock_only(self):
        steps = plan(["Cargo.lock"], "cargo")
        self.assertEqual([step.argv[1:] for step in steps], [FMT, metadata("Cargo.toml")])
        self.assertTrue(steps[-1].quiet)
        self.assertFalse(steps[0].quiet)

    def test_fuzz_lock_only(self):
        for lock, manifest in (("fuzz/Cargo.lock", "fuzz/Cargo.toml"),
                               ("fuzz/replay/Cargo.lock", "fuzz/replay/Cargo.toml")):
            with self.subTest(lock):
                self.assertEqual(planned(lock), [FMT, metadata(manifest)])

    def test_both_locks(self):
        self.assertEqual(planned("fuzz/Cargo.lock", "Cargo.lock"),
                         [FMT, metadata("Cargo.toml"), metadata("fuzz/Cargo.toml")])


if __name__ == "__main__":
    unittest.main()
