"""Unit tests of ci/mutants_summary.py survivors: `python3 -m unittest ci.test_mutants_summary`.

The outcomes.json here are synthetic but have the shape cargo-mutants writes: `name` of a mutant
already carries "file:line:col: ", exactly as its missed.txt lines do.
"""

import json
import tempfile
import unittest
from pathlib import Path

from ci.mutants_summary import outcomes, survivors

A = "crates/x/src/a.rs:10:5: replace f -> u8 with 0"
B = "crates/x/src/a.rs:20:9: replace + with * in g"
C = "crates/x/src/b.rs:3:7: replace == with != in h"
D = "crates/x/src/b.rs:8:1: replace k with ()"
E = "crates/x/src/c.rs:1:1: replace m -> bool with true"
F = "crates/x/src/c.rs:2:2: replace n with ()"


def outcome(name: str, summary: str) -> dict:
    file, line, col, _ = name.split(":", 3)
    return {"scenario": {"Mutant": {"name": name, "package": "x", "file": file,
                                    "span": {"start": {"line": int(line), "column": int(col)},
                                             "end": {"line": int(line), "column": int(col) + 1}}}},
            "summary": summary}


def write_pass(root: Path, results: dict[str, str]) -> None:
    """A mutants.out of the second pass: outcomes.json (with the baseline) and missed.txt."""
    out = root / "again" / "mutants.out"
    out.mkdir(parents=True)
    doc = {"outcomes": [{"scenario": "Baseline", "summary": "Success"}]
           + [outcome(n, s) for n, s in results.items()]}
    (out / "outcomes.json").write_text(json.dumps(doc), encoding="utf-8")
    (out / "missed.txt").write_text("".join(f"{n}\n" for n, s in results.items() if s == "MissedMutant"),
                                    encoding="utf-8")


class Survivors(unittest.TestCase):
    def run_survivors(self, first: list[str], results: dict[str, str]) -> tuple[str, str]:
        with tempfile.TemporaryDirectory() as tmp:
            root = Path(tmp)
            (root / "missed.txt").write_text("".join(f"{n}\n" for n in first), encoding="utf-8")
            write_pass(root, results)
            self.assertEqual(survivors(root / "missed.txt", root / "again", root / "out"), 0)
            return ((root / "out" / "survivors.txt").read_text(encoding="utf-8"),
                    (root / "out" / "survivors.md").read_text(encoding="utf-8"))

    def test_outcome_name_is_the_name_of_missed_txt(self):
        with tempfile.TemporaryDirectory() as tmp:
            write_pass(Path(tmp), {A: "CaughtMutant"})
            self.assertEqual(outcomes(Path(tmp) / "again" / "mutants.out" / "outcomes.json"),
                             [(A, "CaughtMutant")])

    def test_caught_in_the_second_pass_is_not_untested(self):
        txt, md = self.run_survivors(
            [A, B, C, D, E],
            {A: "CaughtMutant", B: "MissedMutant", C: "CaughtMutant", D: "Timeout"})
        self.assertEqual(txt, f"{B}\n")
        self.assertIn("5 missed in the first pass, 1 still missed, 2 caught, 1 timed out or unviable, "
                      "1 not re-tested (time limit).", md)
        self.assertIn(f"## Not re-tested\n\n- `{E}`\n", md)
        for caught in (A, C, D):
            self.assertNotIn(f"`{caught}`", md)

    def test_all_caught_leaves_nothing_untested(self):
        txt, md = self.run_survivors([A, B], {A: "CaughtMutant", B: "CaughtMutant"})
        self.assertEqual(txt, "")
        self.assertIn("2 missed in the first pass, 0 still missed, 2 caught, 0 timed out or unviable, "
                      "0 not re-tested", md)
        self.assertNotIn("Not re-tested\n", md)

    def test_interrupted_second_pass_names_only_the_unreached(self):
        txt, md = self.run_survivors([A, B, E, F], {A: "CaughtMutant", B: "MissedMutant"})
        self.assertEqual(txt, f"{B}\n")
        self.assertIn("2 not re-tested (time limit)", md)
        self.assertIn(f"- `{E}`\n- `{F}`\n", md)


if __name__ == "__main__":
    unittest.main()
