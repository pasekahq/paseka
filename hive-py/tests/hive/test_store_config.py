"""The store's schema (store.SCHEMA: made in a new file; a store of v0.1.0-alpha.9 or a later release opens, an older
one is refused) and the config checks at load."""
import importlib.util
import json
import os
import re
import signal
import sqlite3
import subprocess
import sys
import threading
from pathlib import Path

import pytest
from hive import api, classification, delivery, dispatcher, start_latency, store

HERE = Path(__file__).resolve().parent
EXAMPLE = HERE.parents[1] / 'config.example.toml'
# A store v0.1.0-alpha.9's code wrote: its schema, and nine cards that release's api.create made (one recurring card
# stopped), with their events and links; its times are moved to synthetic ones.
ALPHA9_STORE = json.loads((HERE / 'alpha9_store.json').read_text())
NARROW_CHECK = "CHECK(card_class IN ('owner_task','series_run','system','followup'))"
# What this release's connect changes in a store of v0.1.0-alpha.9.
UPGRADE = [*(f'ALTER TABLE {table} ADD COLUMN {column} {definition}' for table, column, definition in store.ADDED_COLUMNS),
           *store.ADDED_TABLES.values(), 'DROP INDEX runs_reviewer_claim', store.schema()[1]['runs_reviewer_claim']]


def schema(path):
    conn = sqlite3.connect(path)
    rows = sorted(tuple(r) for r in conn.execute('SELECT type, name, tbl_name, sql FROM sqlite_master'))
    conn.close()
    return rows


def alpha9_store(path, *changes, replace=('', '')):
    """A file holding ALPHA9_STORE, its schema with replace[0] replaced by replace[1], then the SQL `changes`."""
    conn = sqlite3.connect(path)
    for sql in ALPHA9_STORE['schema']:
        conn.execute(sql.replace(*replace) if replace[0] else sql)
    for table, rows in ALPHA9_STORE['rows'].items():
        names = rows['columns']
        conn.executemany(f"INSERT INTO {table}({','.join(names)}) VALUES({','.join('?' * len(names))})", rows['rows'])
    for sql in changes:
        conn.execute(sql)
    conn.commit()
    conn.close()
    return path


def test_a_new_store_gets_the_schema_and_a_second_connect_changes_nothing(tmp_path):
    db, mem = tmp_path / 'hive.db', tmp_path / 'schema.db'
    store.connect(db).close()
    conn = sqlite3.connect(mem)
    conn.executescript(store.SCHEMA)
    conn.close()
    made = schema(db)
    assert made == schema(mem)
    store.connect(db).close()
    assert schema(db) == made


def test_connections_opening_one_new_file_at_once_make_one_schema(tmp_path):
    db = tmp_path / 'hive.db'
    errors = []

    def open_it():
        try:
            store.connect(db).close()
        except Exception as e:  # noqa: BLE001 - the test reports every failure of either opener
            errors.append(e)
    openers = [threading.Thread(target=open_it) for _ in range(4)]
    for t in openers:
        t.start()
    for t in openers:
        t.join()
    assert errors == []
    store.connect(db).close()


def test_a_new_file_another_connection_writes_opens_once_the_write_ends(tmp_path, monkeypatch):
    """Switching a file that is not WAL yet to WAL fails at once with "database is locked" while another connection
    writes it, whatever the busy timeout: the race of several openers of one new file. connect retries the switch
    (store.journal_mode_wal); here the write ends at the first retry."""
    db = tmp_path / 'hive.db'
    writer = sqlite3.connect(db, isolation_level=None)
    writer.execute('BEGIN IMMEDIATE')
    sleeps = []
    sleep = store.time.sleep

    def retry(seconds):
        sleeps.append(seconds)
        if writer.in_transaction:
            writer.execute('COMMIT')
        sleep(seconds)
    with monkeypatch.context() as patch:
        patch.setattr(store.time, 'sleep', retry)
        conn = store.connect(db)
    writer.close()
    assert sleeps == [store.WAL_RETRY_S]
    assert conn.execute('PRAGMA journal_mode').fetchone()[0] == 'wal' and store.lacking(conn) == []
    conn.close()


def test_statistics_of_analyze_are_not_a_schema_change(tmp_path):
    db = tmp_path / 'hive.db'
    conn = store.connect(db)
    conn.execute('ANALYZE')
    conn.close()
    store.connect(db).close()
    store.connect_readonly(db).close()


def test_a_store_of_alpha9_gains_the_added_columns_and_its_cards_read_and_take_new_ones(tmp_path):
    db = alpha9_store(tmp_path / 'hive.db')
    with pytest.raises(store.OldStore, match=f"^store {re.escape(str(db))} lacks cards.privileged, runs.end_notice, "
                                             "runs.replaced, runs.answered_model, head_starts of this release: open it once with this release's paseka-hive migrate$"):
        store.connect_readonly(db)
    conn = store.connect(db)
    assert store.lacking(conn) == []
    store.connect_readonly(db).close()
    cards = ALPHA9_STORE['cards']
    assert {api.get(conn, cid)['privileged'] for cid in cards.values()} == {0}
    assert {c['id'] for c in api.listing(conn)} == set(cards.values())
    assert all(api.get(conn, cid)['id'] == cid for cid in cards.values())
    board = api.board(conn, 2_000_000_000.0)
    assert {e['id'] for column in board['columns'].values() for e in column} >= {cards['task'], cards['blocked']}
    child, _ = api.create(conn, title='Part two', goal='The second part', acceptance='true', step=1, source='msg:5',
                          created_by='secretary', parent=cards['epic'], blocked_by=[cards['child']], tag='ops')
    assert api.get(conn, child)['card_class'] == api.get(conn, cards['child'])['card_class']
    conn.close()


@pytest.mark.parametrize('changes', [
    # Columns in another order: an older store that v0.1.0-alpha.9 brought up to its schema by adding them.
    ('ALTER TABLE cards DROP COLUMN tag', 'ALTER TABLE cards ADD COLUMN tag TEXT'),
    # What a newer release adds while this one's dispatcher still runs, and what nothing in the hive reads.
    ('ALTER TABLE cards ADD COLUMN extra TEXT', 'CREATE INDEX cards_extra ON cards(title)', 'CREATE TABLE extra(x)'),
    # A definition of the index that this release does not know: a newer release's.
    ('DROP INDEX runs_reviewer_claim',
     "CREATE UNIQUE INDEX runs_reviewer_claim ON runs(card_id, round) WHERE role='reviewer' AND replaced IS NULL"),
])
def test_a_store_holding_the_schema_in_another_order_or_with_more_opens_as_it_is(tmp_path, changes):
    db = alpha9_store(tmp_path / 'hive.db', *UPGRADE, *changes)
    before = schema(db)
    store.connect_readonly(db).close()
    store.connect(db).close()
    assert schema(db) == before


RUN = """INSERT INTO runs(card_id, round, role, vendor, model, effort, step, prompt, status, started_at)
         VALUES('{card}', {round}, '{role}', 'codex', 'm', 'high', 3, '', '{status}', 1)"""


def reviewed_store(path):
    """A store of v0.1.0-alpha.9 whose task card has a worker run and a stopped reviewer run in round 1 and an ended
    reviewer run in round 2."""
    card = ALPHA9_STORE['cards']['task']
    return alpha9_store(path, RUN.format(card=card, round=1, role='worker', status='exited'),
                        RUN.format(card=card, round=1, role='reviewer', status='interrupted'),
                        RUN.format(card=card, round=2, role='reviewer', status='exited'))


def rows(path):
    """Every row of the store by table, as {column: value} without the columns and tables connect adds."""
    added = {(table, column) for table, column, _ in store.ADDED_COLUMNS}
    conn = sqlite3.connect(path)
    conn.row_factory = sqlite3.Row
    tables = [r[0] for r in conn.execute("SELECT name FROM sqlite_master WHERE type='table'")
              if r[0] not in store.ADDED_TABLES]
    out = {t: [{k: r[k] for k in r.keys() if (t, k) not in added} for r in conn.execute(f'SELECT * FROM {t} ORDER BY rowid')]
           for t in tables}
    conn.close()
    return out


def test_the_upgrade_changes_the_reviewer_index_and_no_row_and_one_reviewer_still_holds_a_round(tmp_path):
    db = reviewed_store(tmp_path / 'hive.db')
    before, kept, card = schema(db), rows(db), ALPHA9_STORE['cards']['task']
    conn = store.connect(db)
    assert rows(db) == kept
    assert {name for _, name, _, sql in set(schema(db)) ^ set(before)} == {'cards', 'runs', 'runs_reviewer_claim', 'head_starts'}
    assert "WHERE role='reviewer' AND replaced IS NULL" in dict((n, q) for _, n, _, q in schema(db))['runs_reviewer_claim']
    # Whatever its status, a reviewer run not marked replaced holds its round; an insert of an earlier release's
    # dispatcher, which knows no such column, is held to the same.
    for round_no in (1, 2):
        with pytest.raises(sqlite3.IntegrityError, match='UNIQUE constraint failed'):
            conn.execute(RUN.format(card=card, round=round_no, role='reviewer', status='exited'))
    conn.execute("UPDATE runs SET replaced=1 WHERE round=1 AND role='reviewer'")
    conn.execute(RUN.format(card=card, round=1, role='reviewer', status='exited'))
    with pytest.raises(sqlite3.IntegrityError, match='UNIQUE constraint failed'):
        conn.execute(RUN.format(card=card, round=1, role='reviewer', status='exited'))
    conn.close()
    after = schema(db)
    store.connect(db).close()
    assert schema(db) == after


def test_the_upgrade_reads_the_table_before_it_takes_the_write_lock(tmp_path, monkeypatch):
    """Making the index reads the whole table, minutes from a busy disk: under the lock only pages already read."""
    ran = []

    class Recorded(store.Connection):
        def execute(self, sql, *args):
            ran.append((sql.split('(')[0], self.in_transaction))
            return super().execute(sql, *args)
    monkeypatch.setattr(store, 'Connection', Recorded)
    db = reviewed_store(tmp_path / 'hive.db')
    store.connect(db).close()
    read = ran.index(('SELECT count', False))
    assert read < ran.index(('BEGIN IMMEDIATE', False)) < ran.index(('CREATE UNIQUE INDEX runs_reviewer_claim ON runs', True))
    ran.clear()
    store.connect(db).close()  # an upgraded store is not read again
    assert not {'SELECT count', 'BEGIN IMMEDIATE'} & {sql for sql, _ in ran}


def test_a_store_with_the_columns_but_the_earlier_index_gets_the_index(tmp_path):
    db = alpha9_store(tmp_path / 'hive.db', *UPGRADE[:-2])
    store.connect(db).close()
    whole = alpha9_store(tmp_path / 'whole.db', *UPGRADE)
    assert schema(db) == schema(whole)


KILLED_AT = """
import os, signal, sys
sys.path.insert(0, sys.argv[1])
from hive import store
class Killed(store.Connection):
    def execute(self, sql, *args):
        if sql.startswith(sys.argv[3]):
            os.kill(os.getpid(), signal.SIGKILL)
        return super().execute(sql, *args)
store.Connection = Killed
store.connect(sys.argv[2])
"""


@pytest.mark.parametrize('statement', [
    'ALTER TABLE runs ADD COLUMN replaced', 'CREATE TABLE IF NOT EXISTS head_starts', 'DROP INDEX runs_reviewer_claim', 'CREATE UNIQUE INDEX runs_reviewer_claim', 'COMMIT'])
def test_an_upgrade_killed_part_way_leaves_the_store_as_it_was_and_the_next_one_completes_it(tmp_path, statement):
    db = reviewed_store(tmp_path / 'hive.db')
    before, kept = schema(db), rows(db)
    done = subprocess.run([sys.executable, '-c', KILLED_AT, str(HERE.parents[1]), str(db), statement],
                          env={**os.environ, 'PYTHONDONTWRITEBYTECODE': '1'}, capture_output=True, text=True, timeout=60)
    assert done.returncode == -signal.SIGKILL, done.stderr
    assert schema(db) == before and rows(db) == kept
    store.connect(db).close()
    assert schema(db) == schema(alpha9_store(tmp_path / 'whole.db', *UPGRADE)) and rows(db) == kept


def test_connections_upgrading_one_store_at_once_upgrade_it_once(tmp_path):
    db = reviewed_store(tmp_path / 'hive.db')
    errors, start = [], threading.Barrier(4)

    def open_it():
        try:
            start.wait()
            store.connect(db).close()
        except Exception as e:  # noqa: BLE001 - the test reports every failure of any opener
            errors.append(e)
    openers = [threading.Thread(target=open_it) for _ in range(4)]
    for t in openers:
        t.start()
    for t in openers:
        t.join()
    assert errors == []
    assert schema(db) == schema(alpha9_store(tmp_path / 'whole.db', *UPGRADE))


@pytest.mark.parametrize('changes,replace,named', [
    (['ALTER TABLE cards DROP COLUMN via'], ('', ''), 'cards.via'),
    (['DROP INDEX cards_board'], ('', ''), 'cards_board'),
    (['DROP TABLE reminders'], ('', ''), 'reminders, reminders_open'),
    ([], (classification.CHECK, NARROW_CHECK), f'cards.card_class {classification.CHECK}'),
])
def test_a_store_older_than_alpha9_is_refused_naming_the_file_and_left_as_it_is(tmp_path, changes, replace, named):
    db = alpha9_store(tmp_path / 'hive.db', *changes, replace=replace)
    before = schema(db)
    for connect in (store.connect, store.connect_readonly):
        with pytest.raises(store.OldStore, match=f'^store {re.escape(str(db))} is older than v0.1.0-alpha.9 '
                                                 fr'\(it lacks {re.escape(named)}\): .*remove the file'):
            connect(db)
    assert schema(db) == before


def test_config_example_loads_with_every_required_key():
    cfg = store.load_config(EXAMPLE)
    assert set(store.REQUIRED_KEYS) <= set(cfg) and set(cfg['texts']) == set(store.TEXTS)


def test_config_example_shows_the_keys_a_hive_reads_with_a_default_of_its_own():
    cfg = store.load_config(EXAMPLE)
    assert cfg['provider_cooldown'] == {'base_s': 60, 'max_s': 3600}
    assert cfg['start_latency'] == start_latency.DEFAULTS
    assert cfg['live_steer_grace_s'] == dispatcher.LIVE_STEER_GRACE_S
    assert {name: vendor['live_input'] for name, vendor in cfg['vendors'].items()} == {'claude': True, 'codex': True}


def test_a_config_from_the_alpha9_template_loads(tmp_path):
    """alpha9_config.toml holds the keys and values of v0.1.0-alpha.9's config.example.toml, which its bootstrap tells
    the owner to write hive.toml from: a later release loads it, so no key of it is required anew or refused."""
    config = tmp_path / 'config.toml'
    config.write_text((HERE / 'alpha9_config.toml').read_text().replace('"texts/', f'"{EXAMPLE.parent}/texts/'))
    cfg = store.load_config(config)
    assert set(store.REQUIRED_KEYS) <= set(cfg) and set(cfg['texts']) == set(store.TEXTS)


def test_a_relative_config_path_is_kept_absolute(tmp_path, monkeypatch):
    """The dispatcher hands cfg['_path'] to the gate and to script runs, which start in a card's workdir: a relative
    HIVE_CONFIG must still name the config there."""
    (tmp_path / 'etc').mkdir()
    config = tmp_path / 'etc' / 'hive.toml'
    config.write_text(EXAMPLE.read_text().replace('"texts/', f'"{EXAMPLE.parent}/texts/'))
    monkeypatch.chdir(tmp_path)
    monkeypatch.setenv('HIVE_CONFIG', 'etc/hive.toml')
    cfg = store.load_config()
    workdir = tmp_path / 'card'
    workdir.mkdir()
    monkeypatch.chdir(workdir)
    assert Path(cfg['_path']).is_absolute() and Path(cfg['_path']) == config
    assert store.load_config(cfg['_path'])['_path'] == cfg['_path']


def test_example_config_ships_daily_runs_off(tmp_path):
    assert store.load_config(EXAMPLE)['vendors']['claude']['daily_runs'] == 0
    config = tmp_path / 'config.toml'
    config.write_text(''.join(l for l in EXAMPLE.read_text().splitlines(keepends=True) if not l.startswith('daily_runs'))
                      .replace('"texts/', f'"{EXAMPLE.parent}/texts/'))
    assert 'daily_runs' not in store.load_config(config)['vendors']['claude']


@pytest.mark.parametrize('value', ['-1', 'true', '1.5', '"140"'])
def test_daily_runs_must_be_a_non_negative_integer(tmp_path, value):
    config = tmp_path / 'config.toml'
    config.write_text(EXAMPLE.read_text().replace('daily_runs = 0 ', f'daily_runs = {value} ', 1)
                      .replace('"texts/', f'"{EXAMPLE.parent}/texts/'))
    with pytest.raises(ValueError, match='config: vendors.claude.daily_runs must be a non-negative integer'):
        store.load_config(config)


def without(text, key):
    """Config text without the top-level `key` or the table `[key]`."""
    out, skipping = [], False
    for line in text.splitlines(keepends=True):
        if line.startswith('['):
            skipping = line.strip() == f'[{key}]'
        if not skipping and not line.startswith(f'{key} ='):
            out.append(line)
    return ''.join(out)


@pytest.mark.parametrize('key', store.REQUIRED_KEYS)
def test_config_without_a_deployment_key_is_refused_naming_it(tmp_path, key):
    config = tmp_path / 'config.toml'
    config.write_text(without(EXAMPLE.read_text(), key))
    with pytest.raises(ValueError, match=f'config: missing key {key}$'):
        store.load_config(config)


@pytest.mark.parametrize('value,error', [
    ('"inbox"', "config: delivery must be one of drop, paseka, got 'inbox'$"),
])
def test_delivery_without_an_adapter_is_refused_at_load(tmp_path, value, error):
    config = tmp_path / 'config.toml'
    config.write_text(EXAMPLE.read_text().replace('delivery = "drop"', f'delivery = {value}'))
    with pytest.raises(ValueError, match=error):
        store.load_config(config)


def example_with(tmp_path, adapter, without_keys=(), key=bytes(32), mode=0o600):
    """The example config selecting `adapter`, with its texts, the fake inbox library, an inbox and a producer key file
    holding `key` at `mode` (none for None) under tmp_path, without the top-level `without_keys`."""
    key_file = tmp_path / 'producer.key'
    if key is not None:
        key_file.write_bytes(key)
        key_file.chmod(mode)
    text = (EXAMPLE.read_text().replace('delivery = "drop"', f'delivery = "{adapter}"')
            .replace('"/srv/hive/keys/hive-producer.key"', f'"{key_file}"').replace('"texts/', f'"{EXAMPLE.parent}/texts/')
            .replace('"/srv/hive/inbox-library"', f'"{HERE / "fake_inbox_library"}"')
            .replace('"/srv/hive/data/owner-inbox"', f'"{tmp_path / "inbox"}"'))
    for key_name in without_keys:
        text = without(text, key_name)
    config = tmp_path / 'config.toml'
    config.write_text(text)
    return config


@pytest.mark.parametrize('adapter,unused', [('drop', ('inbox_socket', 'inbox_producer_key_file')),
                                            ('paseka', ('inbox', 'inbox_library'))])
def test_config_needs_only_the_keys_of_the_selected_adapter(tmp_path, adapter, unused):
    cfg = store.load_config(example_with(tmp_path, adapter, unused))
    assert type(delivery.open_adapter(cfg)) is delivery.ADAPTERS[adapter]


@pytest.mark.parametrize('adapter,key', [('drop', 'inbox'), ('drop', 'inbox_library'),
                                         ('paseka', 'inbox_socket'), ('paseka', 'inbox_producer_key_file')])
def test_config_without_a_key_of_the_selected_adapter_is_refused_naming_it(tmp_path, adapter, key):
    with pytest.raises(ValueError, match=f'config: missing key {key}$'):
        store.load_config(example_with(tmp_path, adapter, [key]))


@pytest.mark.parametrize('key,mode,error', [
    (None, 0o600, 'No such file or directory'),
    (bytes(31), 0o600, 'must hold 32 bytes, got 31'),
    (bytes(33), 0o600, 'must hold 32 bytes, got 33'),
    (bytes(40), 0o600, 'must hold 32 bytes, got 33'),  # a longer file is read no further than its 33rd byte
    (bytes(32), 0o640, r'open to group or others \(mode 640\)'),
    (bytes(32), 0o604, r'open to group or others \(mode 604\)'),
])
def test_bad_producer_key_file_is_refused_at_load_naming_the_key(tmp_path, key, mode, error):
    with pytest.raises(ValueError, match=f'^config: inbox_producer_key_file {re.escape(str(tmp_path))}/producer.key: {error}$'):
        store.load_config(example_with(tmp_path, 'paseka', key=key, mode=mode))


@pytest.mark.parametrize('value,got', [('""', "''"), ('5', '5')])
def test_an_inbox_socket_that_is_no_path_is_refused_at_load_naming_the_key(tmp_path, value, got):
    config = example_with(tmp_path, 'paseka', ['inbox_socket'])
    config.write_text(f'inbox_socket = {value}\n' + config.read_text())
    with pytest.raises(ValueError, match=f'^config: inbox_socket must be a path, got {got}$'):
        store.load_config(config)


@pytest.mark.parametrize('table,error', [
    ('max_tokens = 1\ntimeout_s = 1\n', 'missing key steward.route$'),
    ('route = "Not An Alias"\nmax_tokens = 1\ntimeout_s = 1\n', 'steward.route must be a C4G route alias'),
    ('route = "steward"\ntimeout_s = 1\n', 'missing key steward.max_tokens$'),
    ('route = "steward"\nmax_tokens = 1.5\ntimeout_s = 1\n', 'steward.max_tokens must be a positive number'),
    ('route = "steward"\nmax_tokens = 1\ntimeout_s = 0\n', 'steward.timeout_s must be a positive number'),
])
def test_steward_table_is_checked_at_load(tmp_path, table, error):
    config = tmp_path / 'config.toml'
    config.write_text(without(EXAMPLE.read_text(), 'steward') + '\n[steward]\n' + table)
    with pytest.raises(ValueError, match=error):
        store.load_config(config)


@pytest.mark.parametrize('old,new,error', [
    ('tag_launcher = false\n', '', 'missing key vendors.codex.tag_launcher$'),
    ('tag_launcher = true\n', 'tag_launcher = "yes"\n', "vendors.claude.tag_launcher must be true or false, got 'yes'"),
])
def test_vendor_tag_launcher_is_checked_at_load(tmp_path, old, new, error):
    config = tmp_path / 'config.toml'
    config.write_text(EXAMPLE.read_text().replace(old, new))
    with pytest.raises(ValueError, match=error):
        store.load_config(config)


def test_config_is_required(monkeypatch):
    monkeypatch.delenv('HIVE_CONFIG', raising=False)
    with pytest.raises(ValueError, match='HIVE_CONFIG is not set'):
        store.load_config()


def cli(name):
    spec = importlib.util.spec_from_file_location(name, HERE.parents[1] / 'scripts' / 'hive.py')
    module = importlib.util.module_from_spec(spec)
    spec.loader.exec_module(module)
    return module


def test_migrate_command_makes_the_store_opens_one_of_alpha9_and_refuses_an_older_one(tmp_path, monkeypatch, capsys):
    """`hive.py migrate`, which deploy/install.sh runs with a new release's code before it switches to it
    (ADR-0158): it makes a new store and a second run changes nothing; a store of v0.1.0-alpha.9 gains the columns
    added since; an older store is refused with one stderr line naming it and left as it is."""
    monkeypatch.setenv('HIVE_CONFIG', str(example_with(tmp_path, 'drop')))
    migrate = cli('hive_cli_migrate')
    new, alpha9, old = tmp_path / 'new.db', tmp_path / 'alpha9.db', tmp_path / 'old.db'
    alpha9_store(alpha9)
    alpha9_store(old, 'ALTER TABLE cards DROP COLUMN via')
    for db in (new, new, alpha9):
        monkeypatch.setenv('HIVE_DB', str(db))
        before = schema(db) if db.exists() else None
        assert migrate.main(['migrate']) == 0
        assert capsys.readouterr().out == f'migrated {db}: the store has the schema of this release\n'
        assert before in (None, schema(db)) or db == alpha9
    added = sqlite3.connect(alpha9)
    assert store.lacking(added) == []
    added.close()
    monkeypatch.setenv('HIVE_DB', str(old))
    before = schema(old)
    assert migrate.main(['migrate']) == 1
    out, err = capsys.readouterr()
    assert out == '' and len(err.splitlines()) == 1
    assert err.startswith(f'hive: store {old} is older than v0.1.0-alpha.9 (it lacks cards.via): ')
    assert schema(old) == before


def test_a_config_or_store_the_cli_cannot_read_is_one_line_naming_the_file_or_key(tmp_path, monkeypatch, capsys):
    """The installer puts all `hive.py migrate` prints into its one error line: no traceback, exit 1."""
    monkeypatch.delenv('HIVE_DB', raising=False)
    config, blocked, garbage = example_with(tmp_path, 'drop'), tmp_path / 'a-file', tmp_path / 'garbage.db'
    good = config.read_text()
    blocked.write_text('')
    garbage.write_text('no database ' * 100)
    db = re.search('^db = .*$', good, re.M).group()
    text = re.search('^result_note = .*$', good, re.M).group()
    zone = re.search('^owner_tz = .*$', good, re.M).group()
    main = cli('hive_cli_refusals').main
    for broken, said in [
            (good.replace(text, 'result_note = "absent.txt"'), f"{tmp_path / 'absent.txt'}: No such file or directory"),
            (good.replace(db, f'db = "{blocked}/data/hive.db"'), f'{blocked}/data: Not a directory'),
            (good.replace(db, f'db = "{garbage}"'), f'{garbage}: file is not a database'),
            (good.replace(db, ''), 'config: missing key db'),
            (good.replace('[ladder.', '[stairs.'), 'config: missing key ladder'),
            (good.replace(zone, 'owner_tz = "Nowhere/None"'),
             "config: owner_tz must be an IANA zone of this host, got 'Nowhere/None'"),
            (good + 'half a line\n', f'{config}: Expected ')]:
        assert broken != good
        config.write_text(broken)
        assert main(['--config', str(config), 'migrate']) == 1
        out, err = capsys.readouterr()
        assert out == '' and err.startswith(f'hive: {said}') and len(err.splitlines()) == 1, err
    config.unlink()
    assert main(['--config', str(config), 'migrate']) == 1
    assert capsys.readouterr().err == f'hive: {config}: No such file or directory\n'


def test_gate_timeout_is_the_card_override_else_the_config_else_300():
    assert store.gate_timeout({}) == 300
    assert store.gate_timeout({'gate_timeout_s': 120}) == 120
    assert store.gate_timeout({'gate_timeout_s': 120}, {'gate_timeout': None}) == 120
    assert store.gate_timeout({'gate_timeout_s': 120}, {'gate_timeout': 45.5}) == 45.5
