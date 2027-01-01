"""An error in one card's part of a tick stays on that card (issue 1153): the other cards are launched, finished results
leave and the tick is marked."""
import json
import sqlite3
import sys

import pytest
from test_external_runs import ending
from test_hive import dots_card, env, events_of, fake_time, mk, record_spawns  # noqa: F401
from test_launching import newest_run
from test_script_executor import create as script_card
from hive import api, dispatcher, heads, store


def finished_card(conn, d):
    """A card that is done and whose result is not published yet."""
    cid = mk(conn, '[ok] finished')
    with store.tx(conn):
        d.finish(api.card_row(conn, cid), 'done', 'gate passed')
    return cid


def published(conn, cid):
    return conn.execute('SELECT published_at FROM outbox WHERE card_id=?', (cid,)).fetchone()[0] is not None


def test_a_script_that_is_gone_blocks_its_card_and_the_other_cards_go_on(env, tmp_path):  # noqa: F811
    _, conn, d = env
    spawned = record_spawns(d)
    script = tmp_path / 'job'
    script.write_text('#!/bin/sh\n')
    script.chmod(0o755)
    broken = api.create(conn, title='script', goal='check', acceptance=None, step=1, source='system:test',
                        created_by='secretary', script=str(script), deliver='local')[0]
    script.unlink()
    other, done = script_card(conn, tmp_path), finished_card(conn, d)
    summary = d.tick()
    card = api.card_row(conn, broken)
    assert card['state'] == 'blocked' and f'script {script} cannot start: ' in card['block_reason']
    assert api.get(conn, broken)['runs'] == []
    assert spawned == [newest_run(conn, other)['id']]
    assert published(conn, done)
    assert 'errors' not in summary


def test_an_unexpected_error_holds_its_card_and_is_journaled_once(env, monkeypatch):  # noqa: F811
    _, conn, d = env
    now = fake_time(monkeypatch, d)
    spawned = record_spawns(d)
    broken = mk(conn, '[ok] broken', priority=5)
    other, done = mk(conn, '[ok] other'), finished_card(conn, d)
    start_run, tried = d.start_run, []

    def start(c, *args, **kwargs):
        if c['id'] == broken:
            tried.append(now[0])
            raise KeyError('claude')
        return start_run(c, *args, **kwargs)
    monkeypatch.setattr(d, 'start_run', start)
    summary = d.tick()
    assert spawned == [newest_run(conn, other)['id']]
    assert published(conn, done)
    error = {'card': broken, 'part': 'launch', 'error': "KeyError: 'claude'"}
    assert summary['errors'] == [error]
    assert store.meta_get(conn, 'dispatcher_tick')[0] == summary
    card = api.card_row(conn, broken)
    assert (card['state'], card['retry_at']) == ('queued', 1000.0 + dispatcher.CARD_ERROR_RETRY_S)

    now[0] += dispatcher.CARD_ERROR_RETRY_S - 1
    assert 'errors' not in d.tick()
    now[0] += 1
    assert 'errors' in d.tick()
    assert tried == [1000.0, 1000.0 + dispatcher.CARD_ERROR_RETRY_S]
    assert [e['data'] for e in events_of(conn, broken, 'card_error')] == [{'part': 'launch', 'error': "KeyError: 'claude'"}]
    # The hold keeps the card young, so the observer is told of the error itself, between two tries too.
    now[0] += 1
    d.tick()
    assert {'kind': 'card_error', **error} in dispatcher.observe(conn, env[0], now[0])


def test_a_run_that_cannot_be_handled_does_not_keep_the_next_one_waiting(env, monkeypatch):  # noqa: F811
    _, conn, d = env
    record_spawns(d)
    cards = [mk(conn, '[ok] broken'), mk(conn, '[ok] other')]
    d.tick()
    conn.execute("UPDATE runs SET status='exited', exit_code=1, outcome='error'")
    fail = d.fail

    def failing(c, *args, **kwargs):
        if c['id'] == cards[0]:
            raise ValueError('unreadable')
        return fail(c, *args, **kwargs)
    monkeypatch.setattr(d, 'fail', failing)
    error = {'card': cards[0], 'part': 'run', 'error': 'ValueError: unreadable'}
    assert d.tick()['errors'] == [error] * 2  # both passes of the tick
    assert [a for a in dispatcher.observe(conn, env[0]) if a['kind'] == 'card_error'] == [{'kind': 'card_error', **error}]
    assert [r['handled'] for r in conn.execute('SELECT handled FROM runs ORDER BY id')][:2] == [0, 1]
    assert len(events_of(conn, cards[0], 'card_error')) == 1


def test_errors_that_take_turns_or_name_a_fresh_run_directory_are_journaled_once_each(env):  # noqa: F811
    _, conn, d = env
    cid = mk(conn, '[ok] broken')
    for run in ('a' * 32, 'b' * 32):
        for error in (f"OSError: no space: '.hive/r1-{run}'", 'KeyError: 1'):
            d.card_error(cid, 'launch', error)
    assert [e['data']['error'] for e in events_of(conn, cid, 'card_error')] == [
        "OSError: no space: '.hive/r1-*'", 'KeyError: 1']


def test_an_error_of_the_store_ends_the_tick_but_not_the_delivery_of_results(env, monkeypatch):  # noqa: F811
    _, conn, d = env
    record_spawns(d)
    mk(conn, '[ok] queued')
    done = finished_card(conn, d)

    def locked(*args, **kwargs):
        raise sqlite3.OperationalError('database is locked')
    monkeypatch.setattr(d, 'start_run', locked)
    with pytest.raises(sqlite3.OperationalError):
        d.tick()
    assert published(conn, done)
    assert store.meta_get(conn, 'dispatcher_tick')[1] is None, 'the watchdog must see a dispatcher that fails'


# ── a ladder step without a head for an enabled vendor ───────────────────

def test_a_vendor_without_a_head_at_the_step_is_not_picked(env):  # noqa: F811
    cfg, conn, d = env
    record_spawns(d)
    del cfg['ladder'][1]['claude']
    cards = [mk(conn, '[ok] one'), mk(conn, '[ok] two')]
    cfg['concurrency'] = 2
    assert 'errors' not in d.tick()
    assert [newest_run(conn, c)['vendor'] for c in cards] == ['codex', 'codex']


def test_an_assignee_without_a_head_at_the_step_is_waited_for_by_name(env):  # noqa: F811
    cfg, conn, d = env
    record_spawns(d)
    cid = mk(conn, '[ok] assigned', assignee='claude', executors=heads.executors(cfg))
    del cfg['ladder'][1]['claude']
    assert 'errors' not in d.tick()
    assert json.loads(api.card_row(conn, cid)['executor_wait']) == {
        'executor': 'claude', 'reason': 'no ladder head at this step'}


def test_a_pinned_model_runs_without_a_head_at_the_step(env):  # noqa: F811
    cfg, conn, d = env
    record_spawns(d)
    model = cfg['ladder'][1]['claude']['model']
    cid = mk(conn, '[ok] pinned', model=model, cfg=cfg, executors=heads.executors(cfg))
    del cfg['ladder'][1]['claude']
    d.tick()
    assert (newest_run(conn, cid)['vendor'], newest_run(conn, cid)['model']) == ('claude', model)


# ── an external executor the config no longer names ──────────────────────

def test_a_queued_card_waits_for_an_executor_that_left_the_config(env):  # noqa: F811
    cfg, conn, d = env
    spawned = record_spawns(d)
    cid, other = dots_card(conn, cfg), mk(conn, '[ok] other')
    del cfg['executors']['dots']
    assert 'errors' not in d.tick()
    assert json.loads(api.card_row(conn, cid)['executor_wait']) == {'executor': 'dots', 'reason': 'dots is not configured'}
    assert spawned == [newest_run(conn, other)['id']]


def test_a_running_job_waits_for_its_executor_and_a_cancelled_one_ends(env):  # noqa: F811
    cfg, conn, d = env
    record_spawns(d)
    cid = dots_card(conn, cfg)
    d.tick()
    assert newest_run(conn, cid)['status'] == 'running'
    ec = cfg['executors'].pop('dots')
    for _ in range(2):
        assert 'errors' not in d.tick()
    [failed] = events_of(conn, cid, 'external_poll_failed')
    assert failed['data']['error'] == 'dots is not configured'
    assert ending(newest_run(conn, cid)) == ('running', None, 'error', 'dots is not configured')
    assert {'kind': 'external_poll_failed', 'card': cid, 'executor': 'dots', 'class': 'error',
            'error': 'dots is not configured'} in dispatcher.observe(conn, cfg)

    d.cancel(cid)
    d.tick()
    assert ending(newest_run(conn, cid))[0] == 'interrupted'
    cfg['executors']['dots'] = ec


def test_an_executor_that_prints_other_bytes_than_utf8_is_read(env):  # noqa: F811
    cfg, _, _ = env
    cfg['executors']['dots']['command'] = [sys.executable, '-c', r"import os; os.write(1, b'job-\xff\n')"]
    assert api.call_executor(cfg, 'dots', 'send').stdout == 'job-�\n'
