#!/usr/bin/env python3
"""Fake engine client of the hive's `engine` executor: `fake_engine.py STATE VERB JOB [--json]`.

Every call is appended to STATE/calls.jsonl, a `steer` or `answer` call with the text it read on stdin. `get JOB --json`
exits 2 until STATE/reply-JOB.json exists, then prints it. `status JOB --json` prints STATE/status.json. `cancel JOB`,
`rerun JOB`, `steer JOB` and `answer JOB` exit 0. `get`, `cancel`, `rerun`, `steer` and `answer` exit 1 while
STATE/VERB-mode reads `fail`, and exit 1 with the real client's line of an engine that holds no such turn (C6 404
not_found) while it reads `gone`. Any other verb, `send` among them, exits 1.
"""
import json
import sys
from pathlib import Path

state = Path(sys.argv[1])
verb, args = sys.argv[2], sys.argv[3:]
state.mkdir(parents=True, exist_ok=True)
call = {'cmd': verb, 'args': args}
if verb in ('steer', 'answer'):
    call['stdin'] = sys.stdin.read()
with (state / 'calls.jsonl').open('a') as f:
    f.write(json.dumps(call, ensure_ascii=False) + '\n')


def mode(name):
    path = state / f'{name}-mode'
    return path.read_text().strip() if path.exists() else None


def failing(name):
    if mode(name) == 'gone':
        print('paseka-engine turn: detached_turn: 404 not_found: no detached turn has this id', file=sys.stderr)
        sys.exit(1)
    return mode(name) == 'fail'


if verb == 'get':
    if failing(verb):
        print('get refused', file=sys.stderr)
        sys.exit(1)
    reply = state / f'reply-{args[0]}.json'
    if not reply.exists():
        print('(turn running)')
        sys.exit(2)
    print(reply.read_text())
    sys.exit(0)
if verb == 'status':
    print((state / 'status.json').read_text())
    sys.exit(0)
if verb in ('cancel', 'rerun', 'steer', 'answer'):
    if failing(verb):
        print(f'{verb} refused', file=sys.stderr)
        sys.exit(1)
    sys.exit(0)
print(f'unsupported verb {verb}', file=sys.stderr)
sys.exit(1)
