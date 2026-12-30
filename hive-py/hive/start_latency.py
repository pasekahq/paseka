"""How long a head waits to start: each head run's claim keeps since when its card could have started and when it was
claimed, and its runner adds when the head process started. The wait for a slot is claim minus the first, the bring-up
the head's start minus the claim. AGENTS.md, Start latency."""
from . import store

DEFAULTS = {'bring_up_p95_s': 60, 'slot_wait_p95_s': 0}
WINDOW_S = 86400
# Fewer starts than this in the window say nothing about the 95th percentile.
MIN_STARTS = 10


def config(cfg):
    """The [start_latency] section with its defaults; refuses a negative or non-numeric limit."""
    section = {**DEFAULTS, **cfg.get('start_latency', {})}
    for key in DEFAULTS:
        limit = section[key]
        if isinstance(limit, bool) or not isinstance(limit, (int, float)) or not limit >= 0:
            raise ValueError(f'config: start_latency.{key} must be a non-negative number, got {limit!r}')
    return section


def claimed(conn, run_id, waited_from, now):
    """Inside the claim's tx: head run `run_id` was claimed at `now` for a card that could start since `waited_from`."""
    conn.execute('INSERT INTO head_starts(run_id, waited_from, claimed_at) VALUES(?,?,?)', (run_id, waited_from, now))


def head_started(conn, run_id, now):
    """The head process of `run_id` started at `now`; nothing for a run without a row (a script, or a claim of an
    earlier release's dispatcher)."""
    with store.writer_io_priority():
        conn.execute('UPDATE head_starts SET started_at=? WHERE run_id=?', (now, run_id))


def percentile(values, share):
    """The nearest-rank percentile of the sorted `values`: the least of them that `share` percent do not exceed."""
    return values[max(0, -(-len(values) * share // 100) - 1)]


def summary(values):
    """{n, p50_s, p95_s} of the durations; None for none. A clock set back makes no negative one."""
    values = sorted(max(0.0, v) for v in values)
    if not values:
        return None
    return {'n': len(values), 'p50_s': round(percentile(values, 50), 1), 'p95_s': round(percentile(values, 95), 1)}


def figures(conn, now):
    """{window_s, slot_wait, bring_up} of the head runs claimed in the last WINDOW_S, each a `summary`. A run whose head
    never started has no bring-up. Reads the newest rows by key, up to the first one out of the window."""
    waits, bring_ups = [], []
    for row in conn.execute('SELECT waited_from, claimed_at, started_at FROM head_starts ORDER BY run_id DESC'):
        if row['claimed_at'] <= now - WINDOW_S:
            break
        waits.append(row['claimed_at'] - row['waited_from'])
        if row['started_at'] is not None:
            bring_ups.append(row['started_at'] - row['claimed_at'])
    return {'window_s': WINDOW_S, 'slot_wait': summary(waits), 'bring_up': summary(bring_ups)}


def anomalies(conn, cfg, now):
    """One `start_latency` anomaly per part whose p95 is above its limit of [start_latency] (0: none), of at least
    MIN_STARTS starts."""
    seen, out = figures(conn, now), []
    for part in ('slot_wait', 'bring_up'):
        limit, got = cfg['start_latency'][f'{part}_p95_s'], seen[part]
        if limit and got is not None and got['n'] >= MIN_STARTS and got['p95_s'] > limit:
            out.append({'kind': 'start_latency', 'part': part, **got, 'limit_s': limit})
    return out
