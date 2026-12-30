// The pages Agents and Plugins under Node: the dashboard's own files on the stand-in DOM of `dom.mjs` against synthetic
// answers.
// usage: node agents_plugins_node.mjs <dir of the client's files>; exit 0 when every check holds.
import assert from 'node:assert/strict';

import { openClient, plugin, refusal, runTests, withAttr } from './dom.mjs';

const TODAY = '2030-01-15';

// A client at `hash`; `answers` maps a path, its query left out, to an answer or a function of the request's body.
async function open(hash, plugins, answers) {
  const all = Object.assign({
    '/api/bootstrap': { body: { session: { language: 'en', version: 'test', board: true }, settings: { today: TODAY }, plugins } },
    '/api/settings': { body: { today: TODAY } },
    '/api/plugins': { body: plugins },
  }, answers);
  const client = await openClient(process.argv[2], hash, function (method, target, body) {
    const found = all[target.split('?')[0]];
    assert.ok(found, 'an answer for ' + method + ' ' + target);
    return typeof found === 'function' ? found(body) : found;
  });
  client.asked = function (path) { return client.requests.filter(function (r) { return r[1].split('?')[0] === path; }); };
  return client;
}

// ---------- Agents ----------

const card = function (id, state, wait) { return Object.assign({ id, title: 'Card ' + id, state, for_s: 60 }, wait ? { wait: Object.assign({}, wait) } : {}); };
const BOARD = {
  age_s: 7200, refreshing: false,
  columns: [
    { key: 'queue', count: 2, cards: [card('created', 'created', { cause: 'queue' }), card('queued', 'queued', { cause: 'queue' })] },
    { key: 'working', count: 1, cards: [card('running', 'running')] },
    { key: 'waiting', count: 3, cards: [
      card('held', 'created', { cause: 'hold', until_local: '2030-01-16 09:00' }),
      card('blocked', 'blocked', { cause: 'failure', reason: 'exit 1' }),
      card('asked', 'blocked', { cause: 'owner', reason: 'Tuesday or Thursday?' }),
    ] },
    { key: 'check', count: 2, cards: [card('check', 'check'), card('review', 'review')] },
    { key: 'done', count: 41, cards: [card('housekeeping', 'done'), card('mine', 'done')] },
    { key: 'a_later_column', count: 1, cards: [card('later', 'cancelled')] },
  ],
};
const HOME = {
  done: [{ id: 'mine', title: 'Card mine', kind: 'card' }, { id: 'cut', title: 'Card cut', kind: 'card' }],
  next: [{ id: 's', title: 'Ask about lunch', kind: 'series', at_local: TODAY + ' 21:10' }],
};
const agents = function (board, home) { return open('#/agents', [], { '/api/board': board, '/api/home': home }); };
const column = function (c, key) {
  const el = c.main.querySelector('section.bcol-' + key);
  return {
    ids: el.querySelectorAll('li.bcard').map(function (li) { return li.getAttribute('data-card'); }),
    count: el.querySelector('span.bcol-count').textContent,
    owners: el.querySelectorAll('li.is-owner').map(function (li) { return li.getAttribute('data-card'); }),
  };
};

// ---------- Plugins ----------

const PLUGINS = function () {
  return [
    plugin('alpha'), plugin('beta'), plugin('gamma'), plugin('delta', { enabled: false }),
    plugin('epsilon', { enabled: false, version: '', summary: '', tabs: [], settings_count: 0, refused: 'plugin.toml: unknown key' }),
    plugin('probe', { class: 'developer' }),
  ];
};
const layer = function (id, label, value) { return { id, label, unit: 'u', days: [{ day: TODAY, state: 'open', value, goal: { min: 4000, text: '4,000' } }] }; };
const DAYS = {
  plugins: [
    { plugin: 'alpha', title: 'The alpha', days: { layers: [layer('steps', 'Steps', 1500), layer('weight', 'Weight', 80)] } },
    { plugin: 'beta', title: 'The beta', refusal: { code: 'internal', message: 'its store is locked' } },
    { plugin: 'delta', title: 'The delta', days: { layers: [layer('own', 'Own', 7)] } },
  ],
};
const tile = function (c, name) { return withAttr(c.main, 'data-plugin', name)[0]; };
const number = function (c, name) { const el = tile(c, name).querySelector('span.cal-tile-value'); return el && el.textContent; };
const link = function (c, name) { const a = tile(c, name).querySelector('a.fn-open'); return a && a.getAttribute('href'); };
const flip = async function (c, name) {
  const sw = tile(c, name).querySelector('input.switch');
  sw.checked = !sw.checked;
  sw.dispatch('change');
  await c.settle();
};

const tests = {
  async 'every card of the board is in one of three columns, the owner\'s first and marked'() {
    const c = await agents({ body: BOARD }, { body: HOME });
    assert.equal(c.main.querySelectorAll('section.bcol').length, 3);
    assert.deepEqual(column(c, 'working'), { ids: ['running', 'check', 'review'], count: '3', owners: [] });
    assert.deepEqual(column(c, 'waiting'), { ids: ['asked', 'held', 'blocked', 'later', 'created', 'queued'], count: '6', owners: ['asked'] });
    const asked = c.main.querySelector('li.is-owner').textContent;
    assert.ok(asked.includes('Waiting for your answer') && asked.includes('Tuesday or Thursday?'), asked);
    assert.ok(c.main.querySelector('p.board-status').textContent.includes('2 h'), 'the age of the snapshot');
  },

  async 'a card whose agent works and asks stays in progress with its question, and one count covers both kinds'() {
    const board = JSON.parse(JSON.stringify(BOARD));
    const both = card('both', 'blocked');
    both.owner_question = { question: 'Which ledger?', asked_local: TODAY + ' 10:00' };
    board.columns[1].cards.push(both);
    board.columns[1].count = 2;
    board.columns[2].cards[2].owner_question = { question: 'Tuesday or Thursday?', asked_local: TODAY + ' 09:00' };
    const c = await agents({ body: board }, { body: HOME });
    assert.deepEqual(column(c, 'working'), { ids: ['running', 'both', 'check', 'review'], count: '4', owners: ['both'] });
    assert.deepEqual(column(c, 'waiting').owners, ['asked']);
    const text = withAttr(c.main, 'data-card', 'both').map(function (el) { return el.textContent; });
    assert.equal(text.length, 1, 'the card is on the board once');
    for (const part of ['An agent is working on it', 'Has a question for you', 'Which ledger?']) assert.ok(text[0].includes(part), text[0]);
    assert.ok(!text[0].includes('Waiting'), text[0]);
    assert.equal(c.main.querySelector('span.board-questions').textContent, '2 questions for you');
    // The owner answered both: the mark and the count go, the card works on.
    delete both.owner_question;
    both.state = 'running';
    board.columns[2].cards.pop();
    const after = await agents({ body: board }, { body: HOME });
    assert.deepEqual(column(after, 'working').owners, []);
    assert.equal(withAttr(after.main, 'data-card', 'both')[0].querySelector('p.bcard-asks'), null);
    assert.equal(after.main.querySelector('span.board-questions').hidden, true);
  },

  async 'how long agents took to start is said under the board, each part only once measured'() {
    const lines = function (c) { return c.main.querySelectorAll('p.board-starts').map(function (p) { return p.textContent; }); };
    assert.deepEqual(lines(await agents({ body: BOARD }, { body: HOME })), []);
    const wait = { n: 42, p50_s: 4.4, p95_s: 180.5 };
    assert.deepEqual(lines(await agents({ body: Object.assign({}, BOARD, { start_latency: { slot_wait: wait } }) }, { body: HOME })),
      ['Agent starts in the last 24 h: 42. Wait for a slot: up to 4 s for half of them, up to 3 min for 95%']);
    const both = { slot_wait: wait, bring_up: { n: 41, p50_s: 1, p95_s: 59.4 } };
    assert.equal(lines(await agents({ body: Object.assign({}, BOARD, { start_latency: both }) }, { body: HOME }))[1],
      'Bring-up of the agent itself: up to 1 s for half of them, up to 59 s for 95%');
  },

  async 'what the owner had done today leads the done column, also a card the board no longer lists'() {
    const c = await agents({ body: BOARD }, { body: HOME });
    assert.deepEqual(column(c, 'done'), { ids: ['mine', 'cut', 'housekeeping'], count: '41', owners: [] });
  },

  async 'the schedule is folded at first and lists what comes next'() {
    const c = await agents({ body: BOARD }, { body: HOME });
    const fold = c.main.querySelector('details.agents-next');
    assert.equal(fold.hidden, false);
    assert.equal(fold.getAttribute('open'), null);
    assert.ok(fold.textContent.includes('21:10') && fold.textContent.includes('Ask about lunch'), fold.textContent);
  },

  async 'a board that cannot be read and a schedule that cannot be read each say so and leave the other'() {
    const board = await agents(refusal(503, 'unavailable', 'locked'), { body: HOME });
    assert.equal(board.main.querySelector('div.board').textContent, 'The board cannot be read now; reload the page in a minute.');
    assert.ok(board.main.querySelector('details.agents-next').textContent.includes('Ask about lunch'));
    const home = await agents({ body: BOARD }, { body: { done: null, done_reason: 'unavailable', next: null, next_reason: 'unavailable' } });
    assert.equal(home.main.querySelector('p.notice-warn').hidden, false);
    assert.equal(home.main.querySelector('details.agents-next').hidden, true);
    assert.deepEqual(column(home, 'working').ids, ['running', 'check', 'review']);
  },

  async 'a plugin\'s tile has its main number of today and leads to its page'() {
    const c = await open('#/functions', PLUGINS(), { '/api/days': { body: DAYS } });
    assert.deepEqual(c.asked('/api/days').map(function (r) { return r[1]; }), ['/api/days?from=' + TODAY + '&to=' + TODAY]);
    assert.equal(number(c, 'alpha'), '1,500 u');
    assert.equal(tile(c, 'alpha').querySelector('span.stat-bar-fill').style.width, '37.5%');
    assert.equal(link(c, 'alpha'), '#/tab/alpha');
    assert.equal(number(c, 'gamma'), null, 'a plugin without days has no number');
    assert.equal(link(c, 'gamma'), '#/tab/gamma');
    assert.equal(tile(c, 'gamma').querySelector('p.notice-warn'), null);
    const dev = c.main.querySelector('section.blk-dev').querySelectorAll('li.fn').map(function (li) { return li.getAttribute('data-plugin'); });
    assert.deepEqual(dev, ['probe']);
  },

  async 'a refused plugin says why on its own tile'() {
    const c = await open('#/functions', PLUGINS(), { '/api/days': { body: DAYS } });
    assert.ok(tile(c, 'beta').querySelector('p.notice-warn').textContent.includes('its store is locked'));
    assert.equal(number(c, 'beta'), null);
    assert.ok(tile(c, 'epsilon').querySelector('p.notice-warn').textContent.includes('plugin.toml: unknown key'));
    assert.equal(link(c, 'epsilon'), null);
  },

  async 'failed days are one line over the tiles, which stay'() {
    const c = await open('#/functions', PLUGINS(), { '/api/days': refusal(503, 'unavailable', 'the host is down') });
    const lines = c.main.children.filter(function (e) { return e.classList.contains('notice-warn') && !e.hidden; });
    assert.deepEqual(lines.map(function (e) { return e.textContent; }), ['Could not get the plugins\' days: the host is down']);
    assert.equal(c.main.querySelectorAll('li.fn').length, 6);
    assert.equal(link(c, 'alpha'), '#/tab/alpha');
  },

  async 'a plugin that is off has no page until its switch turns it on, and a refused switch goes back'() {
    let days = { plugins: DAYS.plugins.slice(0, 2) };
    const c = await open('#/functions', PLUGINS(), {
      '/api/days': function () { return { body: days }; },
      '/api/plugins/delta/toggle': function (body) { days = DAYS; return { body: { enabled: body.enabled } }; },
      '/api/plugins/epsilon/toggle': refusal(409, 'conflict', 'it does not load'),
    });
    assert.equal(tile(c, 'delta').querySelector('span.fn-state').textContent, 'Off');
    assert.equal(link(c, 'delta'), null);
    await flip(c, 'delta');
    assert.deepEqual(c.asked('/api/plugins/delta/toggle'), [['POST', '/api/plugins/delta/toggle', { enabled: true }]]);
    assert.equal(link(c, 'delta'), '#/tab/delta');
    assert.equal(number(c, 'delta'), '7 u');
    await flip(c, 'epsilon');
    assert.equal(tile(c, 'epsilon').querySelector('input.switch').checked, false);
    assert.ok(tile(c, 'epsilon').querySelector('p.fn-note').textContent.includes('it does not load'));
  },
};

await runTests('agents and plugins', tests);
