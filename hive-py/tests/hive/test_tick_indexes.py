"""The dispatcher tick reads hive.db through indexes, not full table scans."""
import re

import pytest
from test_hive import env, mk  # noqa: F401
from hive import liveness, store


# Read once per started head to weigh the vendors, not in every tick; no index has their columns.
HEAD_PICK = ('SELECT count(*) FROM runs WHERE vendor=', "SELECT vendor FROM runs WHERE role='worker' AND vendor IN (")


def plans(conn, work):
    """{statement: its query plan} of every read and write by condition that `work` sends over `conn`, values filled in;
    without those of the tests' own journal_watch."""
    sent = []
    conn.set_trace_callback(sent.append)
    try:
        work()
    finally:
        conn.set_trace_callback(None)
    return {sql: [row[3] for row in conn.execute('EXPLAIN QUERY PLAN ' + sql)] for sql in sent
            if re.match(r'\s*(SELECT|UPDATE|DELETE|WITH)\b', sql) and 'journal_watch' not in sql}


@pytest.mark.parametrize('units', [0, 2])
def test_every_statement_of_a_tick_uses_an_index(env, tmp_path, monkeypatch, units):  # noqa: F811
    """Two ticks over a new card, a waiting one and a finished run: the statements the dispatcher really sends, on a host
    with and without live units of runs."""
    _, conn, d = env
    d.cgroup_root = tmp_path / 'cgroup'
    for n in range(units):
        (liveness.manager_cgroup(d.cgroup_root) / 'app.slice' / f'hive-run-{n + 100}.service').mkdir(parents=True)
    monkeypatch.setattr(d, 'spawn', lambda *args: None)
    first = mk(conn, '[ok] first')
    d.tick()
    conn.execute("UPDATE runs SET status='exited', exit_code=0, ended_at=started_at, report='RESULT: done'")
    mk(conn, '[ok] new')
    mk(conn, '[ok] waiting', blocked_by=[first])
    seen = plans(conn, lambda: (d.tick(), d.tick()))
    # A partial index may be walked ("SCAN outbox USING INDEX ..."); a bare table scan may not.
    scans = {sql: plan for sql, plan in seen.items() if any(re.fullmatch(r'SCAN \w+', step) for step in plan)}
    assert [sql for sql in scans if not sql.startswith(HEAD_PICK)] == []
    used = ' '.join(step for plan in seen.values() for step in plan)
    assert {name for name in ('cards_by_state', 'cards_recheck_due', 'runs_by_card', 'runs_by_status', 'runs_unhandled',
                              'outbox_unpublished', 'events_card') if name not in used} == set()


def test_the_ended_runs_of_a_card_are_looked_up_by_the_card(env):  # noqa: F811
    _, conn, d = env
    units = {f'hive-run-{n}': None for n in range(8)}
    [plan] = plans(conn, lambda: d.ended_with_unit('h_00000000', units)).values()
    assert 'INDEX runs_by_card (card_id=?)' in ' '.join(plan)


def test_the_instances_of_a_series_are_read_from_their_covering_index(tmp_path):
    conn = store.connect(tmp_path / 'hive.db')
    [plan] = plans(conn, lambda: store.instance_states(conn, 's')).values()
    assert 'COVERING INDEX cards_series_member' in ' '.join(plan)


def test_instance_states_match_instances(tmp_path):
    conn = store.connect(tmp_path / 'hive.db')
    now = 1.0
    common = dict(title='t', goal='g' * 5000, acceptance='true', step=1, source='test', created_by='test',
                  created_at=now, updated_at=now)
    def card(cid, state, period=None, wait=None, result=None):
        cols = dict(common, id=cid, state=state, series_period=period, wait_reason=wait, result=result)
        conn.execute(f"INSERT INTO cards({','.join(cols)}) VALUES({','.join('?' * len(cols))})", tuple(cols.values()))
    card('s', 'blocked', wait='schedule')
    for i, (state, wait) in enumerate([('done', None), ('blocked', None), ('blocked', 'dependency'), ('queued', None)]):
        card(f'i{i}', state, period=10 - i, wait=wait, result='r' * 100)
        conn.execute("INSERT INTO links(card_id,kind,target_id,created_at) VALUES(?,'series','s',?)", (f'i{i}', now))
    full = store.instances(conn, 's')
    light = store.instance_states(conn, 's')
    assert [i['id'] for i in full] == ['i3', 'i2', 'i1', 'i0']
    assert light == [{k: i[k] for k in ('id', 'period', 'state', 'wait_reason')} for i in full]
    assert [store.is_final(i) for i in light] == [store.is_final(i) for i in full]
