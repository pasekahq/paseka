"""How long a head waited to start: what the claim and the runner keep of a run, and the figures and the anomaly of it."""
import json
import sqlite3
import time
from pathlib import Path

import pytest
from test_hive import dots_card, env, fake_time, mk, panel_card  # noqa: F401
from test_observe import anomalies
from test_script_executor import create as script_card
from hive import api, runner, start_latency, store

DAY = 86400


@pytest.fixture
def world(env, monkeypatch):  # noqa: F811
    """(conn, dispatcher, clock): the clock reads 1000 and moves only by hand; a launched head starts no process."""
    _, conn, d = env
    d.spawn = lambda rid, workdir: None
    d.schedule_gate = lambda card, mode: 0
    return conn, d, fake_time(monkeypatch, d)


def rows(conn):
    return [tuple(r) for r in conn.execute('SELECT waited_from, claimed_at, started_at FROM head_starts ORDER BY run_id')]


def launch(d, clock, at):
    clock[0] = at
    d.tick()


def fail_round(conn, **fields):
    """The active run of the store ends without a result."""
    fields = {'status': 'exited', 'exit_code': 1, 'outcome': 'exit 1', 'ended_at': 0, **fields}
    conn.execute(f"UPDATE runs SET {','.join(f'{k}=?' for k in fields)} WHERE status IN ('starting','running')",
                 tuple(fields.values()))


def add(conn, waits, bring_ups=(), at=1000.0):
    """One claimed run at `at` per slot wait, its head started after the bring-up of the same place, if it has one."""
    for n, wait in enumerate(waits):
        up = bring_ups[n] if n < len(bring_ups) else None
        conn.execute('INSERT INTO head_starts(waited_from, claimed_at, started_at) VALUES(?,?,?)',
                     (at - wait, at, None if up is None else at + up))


# ── what a run keeps ─────────────────────────────────────────────────────

def test_a_new_card_waits_from_its_creation_to_its_claim_and_its_head_comes_up_until_it_runs(world):
    conn, d, clock = world
    mk(conn, 'first')
    clock[0] = 1010.0
    d.advance()  # queued by a tick that has no slot for it
    launch(d, clock, 1030.0)
    assert rows(conn) == [(1000.0, 1030.0, None)]
    start_latency.head_started(conn, 1, 1034.5)
    assert start_latency.figures(conn, 1100.0) == {
        'window_s': DAY, 'slot_wait': {'n': 1, 'p50_s': 30.0, 'p95_s': 30.0},
        'bring_up': {'n': 1, 'p50_s': 4.5, 'p95_s': 4.5}}


@pytest.mark.parametrize('backoff', [None, {'base_s': 600, 'max_s': 3600}], ids=['at-once', 'backoff'])
def test_a_later_round_waits_from_its_requeue_or_from_the_end_of_its_backoff(world, backoff):
    conn, d, clock = world
    if backoff:
        d.cfg['retry_backoff'] = backoff
    mk(conn, 'again')
    launch(d, clock, 1000.0)
    fail_round(conn)
    clock[0] = 1500.0
    d.advance()
    [due] = conn.execute('SELECT retry_at FROM cards').fetchone()
    assert (due is not None) == bool(backoff)
    since = due or 1500.0
    launch(d, clock, since + 20)
    assert rows(conn)[1][:2] == (since, since + 20)


def test_a_backoff_lifted_by_hand_counts_from_then(world):
    conn, d, clock = world
    cid = mk(conn, 'lifted')
    d.cfg['retry_backoff'] = {'base_s': 600, 'max_s': 3600}
    launch(d, clock, 1000.0)
    fail_round(conn)
    clock[0] = 1100.0
    d.advance()
    clock[0] = 1300.0
    api.retry_now(conn, cid)
    launch(d, clock, 1302.0)
    assert rows(conn)[1][:2] == (1300.0, 1302.0)


def test_a_held_card_waits_from_the_end_of_its_hold_and_a_dependent_one_from_its_blockers_end(world):
    conn, d, clock = world
    held = mk(conn, 'held', not_before=5000.0)
    launch(d, clock, 1000.0)
    assert rows(conn) == []
    launch(d, clock, 5004.0)
    assert rows(conn) == [(5000.0, 5004.0, None)]
    mk(conn, 'dependent', blocked_by=[held])
    d.advance()
    clock[0] = 6000.0
    conn.execute("UPDATE runs SET status='exited', handled=1")
    conn.execute("UPDATE cards SET state='done', finished_at=6000 WHERE id=?", (held,))
    d.advance()
    launch(d, clock, 6009.0)
    assert rows(conn)[1] == (6000.0, 6009.0, None)


def test_a_reviewer_waits_from_the_request_of_the_review(world):
    conn, d, clock = world
    cid = mk(conn, 'reviewed', review=True)
    launch(d, clock, 1000.0)
    conn.execute("UPDATE runs SET status='exited', handled=1")
    conn.execute("UPDATE cards SET state='review', version=version+1 WHERE id=?", (cid,))
    store.event(conn, cid, 'review_requested', at=1200.0)
    launch(d, clock, 1215.0)
    assert rows(conn)[1] == (1200.0, 1215.0, None)


def test_a_hold_lifted_by_hand_counts_from_then(world):
    conn, d, clock = world
    cid = mk(conn, 'released', not_before=1e9)
    clock[0] = 400000.0
    api.release(conn, cid)
    launch(d, clock, 400005.0)
    assert rows(conn) == [(400000.0, 400005.0, None)]


def test_the_time_a_launch_kept_failing_is_part_of_the_wait(world, monkeypatch):
    conn, d, clock = world
    mk(conn, 'broken launch')

    def broken(*args, **kw):
        raise RuntimeError('no workspace')
    with monkeypatch.context() as m:
        m.setattr(d, 'start_run', broken)
        launch(d, clock, 1000.0)
    assert conn.execute('SELECT retry_at FROM cards').fetchone()[0] > 1000.0
    launch(d, clock, 1300.0)
    assert rows(conn) == [(1000.0, 1300.0, None)]


def test_each_panel_member_waits_as_long_as_the_first_and_a_retry_and_the_synthesis_from_an_end(world):
    conn, d, clock = world
    d.cfg['concurrency'] = 1
    panel_card(conn, d.cfg)

    def finish(at, **fields):
        report = {'exit_code': 0, 'outcome': 'ok', 'report': 'RESULT: done', 'report_sha256': str(at), 'ended_at': at}
        clock[0] = at
        [run] = conn.execute("SELECT id, card_id FROM runs WHERE status='starting'").fetchall()
        store.event(conn, run['card_id'], 'run_report', {'run': run['id'], 'source': 'file'})
        fail_round(conn, **{**report, **fields})
    launch(d, clock, 1010.0)
    finish(1600.0)
    launch(d, clock, 1605.0)
    assert rows(conn) == [(1000.0, 1010.0, None), (1000.0, 1605.0, None)]
    finish(1700.0, exit_code=1, outcome='exit 1', report='')
    launch(d, clock, 1720.0)
    assert rows(conn)[2] == (1700.0, 1720.0, None)
    finish(1800.0)
    launch(d, clock, 1830.0)
    assert conn.execute('SELECT member FROM runs ORDER BY id DESC').fetchone()[0] == store.SYNTHESIS
    assert rows(conn)[3] == (1800.0, 1830.0, None)


@pytest.mark.parametrize('later_without_backoff', [False, True])
def test_a_backoff_is_no_wait_of_any_panel_member(world, later_without_backoff):
    conn, d, clock = world
    d.cfg.update(concurrency=2, max_rounds=9, retry_backoff={'base_s': 600, 'max_s': 3600})
    panel_card(conn, d.cfg)
    launch(d, clock, 1000.0)
    assert len(rows(conn)) == 2
    clock[0] = 1100.0
    fail_round(conn, ended_at=1100.0)
    d.advance()
    [due] = conn.execute('SELECT retry_at FROM cards').fetchone()
    if later_without_backoff:  # a member that ended on a provider failure
        store.event(conn, conn.execute('SELECT id FROM cards').fetchone()[0], 'retry', {'round': 1, 'reason': 'x'}, at=1150.0)
    launch(d, clock, due + 5)
    assert rows(conn)[2:] == [(due, due + 5, None)] * 2


def test_a_blocker_gone_during_the_backoff_does_not_hide_it(world):
    conn, d, clock = world
    cid = mk(conn, 'both')
    d.cfg['retry_backoff'] = {'base_s': 600, 'max_s': 3600}
    launch(d, clock, 1000.0)
    fail_round(conn)
    clock[0] = 1010.0
    d.advance()
    store.event(conn, cid, 'dependency_cleared', at=1030.0)
    launch(d, clock, 1615.0)
    assert rows(conn)[1][:2] == (1610.0, 1615.0)


def test_a_script_and_an_external_run_are_left_out(env, monkeypatch, tmp_path):  # noqa: F811
    _, conn, d = env
    d.spawn = lambda rid, workdir: None
    script_card(conn, tmp_path)
    dots_card(conn, d.cfg)
    d.tick()
    assert conn.execute('SELECT count(*) FROM runs').fetchone()[0] == 2 and rows(conn) == []


@pytest.mark.parametrize('binary,started', [(True, True), (False, False)], ids=['started', 'never-started'])
def test_the_runner_keeps_when_the_head_process_started(env, monkeypatch, binary, started):  # noqa: F811
    _, conn, d = env
    d.spawn = lambda rid, workdir: None
    mk(conn, '[ok] real')
    d.tick()
    [run] = conn.execute('SELECT * FROM runs').fetchall()
    if not binary:
        job_file = f"{run['run_dir']}/job.json"
        with open(job_file) as f:
            job = json.load(f)
        with open(job_file, 'w') as f:
            json.dump({**job, 'argv': ['/nonexistent/head'], 'isolation': None}, f)
    monkeypatch.setattr(runner.signal, 'signal', lambda *a: None)
    runner.main(['--db', d.cfg['db'], '--run-id', str(run['id'])])
    [(waited_from, claimed_at, started_at)] = rows(conn)
    ended = conn.execute('SELECT ended_at FROM runs').fetchone()[0]
    assert (started_at is not None) is started
    assert waited_from <= claimed_at and (not started or claimed_at <= started_at <= ended)


@pytest.fixture
def real_run(env, monkeypatch):  # noqa: F811
    """(conn, run): `run()` runs the real runner of a claimed head without isolation, which reads its prompt from stdin."""
    _, conn, d = env
    d.spawn = lambda rid, workdir: None
    d.cfg['head_isolation'] = {'enabled': False}
    mk(conn, '[ok] real')
    d.tick()
    monkeypatch.setattr(runner.signal, 'signal', lambda *a: None)
    return conn, lambda: runner.main(['--db', d.cfg['db'], '--run-id', '1'])


def test_a_store_that_refuses_the_start_does_not_end_the_head(real_run, monkeypatch):
    conn, run = real_run

    def busy(*args):
        raise sqlite3.OperationalError('database is locked')
    monkeypatch.setattr(start_latency, 'head_started', busy)
    run()
    assert conn.execute('SELECT status, exit_code FROM runs').fetchone()[:] == ('exited', 0)


def test_a_store_that_stays_busy_does_not_hold_the_prompt_back(real_run, monkeypatch):
    """The head answers its prompt while the start is not written yet."""
    conn, run = real_run
    [run_dir] = conn.execute('SELECT run_dir FROM runs').fetchone()
    answered = []

    def slow(*args):
        end = time.monotonic() + 20
        while not answered and time.monotonic() < end:
            log = Path(run_dir, 'head.log')
            if log.exists() and log.stat().st_size:
                answered.append(True)
            time.sleep(0.05)
    monkeypatch.setattr(start_latency, 'head_started', slow)
    run()
    assert answered == [True]


# ── the figures and the anomaly ──────────────────────────────────────────

def test_the_figures_are_nearest_rank_percentiles_of_the_last_day(tmp_path):
    conn = store.connect(tmp_path / 'hive.db')
    none = {'window_s': DAY, 'slot_wait': None, 'bring_up': None}
    assert start_latency.figures(conn, 1000.0) == none
    add(conn, [9999.0], [9999.0], at=1000.0)
    add(conn, range(1, 21), [0.5, -3.0], at=1000.5)
    assert start_latency.figures(conn, 1000.0 + DAY) == {
        'window_s': DAY, 'slot_wait': {'n': 20, 'p50_s': 10.0, 'p95_s': 19.0},
        'bring_up': {'n': 2, 'p50_s': 0.0, 'p95_s': 0.5}}
    assert start_latency.figures(conn, 1000.5 + DAY) == none


def test_observe_lists_a_slow_bring_up_of_ten_starts_and_a_slot_wait_only_with_a_limit(env):  # noqa: F811
    cfg, conn, _ = env
    add(conn, [500.0] * 9, [60.5] * 9)
    assert anomalies(conn, cfg, 1000.0) == []
    add(conn, [500.0], [60.0])
    slow = {'kind': 'start_latency', 'part': 'bring_up', 'n': 10, 'p50_s': 60.5, 'p95_s': 60.5, 'limit_s': 60}
    assert anomalies(conn, cfg, 1000.0) == [slow]
    cfg['start_latency'] = {'bring_up_p95_s': 60.5, 'slot_wait_p95_s': 499}
    assert anomalies(conn, cfg, 1000.0) == [
        {'kind': 'start_latency', 'part': 'slot_wait', 'n': 10, 'p50_s': 500.0, 'p95_s': 500.0, 'limit_s': 499}]
    cfg['start_latency'] = {'bring_up_p95_s': 0, 'slot_wait_p95_s': 0}
    assert anomalies(conn, cfg, 1000.0) == []


@pytest.mark.parametrize('value', [-1, True, '60', float('nan')])
@pytest.mark.parametrize('key', list(start_latency.DEFAULTS))
def test_a_limit_that_is_no_number_of_seconds_is_refused(key, value):
    assert start_latency.config({}) == start_latency.DEFAULTS
    with pytest.raises(ValueError, match=f'start_latency.{key} must be a non-negative number'):
        start_latency.config({'start_latency': {key: value}})


def test_the_board_carries_the_figures(env):  # noqa: F811
    _, conn, _ = env
    add(conn, [4.0], [1.0])
    assert api.board(conn, 1000.0)['start_latency'] == start_latency.figures(conn, 1000.0)
