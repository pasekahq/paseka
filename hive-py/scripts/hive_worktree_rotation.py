#!/usr/bin/env python3
"""Rotate git checkouts, build output and quiet series-run workspaces of finished Hive cards.

A card workspace is CARDS/<card_id>/. Heads leave git checkouts in it, directly (repo/) or deeper
(work/<repo>/, members/r1/<label>/<repo>/): linked worktrees of a repository elsewhere or full clones, ~200 MB
each and useless once the card is final and its commits are on a remote. They also leave build output (target/,
venv/, .venv/, node_modules/). And every run of a series gets a workspace of its own, though its report is kept in
hive.db (runs.report) and a quiet run (no [NEWS]) is never looked at again.

Each run takes two bounded batches of cards from hive.db in finish order, each from its own cursor in the state
file, so no run walks every final card:

  * cards: final cards (done, cancelled, or blocked with no wait_reason) finished more than --min-age-hours ago.
    Their workspace is walked to --max-depth levels (no symlink is followed; .git, target, node_modules, venv and
    .venv are not entered) for git checkouts and build output directories.
      - Build output is removed. Inside a git checkout only when git tracks no file in it (ignored or untracked
        output), even when the checkout itself is kept, and only when no git checkout lies in it at any depth.
      - A checkout is removed only when it has no uncommitted or untracked changes, every local commit (HEAD; for
        clones every branch too) is reachable from a remote-tracking ref, a clone has no stash, hosts no other live
        worktree, lends its objects to no other clone under CARDS (alternates) and no other checkout lies in it, as
        one in an ignored directory does, which git does not show. Linked worktrees go through
        ``git worktree remove`` (no --force), clones are deleted. The workspace root itself is never removed as a
        checkout.
  * series runs: cards of class series_run, not owner_visible, done or cancelled more than --series-age-hours ago,
    whose result, reports and series carry no [NEWS] and no [SERIES-STOPPED] (and no loop_stopped event). Their
    whole workspace is removed when it holds no git checkout at any depth; one that still holds one is kept and
    logged.

Anything else is skipped and logged, never forced. A workspace must be a real directory directly in CARDS (no
symlink, nothing outside it). Nothing runs inside the nightly backup window (03:00-05:00 local). A run walks new cards
for the first half of --max-seconds and handles their checkouts, then the series runs, until its end; the cursors
stop before the first card it did not finish, one whose checkouts it had no time for included. A dry run (the
default, --apply to act) moves no cursor. A card is looked at once: a checkout kept for being dirty is not
revisited (--reset-cursor starts over from the oldest card). A done card whose rechecks are not over keeps its
workspace: the state file holds its id once the cursor passes it, and a later run takes it when they are.

Output: one JSON line per action to --log, a summary JSON on stdout. --db, --cards, --log and --tz default to the
config keys db, workspaces, rotation_log and owner_tz of --config or HIVE_CONFIG; --state defaults to
<rotation_log without suffix>.state.json beside the log.
"""
import argparse
from datetime import datetime
import itertools
import json
import os
from pathlib import Path
import shutil
import stat
import subprocess
import sys
import time
from zoneinfo import ZoneInfo

sys.path.insert(0, str(Path(__file__).resolve().parents[1]))
from hive import store  # noqa: E402

WINDOW = (3, 5)  # [start, end) hours, local time: nightly backup
GIT_TIMEOUT = 60
BUILD_DIRS = frozenset({'target', 'venv', '.venv', 'node_modules'})
MAX_DEPTH = 4  # members/r1/<label>/<repo> is 4 levels below the card root
BATCH = 1000  # cards per pass; a run has two passes
MAX_SECONDS = 600.0
SERIES_AGE_HOURS = 24.0
MIN_AGE_HOURS = 6.0
REASONS_SHOWN = 50
KEY = 'COALESCE(finished_at, updated_at)'
FINAL = "(state IN ('done','cancelled') OR (state='blocked' AND wait_reason IS NULL))"
START = [-1.0, '']
QUIET_TOKENS = ('[NEWS]', '[SERIES-STOPPED]')


class Skip(Exception):
    pass


class OutOfTime(Skip):
    """Not looked at for want of time: its card stays ahead of the cursor for the next run."""


def in_window(now, tz, window=WINDOW):
    hour = datetime.fromtimestamp(now, ZoneInfo(tz)).hour
    return window[0] <= hour < window[1]


def state_path(log):
    log = Path(log)
    return log.with_name(log.stem + '.state.json')


def load_state(path):
    """({pass: cursor}, {pass: [id of a held card]}) of the state file; without a readable one, the start."""
    try:
        data = json.loads(Path(path).read_text())
    except (OSError, ValueError):
        data = {}
    held = data.get('held') or {}
    return ({k: list(data.get(k) or START) for k in ('cards', 'series_runs')},
            {k: list(held.get(k) or []) for k in ('cards', 'series_runs')})


def save_state(path, data):
    path = Path(path)
    path.parent.mkdir(parents=True, exist_ok=True)
    tmp = path.with_name(path.name + '.tmp')
    tmp.write_text(json.dumps(data) + '\n')
    os.replace(tmp, path)


CARDS_SQL = (f'SELECT id, {KEY} AS k FROM cards INDEXED BY cards_finished WHERE {KEY} >= ? AND {KEY} < ? AND ({KEY} > ? OR id > ?) '
             f'AND {FINAL} ORDER BY {KEY}, id LIMIT ?')
SERIES_SQL = (f'SELECT id, {KEY} AS k FROM cards INDEXED BY cards_finished WHERE {KEY} >= ? AND {KEY} < ? AND ({KEY} > ? OR id > ?) '
              f"AND card_class='series_run' AND owner_visible=0 AND state IN ('done','cancelled') "
              f'ORDER BY {KEY}, id LIMIT ?')


def batch(conn, sql, cursor, cutoff, limit):
    """[(card_id, finish)] after cursor and before cutoff, in finish order: a range of the index cards_finished."""
    k, cid = cursor
    rows = conn.execute(sql, (k, cutoff, k, cid, limit)).fetchall()
    return [(r['id'], r['k']) for r in rows]


def recheck_pending(conn, now):
    """The done cards whose acceptance still runs again (the dispatcher's own condition), so needs their workspace."""
    return {r['id'] for r in conn.execute("""SELECT id FROM cards WHERE state='done' AND recheck_due IS NOT NULL
                                             AND (recheck_until IS NULL OR ?<recheck_until)
                                             AND (recheck_max IS NULL OR recheck_attempts<recheck_max)""", (now,))}


def let_go(conn, held, pending, cursor):
    """[(card_id, finish)] of the held cards no recheck needs any more. One that finished again since, or is no longer
    final, is left out: its new finish lies after the cursor."""
    rows = [conn.execute(f'SELECT id, {KEY} AS k FROM cards WHERE id=? AND {KEY}<=? AND {FINAL}',
                         (cid, cursor[0])).fetchone() for cid in held if cid not in pending]
    return [(r['id'], r['k']) for r in rows if r is not None]


def news(conn, cid):
    """Why a series run is not quiet (a token in its result or a report, a stopped series), or None."""
    c = conn.execute('SELECT result, series_stopped FROM cards WHERE id=?', (cid,)).fetchone()
    if c['series_stopped']:
        return 'series stopped'
    for token in QUIET_TOKENS:
        if token in (c['result'] or ''):
            return f'{token} in its result'
        if conn.execute('SELECT 1 FROM runs WHERE card_id=? AND instr(report, ?) > 0 LIMIT 1', (cid, token)).fetchone():
            return f'{token} in a report'
    if conn.execute("SELECT 1 FROM events WHERE card_id=? AND kind='loop_stopped' LIMIT 1", (cid,)).fetchone():
        return 'loop stopped'
    return None


def workspace(root, cid):
    """The card's workspace ROOT/<cid> as a real directory directly inside ROOT, None when absent; Skip otherwise."""
    if not cid or cid in ('.', '..') or '/' in cid or '\0' in cid:
        raise Skip('card id is not a plain name')
    path = root / cid
    try:
        st = os.lstat(path)
    except FileNotFoundError:
        return None
    if stat.S_ISLNK(st.st_mode):
        raise Skip('workspace is a symlink')
    if not stat.S_ISDIR(st.st_mode):
        raise Skip('workspace is not a directory')
    if os.path.realpath(path) != str(path):
        raise Skip('workspace resolves outside the workspaces root')
    return path


def walk(root, max_depth=MAX_DEPTH):
    """(checkouts, builds) below root: directories holding .git (not inside another checkout; root included) and
    build output directories with the checkout around each (or None). Directories down to max_depth levels below
    root are listed; symlinks are not followed and .git and build output are not entered."""
    checkouts, builds = [], []
    stack = [(root, 0, None)]
    while stack:
        d, depth, around = stack.pop()
        try:
            with os.scandir(d) as it:
                entries = list(it)
        except OSError:
            continue
        if around is None and any(e.name == '.git' for e in entries):
            checkouts.append(d)
            around = d
        for e in entries:
            if e.name == '.git' or not e.is_dir(follow_symlinks=False):
                continue
            path = Path(e.path)
            if e.name in BUILD_DIRS:
                builds.append((path, around))
            elif depth < max_depth:
                stack.append((path, depth + 1, around))
    return sorted(checkouts), sorted(builds)


def hidden_checkout(path, own=False):
    """The first directory found at any depth below `path`, itself included, that holds a `.git` entry, else None; with
    `own`, `path` is a checkout whose own `.git` does not count. No symlink is followed. A directory that cannot be
    listed may hold one: Skip."""
    stack = [str(path)]
    while stack:
        d = stack.pop()
        try:
            with os.scandir(d) as it:
                entries = list(it)
        except OSError as exc:
            raise Skip(f'cannot look for git checkouts in {d}: {exc.strerror}') from exc
        for e in entries:
            if e.name == '.git':
                if own and d == str(path):
                    continue
                return d
            if e.is_dir(follow_symlinks=False):
                stack.append(e.path)
    return None


def git(path, *args, check=True):
    p = subprocess.run(['git', '-C', str(path), *args], capture_output=True, text=True,
                       timeout=GIT_TIMEOUT, env={**os.environ, 'GIT_OPTIONAL_LOCKS': '0',
                                                 'GIT_TERMINAL_PROMPT': '0'})
    if check and p.returncode:
        raise Skip(f"git {' '.join(args)}: {(p.stderr or p.stdout).strip()[:200]}")
    return p.stdout


def alternates(objects):
    """The object dirs `objects/info/alternates` names (a relative line is relative to `objects`), resolved."""
    try:
        lines = (objects / 'info' / 'alternates').read_text().splitlines()
    except OSError:
        return []
    lines = (line.strip() for line in lines)
    return [os.path.realpath(objects / line) for line in lines if line and not line.startswith('#')]


def refuse_dangling(objects):
    """Skip a checkout whose alternates name a missing object dir: git cannot read it, so it cannot be verified."""
    for lender in alternates(objects):
        if not os.path.isdir(lender):
            raise Skip(f'dangling alternates: {lender}')


class Lent:
    """Object dirs clones under the workspaces root borrow via objects/info/alternates, found on first use.

    Clones made with --reference/--shared read objects from another clone; deleting the lender silently corrupts
    the borrower, so lenders are never removed. The scan walks every workspace, so it runs only when a clone is
    otherwise ready to go, at most once per run, and gives up at the deadline (then no clone is removed)."""

    def __init__(self, root, deadline, max_depth=MAX_DEPTH):
        self.root, self.deadline, self.max_depth, self.found = root, deadline, max_depth, None

    def __contains__(self, objects):
        if self.found is None:
            self.found = self.scan()
        if self.found is False:
            raise OutOfTime('scan of clones borrowing objects (alternates) ran out of time')
        return objects in self.found

    def scan(self):
        lent = set()
        with os.scandir(self.root) as it:
            cards = [e for e in it if e.is_dir(follow_symlinks=False)]
        for card in cards:
            if time.monotonic() > self.deadline:
                return False
            for checkout in walk(Path(card.path), self.max_depth)[0]:
                lent.update(alternates(checkout / '.git' / 'objects'))
        return lent


def inspect(path, lent=frozenset()):
    """Return ('worktree'|'clone', common_dir) or raise Skip with the reason."""
    refuse_dangling(path / '.git' / 'objects')
    if git(path, 'rev-parse', '--show-toplevel').strip() != str(path.resolve()):
        raise Skip('not the top of a git checkout')
    dirty = git(path, 'status', '--porcelain', '--untracked-files=normal')
    if dirty.strip():
        raise Skip(f'dirty tree: {len(dirty.splitlines())} changed/untracked paths')
    if not git(path, 'remote').split():
        raise Skip('no remote')
    common = Path(git(path, 'rev-parse', '--path-format=absolute', '--git-common-dir').strip())
    linked = (path / '.git').is_file()
    if linked:
        refuse_dangling(common / 'objects')
    if git(path, 'rev-parse', '--verify', '-q', 'HEAD', check=False).strip():
        if git(path, 'rev-list', '-n1', 'HEAD', '--not', '--remotes').strip():
            raise Skip('HEAD has commits not on any remote')
    if linked:
        return 'worktree', common
    if git(path, 'rev-list', '-n1', '--branches', '--not', '--remotes').strip():
        raise Skip('local branch has commits not on any remote')
    if git(path, 'stash', 'list').strip():
        raise Skip('clone has a stash')
    others = live_worktrees(path)
    if others:
        raise Skip(f'clone hosts {len(others)} other worktree(s): {others[0]}')
    if os.path.realpath(common / 'objects') in lent:
        raise Skip('other clones borrow its objects (alternates)')
    return 'clone', common


def live_worktrees(path):
    """Other worktrees of this repository whose directories still exist."""
    blocks = git(path, 'worktree', 'list', '--porcelain').strip().split('\n\n')
    found = []
    for block in blocks:
        lines = block.splitlines()
        if not lines or not lines[0].startswith('worktree '):
            continue
        wt = Path(lines[0][9:])
        if wt == path.resolve() or any(l.startswith('prunable') for l in lines) or not wt.exists():
            continue
        found.append(str(wt))
    return found


def remove(path, kind, common):
    if kind == 'worktree':
        main = common.parent if common.name == '.git' else common
        git(main, 'worktree', 'remove', str(path))
    else:
        shutil.rmtree(path)


def tracked(checkout, path):
    """True when git tracks any file under path in checkout."""
    return bool(git(checkout, 'ls-files', '-z', '--', str(path.relative_to(checkout))))


def free_bytes(path):
    try:
        st = os.statvfs(path)
    except OSError:
        return None
    return st.f_bavail * st.f_frsize


class Run:
    def __init__(self, root, out, now, apply, started, max_seconds, max_depth, pending=frozenset()):
        self.root, self.out, self.now, self.apply = root, out, now, apply
        self.deadline, self.max_depth = started + max_seconds, max_depth
        # The checkouts of a batch come after the walk of all its cards: half of the time is theirs.
        self.walk_until = started + max_seconds / 2
        self.pending = pending  # cards whose workspace a recheck still needs
        self.items = []

    def log(self, **item):
        item = {'at': round(self.now), **item}
        self.items.append(item)
        self.out.write(json.dumps(item, ensure_ascii=False) + '\n')
        return item

    def act(self):
        return 'removed' if self.apply else 'would-remove'

    def cards(self, picked):
        """Build output and checkouts of a batch of final cards; the cards finished, in batch order: those before the
        first one whose walk or whose checkouts the time did not reach."""
        found = {}  # cid -> checkouts
        taken, late = [], set()
        for cid, _ in picked:
            if time.monotonic() > self.walk_until:
                break
            taken.append(cid)
            if cid in self.pending:
                continue
            try:
                ws = workspace(self.root, cid)
            except Skip as exc:
                self.log(card=cid, what='workspace', path=str(self.root / cid), action='skipped', reason=str(exc))
                continue
            if ws is None:
                continue
            checkouts, builds = walk(ws, self.max_depth)
            for path, around in builds:
                self.build(cid, path, around)
            found[cid] = [c for c in checkouts if c != ws]
            if ws in checkouts:
                self.log(card=cid, what='checkout', path=str(ws), action='skipped',
                         reason='the workspace itself is a checkout')
        lent = Lent(self.root, self.deadline, self.max_depth)
        # Linked worktrees first, so a clone hosting them can go in the same run.
        todo = sorted(((cid, p) for cid, ps in found.items() for p in ps), key=lambda cp: not (cp[1] / '.git').is_file())
        for cid, path in todo:
            item = {'card': cid, 'what': 'checkout', 'path': str(path)}
            try:
                if time.monotonic() > self.deadline:
                    raise OutOfTime('the run ran out of time')
                kind, common = inspect(path, lent)
                item.update(kind=kind, common=str(common))
                hidden = hidden_checkout(path, own=True)
                if hidden:
                    raise Skip(f'holds another git checkout: {hidden}')
                if self.apply:
                    remove(path, kind, common)
                self.log(**item, action=self.act())
            except (Skip, OSError, subprocess.TimeoutExpired) as exc:
                if isinstance(exc, OutOfTime):
                    late.add(cid)
                self.log(**item, action='skipped', reason=str(exc) or type(exc).__name__)
        return list(itertools.takewhile(lambda cid: cid not in late, taken))

    def build(self, cid, path, around):
        item = {'card': cid, 'what': 'build', 'path': str(path)}
        try:
            if around is not None and tracked(around, path):
                raise Skip('git tracks files in it')
            hidden = hidden_checkout(path)
            if hidden:
                raise Skip(f'holds a git checkout: {hidden}')
            if self.apply:
                shutil.rmtree(path)
            self.log(**item, action=self.act())
        except (Skip, OSError, subprocess.TimeoutExpired) as exc:
            self.log(**item, action='skipped', reason=str(exc) or type(exc).__name__)

    def series(self, conn, picked):
        """Remove the workspaces of quiet series runs; the cards finished, in batch order."""
        finished = []
        for cid, _ in picked:
            if time.monotonic() > self.deadline:
                break
            finished.append(cid)
            if cid in self.pending:
                continue
            item = {'card': cid, 'what': 'workspace', 'path': str(self.root / cid)}
            try:
                ws = workspace(self.root, cid)
                if ws is None:
                    continue
                why = news(conn, cid)
                if why:
                    raise Skip(f'not a quiet run: {why}')
                hidden = hidden_checkout(ws)
                if hidden:
                    raise Skip(f'holds a git checkout: {hidden}')
                if self.apply:
                    shutil.rmtree(ws)
                self.log(**item, action=self.act())
            except (Skip, OSError) as exc:
                self.log(**item, action='skipped', reason=str(exc) or type(exc).__name__)
        return finished


def advance(cursor, picked, finished):
    """The cursor after the cards of picked that finished (a prefix of it)."""
    if not finished:
        return cursor
    cid, k = picked[len(finished) - 1]
    return [k, cid]


def settle(cursor, held, freed, picked, finished, pending):
    """(cursor, held cards) after a pass over `freed` (let_go) and then `picked` that finished the prefix `finished`: a
    card with rechecks to come is held once the cursor passes it, a freed one until it is finished."""
    passed = finished[len(freed):]
    kept = [cid for cid in held if cid in pending] + [cid for cid, _ in freed[len(finished):]]
    return advance(cursor, picked, passed), kept + [cid for cid in passed if cid in pending]


def rotate(db, cards_dir, log, tz, min_age_hours=MIN_AGE_HOURS, apply=False, now=None, *,
           series_age_hours=SERIES_AGE_HOURS, batch_size=BATCH, state=None, max_depth=MAX_DEPTH,
           max_seconds=MAX_SECONDS, reset_cursor=False):
    now = time.time() if now is None else now
    if in_window(now, tz):
        return {'at': now, 'skipped_window': True, 'removed': [], 'skipped': [], 'items': []}
    started = time.monotonic()
    root = Path(os.path.realpath(cards_dir))
    state = Path(state) if state else state_path(log)
    cursors, held = load_state(os.devnull if reset_cursor else state)
    before = free_bytes(root)
    conn = store.connect_readonly(db)
    Path(log).parent.mkdir(parents=True, exist_ok=True)
    try:
        with open(log, 'a', encoding='utf-8') as out:
            pending = recheck_pending(conn, now)
            run = Run(root, out, now, apply, started, max_seconds, max_depth, pending)
            cards = batch(conn, CARDS_SQL, cursors['cards'], now - min_age_hours * 3600, batch_size)
            freed_cards = let_go(conn, held['cards'], pending, cursors['cards'])
            done_cards = run.cards(freed_cards + cards)
            series = batch(conn, SERIES_SQL, cursors['series_runs'], now - series_age_hours * 3600, batch_size)
            freed_series = let_go(conn, held['series_runs'], pending, cursors['series_runs'])
            done_series = run.series(conn, freed_series + series)
    finally:
        conn.close()
    new, hold = {}, {}
    new['cards'], hold['cards'] = settle(cursors['cards'], held['cards'], freed_cards, cards, done_cards, pending)
    new['series_runs'], hold['series_runs'] = settle(cursors['series_runs'], held['series_runs'], freed_series, series,
                                                     done_series, pending)
    if apply:
        save_state(state, {**new, 'held': hold} if any(hold.values()) else new)
    late = len(done_cards) < len(freed_cards) + len(cards) or len(done_series) < len(freed_series) + len(series)
    items = run.items
    after = free_bytes(root)

    def pick(what, action):
        return [i for i in items if i['what'] == what and (i['action'] == action if action else
                                                          i['action'] != 'skipped')]
    return {'at': now, 'apply': apply, 'cards': len(cards), 'series_runs': len(series),
            'removed': pick('checkout', None), 'skipped': pick('checkout', 'skipped'),
            'build_removed': pick('build', None), 'build_skipped': pick('build', 'skipped'),
            'workspaces_removed': pick('workspace', None), 'workspaces_skipped': pick('workspace', 'skipped'),
            'items': items, 'cursor': new if apply else cursors, 'state': str(state),
            'more': late or len(cards) == batch_size or len(series) == batch_size, 'deadline_hit': late,
            'held': len(set(hold['cards']) | set(hold['series_runs'])),
            'freed_bytes': after - before if apply and before is not None and after is not None else None,
            'elapsed_s': round(time.monotonic() - started, 1)}


def summary(res):
    skipped = [i for i in res.get('items', []) if i['action'] == 'skipped']
    return {'apply': res.get('apply'), 'skipped_window': res.get('skipped_window', False),
            'cards': res.get('cards', 0), 'series_runs': res.get('series_runs', 0),
            'removed': len(res['removed']), 'skipped': len(res['skipped']),
            'build_removed': len(res.get('build_removed', [])), 'build_skipped': len(res.get('build_skipped', [])),
            'workspaces_removed': len(res.get('workspaces_removed', [])),
            'workspaces_skipped': len(res.get('workspaces_skipped', [])),
            'held': res.get('held', 0), 'more': res.get('more', False), 'deadline_hit': res.get('deadline_hit', False),
            'freed_bytes': res.get('freed_bytes'), 'elapsed_s': res.get('elapsed_s'), 'cursor': res.get('cursor'),
            'skip_reasons': [f"{s['card']}/{Path(s['path']).name}: {s['reason']}" for s in skipped[:REASONS_SHOWN]]}


def main(argv=None):
    ap = argparse.ArgumentParser(description=__doc__.split('\n')[0])
    ap.add_argument('--config')
    ap.add_argument('--db')
    ap.add_argument('--cards')
    ap.add_argument('--log')
    ap.add_argument('--state', help='cursor file; default <log without suffix>.state.json beside the log')
    ap.add_argument('--min-age-hours', type=float, default=MIN_AGE_HOURS,
                    help='checkouts and build output of final cards finished this long ago')
    ap.add_argument('--series-age-hours', type=float, default=SERIES_AGE_HOURS,
                    help='workspaces of quiet series runs finished this long ago')
    ap.add_argument('--batch', type=int, default=BATCH, help='cards per pass (two passes per run)')
    ap.add_argument('--max-depth', type=int, default=MAX_DEPTH, help='directory levels searched below a card root')
    ap.add_argument('--max-seconds', type=float, default=MAX_SECONDS, help='take no new card after this long (final cards: after half of it)')
    ap.add_argument('--reset-cursor', action='store_true', help='start both passes from the oldest card')
    ap.add_argument('--tz')
    ap.add_argument('--apply', action='store_true', help='remove; default is a dry run')
    a = ap.parse_args(argv)
    if a.batch < 1 or a.max_depth < 1:
        ap.error('--batch and --max-depth must be at least 1')
    cfg = store.load_config(a.config) if None in (a.db, a.cards, a.log, a.tz) else {}
    res = rotate(a.db or cfg['db'], a.cards or cfg['workspaces'], a.log or cfg['rotation_log'], a.tz or cfg['owner_tz'],
                 a.min_age_hours, a.apply, series_age_hours=a.series_age_hours, batch_size=a.batch, state=a.state,
                 max_depth=a.max_depth, max_seconds=a.max_seconds, reset_cursor=a.reset_cursor)
    print(json.dumps(summary(res), ensure_ascii=False))
    return 0


if __name__ == '__main__':
    sys.exit(main())
