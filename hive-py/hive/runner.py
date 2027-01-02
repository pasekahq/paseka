"""One head run, executed in its own process (systemd transient unit by default).

`python3 -m hive.runner --db DB --run-id N [--config PATH]` reads <run_dir>/job.json, takes the run
with a compare-and-swap starting->running (a duplicate launcher loses and exits),
heartbeats into the runs row, enforces a script's timeout on the whole process group (a head has none: it ends on its
own or by a stop) and records exit/tokens/report, with outcome `tag_refused` for a tagged head's launcher refusal. After a worker head of
a card without a panel exits on its own, the runner stays the main process of its systemd unit until the processes the
head left in the unit's cgroup end.
A head of a job with `isolation` starts through the exec shim `isolate.py` (no_new_privs, Landlock); the head of a
privileged card starts without it and journals one `privileged_head` event.
A report file left in the workspace by an earlier run is moved into
<run_dir> before the head starts, so a `run_report` event with source 'file' means this head wrote it.
It never moves the card: that is the dispatcher's job.
"""
import argparse
import contextlib
import hashlib
import json
import os
import select
import shutil
import signal
import sqlite3
import subprocess
import sys
import tempfile
import threading
import time
from pathlib import Path

if __package__ in (None, ''):
    sys.path.insert(0, str(Path(__file__).resolve().parents[1]))
    __package__ = 'hive'

from hive import heads, isolate, liveness, redaction, start_latency, store  # noqa: E402

HEARTBEAT_S = 15
FIRST_ANSWER_CHARS = 1 << 20  # of a head's log, read for the model of its first answer while it runs
REPORT_LIMIT = 60000
REPORT_TAIL_LIMIT = 2500
# Heads run pytest/sqlite with many small fsyncs; on a single virtual disk those stall the gateway.
# A per-run tmpfs TMPDIR keeps that scratch IO in RAM. HIVE_HEAD_TMPFS='' turns it off. Script runs never get
# it: their scratch (a backup's stage) may outgrow the tmpfs, so they keep the TMPDIR of their environment.
TMPFS_ROOT = os.environ.get('HIVE_HEAD_TMPFS', '/dev/shm')
TMPFS_MIN_FREE_MB = 1024
TMP_VARS = ('TMPDIR', 'TMP', 'TEMP', 'SQLITE_TMPDIR')
TMPFS_STALE_S = 48 * 3600  # leftovers of a SIGKILLed runner


def head_tmpdir(run_id, root=None, min_free_mb=TMPFS_MIN_FREE_MB, active=()):
    """Create a private per-run scratch dir on tmpfs; None (keep the default /tmp) when tmpfs is
    disabled, missing or nearly full. Pages written there are charged to the run's memory cgroup.
    Removes the dirs of other runs untouched for TMPFS_STALE_S but those of the `active` run ids: a head
    has no timeout, and its dir's own time stands still while it works deeper in it."""
    kept = tuple(f'hive-run-{n}-' for n in active)
    root = TMPFS_ROOT if root is None else root
    if not root:
        return None
    try:
        for old in Path(root).glob('hive-run-*'):
            if not old.name.startswith(kept) and time.time() - old.stat().st_mtime > TMPFS_STALE_S:
                shutil.rmtree(old, ignore_errors=True)
        fs = os.statvfs(root)
        if fs.f_bavail * fs.f_frsize < min_free_mb * 1024 ** 2:
            return None
        return Path(tempfile.mkdtemp(prefix=f'hive-run-{run_id}-', dir=root))
    except OSError:
        return None


def with_tmpdir(env, tmpdir):
    if tmpdir is None:
        return env
    return dict(env, **{k: str(tmpdir) for k in TMP_VARS})


def read_env_files(files):
    """{variable: the stripped first line of its file} for a via card's secret keys; an unreadable or empty file is an
    OSError, so the head fails to launch rather than run without the key."""
    env = {}
    for key, path in files.items():
        with open(path) as f:
            value = f.readline().strip()
        if not value:
            raise OSError(f'env file of {key} is empty: {path}')
        env[key] = value
    return env


class Stop:
    """The runner's stop flag, set by its SIGTERM handler. A Python signal handler runs again inside itself when a second
    SIGTERM lands while it runs (the dispatcher repeats a stop on each of its passes), so setting the flag takes no lock:
    a `threading.Event` there waits forever on the lock its interrupted `set()` holds, and the head never gets its SIGTERM.
    `set()` writes a byte into a non-blocking pipe, which wakes `wait()`; `is_set()` and `wait()` answer like an Event's."""

    def __init__(self):
        self.flag = False
        self.r, self.w = os.pipe2(os.O_NONBLOCK | os.O_CLOEXEC)

    def set(self):
        self.flag = True
        try:
            os.write(self.w, b'x')
        except BlockingIOError:  # the pipe is full: a byte is already there to wake wait()
            pass

    def is_set(self):
        return self.flag

    def wait(self, timeout=None):
        if not self.flag:
            select.select([self.r], [], [], timeout)
        return self.flag


def outlive_leftovers(unit, stopping):
    """Stay the main process of the run's unit while its cgroup holds processes the head left running, until they
    end or a stop arrives: systemd kills the unit's cgroup only when its main process exits or the unit is stopped."""
    me = {'unit': unit, 'pid': os.getpid()}
    while liveness.leftovers(me, liveness.CGROUP_ROOT, liveness.PROC_ROOT) and not stopping.wait(HEARTBEAT_S):
        pass


def owner_only(path, flags):
    return os.open(path, flags, 0o600)


def note_start(db, run_id, at):
    """Keep that the head process of the run started at `at`. On a thread and connection of its own: the head waits for
    its prompt meanwhile, and a store that stays locked must neither hold that back nor end the head."""
    with contextlib.suppress(sqlite3.Error), contextlib.closing(store.connect(db)) as conn:
        start_latency.head_started(conn, run_id, at)


def main(argv=None):
    ap = argparse.ArgumentParser()
    ap.add_argument('--db', required=True)
    ap.add_argument('--run-id', type=int, required=True)
    ap.add_argument('--config', help='hive config of a script run (default: HIVE_CONFIG)')
    a = ap.parse_args(argv)
    conn = store.connect(a.db)
    row = conn.execute('SELECT * FROM runs WHERE id=?', (a.run_id,)).fetchone()
    if row is None:
        return 2
    run_dir = Path(row['run_dir'])
    job = json.loads((run_dir / 'job.json').read_text())
    script_cfg = store.load_config(a.config) if job.get('script', False) else None
    proc, stopping, noted = None, Stop(), None
    session = reader = None

    def term(*_):
        stopping.set()
        if proc is not None:
            try:
                os.killpg(proc.pid, signal.SIGTERM)
            except ProcessLookupError:
                pass
    now = time.time()
    with store.tx(conn):
        cur = conn.execute("UPDATE runs SET status='running', pid=?, heartbeat_at=? WHERE id=? AND status='starting'",
                           (os.getpid(), now, a.run_id))
        if cur.rowcount != 1:
            return 3  # someone else owns this run (duplicate launch) or it was reaped
    # Installed before the head starts: a stop that lands first still reaches the head, and the run row is still written.
    signal.signal(signal.SIGTERM, term)
    is_script = job.get('script', False)
    log = open(run_dir / ('stdout.log' if is_script else 'head.log'), 'wb', buffering=0, opener=owner_only)
    stderr_log = (run_dir / 'stderr.log').open('wb') if is_script else None
    stop = threading.Event()

    def beat():
        c, model = store.connect(a.db), None
        while not stop.wait(HEARTBEAT_S):
            if model is None and not is_script and not job.get('live_input'):  # a live session records it itself
                try:
                    with (run_dir / 'head.log').open(errors='replace') as f:
                        model = next(iter(heads.answered_models(job['vendor'], f.read(FIRST_ANSWER_CHARS))), None)
                    if model is not None and not heads.record_model(c, row, model):
                        model = None
                except Exception:
                    model = None
            try:
                with store.writer_io_priority():  # the autocommit UPDATE holds the write lock too
                    c.execute("UPDATE runs SET heartbeat_at=? WHERE id=? AND status='running'", (time.time(), a.run_id))
            except Exception:
                pass
    threading.Thread(target=beat, daemon=True).start()

    report_file = Path(job['cwd']) / job['report_file']
    inherited = None
    if not is_script and report_file.exists():
        inherited = run_dir / f"inherited-{job['report_file']}"
        report_file.rename(inherited)
    started = time.time()
    status, code, err = 'exited', None, None
    active = [r['id'] for r in conn.execute("SELECT id FROM runs WHERE status IN ('starting','running')")]
    tmpdir = None if is_script else head_tmpdir(a.run_id, active=active)
    keeps_leftovers = job['role'] == 'worker' and not is_script and row['member'] is None and row['unit'] is not None
    try:
        try:
            if is_script:
                from .script import environment
                env = environment(script_cfg, row['card_id'])
            else:
                keys = read_env_files(job.get('env_files') or {})
                env = dict(job['env'], **keys)
                redactor = redaction.Redactor(redaction.head_secrets(job['env'], keys))
            env = with_tmpdir(env, tmpdir)
            argv = (job['argv'] if is_script or job['isolation'] is None
                    else isolate.command(job['isolation'], job['cwd'], job['argv']))
            proc = subprocess.Popen(argv, cwd=job['cwd'], env=env, stdin=subprocess.PIPE,
                                    stdout=log if is_script else subprocess.PIPE,
                                    stderr=stderr_log if is_script else subprocess.STDOUT, start_new_session=True)
        except OSError as e:
            status, err = 'failed_launch', f'{type(e).__name__}: {e}'
        else:
            if not is_script:
                noted = threading.Thread(target=note_start, args=(a.db, a.run_id, time.time()), daemon=True)
                noted.start()
            if not is_script and job['privileged']:
                with store.tx(conn):
                    store.event(conn, row['card_id'], 'privileged_head', {'run': a.run_id}, actor='runner')
            if stopping.is_set():
                term()
            try:
                if job.get('live_input'):
                    from .live import Session
                    session = Session(proc, conn, row, job, log, stopping, redactor)
                    reader = session.reader
                    code = session.run()
                    proc.stdin.close()
                    try:
                        proc.wait(timeout=10)
                    except subprocess.TimeoutExpired:
                        os.killpg(proc.pid, signal.SIGTERM)
                        try:
                            proc.wait(timeout=10)
                        except subprocess.TimeoutExpired:
                            os.killpg(proc.pid, signal.SIGKILL)
                            proc.wait()
                else:
                    if not is_script:
                        reader = redaction.Pump(proc.stdout, log, redactor)
                        reader.start()
                    try:
                        proc.stdin.write(job['prompt'].encode())
                        proc.stdin.close()
                    except BrokenPipeError:
                        pass
                    code = proc.wait(timeout=job['timeout'] if is_script else None)
                if stopping.is_set():
                    err = 'stopped by SIGTERM'
            except subprocess.TimeoutExpired:
                status, err = 'timeout', f"timeout after {job['timeout']}s"
                term()
                try:
                    code = proc.wait(timeout=20)
                except subprocess.TimeoutExpired:
                    os.killpg(proc.pid, signal.SIGKILL)
                    code = proc.wait()
        finally:
            stop.set()
            if session:
                session.close()
            if reader:
                reader.settle()
            if not (reader and reader.is_alive()):  # else a process the head left running goes on writing its log
                log.close()
            if stderr_log:
                stderr_log.close()
        ended = time.time()
        if noted is not None:
            noted.join()
        said = session.said if session else None  # the head's answer as it wrote it; the files of its run are masked
        last_message = run_dir / 'last-message.txt'
        if not is_script and said is None and last_message.is_file():  # `codex exec` writes it itself
            said = last_message.read_text(errors='replace')
            shown = redactor.text(said)
            if shown != said:
                with contextlib.suppress(OSError):  # a full disk must not cost the run its record
                    last_message.write_text(shown)
        text = (run_dir / ('stdout.log' if is_script else 'head.log')).read_text(errors='replace')
        tin, tout, detail, last = (None, None, None, text) if is_script else heads.parse_usage(job['vendor'], text, run_dir)
        if not is_script and job['vendor'] == 'claude' and reader:
            said = heads.answer(text, reader.results)
        last = last if said is None else said
        models = [] if is_script else heads.answered_models(job['vendor'], text)
        if models:
            heads.record_model(conn, row, models[-1])
        # A live session reports its own code; the launcher's refusal is the process's exit code.
        refusal = (heads.tag_refusal(proc.returncode, text, job['env'][heads.TAG_ENV])
                   if status == 'exited' and not is_script and heads.TAG_ENV in job['env'] and not stopping.is_set()
                   else None)
        provider_failure = (heads.provider_failure(job['vendor'], status, code, text, tout, stopping.is_set())
                            if not is_script and refusal is None else None)
        if job['role'] != 'worker' and provider_failure != heads.REFUSAL:
            provider_failure = None  # a reviewer's other failures only fail its round
        if is_script:
            source, report = 'stdout', text
            report_file.write_text(text)
        elif report_file.is_file():
            source, report = 'file', report_file.read_text(errors='replace')
        else:
            source, report = ('fallback' if last else 'none'), last
        report = heads.storable(report or '')
        report_sha256 = hashlib.sha256(report.encode('utf-8')).hexdigest()
        verdict = heads.parse_verdict(report) if job['role'] == 'reviewer' else None
        outcome = 'ok' if status == 'exited' and code == 0 else status if status != 'exited' else f'exit {code}'
        if refusal is not None:
            outcome, err = heads.TAG_REFUSED, refusal
        with store.tx(conn):
            cur = conn.execute("""UPDATE runs SET status=?, exit_code=?, ended_at=?, duration_s=?, outcome=?, verdict=?,
                                  tokens_in=?, tokens_out=?, tokens_json=?, report=?, report_sha256=?, report_tail=?, error=?, provider_failure=?, heartbeat_at=?
                                  WHERE id=? AND status='running'""",
                               (status, code, ended, round(ended - started, 1), outcome, verdict, tin, tout,
                                json.dumps(detail) if detail is not None else None,
                                report[:REPORT_LIMIT], report_sha256, report[-REPORT_TAIL_LIMIT:], err, provider_failure, ended, a.run_id))
            recorded = cur.rowcount == 1
            if recorded:
                store.event(conn, row['card_id'], 'run_report', {'run': a.run_id, 'file': job['report_file'], 'source': source,
                                                                 'inherited': str(inherited) if inherited else None}, actor='runner')
        if keeps_leftovers and recorded and status == 'exited' and not stopping.is_set():
            outlive_leftovers(row['unit'], stopping)
    finally:
        if tmpdir is not None:  # leftovers may still use it
            shutil.rmtree(tmpdir, ignore_errors=True)
    return 0


if __name__ == '__main__':
    sys.exit(main())
