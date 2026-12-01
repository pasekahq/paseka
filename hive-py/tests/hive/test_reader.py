"""The dashboard's read path: the outbox index, the dashboard view of `inspect` and the long-lived `reader`."""
import io
import json
import os
import sqlite3
import subprocess
import sys
from pathlib import Path

import pytest
from test_hive import env, mk  # noqa: F401
from hive import api, inspect, reader, store

NOW = 2_000_000_000.0
HIVE_PY = Path(__file__).resolve().parents[2] / 'scripts' / 'hive.py'


def test_a_cards_outbox_rows_are_found_by_the_index_not_a_scan(env):
    _, conn, _ = env
    plan = ' '.join(r['detail'] for r in conn.execute(
        'EXPLAIN QUERY PLAN SELECT event_id FROM outbox WHERE card_id=? ORDER BY created_at', ('h_0000',)))
    assert 'outbox_card' in plan and 'SCAN outbox' not in plan, plan


def test_the_dashboard_view_leaves_out_deliveries_git_and_the_workspace(env, tmp_path):
    cfg, conn, _ = env
    cid = mk(conn, 'dash card')
    probe = inspect.Probe(cgroup_root=tmp_path / 'cg', proc_root=tmp_path / 'proc', gh=None)
    full = inspect.card(conn, cfg, cid, NOW, probe)
    dash = inspect.card(conn, cfg, cid, NOW, probe, view='dashboard')
    assert full['view'] == 'full' and dash['view'] == 'dashboard'
    assert {'deliveries', 'files'} <= set(full) and not {'deliveries', 'files'} & set(dash)
    assert set(full['heads']) == {'heads', 'gate_jobs', 'repos'} and set(dash['heads']) == {'heads'}
    for key in ('card', 'links', 'rounds', 'queue', 'steers'):
        assert dash[key] == full[key], key


def answers(cfg, lines, **kw):
    out = io.BytesIO()
    assert reader.serve(cfg, io.BytesIO(''.join(lines).encode()), out, **kw) == 0
    return {a['id']: a for a in map(json.loads, out.getvalue().decode().splitlines())}


def test_the_reader_answers_board_card_and_unknown_by_id(env):
    cfg, conn, _ = env
    cid = mk(conn, 'reader card')
    workdir = Path(cfg['db']).parent / 'ws'
    workdir.mkdir()
    (workdir / 'REPORT.md').write_text('RESULT: done everything\n')
    conn.execute('UPDATE cards SET workdir=? WHERE id=?', (str(workdir), cid))
    got = answers(cfg, [json.dumps({'id': 1, 'op': 'board'}) + '\n',
                        json.dumps({'id': 2, 'op': 'card', 'card': cid, 'report_limit': 6}) + '\n',
                        json.dumps({'id': 3, 'op': 'card', 'card': 'h_00000000'}) + '\n',
                        json.dumps({'id': 4, 'op': 'card', 'card': '../etc'}) + '\n',
                        json.dumps({'id': 5, 'op': 'nope'}) + '\n', 'not json\n', '\n',
                        json.dumps({'id': 6, 'op': 'ping'}) + '\n'])
    assert cid in json.dumps(got[1]['ok']['columns'])
    card = got[2]['ok']
    assert card['inspect']['card_id'] == cid and card['inspect']['view'] == 'dashboard'
    assert card['report']['text'] == 'RESULT' and card['report']['truncated'] is True
    assert got[3] == {'id': 3, 'none': True} and got[4] == {'id': 4, 'none': True}
    assert 'unknown op' in got[5]['error'] and got[None]['error'].startswith('JSONDecodeError')
    assert got[6]['ok'] == {'version': inspect.VERSION}


def test_the_readers_connection_writes_nothing(env):
    cfg, conn, _ = env
    mk(conn, 'x')
    ro = store.connect_readonly(cfg['db'])
    assert ro.execute('SELECT count(*) FROM cards').fetchone()[0] == 1
    with pytest.raises(sqlite3.OperationalError, match='readonly'):
        ro.execute("UPDATE cards SET title='y'")


def test_the_reader_process_serves_until_stdin_ends(env):
    cfg, conn, _ = env
    cid = mk(conn, 'process card')
    proc = subprocess.Popen([sys.executable, str(HIVE_PY), 'reader'], stdin=subprocess.PIPE, stdout=subprocess.PIPE,
                            env={**os.environ, 'HIVE_CONFIG': os.environ['HIVE_CONFIG']})
    proc.stdin.write((json.dumps({'id': 'a', 'op': 'card', 'card': cid}) + '\n').encode())
    proc.stdin.flush()
    first = json.loads(proc.stdout.readline())
    assert first['id'] == 'a' and first['ok']['inspect']['card']['title'] == 'process card'
    # A card created after the reader started is seen: no snapshot is kept between requests.
    later = mk(conn, 'later card')
    proc.stdin.write((json.dumps({'id': 'b', 'op': 'card', 'card': later}) + '\n').encode())
    proc.stdin.close()
    second = json.loads(proc.stdout.readline())
    assert second['ok']['inspect']['card']['title'] == 'later card'
    assert proc.wait(timeout=20) == 0
    assert api.get(conn, cid)['title'] == 'process card'
