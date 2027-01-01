"""A card's own access path of its heads (`create --via NAME`, config [via.<name>]): its heads run only on the via's
vendor with the via's environment, its secret keys read from files at launch and its models mapped; every other card
runs as before, without them; a via card never falls back to the plain vendor or another one."""
import json
import sys
from pathlib import Path

import pytest
from test_hive import EXECUTORS, FAKE, env, kinds, mk, run_heads_inline, tick_until_terminal  # noqa: F401
from hive import api, heads, store

VIA = 'paid_key'


def install_via(cfg, tmp_path, token='synthetic-client-token'):
    """A [via.paid_key] on claude and launchers that log vendor, model and the via keys of their environment; returns a
    reader of the log as [(vendor, model, base_url or None, token or None)]."""
    token_file = tmp_path / 'via.token'
    token_file.write_text(token + '\n')
    cfg['via'] = {VIA: {'vendor': 'claude', 'env': {'VIA_BASE_URL': 'http://127.0.0.1:1'},
                        'env_files': {'VIA_TOKEN': str(token_file)},
                        'models': {'claude-small': 'key-small', 'claude-large': 'key-large'}}}
    store.check_via(cfg)
    log = tmp_path / 'launches.log'
    for vendor in heads.VENDORS:
        script = tmp_path / 'bin' / f'launcher-{vendor}'
        script.write_text('#!/bin/sh\nm=-\nprev=\nfor a in "$@"; do\n'
                          '  if [ "$prev" = --model ] || [ "$prev" = -m ]; then m="$a"; fi\n  prev="$a"\ndone\n'
                          f'echo "{vendor} $m ${{VIA_BASE_URL:--}} ${{VIA_TOKEN:--}}" >> {log}\n'
                          f'exec {sys.executable} {FAKE} "$@"\n')
        script.chmod(0o755)
        cfg['vendors'][vendor]['binary'] = [str(script)]

    def launches():
        lines = log.read_text().split('\n')[:-1] if log.exists() else []
        return [tuple(None if f == '-' else f for f in line.split(' ')) for line in lines]
    return launches, token_file


def heads_of(conn, cid):
    return [(r['role'], r['vendor']) for r in api.get(conn, cid)['runs']]


def test_via_heads_get_the_via_env_token_and_route_and_other_cards_do_not(env, tmp_path):
    cfg, conn, d = env
    cfg['review_same_vendor_fallback'] = True
    launches, _ = install_via(cfg, tmp_path)
    run_heads_inline(cfg, d)
    via = mk(conn, '[ok] via', review=True, via=VIA, cfg=cfg)
    assert api.card_row(conn, via)['via'] == VIA
    assert tick_until_terminal(d, conn, via) == 'done'
    assert heads_of(conn, via) == [('worker', 'claude'), ('reviewer', 'claude')]
    model = cfg['ladder'][1]['claude']['model']
    routed = cfg['via'][VIA]['models'].get(model, model)
    assert launches() == [('claude', routed, 'http://127.0.0.1:1', 'synthetic-client-token')] * 2
    plain = mk(conn, '[ok] plain', review=True)
    assert tick_until_terminal(d, conn, plain) == 'done'
    assert all(base is None and token is None for _, _, base, token in launches()[2:])
    assert len(launches()) == 4


def test_the_review_of_a_via_card_runs_on_the_vias_vendor_without_the_same_vendor_opt_in(env, tmp_path):
    cfg, conn, d = env
    assert 'review_same_vendor_fallback' not in cfg
    launches, _ = install_via(cfg, tmp_path)
    run_heads_inline(cfg, d)
    via = mk(conn, '[ok] reviewed via', review=True, via=VIA, cfg=cfg)
    assert tick_until_terminal(d, conn, via) == 'done'
    assert heads_of(conn, via) == [('worker', 'claude'), ('reviewer', 'claude')]
    assert {token for *_, token in launches()} == {'synthetic-client-token'}


def test_the_review_of_a_tagged_via_card_may_run_on_the_vias_vendor(env, tmp_path):
    cfg, conn, d = env
    install_via(cfg, tmp_path)
    run_heads_inline(cfg, d)
    via = mk(conn, '[ok] tagged via', review=True, via=VIA, tag='work', cfg=cfg)
    assert tick_until_terminal(d, conn, via) == 'done'
    assert heads_of(conn, via) == [('worker', 'claude'), ('reviewer', 'claude')]


def test_a_tagged_via_card_blocks_when_the_vias_vendor_has_no_tag_launcher(env, tmp_path):
    cfg, conn, d = env
    install_via(cfg, tmp_path)
    cfg['vendors']['claude']['tag_launcher'], cfg['vendors']['codex']['tag_launcher'] = False, True
    cid = mk(conn, '[ok] tagged via', via=VIA, tag='work', cfg=cfg)
    d.tick()
    card = api.card_row(conn, cid)
    assert (card['state'], card['wait_reason']) == ('blocked', api.WAIT_TAG)


def test_job_file_holds_no_secret_of_the_via(env, tmp_path):
    cfg, conn, d = env
    install_via(cfg, tmp_path)
    run_heads_inline(cfg, d)
    cid = mk(conn, '[ok] via job', via=VIA, cfg=cfg)
    assert tick_until_terminal(d, conn, cid) == 'done'
    jobs = [json.loads((Path(r['run_dir']) / 'job.json').read_text())
            for r in conn.execute('SELECT run_dir FROM runs WHERE card_id=?', (cid,))]
    assert jobs and all('synthetic-client-token' not in json.dumps(j) for j in jobs)
    assert all(j['env_files'] == {'VIA_TOKEN': str(tmp_path / 'via.token')} for j in jobs)


def test_a_missing_token_file_fails_the_launch_and_never_runs_without_it(env, tmp_path):
    cfg, conn, d = env
    launches, token_file = install_via(cfg, tmp_path)
    token_file.unlink()
    run_heads_inline(cfg, d)
    cid = mk(conn, '[ok] via without token', via=VIA, cfg=cfg)
    for _ in range(3):
        d.tick()
    assert launches() == []
    runs = conn.execute('SELECT status, error FROM runs WHERE card_id=?', (cid,)).fetchall()
    assert runs and all(r['status'] == 'failed_launch' and 'via.token' in r['error'] for r in runs)


def test_via_card_never_runs_on_another_vendor_or_under_the_vendor_cooldown(env, tmp_path):
    cfg, conn, d = env
    launches, _ = install_via(cfg, tmp_path)
    run_heads_inline(cfg, d)
    now = 1000.0
    store.meta_set(conn, heads.cooldown_key('claude'), {'failures': 1, 'until': now + 3600})
    allowed, why = heads.allowed_vendors(conn, cfg, 1, {'claude': 0.0}, now, tag=None, via=VIA)
    assert allowed == ['claude']
    assert why['codex'] == f'via {VIA} runs heads only on vendor claude'
    plain, _ = heads.allowed_vendors(conn, cfg, 1, {}, now, tag=None)
    assert 'claude' not in plain
    store.meta_set(conn, heads.cooldown_key('claude', VIA), {'failures': 1, 'until': now + 3600})
    allowed, why = heads.allowed_vendors(conn, cfg, 1, {}, now, tag=None, via=VIA)
    assert allowed == [] and why['claude'].startswith('provider cooldown')


def test_provider_failure_of_a_via_head_cools_down_only_the_via_and_fails_over_nowhere(env, tmp_path):
    cfg, conn, d = env
    cfg['provider_cooldown'] = {'base_s': 10, 'max_s': 10}
    now = [1000.0]
    d.clock = lambda: now[0]
    launches, _ = install_via(cfg, tmp_path)
    run_heads_inline(cfg, d)
    cid = mk(conn, '[ok] [provider429] via outage', via=VIA, cfg=cfg)
    d.tick()
    d.tick()
    assert [vendor for vendor, *_ in launches()] == ['claude']
    assert 'provider_failover' not in kinds(conn, cid)
    assert store.meta_get(conn, heads.cooldown_key('claude', VIA))[0] is not None
    assert store.meta_get(conn, heads.cooldown_key('claude'))[0] is None


@pytest.mark.parametrize('kw,error', [
    ({'via': 'unknown'}, 'via unknown is not configured'),
    ({'via': 'Bad Name'}, 'via must match'),
    ({'via': VIA, 'assignee': 'codex', 'executors': EXECUTORS}, f'via {VIA} runs heads only on vendor claude'),
])
def test_create_refuses_an_unknown_via_or_one_off_its_vendor(env, tmp_path, kw, error):
    cfg, conn, _ = env
    install_via(cfg, tmp_path)
    with pytest.raises(api.CardError, match=error):
        mk(conn, 'refused', cfg=cfg, **kw)


@pytest.mark.parametrize('via,error', [
    ({'x': {'env': {}}}, 'missing key via.x.vendor'),
    ({'x': {'vendor': 'other'}}, 'via.x.vendor must be a configured head vendor'),
    ({'x': {'vendor': 'claude', 'env_files': {'K': 'relative'}}}, 'must be an absolute path'),
    ({'x': {'vendor': 'claude', 'env': {'K': 1}}}, 'via.x.env must be a table of strings'),
    ({'x': {'vendor': 'claude', 'extra': 1}}, 'unknown keys extra'),
    ({'X': {'vendor': 'claude'}}, 'the name must match'),
])
def test_via_config_is_checked_at_load(env, via, error):
    cfg, _, _ = env
    cfg['via'] = via
    with pytest.raises(ValueError, match=error):
        store.check_via(cfg)
