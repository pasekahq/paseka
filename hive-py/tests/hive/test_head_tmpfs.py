"""Per-run tmpfs scratch for heads."""
import os
import sys
import time

from test_hive import env, mk  # noqa: F401
from hive import api, heads, runner


def test_tmpdir_created_private_and_env_points_there(tmp_path):
    d = runner.head_tmpdir(42, root=str(tmp_path), min_free_mb=0)
    assert d.parent == tmp_path and d.name.startswith('hive-run-42-')
    assert (d.stat().st_mode & 0o777) == 0o700
    env = runner.with_tmpdir({'HOME': '/h', 'TMPDIR': '/tmp'}, d)
    assert env['HOME'] == '/h'
    assert all(env[k] == str(d) for k in runner.TMP_VARS)


def test_disabled_missing_or_full_root_keeps_default_tmp(tmp_path):
    assert runner.head_tmpdir(1, root='') is None
    assert runner.head_tmpdir(1, root=str(tmp_path / 'absent'), min_free_mb=0) is None
    assert runner.head_tmpdir(1, root=str(tmp_path), min_free_mb=10 ** 12) is None
    env = {'TMPDIR': '/tmp'}
    assert runner.with_tmpdir(env, None) is env


def test_stale_leftovers_swept_fresh_kept(tmp_path):
    old, fresh = tmp_path / 'hive-run-1-x', tmp_path / 'hive-run-2-y'
    old.mkdir(), fresh.mkdir()
    (old / 'f').write_text('x')
    past = time.time() - runner.TMPFS_STALE_S - 60
    os.utime(old, (past, past))
    runner.head_tmpdir(3, root=str(tmp_path), min_free_mb=0)
    assert not old.exists() and fresh.exists()


def test_the_scratch_of_an_active_run_is_kept_at_any_age(env, tmp_path, monkeypatch):  # noqa: F811
    cfg, conn, d = env
    monkeypatch.setattr(runner, 'TMPFS_ROOT', str(tmp_path / 'shm'))
    monkeypatch.setattr(runner, 'TMPFS_MIN_FREE_MB', 0)
    monkeypatch.setattr(d, 'spawn', lambda *a: None)
    long_running = mk(conn, '[ok] long')
    d.tick()
    run = api.get(conn, long_running)['runs'][-1]['id']
    conn.execute("UPDATE runs SET status='running', heartbeat_at=1e12 WHERE id=?", (run,))
    monkeypatch.setattr(d, 'alive', lambda r: True)
    scratch, other = (tmp_path / 'shm' / f'hive-run-{n}-x' for n in (run, f'{run}0'))
    past = time.time() - runner.TMPFS_STALE_S - 60
    for path in (scratch, other):
        path.mkdir(parents=True)
        os.utime(path, (past, past))
    run_in_process(cfg, conn, d, mk(conn, '[ok] another'))
    assert scratch.exists() and not other.exists()


def run_in_process(cfg, conn, d, cid):
    """Launch the card's next run in this process, as the runner unit would; return the card and the run's id."""
    d.tick()
    run = api.get(conn, cid)['runs'][-1]
    assert run['status'] == 'starting'
    runner.main(['--db', cfg['db'], '--run-id', str(run['id'])])
    d.tick()
    return api.get(conn, cid), run['id']


def test_script_runs_keep_the_default_tmp_and_heads_get_the_tmpfs(env, tmp_path, monkeypatch):  # noqa: F811
    """A script's scratch may be large (a backup's stage), so it never gets the heads' small tmpfs TMPDIR."""
    cfg, conn, d = env
    shm = tmp_path / 'shm'
    shm.mkdir()
    real, made = runner.head_tmpdir, []

    def recording(run_id, active):
        made.append(run_id)
        return real(run_id, root=str(shm), min_free_mb=0, active=active)
    monkeypatch.setattr(runner, 'head_tmpdir', recording)
    monkeypatch.setattr(d, 'spawn', lambda *a: None)
    monkeypatch.setenv('TMPDIR', str(tmp_path / 'system-tmp'))
    monkeypatch.delenv('SQLITE_TMPDIR', raising=False)
    script = tmp_path / 'job.sh'
    script.write_text('printf %s "$TMPDIR:$SQLITE_TMPDIR"')
    cid = api.create(conn, title='script', goal='check', acceptance=None, step=1, source='system:test',
                     created_by='secretary', script=str(script), deliver='local')[0]
    card, _ = run_in_process(cfg, conn, d, cid)
    assert card['state'] == 'done' and made == []
    assert card['result'] == f"{tmp_path / 'system-tmp'}:"
    head = mk(conn, '[ok] head')
    _, run = run_in_process(cfg, conn, d, head)
    assert made == [run]


def test_a_last_message_with_half_of_a_surrogate_pair_is_recorded(env, tmp_path, monkeypatch):  # noqa: F811
    cfg, conn, d = env
    head = tmp_path / 'cut_emoji.py'
    head.write_text("""print('{"type": "result", "result": "cut \\\\ud83d, whole \\\\ud83d\\\\udc1d", "usage": {}}')\n""")
    cfg['vendors']['claude']['binary'] = [f'{sys.executable} {head}']
    monkeypatch.setattr(d, 'spawn', lambda *a: None)
    card, run = run_in_process(cfg, conn, d, mk(conn, '[ok] emoji', assignee='claude', executors=heads.executors(cfg)))
    [row] = [r for r in card['runs'] if r['id'] == run]
    assert (row['status'], row['report']) == ('exited', 'cut \ufffd, whole \U0001f41d')
