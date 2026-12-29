"""Unit tests of ci/backup_run.py: `python3 -m unittest ci.test_backup_run`.

The restore rehearsal once ended only `paseka-backup replicate` itself, and the Litestream it had
started ran on while the new host restored (#1296). ci.yml names its test modules one by one;
ci/test_units_run.py runs these too."""

import subprocess
import sys
import unittest
from pathlib import Path

sys.path.insert(0, str(Path(__file__).resolve().parent))

import backup_run  # noqa: E402


def replicator(child: str) -> subprocess.Popen:
    """A stand-in for `paseka-backup replicate`: a shell waiting for the ``child`` it started,
    which has printed a line."""
    shell = subprocess.Popen(["sh", "-c", f"({child}) & wait"], stdout=subprocess.PIPE, text=True,
                             start_new_session=True)
    shell.stdout.readline()
    return shell


class StopReplicator(unittest.TestCase):
    def started(self, child: str) -> subprocess.Popen:
        shell = replicator(child)
        self.addCleanup(shell.stdout.close)
        self.addCleanup(backup_run.kill_group, shell)
        return shell

    def test_the_program_it_started_ends_with_it(self):
        shell = self.started("echo up; exec sleep 60")
        self.assertTrue(backup_run.signalled(shell, 0))
        backup_run.stop(shell)
        self.assertFalse(backup_run.signalled(shell, 0))

    def test_a_program_left_behind_fails(self):
        shell = self.started("trap '' TERM; echo up; while :; do sleep 0.1; done")
        with self.assertRaises(backup_run.Failure):
            backup_run.stop(shell, timeout=0.5)

    def test_one_already_gone_is_stopped(self):
        shell = self.started("echo up")
        shell.wait(timeout=30)
        backup_run.stop(shell)


if __name__ == "__main__":
    unittest.main()
