"""A process an acceptance, a collector or a source command leaves behind in a session of its own holds its output open:
the call still ends at its timeout, and the exit code of the command itself counts."""
import subprocess
import sys
import time

import pytest
from test_hive import env, mk  # noqa: F401
from test_watch_tick import world  # noqa: F401
from hive import api, pipes, watch, watch_collect

HOLD = 'setsid sleep 60 & '
LIMIT = 30  # seconds, well below the 60 the child lives and above ENDS with the time to drain
ENDS = 4  # the timeout of a command that ends by itself, also on a busy host


@pytest.fixture(autouse=True)
def quick():
    started = time.monotonic()
    yield
    assert time.monotonic() - started < LIMIT


def popen(command):
    return subprocess.Popen(['bash', '-c', command], stdin=subprocess.DEVNULL, stdout=subprocess.PIPE,
                            stderr=subprocess.PIPE, start_new_session=True)


@pytest.mark.parametrize('command,answer,code,timeout', [
    ('echo out; echo err >&2; exit 3', (b'out\n', b'err\n', False), 3, ENDS),
    (HOLD + 'echo out; echo err >&2; exit 3', (b'out\n', b'err\n', False), 3, ENDS),
    ('sleep 60 & echo out; exit 0', (b'out\n', b'', False), 0, ENDS),
    ('echo out; sleep 60', (b'out\n', b'', True), -9, 2),
    (HOLD + 'echo out; sleep 60', (b'out\n', b'', True), -9, 2)])
def test_the_output_and_the_end_of_a_command(command, answer, code, timeout):
    process = popen(command)
    assert pipes.communicate(process, timeout) == answer
    assert process.returncode == code


@pytest.mark.parametrize('command,answer,timeout', [(HOLD + 'echo held; exit 0', (0, 'held\n'), ENDS),
                                            (HOLD + 'echo held; exit 4', (4, 'held\n'), ENDS),
                                            (HOLD + 'sleep 60', (124, 'gate timeout'), 1)])
def test_an_acceptance_whose_child_holds_its_output(env, tmp_path, command, answer, timeout):  # noqa: F811
    _, conn, d = env
    cid = mk(conn, '[ok] leaves a child', gate_timeout=timeout)
    conn.execute('UPDATE cards SET workdir=?, acceptance=? WHERE id=?', (str(tmp_path), command, cid))
    assert d.acceptance(api.card_row(conn, cid))[:2] == answer


def test_a_source_command_whose_child_holds_its_output():
    assert watch_collect.command(['bash', '-c', HOLD + 'echo held'], ENDS, None) == (0, 'held\n', '')
    with pytest.raises(watch_collect.SourceError, match='timeout'):
        watch_collect.command(['bash', '-c', HOLD + 'sleep 60'], 1, None)


@pytest.mark.parametrize('after,fingerprint,timeout', [
    ('', None, ENDS), ('time.sleep(60)', 'collector timed out after 1s', 1)])
def test_a_collector_whose_child_holds_its_output(world, after, fingerprint, timeout):  # noqa: F811
    (world.tmp / 'collector.py').write_text(
        'import subprocess, time\nsubprocess.Popen(["sleep", "60"], start_new_session=True)\n'
        """print('{"signals": []}', flush=True)\n""" + after)
    signals = watch.collect(world.job(timeout=timeout), world.cfg, world.tick_card, world.workdir)
    assert [s.fingerprint for s in signals] == ([] if fingerprint is None else [fingerprint])
