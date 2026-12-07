"""Run the repository's broad local check: fmt, clippy, tests and the architecture checks.

Stdlib only, so any Python 3.9+ interpreter can drive it: ``python3 -m ci.broad_check``.
It mirrors the ``fmt``, ``clippy``, ``test``, ``architecture`` and ``contracts`` CI jobs
(without the base-revision compatibility checks) and exits with the first failing status.
The tests run as CI job ``test`` runs them: ``cargo nextest run`` with profile ``ci`` of
``.config/nextest.toml``, then the doctests with ``cargo test --doc``, which nextest does not run;
``cargo-nextest`` must be installed (``cargo install --locked cargo-nextest``).
Extra arguments are passed to ``cargo nextest run`` (for example a test-name filter).
Set ``PASEKA_CHECK_JOBS`` to limit parallel compile jobs (default 2).

A thin driver for external harnesses; Python here is limited to stdlib CI tools.
All ecosystem code is Rust (ADR-0001).
"""

from __future__ import annotations

import os
import shutil
import subprocess
import sys
from pathlib import Path

ROOT = Path(__file__).resolve().parent.parent


def _cargo() -> str:
    found = shutil.which("cargo")
    if found:
        return found
    fallback = Path.home() / ".cargo" / "bin" / "cargo"
    if fallback.is_file() and os.access(fallback, os.X_OK):
        return str(fallback)
    raise SystemExit("broad_check: cargo not found on PATH or in ~/.cargo/bin")


def _nextest(cargo: str) -> None:
    """Stops with one line when ``cargo nextest`` is not installed beside ``cargo``."""
    done = subprocess.run([cargo, "nextest", "--version"], cwd=ROOT, capture_output=True, check=False)
    if done.returncode != 0:
        raise SystemExit("broad_check: cargo-nextest not found; install it with "
                         "`cargo install --locked cargo-nextest`")


def steps(cargo: str, jobs: str, test_args: list[str]) -> list[list[str]]:
    return [
        [cargo, "fmt", "--all", "--check"],
        [cargo, "clippy", "--workspace", "--all-targets", "--all-features", "--locked", "-j", jobs,
         "--", "-D", "warnings"],
        [cargo, "nextest", "run", "--workspace", "--all-features", "--locked", "--profile", "ci",
         "--build-jobs", jobs, *test_args],
        [cargo, "test", "--doc", "--workspace", "--all-features", "--locked", "-j", jobs],
        [cargo, "xtask", "check"],
    ]


def main(argv: list[str]) -> int:
    cargo = _cargo()
    _nextest(cargo)
    jobs = os.environ.get("PASEKA_CHECK_JOBS", "2")
    env = dict(os.environ)
    bindir = str(Path(cargo).parent)
    env["PATH"] = bindir + os.pathsep + env.get("PATH", "")
    for step in steps(cargo, jobs, argv):
        print("broad_check: " + " ".join(step[1:]), file=sys.stderr, flush=True)
        status = subprocess.run(step, cwd=ROOT, env=env, check=False).returncode
        if status != 0:
            print(f"broad_check: failed with status {status}", file=sys.stderr, flush=True)
            return status
    print("broad_check: ok", file=sys.stderr, flush=True)
    return 0


if __name__ == "__main__":
    sys.exit(main(sys.argv[1:]))
