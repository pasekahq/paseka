"""No secret a head prints reaches its log: the runner's two ways to run a head, and the redactor by itself."""
import io
import json
import os
import subprocess
import sys
import time
from pathlib import Path

import pytest
from test_audit345 import ROOT, create
from test_hive import env  # noqa: F401
from hive import api, heads, redaction, runner, store
from hive.redaction import MASK, Redactor

# Built from parts, so that no line of this file looks like a credential to a secret scanner.
TOKEN = 'gh' + 's_' + 'ABCDEFGHIJKLMNOPQRSTUVWXYZ0123456789'
KEY_FILE = 'via-key-' + 'from-a-file-42'
WEBHOOK = 'whsec' + '-0123456789'
QUOTED = 'pass"word-' + 'with-a-quote'
PEM = ['-----BEGIN RSA ' + 'PRIVATE KEY-----', 'MIIEowIBAAKCAQEA' * 4, 'c2VjcmV0' * 8, 'Ym9keQ' + '==', '-----END RSA ' + 'PRIVATE KEY-----']
BODY = PEM[1:4]

HEAD = '''
import json, os, sys, time
sys.stdin.readline()
say = lambda text: print(text, flush=True)
key = os.environ['VIA_TOKEN']
sys.stdout.write('the key is ' + key[:9]); sys.stdout.flush(); time.sleep(.2); say(key[9:] + ', whole')
say(json.dumps({'type': 'user', 'session_id': 's', 'message': {'content': [{'type': 'tool_result', 'content':
    json.dumps({'client_id': 'Iv1', 'webhook_secret': %(WEBHOOK)r}, indent=1)}]}}))
print(chr(10).join(%(PEM)r), file=sys.stderr, flush=True)
say(json.dumps({'type': 'result', 'session_id': 's', 'is_error': False, 'result': 'utilisé: ' + %(TOKEN)r,
                'usage': {'input_tokens': 12, 'output_tokens': 4}}))
''' % {'WEBHOOK': WEBHOOK, 'PEM': PEM, 'TOKEN': TOKEN}


def head_run(cfg, conn, head, live=False, env_files=None):
    """(card, run id, run directory) of a claimed run whose head is the Python program `head`."""
    cid = create(conn)
    workspace = Path(cfg['workspaces']) / cid
    run_dir = workspace / '.hive' / 'run'
    run_dir.mkdir(parents=True)
    conn.execute("UPDATE cards SET state='running', round=1 WHERE id=?", (cid,))
    rid = conn.execute("""INSERT INTO runs(card_id,round,role,vendor,model,effort,step,prompt,status,started_at,run_dir)
                          VALUES(?,1,'worker','claude','fake','low',1,'','starting',?,?)""",
                       (cid, time.time(), str(run_dir))).lastrowid
    with store.tx(conn):
        store.event(conn, cid, 'claimed', {'run': rid, 'role': 'worker'})
    (run_dir / 'job.json').write_text(json.dumps(dict(
        cwd=str(workspace), report_file='REPORT.md', vendor='claude', role='worker', env={'PATH': os.environ['PATH']},
        env_files=env_files or {}, prompt='go\n', isolation=None, privileged=False, live_input=live,
        model='fake', effort='low', deny_tools=[], argv=[sys.executable, '-c', head])))
    return cid, rid, run_dir


@pytest.mark.parametrize('live', [False, True])
def test_a_head_that_prints_secrets_leaves_none_in_its_log_and_its_answer_is_the_report_as_it_is(env, tmp_path, live):  # noqa: F811
    cfg, conn, d = env
    key = tmp_path / 'via.token'
    key.write_text(KEY_FILE + '\n')
    cid, rid, run_dir = head_run(cfg, conn, HEAD, live, {'VIA_TOKEN': str(key)})
    subprocess.run([sys.executable, '-m', 'hive.runner', '--db', cfg['db'], '--run-id', str(rid)],
                   env=dict(os.environ, PYTHONPATH=str(ROOT)), check=True, capture_output=True)

    run = conn.execute('SELECT * FROM runs WHERE id=?', (rid,)).fetchone()
    log = run_dir / 'head.log'
    text = log.read_text()
    for shown in (text, d.break_context(run)):
        assert not [s for s in (TOKEN, KEY_FILE, KEY_FILE[9:], WEBHOOK, *BODY) if s in shown], shown
    assert f'the key is {MASK}, whole\n' in text
    events = [json.loads(line) for line in text.splitlines() if line.startswith('{')]
    assert json.loads(events[0]['message']['content'][0]['content']) == {'client_id': 'Iv1', 'webhook_secret': MASK}
    assert (run['report'], run['exit_code'], run['tokens_in'], run['tokens_out']) == (f'utilisé: {TOKEN}', 0, 12, 4)
    assert log.stat().st_mode & 0o777 == 0o600
    assert api.get(conn, cid)['runs'][-1]['status'] == 'exited'


def test_the_report_of_a_codex_head_is_its_last_message_as_it_is_and_the_file_is_masked(env):  # noqa: F811
    cfg, conn, _ = env
    head = f"import pathlib, sys; sys.stdin.read(); pathlib.Path('.hive/run/last-message.txt').write_text('password: ' + {TOKEN!r})"
    _, rid, run_dir = head_run(cfg, conn, head)
    job = run_dir / 'job.json'
    job.write_text(json.dumps({**json.loads(job.read_text()), 'vendor': 'codex'}))
    subprocess.run([sys.executable, '-m', 'hive.runner', '--db', cfg['db'], '--run-id', str(rid)],
                   env=dict(os.environ, PYTHONPATH=str(ROOT)), check=True, capture_output=True)
    assert conn.execute('SELECT report FROM runs WHERE id=?', (rid,)).fetchone()['report'] == f'password: {TOKEN}'
    assert TOKEN not in (run_dir / 'last-message.txt').read_text()


def test_the_answer_of_a_claude_head_is_its_root_sessions_last_result():
    log = json.dumps({'type': 'system', 'session_id': 'root'})
    result = lambda text, **more: {'type': 'result', 'session_id': 'root', 'result': text, **more}  # noqa: E731
    assert heads.answer(log, [result('first'), result('last'), result('child', parent_tool_use_id='t'),
                              result('other', session_id='child')]) == 'last'
    assert heads.answer(log, []) is None


def test_a_process_that_keeps_the_heads_output_open_does_not_hold_its_run(env, monkeypatch):  # noqa: F811
    cfg, conn, _ = env
    left = 'import time; time.sleep(1); print("said later", flush=True); time.sleep(20)'
    _, rid, run_dir = head_run(cfg, conn, f"""
import subprocess, sys
print(subprocess.Popen([sys.executable, '-c', {left!r}]).pid, flush=True)
""")
    monkeypatch.setattr(runner.signal, 'signal', lambda *a: None)
    started = time.monotonic()
    assert runner.main(['--db', cfg['db'], '--run-id', str(rid)]) == 0
    assert time.monotonic() - started < 15
    log = run_dir / 'head.log'
    pid = int(log.read_text())
    try:
        assert conn.execute('SELECT status FROM runs WHERE id=?', (rid,)).fetchone()['status'] == 'exited'
        until = time.monotonic() + 10
        while 'said later' not in log.read_text() and time.monotonic() < until:
            time.sleep(.05)
        assert log.read_text() == f'{pid}\nsaid later\n'
    finally:
        os.kill(pid, 9)


def nested(value, levels):
    for _ in range(levels):
        value = json.dumps({'out': value})
    return value


@pytest.mark.parametrize('levels', [0, 1, 2])
def test_a_secret_is_masked_however_deep_its_json_is_quoted(levels):
    out = Redactor([QUOTED]).line((nested(json.dumps({'webhook_secret': WEBHOOK, 'note': QUOTED, 'port': 1}), levels) + '\n').encode())
    for _ in range(levels):
        out = json.loads(out)['out']
    assert json.loads(out) == {'webhook_secret': MASK, 'note': MASK, 'port': 1}


def test_a_snapshot_masks_escaped_json_and_prefixed_names():
    for level in range(3):
        assert WEBHOOK not in redaction.redact(nested(json.dumps({'webhook_secret': WEBHOOK}), level))
    for line in (f'DB_PASS={WEBHOOK} psql', f'app_secret: {WEBHOOK}', f'clientSecret: "{WEBHOOK}"',
                 f'"Authorization": "Basic {WEBHOOK}"', f'client_secret = "{WEBHOOK}"', f'Your new token:\n  {WEBHOOK}\n', f'password: server.{WEBHOOK}', f'password: auth{WEBHOOK}', f'APP_SECRET="one\n{WEBHOOK}"',
                 f'password: "one\n{WEBHOOK}"', f'--password "one\n{WEBHOOK}"', f'"secret_key":\n  "{WEBHOOK}"',
                 f'{"a-long-name-" * 9}db-password: {WEBHOOK}', f'"password": "a\\"{WEBHOOK}"', f"db-password: '{WEBHOOK}"):
        assert MASK in redaction.redact(line) and WEBHOOK not in redaction.redact(line), line


def test_a_failure_and_a_verdict_after_the_name_of_a_secret_stay():
    for line in ('Failed to refresh token: connection refused', 'invalid token: Unauthorized', 'token: HTTP/1.1 401 Unauthorized',
                 'It logs the API token:\nVERDICT: FAIL', 'token: authentication_error', 'token: out of credits',
                 'access token: 400 Bad Request', 'authorization: unauthorized'):
        assert redaction.redact(line) == line


def test_a_secret_split_over_streamed_pieces_is_in_neither():
    def delta(piece):
        return {'method': 'item/agentMessage/delta', 'params': {'threadId': 't', 'itemId': 'i', 'delta': piece}}
    assert json.loads(Redactor().line(json.dumps(delta(TOKEN[:12])).encode())) == delta('[12 characters]')


def test_output_without_a_secret_keeps_its_bytes():
    r = Redactor([KEY_FILE])
    for raw in (b'{"type":"system",  "n": 1.0, "text": "\\u0439 \\ud800"}\n', 'une ligne à part\n'.encode(), b'broken \xff\n',
                b'{"usage": {"input_tokens": 5}, "session_id": "s"}\n', b'{not json}\n', b'no newline', b'BY_PASSED=1\n'):
        assert r.line(raw) == raw


def test_an_event_with_half_a_surrogate_pair_is_masked_and_stays_json():
    out = Redactor([KEY_FILE]).line(json.dumps({'text': f'\ud800 {KEY_FILE}'}).encode() + b'\n')
    assert json.loads(out) == {'text': f'\ud800 {MASK}'}


def test_a_key_block_over_plain_lines_is_masked_to_its_end_or_to_the_first_line_that_is_none():
    def shown(*lines):
        r = Redactor()
        return [r.line(f'{line}\n'.encode()).decode().rstrip('\n') for line in lines]
    assert shown('before', *PEM, 'after') == ['before', *[MASK] * 4, PEM[-1], 'after']
    assert shown(*PEM[:2], 'a line of words', 'done') == [MASK, MASK, 'a line of words', 'done']
    encrypted = [PEM[0], 'Proc-Type: 4,ENCRYPTED', 'DEK-Info: AES-128-CBC,00', '', *PEM[1:]]
    assert shown(*encrypted, 'after') == [*[MASK] * 3, '', *[MASK] * 3, PEM[-1], 'after']
    assert shown(*PEM[:2], PEM[3], '', 'done') == [MASK, MASK, MASK, '', 'done']
    assert not [b for b in BODY if b in ''.join(shown(*(f'{n}\t{line}' for n, line in enumerate(PEM, 1))))]


def test_a_key_block_over_the_strings_of_a_list_is_masked():
    lines = [' keep', *(f'+{line}' for line in PEM), ' keep too']
    out = json.loads(Redactor().line(json.dumps({'patch': [{'lines': lines}]}).encode()))
    assert out == {'patch': [{'lines': [' keep', f'+{MASK}', *[MASK] * 4, ' keep too']}]}


def test_a_key_block_without_its_end_is_masked_as_far_as_it_looks_like_one():
    for prefix in ('key.pem-2-', '> ', '# ', 'web_1  | 2026-12-30T10:00:00Z ', '"', '\x1b[32m', '2\\t'):
        shown = redaction.redact('\n'.join(prefix + line for line in PEM[:3]))
        assert not [b for b in BODY[:2] if b[:40] in shown], shown
    for cut in ('\n'.join(PEM[:3]), '\n'.join(PEM[:2]) + '\n' + PEM[2][:9], ' '.join(PEM[:3]), json.dumps('\n'.join(PEM[:3]))):
        assert not [b for b in (*BODY[:2], BODY[1][:9]) if b in redaction.redact(cut)], cut
    assert redaction.redact(f'The diff adds {PEM[0]}\nVERDICT: FAIL') == f'The diff adds {MASK}\nVERDICT: FAIL'


def test_the_values_of_a_heads_environment(tmp_path):
    socket = tmp_path / 'agent.sock'
    socket.touch()
    env = {'SSH_AUTH_SOCK': str(socket), 'GIT_AUTHOR_NAME': 'paseka-agent', 'ANTHROPIC_AUTH_TOKEN': KEY_FILE, 'AWS_SECRET': '/not/a/path'}
    assert redaction.head_secrets(env, {'K': WEBHOOK}) == {KEY_FILE, '/not/a/path', WEBHOOK}
    assert Redactor(['short', 'first line of it\nxyz']).text('short, first line of it, xyz') == f'short, {MASK}, xyz'


def pumped(data, log):
    """What `heard` got of the output `data` once a pump has copied it into `log`."""
    out, into = os.pipe()
    out = open(out, 'rb')
    heard = []
    pump = redaction.Pump(out, log, Redactor(), heard.append)
    pump.start()
    with open(into, 'wb') as pipe:
        pipe.write(data)
    pump.join(timeout=10)
    out.close()
    return heard


def test_a_line_that_cannot_be_redacted_is_withheld_and_the_next_one_read(monkeypatch):
    line = Redactor.line

    def failing(self, raw):
        if b'bad' in raw:
            raise RuntimeError('no')
        return line(self, raw)
    monkeypatch.setattr(Redactor, 'line', failing)
    log = io.BytesIO()
    assert pumped(b'one\nbad\n\ntwo', log) == [b'one\n', b'bad\n', b'\n', b'two', None]
    assert log.getvalue() == b'one\n' + redaction.WITHHELD + b'\ntwo'


class SmallDisk(io.BytesIO):
    """Takes ten bytes of the line `one`, then nothing of it; everything else whole."""

    def write(self, data):
        data = bytes(data)
        if b'one' in data:
            return super().write(data[:10])
        if b'tail' in data:
            raise OSError(28, 'No space left on device')
        return super().write(data)


def test_a_line_the_disk_took_in_part_does_not_run_into_the_next():
    log = SmallDisk()
    pumped(b'{"a": "one, tail"}\n{"b": 2}\n{"c": 3}\n', log)
    assert log.getvalue() == b'{"a": "one\n{"b": 2}\n{"c": 3}\n'


def test_a_full_disk_loses_the_log_and_not_the_run(env, monkeypatch):  # noqa: F811
    """The log is on /dev/full: every write fails, and so would the flush of a buffer when it is closed."""
    with open('/dev/full', 'wb', buffering=0) as log:
        assert pumped(b'one\ntwo\n', log) == [b'one\n', b'two\n', None]
    cfg, conn, _ = env
    _, rid, run_dir = head_run(cfg, conn, "open('REPORT.md', 'w').write('RESULT: done'); print('lost')")
    monkeypatch.setattr(runner, 'owner_only', lambda path, flags: os.open('/dev/full', os.O_WRONLY))
    monkeypatch.setattr(runner.signal, 'signal', lambda *a: None)
    (run_dir / 'head.log').touch()
    assert runner.main(['--db', cfg['db'], '--run-id', str(rid)]) == 0
    run = conn.execute('SELECT * FROM runs WHERE id=?', (rid,)).fetchone()
    assert (run['status'], run['report']) == ('exited', 'RESULT: done')


@pytest.mark.parametrize('end', ["'.', end=''", "'.'"])
def test_a_leftover_that_goes_on_writing_does_not_hold_the_run(env, monkeypatch, end):  # noqa: F811
    """The head falls silent, writes its result and is gone at once; what it left running writes all the time."""
    cfg, conn, _ = env
    monkeypatch.setattr(runner.signal, 'signal', lambda *a: None)
    result = json.dumps({'type': 'result', 'session_id': 's', 'is_error': False, 'result': 'RESULT: done', 'usage': {}})
    _, rid, _ = head_run(cfg, conn, f"""
import os, subprocess, sys, time
left = "import time\\nfor _ in range(200): print({end}, flush=True); time.sleep(.1)"
subprocess.Popen([sys.executable, '-c', left])
time.sleep(1.2)
os.write(1, {(chr(10) + result + chr(10)).encode()!r})
os._exit(0)
""")
    started = time.monotonic()
    assert runner.main(['--db', cfg['db'], '--run-id', str(rid)]) == 0
    assert time.monotonic() - started < 10
    assert conn.execute('SELECT report FROM runs WHERE id=?', (rid,)).fetchone()['report'] == 'RESULT: done'


@pytest.mark.parametrize('live', [False, True])
def test_a_last_line_without_its_newline_is_kept(env, monkeypatch, live):  # noqa: F811
    cfg, conn, _ = env
    line = Redactor.line

    def slow(self, raw):
        time.sleep(1)
        return line(self, raw)
    monkeypatch.setattr(Redactor, 'line', slow)
    monkeypatch.setattr(runner.signal, 'signal', lambda *a: None)
    result = {'type': 'result', 'session_id': 's', 'is_error': False, 'result': 'RESULT: done', 'usage': {}}
    _, rid, _ = head_run(cfg, conn, f"import os; os.write(1, {json.dumps(result).encode()!r}); os._exit(0)", live)
    assert runner.main(['--db', cfg['db'], '--run-id', str(rid)]) == 0
    assert conn.execute('SELECT report FROM runs WHERE id=?', (rid,)).fetchone()['report'] == 'RESULT: done'


def test_a_run_waits_for_its_last_output_to_be_redacted(env, monkeypatch):  # noqa: F811
    cfg, conn, _ = env
    line = Redactor.line

    def slow(self, raw):
        if b'big' in raw:
            time.sleep(1)
        return line(self, raw)
    monkeypatch.setattr(Redactor, 'line', slow)
    monkeypatch.setattr(runner.signal, 'signal', lambda *a: None)
    result = {'type': 'result', 'session_id': 's', 'is_error': False, 'result': 'RESULT: done', 'usage': {'input_tokens': 12}}
    _, rid, _ = head_run(cfg, conn, f"""
import subprocess, sys
subprocess.Popen([sys.executable, '-c', 'import time; time.sleep(8)'])
print({json.dumps({'text': 'big'})!r}, {json.dumps(result)!r}, sep=chr(10), flush=True)
""")
    assert runner.main(['--db', cfg['db'], '--run-id', str(rid)]) == 0
    run = conn.execute('SELECT * FROM runs WHERE id=?', (rid,)).fetchone()
    assert (run['report'], run['tokens_in']) == ('RESULT: done', 12)


def test_long_output_without_a_secret_is_read_in_linear_time():
    """Each text was quadratic in a pattern with an unbounded prefix: many minutes for 200 KB."""
    started = time.monotonic()
    for text in ('a.' * 100_000, 'a-' * 100_000, '-' * 200_000, 'token' * 40_000, 'A_KEY' * 40_000, '\\' * 200_000,
                 '+' * 200_000, PEM[0] + '+' * 200_000, f'a.rs: {PEM[0]}\n' * 6_000):
        shown = MASK if text.startswith(PEM[0]) else text.replace(PEM[0], MASK)
        assert redaction.redact(text) == shown
    assert time.monotonic() - started < 30
