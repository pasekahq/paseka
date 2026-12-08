"""The GitHub watch on synthetic event streams: outside issues, pull requests, comments, claims and reviews go once
into the owner inbox; members, bots and other event types do not; the first run only primes; a failed handoff is
retried by the next run; an unchanged stream (304) hands nothing over. The App's JWT is checked with a key made at
run time."""
import base64
import json
import subprocess

import pytest

from fake_c1_inbox import FakeC1Inbox
from fake_delivery import FakeAdapter
from hive import delivery, github_watch as gw

ORG = 'example-org'
REPO = f'{ORG}/widget'
KEY = b'k' * 32
NOW = 1_900_000_000.0
# Russian for "I take this task".
CLAIM_RU_TEXT = '\u0411\u0435\u0440\u0443 \u044d\u0442\u0443 \u0437\u0430\u0434\u0430\u0447\u0443'


def ev(eid, kind, actor, payload, ts='2020-03-01T10:00:00Z'):
    return {'id': str(eid), 'type': kind, 'actor': {'login': actor}, 'repo': {'name': REPO}, 'public': True,
            'created_at': ts, 'payload': payload}


def issue(n, title='A bug', body='It breaks'):
    return {'number': n, 'title': title, 'body': body, 'html_url': f'https://github.com/{REPO}/issues/{n}'}


def pr_stub(n):
    return {'number': n, 'url': f'https://api.github.com/repos/{REPO}/pulls/{n}', 'id': 9000 + n}


class FakeGitHub:
    """GET answers: the org's members, its event stream (newest first, ETag `"e<len>"`, 304 on a matching
    If-None-Match) and pull requests by API url."""

    def __init__(self, members=('owner-one',)):
        self.members = list(members)
        self.events = []
        self.pulls = {}
        self.calls = []

    def add(self, *events):
        self.events = list(reversed(events)) + self.events

    def __call__(self, url, headers):
        self.calls.append(url)
        if '/members' in url:
            return 200, {}, json.dumps([{'login': m} for m in self.members]).encode()
        if '/events' in url:
            etag = f'"e{len(self.events)}"'
            if headers.get('If-None-Match') == etag:
                return 304, {'etag': etag}, b''
            page = int(url.split('page=')[-1]) if '&page=' in url else 1
            rows = self.events[(page - 1) * gw.PAGE: page * gw.PAGE]
            return 200, {'etag': etag}, json.dumps(rows).encode()
        if url in self.pulls:
            return 200, {}, json.dumps(self.pulls[url]).encode()
        return 404, {}, b'{}'


@pytest.fixture
def gh():
    hub = FakeGitHub()
    hub.add(ev(1, 'IssuesEvent', 'stranger', {'action': 'opened', 'issue': issue(1)}))
    return hub


def run(tmp_path, gh, adapter, **kw):
    return gw.poll(ORG, tmp_path / 'state.json', adapter, 'tok', NOW, get=gh, **kw)


def payloads(adapter):
    return [json.loads(e.payload) for e in adapter.events]


def test_first_run_primes_without_handing_over_the_past(tmp_path, gh):
    adapter = FakeAdapter()
    summary = run(tmp_path, gh, adapter)
    assert summary['status'] == 'primed' and summary['read'] == 1
    assert adapter.events == []
    state = json.loads((tmp_path / 'state.json').read_text())
    assert state['seen'] == ['1'] and state['primed'] and state['members'] == ['owner-one']


def test_outside_events_go_to_the_inbox_once_and_members_bots_and_noise_do_not(tmp_path, gh):
    adapter = FakeAdapter()
    run(tmp_path, gh, adapter)
    gh.pulls[pr_stub(5)['url']] = {'title': 'Add a flag', 'body': 'Adds --flag'}
    gh.add(
        ev(10, 'IssuesEvent', 'stranger', {'action': 'opened', 'issue': issue(7, 'Crash on start')}),
        ev(11, 'PullRequestEvent', 'stranger', {'action': 'opened', 'number': 5, 'pull_request': pr_stub(5)}),
        ev(12, 'IssueCommentEvent', 'helper', {'action': 'created', 'issue': issue(7),
                                               'comment': {'body': "Hi! I'd like to work on this one.",
                                                           'html_url': 'https://github.com/x#c12'}}),
        ev(13, 'IssueCommentEvent', 'helper2', {'action': 'created', 'issue': issue(7),
                                                'comment': {'body': CLAIM_RU_TEXT, 'html_url': 'u13'}}),
        ev(14, 'IssueCommentEvent', 'helper3', {'action': 'created', 'issue': issue(7),
                                                'comment': {'body': 'Same here on 1.2', 'html_url': 'u14'}}),
        ev(15, 'PullRequestReviewEvent', 'reviewer', {'action': 'created', 'pull_request': pr_stub(5),
                                                      'review': {'body': 'LGTM', 'html_url': 'u15'}}),
        ev(16, 'PullRequestReviewCommentEvent', 'reviewer', {'action': 'created', 'pull_request': pr_stub(5),
                                                             'comment': {'body': 'nit', 'html_url': 'u16'}}),
        # dropped: a member, a bot, a member with other case, other types and actions
        ev(20, 'IssuesEvent', 'owner-one', {'action': 'opened', 'issue': issue(8)}),
        ev(21, 'IssueCommentEvent', 'dependabot[bot]', {'action': 'created', 'issue': issue(7),
                                                        'comment': {'body': 'bump'}}),
        ev(22, 'IssueCommentEvent', 'Owner-One', {'action': 'created', 'issue': issue(7), 'comment': {'body': 'ok'}}),
        ev(23, 'PushEvent', 'stranger', {}),
        ev(24, 'WatchEvent', 'stranger', {'action': 'started'}),
        ev(25, 'PullRequestEvent', 'stranger', {'action': 'closed', 'number': 5, 'pull_request': pr_stub(5)}),
        ev(26, 'IssuesEvent', 'stranger', {'action': 'closed', 'issue': issue(7)}),
    )
    summary = run(tmp_path, gh, adapter)
    assert summary['status'] == 'read'
    assert [e.id for e in adapter.events] == [f'github:{i}' for i in (10, 11, 12, 13, 14, 15, 16)]
    assert {e.kind for e in adapter.events} == {'series_news'}
    got = payloads(adapter)
    assert [p['what'] for p in got] == ['issue_opened', 'pull_request_opened', 'claim', 'claim', 'comment', 'review',
                                        'review_comment']
    assert got[0]['title'] == 'Crash on start' and got[0]['url'].endswith('/issues/7') and not got[0]['pull_request']
    assert got[1]['title'] == 'Add a flag' and got[1]['excerpt'] == 'Adds --flag' and got[1]['pull_request']
    assert got[1]['url'] == f'https://github.com/{REPO}/pull/5'
    assert all(p['source'] == 'github' and p['repo'] == REPO and p['note'] == gw.NOTE for p in got)
    assert summary['members_or_bots'] == 3 and summary['other'] == 4
    assert adapter.events[0].source_ts == gw.epoch('2020-03-01T10:00:00Z')
    # the next run sees the same stream unchanged: 304, nothing handed over again
    again = run(tmp_path, gh, adapter)
    assert again['status'] == 'unchanged' and len(adapter.events) == 7
    # and a changed stream with the old events still in it hands over only the new one
    gh.add(ev(30, 'IssuesEvent', 'newcomer', {'action': 'opened', 'issue': issue(9)}))
    run(tmp_path, gh, adapter)
    assert [e.id for e in adapter.events][7:] == ['github:30']


def test_failed_handoff_keeps_the_event_owed_and_the_next_run_delivers_it_once(tmp_path, gh):
    run(tmp_path, gh, FakeAdapter())
    gh.add(ev(40, 'IssuesEvent', 'stranger', {'action': 'opened', 'issue': issue(3)}),
           ev(41, 'IssuesEvent', 'stranger', {'action': 'opened', 'issue': issue(4)}))
    with pytest.raises(gw.WatchError, match='github:40'):
        run(tmp_path, gh, FakeAdapter(error=OSError('inbox down')))
    state = json.loads((tmp_path / 'state.json').read_text())
    assert '40' not in state['seen'] and state['etag'] != f'"e{len(gh.events)}"'
    adapter = FakeAdapter()
    run(tmp_path, gh, adapter)
    assert [e.id for e in adapter.events] == ['github:40', 'github:41']


def test_extra_members_and_member_cache(tmp_path, gh):
    run(tmp_path, gh, FakeAdapter())
    gh.add(ev(50, 'IssuesEvent', 'hidden-member', {'action': 'opened', 'issue': issue(3)}))
    adapter = FakeAdapter()
    run(tmp_path, gh, adapter, extra_members=('Hidden-Member',))
    assert adapter.events == []
    assert sum('/members' in c for c in gh.calls) == 1  # read once, kept for MEMBERS_TTL_S


def test_paging_reads_on_until_a_seen_event(tmp_path):
    hub = FakeGitHub()
    hub.add(ev(1, 'PushEvent', 'stranger', {}))
    run(tmp_path, hub, FakeAdapter())
    hub.add(*[ev(100 + i, 'IssuesEvent', 'stranger', {'action': 'opened', 'issue': issue(i)})
              for i in range(gw.PAGE + 5)])
    adapter = FakeAdapter()
    run(tmp_path, hub, adapter)
    assert len(adapter.events) == gw.PAGE + 5
    assert len({e.id for e in adapter.events}) == gw.PAGE + 5


def test_through_the_c1_inbox_the_event_is_stored_once(tmp_path, gh):
    key_file = tmp_path / 'producer.key'
    key_file.write_bytes(KEY)
    key_file.chmod(0o600)
    server = FakeC1Inbox(tmp_path / 'c1.sock', KEY)
    try:
        adapter = delivery.Paseka({'inbox_socket': server.path, 'inbox_producer_key_file': str(key_file)})
        run(tmp_path, gh, adapter)
        gh.add(ev(60, 'IssueCommentEvent', 'helper', {'action': 'created', 'issue': issue(7),
                                                      'comment': {'body': 'Can I take this?', 'html_url': 'u'}}))
        run(tmp_path, gh, adapter)
        (tmp_path / 'state.json').write_text(json.dumps({'primed': True, 'members': ['owner-one'],
                                                         'members_at': NOW}))
        run(tmp_path, gh, adapter)  # a lost state replays the stream; the inbox keeps one event per id
        assert server.invalid == []
        assert server.inbox.get('github:60') is not None
        assert {p['id'] for p in server.published()} == {'github:1', 'github:60'}
        packet = [p for p in server.published() if p['id'] == 'github:60'][0]
        assert packet['kind'] == 'series_news' and json.loads(packet['payload'])['what'] == 'claim'
    finally:
        server.close()


def test_app_token_signs_a_jwt_the_key_verifies(tmp_path):
    key = tmp_path / 'app.pem'
    subprocess.run(['openssl', 'genrsa', '-out', str(key), '2048'], check=True, capture_output=True)
    seen = {}

    def post(url, headers):
        seen['post'] = (url, headers['Authorization'])
        return 201, {}, b'{"token": "inst-token"}'

    def get(url, headers):
        seen['get'] = url
        return 200, {}, b'{"id": 77}'

    assert gw.app_token(ORG, '123', key, NOW, get=get, post=post) == 'inst-token'
    assert seen['get'].endswith(f'/orgs/{ORG}/installation')
    url, auth = seen['post']
    assert url.endswith('/app/installations/77/access_tokens')
    header, claims, sig = auth.removeprefix('Bearer ').split('.')
    pad = lambda s: base64.urlsafe_b64decode(s + '=' * (-len(s) % 4))  # noqa: E731
    assert json.loads(pad(header)) == {'alg': 'RS256', 'typ': 'JWT'}
    assert json.loads(pad(claims)) == {'iat': int(NOW) - 60, 'exp': int(NOW) + 540, 'iss': '123'}
    (tmp_path / 'sig').write_bytes(pad(sig))
    (tmp_path / 'pub.pem').write_bytes(subprocess.run(['openssl', 'rsa', '-in', str(key), '-pubout'], check=True,
                                                      capture_output=True).stdout)
    check = subprocess.run(['openssl', 'dgst', '-sha256', '-verify', str(tmp_path / 'pub.pem'), '-signature',
                            str(tmp_path / 'sig')], input=f'{header}.{claims}'.encode(), capture_output=True)
    assert check.returncode == 0, check.stdout + check.stderr
    seen.clear()
    gw.app_token(ORG, '123', key, NOW, installation='88', get=get, post=post)
    assert 'get' not in seen and seen['post'][0].endswith('/app/installations/88/access_tokens')
