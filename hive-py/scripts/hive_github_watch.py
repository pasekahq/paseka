#!/usr/bin/env python3
"""One poll of an organization's public GitHub events: each new outside issue, pull request, comment, claim or
review goes once into the owner inbox through the hive's delivery adapter (hive/github_watch.py). No model runs.

The delivery adapter and its keys come from the hive's config (--config or HIVE_CONFIG). The GitHub App is --app-id
and --app-key (its private key file), and --installation its installation id (looked up on --org when left out).
Prints one JSON summary line; exit 1 when the stream could not be read or an event not handed over.
"""
import argparse
import json
from pathlib import Path
import sys
import time

sys.path.insert(0, str(Path(__file__).resolve().parents[1]))
from hive import delivery, github_watch, store  # noqa: E402


def main(argv=None):
    p = argparse.ArgumentParser(description=__doc__)
    p.add_argument('--config')
    p.add_argument('--org', required=True)
    p.add_argument('--state', required=True, type=Path, help='the JSON state file')
    p.add_argument('--app-id', required=True)
    p.add_argument('--app-key', required=True, type=Path, help="the App's private key (PEM)")
    p.add_argument('--installation', help="the App's installation id on --org")
    p.add_argument('--member', action='append', default=[],
                   help='a login to treat as a member beside the public ones (repeatable)')
    a = p.parse_args(argv)
    cfg = store.load_config(a.config)
    delivery.check(cfg)
    adapter = delivery.open_adapter(cfg)
    a.installation = a.installation or None
    a.state.parent.mkdir(parents=True, exist_ok=True, mode=0o700)
    now = time.time()
    try:
        tok = github_watch.app_token(a.org, a.app_id, a.app_key, now, a.installation)
        summary = github_watch.poll(a.org, a.state, adapter, tok, now, extra_members=a.member)
    except (github_watch.WatchError, OSError, ValueError) as e:
        print(json.dumps({'org': a.org, 'status': 'error', 'error': str(e)}, ensure_ascii=False))
        return 1
    print(json.dumps(summary, ensure_ascii=False, sort_keys=True))
    return 0


if __name__ == '__main__':
    sys.exit(main())
