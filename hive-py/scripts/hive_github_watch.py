#!/usr/bin/env python3
"""One run of the GitHub watch of an organization (hive/github_watch.py): new outside issues, pull requests,
comments, claims and reviews from the public event stream, CI state changes of outside pull requests, and once a
local day the list of outside items whose timer of the contributor rules has come; each goes once into the owner inbox
through the hive's delivery adapter. No model runs.

The delivery adapter and its keys come from the hive's config (--config or HIVE_CONFIG), the local day from its
owner_tz. The GitHub App is --app-id and --app-key (its private key file), and --installation its installation id
(looked up on --org when left out or empty). Prints one JSON summary line; exit 1 when a part failed (the others
still ran).
"""
import argparse
from datetime import datetime
import json
from pathlib import Path
import sys
import time
from zoneinfo import ZoneInfo

sys.path.insert(0, str(Path(__file__).resolve().parents[1]))
from hive import delivery, github_watch, store  # noqa: E402

ERRORS = (github_watch.WatchError, OSError, ValueError, KeyError)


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
    p.add_argument('--due-hour', type=int, default=9, help='local hour from which the day\'s due list is made')
    a = p.parse_args(argv)
    cfg = store.load_config(a.config)
    delivery.check(cfg)
    adapter = delivery.open_adapter(cfg)
    a.state.parent.mkdir(parents=True, exist_ok=True, mode=0o700)
    now = time.time()
    summary, failed = {'org': a.org}, False
    try:
        tok = github_watch.app_token(a.org, a.app_id, a.app_key, now, a.installation or None)
        bot = github_watch.app_slug(a.app_id, a.app_key, now) + '[bot]'
    except ERRORS as e:
        print(json.dumps(dict(summary, status='error', error=f'auth: {e}'), ensure_ascii=False))
        return 1
    parts = [('events', lambda: github_watch.poll(a.org, a.state, adapter, tok, now, extra_members=a.member)),
             ('ci', lambda: github_watch.ci_poll(a.org, a.state, adapter, tok, now, extra_members=a.member))]
    local = datetime.fromtimestamp(now, ZoneInfo(cfg['owner_tz']))
    if local.hour >= a.due_hour:
        parts.append(('due', lambda: github_watch.due_scan(a.org, a.state, adapter, tok, now, local.date().isoformat(),
                                                           extra_members=a.member, bot_logins=(bot,))))
    for name, part in parts:
        try:
            summary[name] = part()
        except ERRORS as e:
            summary[name], failed = {'status': 'error', 'error': str(e)}, True
    print(json.dumps(summary, ensure_ascii=False, sort_keys=True))
    return 1 if failed else 0


if __name__ == '__main__':
    sys.exit(main())
