"""The output of a child process that must end by a deadline, whatever it leaves behind."""
import contextlib
import os
import signal
import subprocess

DRAIN_S = 1  # what a killed group wrote is read this long at most


def communicate(process, timeout):
    """(stdout, stderr, timed_out) of `process`, a Popen in a session of its own with binary pipes, about `timeout`
    seconds later at most. Its output ends only when every process that holds it has ended, so at the timeout its group is
    killed, and a process it left in another session, out of that kill's reach, is not waited for: what was read so far
    is the output. `timed_out` says whether `process` itself still ran; when it had exited, its returncode counts."""
    try:
        return *(part or b'' for part in process.communicate(timeout=timeout)), False
    except subprocess.TimeoutExpired:
        timed_out = process.poll() is None
    with contextlib.suppress(ProcessLookupError):
        os.killpg(process.pid, signal.SIGKILL)
    try:
        out, err = process.communicate(timeout=DRAIN_S)
    except subprocess.TimeoutExpired as e:
        out, err = e.output, e.stderr
        for pipe in (process.stdout, process.stderr):
            if pipe is not None:
                pipe.close()
        process.poll()
    return out or b'', err or b'', timed_out
