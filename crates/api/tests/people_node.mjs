// People and a person's card under Node: the dashboard's own files on the stand-in DOM of `dom.mjs` against a small
// synthetic garden that answers `/api/people` as `paseka-api` does.
// usage: node people_node.mjs <dir of the client's files>; exit 0 when every check holds.
import assert from 'node:assert/strict';

import { goal, held, lost, openClient, refusal, runTests, shell, texts, withAttr } from './dom.mjs';

const TODAY = '2030-01-15';
const TYPED_MS = 300;
const MARKUP = '<img src=x onerror=alert(1)>';

const fact = function (id, text, more) {
  return Object.assign({ fact: text, entity: 'bob', fact_id: id, valid_from: 1, valid_from_local: '2029-03-02 00:00', source_ref: 'msg:' + id, score: 0 }, more);
};
const value = function (attribute, held, more) {
  return Object.assign({ attribute, fact: held, stated_at: 1, stated_local: '2029-12-01 10:00', unconfirmed: false, others: [], others_cut: false, topic: 'main' }, more);
};
const summary = function (...said) {
  return { statements: said.map(function (text) { return { text, facts: ['f1'] }; }), written_at: 1, written_local: '2030-01-14 03:20', model: 'm', prompt_version: '1' };
};
const person = function (entity, name, more) {
  return Object.assign({ entity, name, aliases: [], owner: false, important: false, current: [], past: [], upcoming: [], attributes: [], contradictions: [] }, more);
};

const CITY = fact('f1', 'Bob lives in Sampleton.', { source_ref: 'https://example.invalid/bob' });
const JOB = fact('f2', 'Bob repairs clocks.', { source_ref: 'javascript:alert(1)' });
const PHONE = fact('f3', 'Bob has a synthetic phone.');
const OLD_CITY = fact('f4', 'Bob lives in Exampleville.');
const OLD_PHONE = fact('f5', 'Bob has an older synthetic phone.');

const FULL = function () {
  return person('bob', 'Bob Sample', {
    aliases: ['Bobby'], important: true, merged: ['bob-old'],
    summary: summary('Bob is a clockmaker.', 'He lives in Sampleton.'),
    current: [CITY, JOB, PHONE, OLD_CITY, OLD_PHONE],
    upcoming: [fact('u1', 'Bob moves in spring.', { valid_from_local: '2030-04-01 00:00' })],
    past: [fact('p1', 'Bob studied in Testburg.', { valid_from_local: '2010-09-01 00:00', valid_to_local: '2015-06-30 00:00' })],
    attributes: [value('city', CITY, { others: ['f4', 'gone'] }), value('current_job', JOB), value('phone', PHONE, { unconfirmed: true, others: ['f5'], stated_local: '2026-05-05 09:00' })],
    contradictions: [{
      proposal_id: 'p', reason: 'contradiction', candidate: { fact: 'Bob lives in Mocktown.', source_ref: 'msg:51', valid_from_local: '2030-01-02 00:00' },
      conflicts_with: 'f1', conflicting_fact: CITY.fact, queued_at: 1, queued_local: '2030-01-10 04:00', note: 'two cities at once',
    }],
    goals: [goal(7, 'open', 'The clock is repaired', { due: TODAY, next_step: { text: 'send the clock', owner: 'owner' } }), goal(8, 'done', 'A reached goal')],
  });
};
const ABOUT_ME = [
  value('favourite_tea', fact('o1', 'Olga likes a synthetic tea.'), { topic: 'tastes' }),
  value('passport', fact('o2', 'Olga has a synthetic passport.'), { topic: 'documents' }),
  value('star_sign', fact('o3', 'Olga is a synthetic sign.'), { topic: 'a topic of a later server' }),
  value('city', fact('o4', 'Olga lives in Sampleton.'), { others: ['o5'] }),
  value('car', fact('o6', 'Olga has a synthetic car.'), { topic: 'other' }),
  value('height', fact('o7', 'Olga is of a synthetic height.'), { topic: 'health', unconfirmed: true }),
];
const ME = function () {
  return person('owner', 'Olga Owner', {
    owner: true, merged: ['olga-old'], attributes: ABOUT_ME, contradictions: FULL().contradictions,
    current: ABOUT_ME.map(function (item) { return item.fact; }).concat([fact('o5', 'Olga lives in Exampleville.')]),
  });
};
const BARE = function () { return person('ann/b c%', 'Ann Bare'); };

// A page at `hash` over `people`. `on(method, target, apply)` may answer first; `apply()` makes the garden's own answer.
async function open(hash, people, on) {
  const common = shell(TODAY);
  const lists = ['current', 'past', 'upcoming'];
  const cut = function (all, query) {
    const from = Number(query.get('offset'));
    const some = all.slice(from, from + Number(query.get('limit')));
    return { some, total: all.length, more: from + some.length < all.length };
  };
  const garden = function (method, target, body) {
    if (common[target]) return { body: common[target] };
    const { pathname, searchParams: query } = new URL(target, 'http://test.invalid');
    const [, , , id, what] = pathname.split('/').map(decodeURIComponent);
    if (!id) {
      const q = (query.get('q') || '').toLowerCase();
      const named = people.filter(function (p) { return [p.name].concat(p.aliases).some(function (n) { return n.toLowerCase().includes(q); }); });
      const { some, total, more } = cut(named.filter(function (p) { return p.important; }).concat(named.filter(function (p) { return !p.important; })), query);
      return { body: { people: some.map(function (p) { return { entity: p.entity, name: p.name, aliases: p.aliases, facts: 0, important: p.important, owner: p.owner, summary: p.summary }; }), total, more } };
    }
    const found = people.find(function (p) { return p.entity === id || (p.merged || []).includes(id); });
    if (!found) return refusal(404, 'not_found', 'no such person');
    if (what === 'important') { found.important = body.important; return { body: { entity: found.entity, important: found.important } }; }
    if (what === 'facts') { const { some, total, more } = cut(found[query.get('part')], query); return { body: { facts: some, total, more } }; }
    if (what === 'goals') return { body: { aims: (found.goals || []).filter(function (g) { return g.state === query.get('state'); }), cut: false } };
    const card = Object.assign({ aliases_cut: false, attributes_cut: false, contradictions_cut: false }, found);
    lists.forEach(function (part) { card[part] = found[part].length; });
    delete card.goals;
    delete card.merged;
    return { body: structuredClone(card) };
  };
  const client = await openClient(process.argv[2], hash, function (method, target, body) {
    const apply = function () { return garden(method, target, body); };
    return (on && on(method, target, apply)) || apply();
  });
  client.names = function () { return texts(client.main.querySelectorAll('a.fn-open')); };
  client.said = function () { return client.main.querySelector('p.people-said').textContent; };
  client.type = function (text) { const input = client.main.querySelector('input'); input.value = text; input.dispatch('input'); };
  client.search = async function (text) { client.type(text); await client.pass(TYPED_MS); };
  client.tile = function (id) { return withAttr(client.main, 'data-person', id)[0]; };
  client.fold = function (name) { return client.main.querySelector('details.person-' + name); };
  client.unfold = async function (name) { const d = client.fold(name); d.open = true; d.dispatch('toggle'); await client.settle(); return d; };
  return client;
}

// The star under `root`: its mark, whether it is locked, whether it shows, and the words beside it.
function starOf(root) {
  const button = root.querySelector('button.star');
  return [button.getAttribute('aria-pressed'), button.disabled, !button.hidden, root.querySelector('div.star-note').querySelectorAll('p').map(function (p) { return p.textContent; }).join(' ')];
}
async function pressStar(c, root) { root.querySelector('button.star').click(); await c.settle(); }

// The page People whose searches wait: `waits[q].release(answer)` lets that of `q` through, or gives it `answer`.
async function searching(people) {
  const waits = {};
  const c = await open('#/people', people, function (method, target, apply) {
    const q = /&q=(\w+)$/.exec(target);
    if (!q) return null;
    waits[q[1]] = held();
    return waits[q[1]].answer.then(function (answer) { return answer || apply(); });
  });
  return { c, waits };
}
const crowd = function (n) { return Array.from({ length: n }, function (x, i) { return person('p' + i, 'Person ' + i); }); };
const LIST = '/api/people?limit=50&offset=0';

const tests = {
  async 'People lists the tiles in the server\'s order with name, summary and star'() {
    const c = await open('#/people', [BARE(), FULL()]);
    assert.deepEqual(c.targets('/api/people'), [LIST]);
    assert.equal(withAttr(c.nav, 'aria-current', 'page')[0].textContent, 'People');
    assert.deepEqual([c.names(), c.said()], [['Bob Sample', 'Ann Bare'], '2 people']);
    assert.deepEqual(['bob', 'ann/b c%'].map(function (id) { return texts(c.tile(id).querySelectorAll('p.person-lines')); }), [['Bob is a clockmaker. He lives in Sampleton.'], []]);
    assert.deepEqual(['bob', 'ann/b c%'].map(function (id) { return starOf(c.tile(id))[0]; }), ['true', 'false']);
    const none = await open('#/people', []);
    assert.equal(none.main.querySelector('p.empty').textContent, 'The garden knows nobody yet.');
  },

  async 'typing asks once it pauses, keeps the search in the address and finds an alias'() {
    const c = await open('#/people', [BARE(), FULL()]);
    for (const text of ['b', 'bo', 'bob', 'bobby']) { c.type(text); await c.pass(TYPED_MS - 1); }
    assert.equal(c.targets('/api/people').length, 1);
    await c.pass(1);
    assert.deepEqual(c.targets('/api/people').slice(1), [LIST + '&q=bobby']);
    assert.deepEqual([c.names(), c.window.location.hash], [['Bob Sample'], '#/people?q=bobby']);
    await c.go('#/people?q=nobody%20%26%20co');
    assert.equal(c.main.querySelector('input').value, 'nobody & co');
    assert.equal(c.main.querySelector('p.empty').textContent, 'Nobody found for “nobody & co”.');
    c.type('late');
    await c.go('#/goals');
    await c.pass(TYPED_MS);
    assert.deepEqual([c.window.location.hash, c.targets(LIST + '&q=late')], ['#/goals', []]);
  },

  async 'an older answer never replaces a newer one'() {
    const { c, waits } = await searching([BARE(), FULL()]);
    await c.search('ann');
    await c.search('bob');
    assert.deepEqual(c.names(), ['Bob Sample', 'Ann Bare'], 'the shown list stays until the newest answer');
    waits.bob.release();
    await c.settle();
    assert.deepEqual([c.names(), c.said()], [['Bob Sample'], '1 person']);
    waits.ann.release();
    await c.settle();
    assert.deepEqual([c.names(), c.said()], [['Bob Sample'], '1 person']);
    await c.search('ann');
    await c.search('bob');
    waits.bob.release();
    await c.settle();
    waits.ann.release(refusal(503, 'busy', 'too late'));
    await c.settle();
    assert.deepEqual([c.names(), c.main.querySelector('div.read-failed')], [['Bob Sample'], null]);
  },

  async 'an older answer leaves alone a star pressed after the newer one was drawn'() {
    const { c, waits } = await searching([FULL()]);
    await c.search('bob');
    await c.search('bobby');
    waits.bobby.release();
    await c.settle();
    await pressStar(c, c.tile('bob'));
    waits.bob.release();
    await c.settle();
    assert.deepEqual(starOf(c.tile('bob')), ['false', false, true, '']);
  },

  async 'further pages load on demand, each person once, also after a mark was cleared'() {
    const people = crowd(120);
    people[0].important = true;
    let failing = false;
    const c = await open('#/people', people, function (method, target) { return failing && target.startsWith('/api/people?') ? refusal(503, 'busy', 'a synthetic pause') : null; });
    assert.deepEqual([c.names().length, c.said()], [50, 'Shown 50 of 120']);
    people.push(people.shift());
    people[119].important = true;
    await pressStar(c, c.tile('p0'));
    failing = true;
    await c.pressIn(c.main, 'Show more');
    assert.ok(c.main.textContent.includes('The people did not load: a synthetic pause'));
    assert.equal(c.names().length, 50);
    failing = false;
    await c.pressIn(c.main, 'Try again');
    await c.pressIn(c.main, 'Show more');
    assert.equal(new Set(c.names()).size, 120, 'nobody is skipped');
    assert.deepEqual([c.names().length, c.said()], [120, '120 people']);
    assert.ok(!c.main.textContent.includes('Show more'));
  },

  async 'the star is locked while it is saved and then shows the server\'s mark, on a tile and on a card'() {
    for (const [hash, find] of [['#/people', function (c) { return c.tile('bob'); }], ['#/people/bob', function (c) { return c.main; }]]) {
      let wait = held();
      const c = await open(hash, [FULL()], function (method, target, apply) { return method === 'POST' ? wait.answer.then(apply) : null; });
      for (const [before, after] of [['true', 'false'], ['false', 'true']]) {
        await pressStar(c, find(c));
        assert.deepEqual(starOf(find(c)), [before, true, true, ''], hash);
        wait.release();
        await c.settle();
        assert.deepEqual(starOf(find(c)), [after, false, true, ''], hash);
        assert.deepEqual(c.requests.slice(-1), [['POST', '/api/people/bob/important', { important: after === 'true' }]]);
        wait = held();
      }
    }
  },

  async 'a refused and a lost mark show what the server has and say so'() {
    const TRUE = ' The mark is shown as the server has it now.';
    for (const [answer, made, words] of [
      [function () { return refusal(400, 'invalid_request', 'a synthetic no'); }, false, 'Not accepted: a synthetic no.' + TRUE],
      [lost, false, 'The server did not answer.' + TRUE],
      [lost, true, 'The server did not answer.' + TRUE],
      [function () { return refusal(503, 'unavailable', 'the garden does not answer'); }, true, 'The server did not answer.' + TRUE],
    ]) {
      let down = true;
      const c = await open('#/people', [FULL()], function (method, target, apply) {
        if (method === 'POST') { if (made) apply(); return answer(); }
        return down && target === '/api/people/bob' ? lost() : null;
      });
      await pressStar(c, c.tile('bob'));
      assert.deepEqual(starOf(c.tile('bob')).slice(2), [false, words.replace(TRUE, ' The mark could not be read, it may differ: lost.')]);
      down = false;
      await c.pressIn(c.tile('bob'), 'Try again');
      assert.deepEqual(starOf(c.tile('bob')), [made ? 'false' : 'true', false, true, words]);
    }
  },

  async 'a mark on its way survives a new search, and its refusal is said when its tile is gone'() {
    const wait = held();
    const c = await open('#/people', [BARE(), FULL()], function (method) { return method === 'POST' ? wait.answer : null; });
    await pressStar(c, c.tile('bob'));
    await c.search('bob');
    assert.deepEqual(starOf(c.tile('bob')), ['true', true, true, '']);
    await c.search('ann');
    wait.release(refusal(400, 'invalid_request', 'a synthetic no'));
    await c.settle();
    assert.equal(c.said(), 'Bob Sample: Not accepted: a synthetic no. The mark is shown as the server has it now.');
  },

  async 'a card shows the summary, the confirmed values and the live goals first'() {
    const c = await open('#/people/bob', [FULL()]);
    assert.equal(c.main.querySelector('h1').textContent, 'Bob Sample');
    assert.equal(c.main.querySelector('p.person-aliases').textContent, 'Other names: Bobby.');
    assert.equal(c.main.querySelector('section.person-summary').textContent, 'In shortBob is a clockmaker. He lives in Sampleton.Written: Mon, Jan 14, 03:20');
    const values = c.main.querySelector('section.person-values').querySelectorAll('li');
    assert.deepEqual(texts(values), [
      'CityBob lives in Sampleton.as of Sat, Dec 1 2029 · https://example.invalid/bob',
      'Current jobBob repairs clocks.as of Sat, Dec 1 2029 · javascript:alert(1)',
    ]);
    assert.deepEqual(c.main.querySelector('section.person-values').querySelectorAll('a').map(function (a) { return a.getAttribute('href'); }), ['https://example.invalid/bob']);
    const goals = c.main.querySelector('section.person-goals');
    assert.deepEqual(texts(goals.querySelectorAll('li.aim')), ['The clock is repairedtodayDue Tue, Jan 15Next step: send the clock']);
    assert.equal(goals.querySelector('a').getAttribute('href'), '#/goals');
    assert.deepEqual(c.targets('/api/people/bob/facts'), [], 'the facts wait for their fold');
  },

  async 'the folds hold all facts, other versions, contradictions and what is not confirmed, each with its count'() {
    const c = await open('#/people/bob', [FULL()]);
    const counts = c.main.querySelectorAll('details.blk-fold').map(function (d) { return texts(d.querySelector('summary').children); });
    assert.deepEqual(counts, [['All facts', '5'], ['Other versions of a value', '2'], ['Open contradictions', '1'], ['Not confirmed for long', '2']]);
    const facts = await c.unfold('facts');
    assert.deepEqual(['current', 'upcoming', 'past'].map(function (part) { return texts(facts.querySelector('section.facts-' + part).children); }), [
      ['Current 3', 'Bob lives in Sampleton.from Fri, Mar 2 2029 · https://example.invalid/bobBob repairs clocks.from Fri, Mar 2 2029 · javascript:alert(1)Bob lives in Exampleville.from Fri, Mar 2 2029 · message f4', '', '2 more are under “Not confirmed for long”.'],
      ['Upcoming 1', 'Bob moves in spring.from Mon, Apr 1 · message u1', ''],
      ['Past 1', 'Bob studied in Testburg.Wed, Sep 1 2010 – Tue, Jun 30 2015 · message p1', ''],
    ]);
    assert.equal((await c.unfold('versions')).querySelector('div.fold-body').textContent, 'CityBob lives in Exampleville.from Fri, Mar 2 2029 · message f41 more version is no longer among the current facts.');
    assert.equal((await c.unfold('conflicts')).querySelector('div.fold-body').textContent,
      'New: Bob lives in Mocktown.from Wed, Jan 2 · message 51The garden holds: Bob lives in Sampleton.Reason: two cities at onceWaits for a decision since Thu, Jan 10');
    const old = await c.unfold('unconfirmed');
    assert.equal(old.querySelector('ul.person-list').textContent,
      'PhoneBob has a synthetic phone.as of Tue, May 5 2026 · message f3Other versions:Bob has an older synthetic phone.from Fri, Mar 2 2029 · message f5');
    for (const said of [PHONE, OLD_PHONE]) assert.equal(c.main.textContent.split(said.fact).length, 2, 'stands only in its fold: ' + said.fact);
    const buttons = c.main.querySelectorAll('button').filter(function (b) { return !b.classList.contains('star'); });
    assert.deepEqual([buttons, c.main.querySelectorAll('input')], [[], []], 'a fact has no control');
  },

  async 'a source is said in words, never by a hash'() {
    const hash = '3d04'.repeat(16);
    for (const [ref, words] of [
      ['archive:' + hash, 'a record of the archive'],
      ['archive:' + hash + '; archive:' + hash + '; checked by hive:h_0123abcd', 'a record of the archive, an agent\'s card'],
      ['archive:' + hash + '; undo:h_0123abcd', 'a record of the archive'],
      ['chat:chatgpt/67e6d8f2', 'a chat with ChatGPT'],
      ['chat:somebot/' + hash, 'a chat with somebot'],
      ['msg:42', 'message 42'],
      ['telegram msg 42', 'message 42'],
      ['notes/sample-goals.md#Every day (sleep)', 'note “sample-goals”, Every day (sleep)'],
      ['notes/sample-talk.md.part-02.md', 'note “sample-talk”'],
      ['a letter ' + hash, 'a letter'],
      [hash, 'a record of the archive'],
      ['said at the table', 'said at the table'],
    ]) {
      const bob = person('bob', 'Bob Sample', { attributes: [value('city', fact('f1', 'Bob lives in Sampleton.', { source_ref: ref }))] });
      const c = await open('#/people/bob', [bob]);
      const line = c.main.querySelector('section.person-values').querySelector('p.small').textContent;
      assert.equal(line, 'as of Sat, Dec 1 2029 · ' + words, ref);
      assert.ok(!/[0-9a-f]{16}/.test(c.main.textContent), ref);
    }
  },

  async 'facts load page by page, and a version is found on a later page'() {
    const bob = FULL();
    bob.current = Array.from({ length: 249 }, function (x, i) { return fact('n' + i, 'Synthetic fact ' + i); }).concat([OLD_CITY, CITY, PHONE, OLD_PHONE]);
    const c = await open('#/people/bob', [bob]);
    const part = (await c.unfold('facts')).querySelector('section.facts-current');
    const shown = function () { return part.querySelectorAll('li').length; };
    assert.deepEqual([shown(), part.querySelector('h3').textContent], [50, 'Current 251']);
    await c.pressIn(part, 'Show more');
    assert.equal(shown(), 100);
    assert.ok((await c.unfold('versions')).textContent.includes(OLD_CITY.fact));
    assert.ok((await c.unfold('unconfirmed')).textContent.includes(OLD_PHONE.fact));
    for (let i = 0; i < 4; i++) await c.pressIn(part, 'Show more');
    assert.deepEqual([shown(), part.querySelector('h3').textContent, part.querySelector('button')], [251, 'Current 251', null]);
    assert.ok(part.textContent.includes(OLD_CITY.fact));
    for (const said of [PHONE, OLD_PHONE]) assert.ok(!part.textContent.includes(said.fact), said.fact);
  },

  async 'a card with nothing has words for it, at an id of any characters'() {
    const c = await open('#/people', [BARE()]);
    await c.go(c.main.querySelector('a.fn-open').getAttribute('href'));
    assert.equal(c.main.querySelector('h1').textContent, 'Ann Bare');
    assert.deepEqual(texts(c.main.querySelectorAll('p.empty')), ['There is no summary of this person yet.', 'There are no facts about this person yet.', 'There are no live goals with this person.']);
    assert.deepEqual(c.main.querySelectorAll('details'), []);
    const bob = FULL();
    bob.attributes = bob.attributes.slice(2);
    const old = await open('#/people/bob', [bob]);
    assert.equal(old.main.querySelector('section.person-values').querySelector('p.empty').textContent, 'Nothing is confirmed now.');
  },

  async 'the sections mark Me on the owner\'s page, and People on the list and on another person\'s card'() {
    const c = await open('#/people', [ME(), FULL()]);
    const marked = function () { return texts(withAttr(c.nav, 'aria-current', 'page')); };
    assert.deepEqual(marked(), ['People']);
    for (const [hash, section] of [['#/people/owner', 'Me'], ['#/people/bob', 'People'], ['#/people?q=olga', 'People']]) {
      await c.go(hash);
      assert.deepEqual(marked(), [section], hash);
    }
  },

  async 'Me opens from the sections and has the owner\'s values by topic, the folds of any card and no goals'() {
    const c = await open('#/people', [ME(), FULL()]);
    const link = c.nav.querySelectorAll('a.tab').find(function (a) { return a.textContent === 'Me'; });
    assert.equal(link.getAttribute('href'), '#/people/owner');
    await c.go(link.getAttribute('href'));
    assert.deepEqual([c.main.querySelector('h1').textContent, texts(c.main.querySelectorAll('p.person-you'))], ['Olga Owner', ['This is you']]);
    const topics = c.main.querySelector('section.person-values').querySelectorAll('section');
    assert.deepEqual(topics.map(function (s) { return [s.querySelector('h3').textContent].concat(texts(s.querySelectorAll('h4'))); }),
      [['Main', 'City'], ['Documents', 'Passport'], ['Tastes', 'Favourite tea'], ['Other', 'Star sign', 'Car']]);
    assert.deepEqual([c.main.querySelector('section.person-goals'), c.targets('/api/people/owner/goals')], [null, []]);
    assert.deepEqual(c.main.querySelectorAll('details.blk-fold').map(function (d) { return texts(d.querySelector('summary').children); }),
      [['All facts', '6'], ['Other versions of a value', '1'], ['Open contradictions', '1'], ['Not confirmed for long', '1']]);
    assert.ok((await c.unfold('unconfirmed')).textContent.includes('Olga is of a synthetic height.'));
    await c.go('#/people/olga-old');
    assert.deepEqual([c.main.querySelectorAll('section.person-goals'), c.main.querySelectorAll('h4').length], [[], 5], 'an id merged into the owner');
  },

  async 'the owner has one tile in the server\'s place, which says so and opens the page of Me'() {
    const c = await open('#/people', [BARE(), ME(), FULL()]);
    assert.deepEqual(c.names(), ['Bob Sample', 'Ann Bare', 'Olga Owner']);
    assert.deepEqual(['bob', 'ann/b c%', 'owner'].map(function (id) { return texts(c.tile(id).querySelectorAll('p.person-you')); }), [[], [], ['This is you']]);
    assert.equal(c.tile('owner').querySelector('a').getAttribute('href'), '#/people/owner');
  },

  async 'a garden without the owner says so on Me, and one that fails says why'() {
    let down = false;
    const c = await open('#/people/owner', [FULL()], function (method, target) { return down && target === '/api/people/owner' ? refusal(503, 'busy', 'a synthetic pause') : null; });
    assert.deepEqual([c.main.querySelector('h1').textContent, c.main.querySelector('div.read-failed').textContent], ['Me', 'The garden has no entry about you yet.']);
    down = true;
    await c.go('#/people/owner');
    assert.equal(c.main.querySelector('div.read-failed').querySelector('p').textContent, 'The card did not load: a synthetic pause');
  },

  async 'the id of someone merged away opens the card of who they are now'() {
    const c = await open('#/people/bob-old', [FULL()]);
    assert.deepEqual([c.main.querySelector('h1').textContent, texts(c.main.querySelectorAll('li.aim')).length], ['Bob Sample', 1]);
  },

  async 'what the server cut is said'() {
    const c = await open('#/people/bob', [FULL()], function (method, target, apply) {
      if (target === '/api/people/bob') {
        const answer = apply();
        Object.assign(answer.body, { aliases_cut: true, attributes_cut: true, contradictions_cut: true });
        answer.body.attributes[0].others_cut = true;
        return answer;
      }
      return target.endsWith('/goals?state=draft') ? { body: { aims: [], cut: true } } : null;
    });
    const CUT = 'Not all is shown: the server gave only a part.';
    assert.ok(c.main.querySelector('p.person-aliases').textContent.endsWith(CUT));
    assert.ok(c.main.querySelector('section.person-values').textContent.endsWith(CUT));
    assert.ok(c.main.querySelector('section.person-goals').textContent.includes('older goals are not shown'));
    for (const name of ['versions', 'conflicts', 'unconfirmed']) {
      const fold = await c.unfold(name);
      assert.ok(fold.textContent.endsWith(CUT), name);
      assert.match(fold.querySelector('span.bcol-count').textContent, /^\d\+$/, name);
    }
  },

  async 'the current facts may hold unconfirmed ones when the server cut the values or their versions'() {
    const UNSURE = 'Some of these may not have been confirmed for long: the server gave only a part of the values.';
    for (const [cut, unsure] of [
      [function (card) { card.attributes_cut = true; card.attributes.pop(); }, true],
      [function (card) { card.attributes[2].others_cut = true; }, true],
      [function (card) { card.attributes[0].others_cut = true; }, false],
    ]) {
      const c = await open('#/people/bob', [FULL()], function (method, target, apply) {
        if (target !== '/api/people/bob') return null;
        const answer = apply();
        cut(answer.body);
        return answer;
      });
      const facts = await c.unfold('facts');
      assert.equal(facts.querySelector('section.facts-current').textContent.endsWith(UNSURE), unsure, cut.toString());
      assert.equal(facts.textContent.split(UNSURE).length, unsure ? 2 : 1, 'said once');
    }
  },

  async 'a garden that is off, refuses or does not answer is said, with a retry only when it can help'() {
    let answer;
    for (const hash of ['#/people', '#/people/bob']) {
      for (const [reply, words, again] of [
        [function () { return refusal(404, 'not_configured', 'set garden.socket'); }, 'The garden is not set up on this server, so there are no people to show.', false],
        [function () { return refusal(502, 'internal', 'a synthetic fault'); }, 'did not load: a synthetic fault', true],
        [lost, 'did not load: lost', true],
        [function () { return { body: null }; }, 'the server\'s answer is not what the page asked for', true],
      ]) {
        answer = reply;
        const c = await open(hash, [FULL()], function (method, target) { return answer && target.startsWith('/api/people') ? answer() : null; });
        const failed = c.main.querySelector('div.read-failed');
        assert.ok(failed.textContent.includes(words), failed.textContent);
        assert.equal(failed.querySelector('button') !== null, again, words);
        assert.deepEqual([c.main.querySelector('p.empty'), c.names(), c.main.querySelectorAll('section'), c.main.querySelector('button.star')], [null, [], [], null]);
        answer = null;
        if (!again) continue;
        await c.pressIn(c.main, 'Try again');
        assert.ok(c.main.textContent.includes('Bob Sample') && !c.main.querySelector('div.read-failed'), hash);
      }
    }
    const c = await open('#/people/stranger', [FULL()]);
    assert.equal(c.main.querySelector('div.read-failed').textContent, 'The garden knows no such person.');
  },

  async 'a part of a card that fails says so and leaves the rest'() {
    let failing = '';
    const c = await open('#/people/bob', [FULL()], function (method, target) { return failing && target.includes(failing) ? refusal(503, 'busy', 'a synthetic pause') : null; });
    const failure = async function (part, open_, root, words, after) {
      failing = part;
      await c.go('#/people/bob');
      await open_();
      assert.equal(root().querySelector('div.read-failed').querySelector('p').textContent, words + ' did not load: a synthetic pause');
      assert.equal(c.main.querySelector('section.person-values').querySelectorAll('li').length, 2);
      failing = '';
      await c.pressIn(root(), 'Try again');
      assert.ok(root().textContent.includes(after) && !root().querySelector('div.read-failed'), after);
    };
    const none = async function () {};
    await failure('/goals', none, function () { return c.main.querySelector('section.person-goals'); }, 'The goals', 'The clock is repaired');
    await failure('part=past', function () { return c.unfold('facts'); }, function () { return c.main.querySelector('section.facts-past'); }, 'The facts', 'Bob studied in Testburg.');
    await failure('part=current', function () { return c.unfold('versions'); }, function () { return c.fold('versions'); }, 'The facts', OLD_CITY.fact);
    await failure('part=current', function () { return c.unfold('unconfirmed'); }, function () { return c.fold('unconfirmed'); }, 'The facts', OLD_PHONE.fact);
  },

  async 'markup in names, summaries, facts, sources and goals is text'() {
    const bob = FULL();
    const held_ = fact('f1', MARKUP, { source_ref: MARKUP });
    Object.assign(bob, {
      name: MARKUP, aliases: [MARKUP], summary: summary(MARKUP), current: [held_], attributes: [value(MARKUP, held_)], goals: [goal(7, 'open', MARKUP)],
    });
    Object.assign(bob.contradictions[0], { note: MARKUP, conflicting_fact: MARKUP, candidate: { fact: MARKUP, source_ref: 'http://example.invalid/' } });
    for (const hash of ['#/people', '#/people/bob']) {
      const c = await open(hash, [bob]);
      if (hash !== '#/people') { await c.unfold('facts'); await c.unfold('conflicts'); }
      assert.ok(c.main.querySelector(hash === '#/people' ? 'a.fn-open' : 'h1').textContent === MARKUP);
      assert.equal(c.main.querySelector('img'), null);
      assert.deepEqual(c.main.querySelectorAll('a').filter(function (a) { return !a.getAttribute('href').startsWith('#/'); }), []);
    }
  },
};

await runTests('people', tests);
