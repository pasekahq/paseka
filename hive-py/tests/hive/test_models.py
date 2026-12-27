"""Model families of the ladder and the model that answers a run (ADR-0068, amendment of 2026-12-27): a ladder entry names
a family or pins an id, the head gets that name as it is, and a run is shown with its family until its first answer names
the model."""
import json
import os
import sqlite3
import subprocess
import sys

import pytest
from test_hive import ROOT, env, events_of, live, mk, run_of, tick_until_terminal, workers  # noqa: F401
from test_live_steer import enable, wait_for
from hive import api, heads, inspect, store


def ladder(tmp_path, claude):
    """The test config with step 1's Claude head `claude`."""
    config = tmp_path / 'families.toml'
    text = (tmp_path / 'config.toml').read_text()
    old = 'claude = { model = "claude-sonnet-5-5", effort = "medium" }'
    assert old in text
    config.write_text(text.replace(old, f'claude = {{ {claude}, effort = "medium" }}'))
    return config


@pytest.mark.parametrize('head, model', [
    ('family = "sonnet"', 'sonnet'), ('model = "sonnet"', 'sonnet'), ('model = "claude-sonnet-5-5"', 'claude-sonnet-5-5')])
def test_a_ladder_head_names_a_family_or_pins_an_id_and_the_cli_gets_that_name(env, tmp_path, head, model):
    cfg = store.load_config(ladder(tmp_path, head))
    assert heads.head_for(cfg, 1, 'claude') == {'vendor': 'claude', 'model': model, 'effort': 'medium'}
    argv = heads.command(cfg, 'claude', model, 'medium', tmp_path, tmp_path, [])
    assert argv[argv.index('--model') + 1] == model


@pytest.mark.parametrize('head, says', [
    ('family = "sonet"', "config: ladder.1.claude.family must be one of opus, sonnet, haiku, got 'sonet'"),
    ('family = "sol"', "config: ladder.1.claude.family must be one of opus, sonnet, haiku, got 'sol'"),
    ('family = "opus", model = "claude-opus-5-5"', 'config: ladder.1.claude needs exactly one of model and family')])
def test_an_unknown_family_or_a_family_beside_a_model_is_a_config_error(env, tmp_path, head, says):
    with pytest.raises(ValueError, match=f'^{says}$'):
        store.load_config(ladder(tmp_path, head))


def test_the_example_config_names_families():
    cfg = store.load_config(ROOT / 'config.example.toml')
    for step in cfg['ladder'].values():
        assert all(head['model'] in heads.FAMILIES[vendor] for vendor, head in step.items())


@pytest.mark.parametrize('vendor, model, family', [
    ('claude', 'claude-opus-5-6', 'opus'), ('claude', 'claude-opus-6', 'opus'), ('claude', 'opus', 'opus'),
    ('claude', 'claude-haiku-4-5-20251001', 'haiku'), ('claude', 'claude-large', None), ('claude', 'sol', None),
    ('codex', 'gpt-6.2-sol', 'sol'), ('codex', 'gpt-6-luna', 'luna'), ('codex', 'gpt-6-sol-2026-12-01', 'sol'),
    ('codex', 'gpt-5.5', None), ('codex', 'codex-large', None), ('engine', 'engine', None), ('script', '', None)])
def test_a_run_is_shown_with_its_family_until_an_answer_names_the_model(vendor, model, family):
    assert heads.family_of(vendor, model) == family
    run = {'vendor': vendor, 'model': model, 'answered_model': None}
    assert heads.shown_model(run) == (family or model)
    assert heads.shown_model(dict(run, answered_model='m-7')) == 'm-7'


def test_a_running_card_shows_the_model_of_its_answers_and_follows_a_change(env, live):
    cfg, conn, d = env
    enable(cfg, 'claude')
    assert cfg['ladder'][1]['claude']['model'] == 'claude-sonnet-5-5', 'a version that never answers here'
    cid = mk(conn, '[ok] [models] [hold-live] real model', assignee='claude', executors=heads.executors(cfg))
    d.tick()
    rid = run_of(conn, cid, 1)['id']
    wait_for(lambda: run_of(conn, cid, 1)['answered_model'])
    run = run_of(conn, cid, 1)
    assert (run['status'], run['model'], run['answered_model']) == ('running', 'claude-sonnet-5-5', 'claude-sonnet-5-6')
    [shown] = inspect.rounds(conn, cid)[0]['runs']
    assert (shown['model'], shown['configured_model']) == ('claude-sonnet-5-6', 'claude-sonnet-5-5')
    text = subprocess.run([sys.executable, str(ROOT / 'scripts' / 'hive.py'), 'show', cid], capture_output=True, text=True,
                          env={**os.environ, 'HIVE_CONFIG': str(cfg['_path'])}, timeout=60).stdout
    assert 'claude:claude-sonnet-5-6/medium running' in text
    api.steer(conn, cid, 'go on', actor='owner')
    wait_for(lambda: events_of(conn, cid, 'steer_live'))
    (live.ws(cid) / 'finish-live').touch()
    live.finish(rid)
    assert tick_until_terminal(d, conn, cid) == 'done'
    run = run_of(conn, cid, 1)
    assert run['answered_model'] == 'claude-sonnet-5-7'
    assert json.loads(run['tokens_json'])['models'] == ['claude-sonnet-5-6', 'claude-sonnet-5-7']
    assert [e['data'] for e in events_of(conn, cid, 'run_model')] == [
        {'run': rid, 'asked': 'claude-sonnet-5-5', 'model': m} for m in ('claude-sonnet-5-6', 'claude-sonnet-5-7')]
    assert events_of(conn, cid, 'run_finished')[-1]['data']['model'] == 'claude-sonnet-5-7'


def test_a_codex_run_records_the_version_its_server_names_and_a_reroute():
    started = {'id': 2, 'result': {'thread': {'id': 't'}, 'model': 'gpt-6.2-sol'}}
    rerouted = {'method': 'model/rerouted', 'params': {'threadId': 't', 'fromModel': 'gpt-6.2-sol', 'toModel': 'gpt-6.1-terra'}}
    log = '\n'.join(map(json.dumps, [started, rerouted]))
    assert heads.answered_models('codex', log) == ['gpt-6.2-sol', 'gpt-6.1-terra']
    family = {'id': 2, 'result': {'thread': {'id': 't'}, 'model': 'sol'}}
    assert heads.answered_models('codex', json.dumps(family)) == [], 'the name it was given is no version'


def test_a_one_shot_head_records_the_model_too(env, live, tmp_path):
    cfg, conn, d = env
    script = tmp_path / 'bin' / 'one-shot'
    lines = [{'type': 'system', 'subtype': 'init', 'session_id': 'root', 'model': 'sonnet'},
             {'type': 'assistant', 'session_id': 'root', 'message': {'model': 'claude-sonnet-5-6', 'content': []}},
             {'type': 'result', 'is_error': False, 'session_id': 'root', 'result': 'done',
              'usage': {'input_tokens': 1, 'output_tokens': 1}, 'modelUsage': {'claude-sonnet-5-5': {}}}]
    printed = ''.join(f"echo '{json.dumps(line)}'\n" for line in lines)
    script.write_text(f'#!/bin/sh\ncat >/dev/null\n{printed}echo 42 > out.txt\necho done > REPORT.md\n')
    script.chmod(0o755)
    cfg['vendors']['claude']['binary'] = [str(script)]
    cid = mk(conn, 'one shot', assignee='claude', executors=heads.executors(cfg))
    d.tick()
    live.finish(run_of(conn, cid, 1)['id'])
    assert tick_until_terminal(d, conn, cid) == 'done'
    [run] = workers(api.get(conn, cid))
    assert run['answered_model'] == 'claude-sonnet-5-6'
    assert json.loads(run['tokens_json'])['models'] == ['claude-sonnet-5-6']


def test_a_via_map_written_for_a_version_holds_for_its_family(env, tmp_path):
    cfg, _, _ = env
    cfg['via'] = {'paid': {'vendor': 'claude', 'env': {}, 'env_files': {}, 'models': {'claude-opus-5-5': 'key-large'}}}
    store.check_via(cfg)
    for asked, sent in (('opus', 'key-large'), ('claude-opus-5-5', 'key-large'), ('sonnet', 'sonnet')):
        argv = heads.command(cfg, 'claude', asked, 'medium', tmp_path, tmp_path, [], via='paid')
        assert argv[argv.index('--model') + 1] == sent


def test_a_pin_by_id_takes_the_heads_of_its_family(env, tmp_path):
    cfg = store.load_config(ladder(tmp_path, 'family = "sonnet"'))
    assert api.normalize_model_pin(cfg, 'claude-sonnet-5-6', None, 1, None) == ('claude', 'medium')
    assert api.normalize_model_pin(cfg, 'claude-sonnet-5-5', None, 2, None) == ('claude', 'high'), 'the ladder names it'
    with pytest.raises(api.CardError, match='unknown model'):
        api.normalize_model_pin(cfg, 'claude-haiku-5-5', None, 1, None)


def test_a_locked_store_costs_the_shown_model_and_not_the_head(env, monkeypatch, capsys):
    _, conn, _ = env

    def locked(*_):
        raise sqlite3.OperationalError('database is locked')
    monkeypatch.setattr(store, 'tx', locked)
    assert heads.record_model(conn, {'id': 7, 'card_id': 'c', 'model': 'opus'}, 'claude-opus-5-6') is False
    assert 'the model of run 7 is not recorded: database is locked' in capsys.readouterr().err
