"""The store's one schema (store.SCHEMA: made in a new file, refused in a store of any other schema) and the config
checks at load."""
import importlib.util
import re
import sqlite3
import threading
from pathlib import Path

import pytest
from hive import delivery, store

HERE = Path(__file__).resolve().parent
EXAMPLE = HERE.parents[1] / 'config.example.toml'


def schema(path):
    conn = sqlite3.connect(path)
    rows = sorted(tuple(r) for r in conn.execute('SELECT type, name, tbl_name, sql FROM sqlite_master'))
    conn.close()
    return rows


def test_a_new_store_gets_the_schema_and_a_second_connect_changes_nothing(tmp_path):
    db = tmp_path / 'hive.db'
    store.connect(db).close()
    made = schema(db)
    assert {name: (kind, table, sql) for kind, name, table, sql in made} == store.schema()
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


def test_statistics_of_analyze_are_not_a_schema_change(tmp_path):
    db = tmp_path / 'hive.db'
    conn = store.connect(db)
    conn.execute('ANALYZE')
    conn.close()
    store.connect(db).close()
    store.connect_readonly(db).close()


@pytest.mark.parametrize('change,named', [
    ('ALTER TABLE cards DROP COLUMN via', 'cards'),
    ('DROP INDEX cards_board', 'cards_board'),
    ('DROP TABLE reminders', 'reminders, reminders_open, sqlite_autoindex_reminders_1'),
    ('CREATE INDEX extra ON cards(title)', 'extra'),
])
def test_a_store_of_another_schema_is_refused_naming_the_file_and_left_as_it_is(tmp_path, change, named):
    db = tmp_path / 'hive.db'
    store.connect(db).close()
    conn = sqlite3.connect(db)
    conn.execute(change)
    conn.commit()
    conn.close()
    before = schema(db)
    for connect in (store.connect, store.connect_readonly):
        with pytest.raises(store.ForeignStore, match=f'^store {re.escape(str(db))} has the schema of another release '
                                                     fr'\(it differs in {re.escape(named)}\); .*remove the file'):
            connect(db)
    assert schema(db) == before


def test_config_example_loads_with_every_required_key():
    cfg = store.load_config(EXAMPLE)
    assert set(store.REQUIRED_KEYS) <= set(cfg) and set(cfg['texts']) == set(store.TEXTS)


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
    (bytes(32), 0o640, r'open to group or others \(mode 640\)'),
    (bytes(32), 0o604, r'open to group or others \(mode 604\)'),
])
def test_bad_producer_key_file_is_refused_at_load_naming_the_key(tmp_path, key, mode, error):
    with pytest.raises(ValueError, match=f'^config: inbox_producer_key_file {re.escape(str(tmp_path))}/producer.key: {error}$'):
        store.load_config(example_with(tmp_path, 'paseka', key=key, mode=mode))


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


def test_migrate_command_makes_the_store_and_refuses_one_of_another_schema(tmp_path, monkeypatch, capsys):
    """`hive.py migrate`, which deploy/install.sh runs with a new release's code before it switches to it
    (ADR-0158): it makes a new store, a second run changes nothing, and a store of another schema is refused with one
    stderr line naming it and left as it is."""
    db = tmp_path / 'hive.db'
    monkeypatch.setenv('HIVE_CONFIG', str(example_with(tmp_path, 'drop')))
    monkeypatch.setenv('HIVE_DB', str(db))
    migrate = cli('hive_cli_migrate')
    for _ in range(2):
        assert migrate.main(['migrate']) == 0
        assert capsys.readouterr().out == f'migrated {db}: the store has the schema of this release\n'
    made = schema(db)
    conn = sqlite3.connect(db)
    conn.execute('ALTER TABLE cards DROP COLUMN via')
    conn.commit()
    conn.close()
    before = schema(db)
    assert migrate.main(['migrate']) == 1
    out, err = capsys.readouterr()
    assert out == '' and len(err.splitlines()) == 1
    assert err.startswith(f'hive: store {db} has the schema of another release (it differs in cards); ')
    assert schema(db) == before != made
