// What a redraw of the dashboard leaves alone under Node: the dashboard's own files on the stand-in DOM of `dom.mjs`,
// the activity package's real web view for the forms, and synthetic answers, some of them held back.
// usage: node redraws_node.mjs <dir of the client's files>; exit 0 when every check holds.
import assert from 'node:assert/strict';

import { block, held, openClient, plugin, refusal, runTests, shell, webView } from './dom.mjs';

const dir = process.argv[2];
const TODAY = '2030-01-15';

// The client at `hash`; `answers` maps a path to an answer or a function of the request's body, before the shell's own.
function open(hash, plugins, answers) {
  const base = shell(TODAY, plugins);
  return openClient(dir, hash, function (method, target, sent) {
    const path = target.split('?')[0];
    const found = answers[path];
    if (found) return typeof found === 'function' ? found(sent) : found;
    if (path.endsWith('/calls')) return { body: { results: sent.calls.map(function () { return { status: 200, body: {} }; }) } };
    return { body: base[path] || { plugins: [] } };
  });
}

// The inputs of the form `id`, and a press of its button.
const inputs = function (c, id) { return block(c.main, id).querySelectorAll('input'); };
const submit = function (c, id) { block(c.main, id).querySelector('form.form').dispatch('submit', { preventDefault: function () {} }); };
const status = function (c, id) { return block(c.main, id).querySelector('p.form-status').textContent; };

const FORMS = function (answers) {
  return open('#/tab/activity', [plugin('activity')], Object.assign({ '/api/plugins/activity/view/web': { body: webView(dir, 'activity') } }, answers));
};
const WEIGHT = '/api/plugins/activity/call/activity_weight_log';
const asked = function (c, path) { return c.requests.filter(function (r) { return r[1] === path; }); };

const LIST = '/api/plugins/shop/call/shop_find';
const catalogue = function (answers) {
  return open('#/settings/plugins/shop', [plugin('shop', { tabs: ['web', 'settings'] })], Object.assign({
    '/api/plugins/shop/settings': { body: [] },
    '/api/plugins/shop/view/settings': { body: { view: 'settings', components: [
      { id: 'goods', type: 'catalogue', title: 'Goods', tool: 'shop_find', write_tool: 'shop_put', args: {} },
      { id: 'add', type: 'form', title: 'Add', tool: 'shop_put', args: {}, fields: [{ key: 'name', label: 'Name', type: 'text' }] },
    ] } },
    '/api/plugins/shop/call/shop_put': { body: {} },
  }, answers));
};
const goods = function (c) { return block(c.main, 'goods').querySelectorAll('p.cat-name').map(function (p) { return p.textContent; }); };
const search = async function (c, words) {
  block(c.main, 'goods').querySelector('input').value = words;
  block(c.main, 'goods').querySelector('form.catalogue-search').dispatch('submit', { preventDefault: function () {} });
  await c.settle();
};

const tests = {
  async 'the plugin list of an earlier navigation does not draw the present page again'() {
    let list = { body: [plugin('activity')] };
    const c = await open('#/', [plugin('activity')], { '/api/plugins': function () { return list; } });
    const slow = held();
    list = slow.answer;
    await c.go('#/functions');
    await c.go('#/agents');
    const head = c.main.querySelector('h1');
    slow.release({ body: [plugin('activity')] });
    await c.settle();
    assert.ok(c.main.querySelector('h1') === head, 'the page is not drawn again');
    await c.go('#/functions');
    assert.equal(c.main.querySelectorAll('li.fn').length, 1, 'the latest navigation is drawn');
  },

  async 'the plugin list a change of the language asks for does not draw a page opened meanwhile'() {
    let list = { body: [] };
    const c = await open('#/settings', [], { '/api/plugins': function () { return list; } });
    const slow = held();
    list = slow.answer;
    const lang = c.main.querySelectorAll('select').find(function (el) { return el.getAttribute('id') === 'lang'; });
    lang.value = 'ru';
    lang.dispatch('change');
    await c.go('#/agents');
    const head = c.main.querySelector('h1');
    slow.release({ body: [] });
    await c.settle();
    assert.ok(c.main.querySelector('h1') === head, 'the page is not drawn again');
  },

  async 'saving one form of a plugin\'s page leaves the others, says so and draws the data again'() {
    const c = await FORMS();
    const sleep = inputs(c, 'sleep_log')[0];
    sleep.value = '23:10';
    const weight = inputs(c, 'weight_log')[0];
    const empty = weight.value;
    weight.value = '80';
    const before = asked(c, '/api/plugins/activity/calls').length;
    const drawn = block(c.main, 'weight');
    submit(c, 'weight_log');
    await c.settle();
    assert.equal(asked(c, WEIGHT).length, 1);
    assert.ok(inputs(c, 'sleep_log')[0] === sleep, 'the other form stays');
    assert.equal(sleep.value, '23:10');
    assert.equal(status(c, 'weight_log'), 'Recorded.');
    assert.equal(inputs(c, 'weight_log')[0].value, empty, 'the saved field starts again');
    assert.equal(asked(c, '/api/plugins/activity/calls').length, before + 1, 'the data is asked for once');
    assert.ok(block(c.main, 'weight') !== drawn, 'the data is drawn again');
  },

  async 'two submits of a form send one call, and a refused one can be sent again'() {
    let slow = held();
    const c = await FORMS({ [WEIGHT]: function () { return slow.answer; } });
    inputs(c, 'weight_log')[0].value = '80';
    submit(c, 'weight_log');
    submit(c, 'weight_log');
    await c.settle();
    assert.equal(asked(c, WEIGHT).length, 1);
    slow.release(refusal(503, 'unavailable', 'the store is locked'));
    await c.settle();
    assert.ok(status(c, 'weight_log').includes('the store is locked'));
    assert.equal(inputs(c, 'weight_log')[0].value, '80');
    slow = held();
    submit(c, 'weight_log');
    await c.settle();
    assert.equal(asked(c, WEIGHT).length, 2);
    inputs(c, 'weight_log')[0].value = '81';
    slow.release({ body: {} });
    await c.settle();
    assert.equal(inputs(c, 'weight_log')[0].value, '81', 'what was typed during the save stays');
  },

  async 'an opened column of the board stays open when the board is drawn again'() {
    const cards = Array.from({ length: 12 }, function (x, i) { return { id: 'c' + i, title: 'Card ' + i, state: 'done', for_s: 60 }; });
    const board = { body: { age_s: 1, refreshing: false, columns: [{ key: 'done', count: 12, cards }] } };
    const c = await open('#/agents', [], {
      '/api/bootstrap': { body: { session: { language: 'en', version: 'test', board: true }, settings: { today: TODAY }, plugins: [] } },
      '/api/board': board, '/api/home': { body: { done: [], next: [] } },
    });
    const shown = function () { return c.main.querySelectorAll('li.bcard').filter(function (li) { return !li.hidden; }).length; };
    assert.equal(shown(), 8);
    c.main.querySelector('button.fold').click();
    assert.equal(shown(), 12);
    const list = c.main.querySelector('ul.bcol-list');
    await c.comeBack();
    assert.ok(c.main.querySelector('ul.bcol-list') !== list, 'the board was drawn again');
    assert.equal(shown(), 12);
    c.main.querySelector('button.fold').click();
    await c.comeBack();
    assert.equal(shown(), 8);
  },

  async 'the answer to an earlier search does not replace the latest one'() {
    const all = held();
    const c = await catalogue({ [LIST]: function (sent) { return sent.query === '' ? all.answer : { body: { items: [{ name: 'Yoga mat' }] } }; } });
    await search(c, 'yoga');
    assert.deepEqual(goods(c), ['Yoga mat']);
    all.release({ body: { items: [{ name: 'Yoga mat' }, { name: 'Tent' }] } });
    await c.settle();
    assert.deepEqual(goods(c), ['Yoga mat']);
  },

  async 'a saved form draws a full catalogue again and leaves a searched or an edited one'() {
    const stock = [{ name: 'Tent' }];
    const c = await catalogue({ [LIST]: function (sent) { return { body: { items: stock.filter(function (x) { return x.name.includes(sent.query); }) } }; } });
    const add = async function (name) { stock.push({ name }); submit(c, 'add'); await c.settle(); };
    await add('Lamp');
    assert.deepEqual(goods(c), ['Tent', 'Lamp']);
    await c.pressIn(block(c.main, 'goods'), 'Edit');
    const edit = block(c.main, 'goods').querySelector('form.cat-edit');
    await add('Mat');
    assert.ok(block(c.main, 'goods').querySelector('form.cat-edit') === edit, 'the edited entry stays');
    await search(c, 'Lamp');
    await add('Lamp 2');
    assert.deepEqual(goods(c), ['Lamp']);
  },
};

await runTests('redraws', tests);
