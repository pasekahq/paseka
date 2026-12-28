// A page left open past the end of the logical day under Node: the dashboard's own files on the stand-in DOM of
// `dom.mjs`, the activity and nutrition packages' real web views, and a server whose `today` moves on while the page is
// in the background.
// usage: node midnight_node.mjs <dir of the client's files>; exit 0 when every check holds.
import assert from 'node:assert/strict';

import { block, openClient, plugin, runTests, shell, webView } from './dom.mjs';

const dir = process.argv[2];
const EVE = '2030-01-15';
const DAY = '2030-01-16';
const VIEWS = { activity: webView(dir, 'activity'), nutrition: webView(dir, 'nutrition') };
const HOME = { today: EVE, waiting: [], prompt_proposals: [], goals: [{ id: 1, gist: 'The permit is issued', due: DAY }] };

// The client opened at `hash` on EVE; `server.today` is the server's day, `calls()` the tools' calls since it was last asked.
async function open(hash) {
  const server = { today: EVE };
  const answer = function (method, target, sent) {
    const path = target.split('?')[0];
    const view = /^\/api\/plugins\/(\w+)\/view\/web$/.exec(path);
    if (view) return { body: VIEWS[view[1]] };
    if (path.endsWith('/calls')) return { body: { results: sent.calls.map(function () { return { status: 200, body: {} }; }) } };
    if (path === '/api/home') return { body: HOME };
    if (path.endsWith('/meetings')) return { body: { date: path.split('/')[3], state: 'connected', meetings: [], more: false } };
    return { body: shell(server.today, [plugin('activity'), plugin('nutrition')])[path] || { plugins: [] } };
  };
  const client = await openClient(dir, hash, answer);
  let seen = 0;
  client.server = server;
  client.calls = function () {
    const fresh = client.requests.slice(seen).filter(function (r) { return r[1].endsWith('/calls'); }).flatMap(function (r) { return r[2].calls; });
    seen = client.requests.length;
    return fresh;
  };
  client.day = function () { return client.main.querySelector('input.day-input').value; };
  client.title = function () { return client.main.querySelector('h1').textContent; };
  return client;
}

// The one argument `key` that the calls of `tool` were sent with.
function argument(calls, tool, key) {
  const sent = Array.from(new Set(calls.filter(function (c) { return c.tool === tool; }).map(function (c) { return c.args[key]; })));
  assert.equal(sent.length, 1, tool + ' ' + key + ': ' + JSON.stringify(sent));
  return sent[0];
}

const tests = {
  async 'Today shows the new day, its goals\' marks and its meetings'() {
    const c = await open('#/');
    const mark = function () { return c.main.querySelector('li.today-goal').querySelector('span.due').textContent; };
    const before = c.title();
    assert.equal(mark(), 'tomorrow');
    c.server.today = DAY;
    await c.comeBack();
    assert.notEqual(c.title(), before);
    assert.equal(mark(), 'today');
    assert.deepEqual(c.targets('/api/days/').filter(function (x) { return x.endsWith('/meetings'); }), ['/api/days/' + EVE + '/meetings', '/api/days/' + DAY + '/meetings']);
    assert.ok(c.targets('/api/days?').pop().endsWith('to=' + DAY));
  },

  async 'a plugin\'s page and its form go on with the new day'() {
    const c = await open('#/tab/activity');
    assert.equal(argument(c.calls(), 'activity_day', 'day'), EVE);
    c.server.today = DAY;
    await c.comeBack();
    assert.equal(c.day(), DAY);
    assert.equal(argument(c.calls(), 'activity_day', 'day'), DAY);
    const form = block(c.main, 'weight_log');
    assert.deepEqual(form.querySelectorAll('input').filter(function (i) { return i.getAttribute('type') === 'date'; }).map(function (i) { return i.value; }), [DAY]);
  },

  async 'a page kept past midnight for a text goes on with its own day after another form is saved'() {
    const c = await open('#/tab/activity');
    for (const id of ['weight_log', 'sleep_log']) {
      const field = block(c.main, id).querySelectorAll('input')[0];
      field.value = '80';
      c.main.dispatch('input', { target: field });
    }
    c.server.today = DAY;
    await c.comeBack();
    c.calls();
    block(c.main, 'weight_log').querySelector('form.form').dispatch('submit', { preventDefault: function () {} });
    await c.settle();
    assert.equal(c.day(), EVE);
    assert.equal(argument(c.calls(), 'activity_day', 'day'), EVE);
  },

  async 'the page of another plugin opens on the new day'() {
    const c = await open('#/tab/activity');
    c.server.today = DAY;
    await c.go('#/tab/nutrition');
    assert.equal(c.day(), DAY);
    assert.equal(argument(c.calls().filter(function (x) { return x.tool === 'nutrition_day'; }), 'nutrition_day', 'day'), DAY);
  },

  async 'a day the owner picked stays'() {
    const c = await open('#/tab/activity');
    await c.pressIn(c.main, '‹');
    assert.equal(c.day(), '2030-01-14');
    c.server.today = DAY;
    await c.comeBack();
    assert.equal(c.day(), '2030-01-14');
    assert.equal(c.main.querySelector('input.day-input').getAttribute('max'), DAY);
    await c.go('#/tab/nutrition');
    assert.equal(c.day(), '2030-01-14');
  },

  async 'on the same day nothing is drawn again'() {
    const c = await open('#/tab/activity');
    const form = block(c.main, 'weight_log');
    const asked = c.targets('/api/settings').length;
    c.calls();
    await c.comeBack();
    assert.equal(c.targets('/api/settings').length, asked + 1);
    assert.deepEqual(c.calls(), []);
    assert.equal(block(c.main, 'weight_log'), form);
  },

  async 'a page with a text not sent yet stays as it is until the text is gone'() {
    const c = await open('#/tab/activity');
    const field = block(c.main, 'weight_log').querySelectorAll('input')[0];
    field.value = '81.4';
    c.main.dispatch('input', { target: field });
    c.server.today = DAY;
    await c.comeBack();
    assert.ok(field.isConnected);
    assert.equal(field.value, '81.4');
    assert.equal(c.day(), EVE);
    field.value = '';
    await c.comeBack();
    assert.equal(c.day(), DAY);
  },

  async 'the goals show the new day\'s marks'() {
    const c = await open('#/goals');
    const drawn = c.main.firstChild;
    c.server.today = DAY;
    await c.comeBack();
    assert.notEqual(c.main.firstChild, drawn);
  },

  async 'a page without a day\'s data is left alone'() {
    const c = await open('#/people');
    const drawn = c.main.firstChild;
    c.server.today = DAY;
    await c.comeBack();
    assert.equal(c.main.firstChild, drawn);
    assert.equal(c.targets('/api/settings').length, 0);
  },
};

await runTests('a page left open past midnight', tests);
