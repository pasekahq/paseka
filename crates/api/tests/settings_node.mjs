// A change on each page of Settings under Node: the dashboard's own files on the stand-in DOM of `dom.mjs` against
// synthetic answers. Each case makes the change as the owner does and compares the whole list of requests that write.
// usage: node settings_node.mjs <dir of the client's files>; exit 0 when every check holds.
import assert from 'node:assert/strict';

import { held, openClient, plugin, refusal, runTests, withAttr } from './dom.mjs';

const TODAY = '2030-01-15';
const PLUGINS = [plugin('alpha'), plugin('watch', { class: 'connector', tabs: ['settings'] })];
const setting = function (key, value, more) { return Object.assign({ key, type: 'text', value, default: value, label: 'Label of ' + key, dated: false }, more); };
const CORE = [
  setting('quiet_start', '23:00'), setting('quiet_end', '08:00'), setting('summary_time', '21:00'), setting('morning_summary_time', '09:00'),
  setting('goal_nudges', 'true'), setting('goal_nudges_intensity', 'normal', { options: ['normal', 'often'] }),
  setting('goal_nudges_exclude', '', { options: ['alpha'] }), setting('goal_nudges_lone_message', 'false'),
  setting('goal_nudges_max_per_day', '3'), setting('aim_reminders', 'true'), setting('aim_reminders_due_days', '3,1'),
  setting('another', '5', { type: 'int' }),
];
const PROMPT = { prompt: { id: 'persona', author: 'owner', version: 2, text: 'now', seed_text: 'seed', pending: [{ version: 3, text: 'proposed' }] },
  versions: [{ version: 2, author: 'owner', status: 'confirmed', text: 'now' }, { version: 1, author: 'seed', status: 'confirmed', text: 'seed' }] };
const ANSWERS = {
  '/api/bootstrap': { session: { language: 'en', version: 'test', models: true, core_prompts: true }, settings: { today: TODAY }, plugins: PLUGINS },
  '/api/settings': { today: TODAY },
  '/api/plugins': PLUGINS,
  '/api/core-settings': CORE,
  '/api/plugins/alpha/settings': [setting('limit', '2000', { type: 'int', dated: true })],
  '/api/plugins/watch/settings': [setting('days', '30', { type: 'int' })],
  '/api/plugins/watch/view/settings': { view: 'settings', components: [] },
  '/api/connectors': [{ name: 'mail', title: 'Mail', capabilities: [], secret: 'MAIL', state: 'not_connected', observed: '', services: [{ name: 'inbox', title: 'Inbox', granted: false }] }],
  '/api/connectors/mail/authorize': { url: 'https://example.invalid/consent' },
  '/api/models': { chat: { current: 'one', default: 'one', editable: true, choices: [{ alias: 'one', model: 'm-1' }, { alias: 'two', model: 'm-2' }] }, routes: [], logins: [] },
  '/api/models/chat': { current: 'two' },
  '/api/core-prompts': { prompts: [{ id: 'persona', kind: 'guidance', author: 'owner', enabled: true, pending: [] }] },
  '/api/core-prompts/persona': PROMPT,
  '/api/core-prompts/persona/restore': PROMPT,
  '/api/core-prompts/persona/decide': PROMPT,
};

// Opens `hash`, lets `change(page)` act, and gives the requests that write.
async function written(hash, change) {
  const c = await openClient(process.argv[2], hash, function (method, target, body) {
    if (method === 'POST' && target === '/api/core-settings') return { body };
    if (/\/toggle$/.test(target)) return { body: { enabled: body.enabled } };
    assert.ok(target in ANSWERS, 'an answer for ' + method + ' ' + target);
    return { body: structuredClone(ANSWERS[target]) };
  });
  const by = function (id) {
    const el = c.window.document.getElementById(id);
    assert.ok(el, 'the control ' + id);
    return el;
  };
  const press = function (label, within) { return c.pressIn(within || c.main, label); };
  await change({
    c, by, press,
    set: async function (id, value) {
      if (typeof value === 'boolean') by(id).checked = value; else by(id).value = value;
      by(id).dispatch('change');
      await c.settle();
    },
    // The value typed in the field labelled `label`, then its "Save".
    save: async function (label, value) {
      const field = c.main.querySelectorAll('div.setting').find(function (e) { return e.textContent.startsWith(label); });
      assert.ok(field, 'the setting ' + label);
      field.querySelector('input').value = value;
      await press('Save', field);
    },
  });
  return c.requests.filter(function (r) { return r[0] !== 'GET'; });
}

const core = function (key, value) { return ['POST', '/api/core-settings', { key, value }]; };
const tests = {
  async 'General: the time settings, each nudge and a setting without a block of its own'() {
    assert.deepEqual(await written('#/settings', async function (p) {
      p.by('quiet-start').value = '22:00';
      p.by('quiet-end').value = '07:00';
      await p.press('Save', p.by('quiet-start').parentNode);
      for (const id of ['summary-time', 'morning-summary-time']) {
        p.by(id).value = '';
        await p.press('Save', p.by(id).parentNode);
      }
      await p.set('goal_nudges', false);
      await p.set('goal_nudges_intensity-often', true);
      await p.set('gn-ex-alpha', true);
      await p.set('goal_nudges_lone_message', true);
      await p.set('goal_nudges_max_per_day', '4');
      await p.set('aim_reminders', false);
      await p.set('aim_reminders_due_days', '2');
      await p.save('Label of another', '6');
    }), [
      core('quiet_start', '22:00'), core('quiet_end', '07:00'), core('summary_time', ''), core('morning_summary_time', ''),
      core('goal_nudges', 'false'), core('goal_nudges_intensity', 'often'), core('goal_nudges_exclude', 'alpha'),
      core('goal_nudges_lone_message', 'true'), core('goal_nudges_max_per_day', '4'), core('aim_reminders', 'false'),
      core('aim_reminders_due_days', '2'), core('another', '6'),
    ]);
  },

  async 'General: the language and the week stay in this browser'() {
    const kept = {};
    assert.deepEqual(await written('#/settings', async function (p) {
      p.c.window.localStorage.setItem = function (k, v) { kept[k] = v; };
      await p.set('week', 'monday');
      await p.set('lang', 'ru');
    }), []);
    assert.deepEqual(kept, { 'paseka.week': 'monday', 'paseka.lang': 'ru' });
  },

  async 'Plugins: a switch in the list'() {
    assert.deepEqual(await written('#/settings/plugins', function (p) { return p.set('sw-alpha', false); }),
      [['POST', '/api/plugins/alpha/toggle', { enabled: false }]]);
  },

  async 'a plugin\'s page and a connector package\'s: the switch and a setting'() {
    assert.deepEqual(await written('#/settings/plugins/alpha', async function (p) {
      await p.save('Label of limit', '1800');
      await p.set('sw-alpha', false);
    }), [['POST', '/api/plugins/alpha/settings', { key: 'limit', value: '1800', valid_from: TODAY }], ['POST', '/api/plugins/alpha/toggle', { enabled: false }]]);
    assert.deepEqual(await written('#/settings/connectors/watch', async function (p) {
      await p.save('Label of days', '7');
      await p.set('sw-watch', false);
    }), [['POST', '/api/plugins/watch/settings', { key: 'days', value: '7' }], ['POST', '/api/plugins/watch/toggle', { enabled: false }]]);
  },

  async 'Connectors: a service asks for consent once'() {
    assert.deepEqual(await written('#/settings/connectors', async function (p) {
      p.c.main.querySelector('input.conn-service-box').click();
      p.c.main.querySelector('input.conn-service-box').click();
      await p.c.settle();
    }), [['POST', '/api/connectors/mail/authorize', {}]]);
  },

  async 'Models: the conversation\'s model'() {
    assert.deepEqual(await written('#/settings/models', async function (p) {
      const select = p.c.main.querySelector('select');
      select.value = 'two';
      select.dispatch('change');
      await p.press('Save');
    }), [['PUT', '/api/models/chat', { route: 'two' }]]);
  },

  async 'Models: the page left before the switch is answered is not drawn again over the new one'() {
    const put = held();
    const c = await openClient(process.argv[2], '#/settings/models', function (method, target) {
      if (method === 'PUT') return put.answer;
      return { body: structuredClone(ANSWERS[target]) };
    });
    const select = c.main.querySelector('select');
    select.value = 'two';
    select.dispatch('change');
    await c.pressIn(c.main, 'Save');
    await c.go('#/settings');
    c.window.document.getElementById('quiet-start').value = '21:30';
    put.release({ body: { current: 'two' } });
    await c.settle();
    await c.pass(1200);
    const field = c.window.document.getElementById('quiet-start');
    assert.ok(field, 'Settings stay on the page');
    assert.equal(field.value, '21:30');
    assert.equal(c.targets('/api/models').filter(function (x) { return x === '/api/models'; }).length, 1);
  },

  async 'Sign out: a failure keeps the page and says so, a success and an ended session show the sign-in page'() {
    let result = refusal(502, 'internal', 'the service is down');
    const c = await openClient(process.argv[2], '#/settings', function (method, target) {
      return target === '/api/logout' ? result : { body: structuredClone(ANSWERS[target]) };
    });
    const signIn = function () { return c.main.querySelector('pre.command') !== null; };
    for (const root of [c.main, c.window.document.getElementById('foot')]) {
      await c.pressIn(root, 'Sign out');
      assert.ok(!signIn(), 'the page stays');
      assert.ok(root.textContent.includes('Signing out failed, the session goes on: the service is down'), root.textContent);
    }
    result = refusal(401, 'session', 'no session');
    await c.pressIn(c.main, 'Sign out');
    assert.ok(signIn(), 'an ended session leads to the sign-in page');
  },

  async 'a prompt: an unsaved edit outlives the answers to a proposal'() {
    const base = '/api/core-prompts/persona';
    const none = Object.assign({}, PROMPT.prompt, { pending: [] });
    for (const [label, prompt, status] of [
      ['Reject', none, 'The proposal is rejected.'],
      ['Confirm', Object.assign({}, none, { version: 3, text: 'proposed' }),
        'The agent\'s change is confirmed: it works in new conversations. The text in force changed; the field keeps your unsaved edit.'],
    ]) {
      const c = await openClient(process.argv[2], '#/settings/secretary/_core/persona', function (method, target) {
        return { body: target === base + '/decide' ? { prompt, versions: PROMPT.versions } : structuredClone(ANSWERS[target]) };
      });
      const area = c.window.document.getElementById('prompt-text');
      area.value = 'my edit';
      area.dispatch('input');
      await c.pressIn(c.main, label);
      assert.equal(area.value, 'my edit', label);
      assert.equal(c.main.querySelector('div.proposals').textContent, '', label);
      assert.ok(c.main.querySelector('div.diff-box').textContent.includes('my edit'), label);
      assert.equal(c.main.querySelector('p.form-status').textContent, status);
    }
  },

  async 'a prompt: a save, the factory text and a field without an edit take the server\'s text'() {
    const base = '/api/core-prompts/persona';
    const saved = function (text) { return { prompt: Object.assign({}, PROMPT.prompt, { text, pending: [] }), versions: PROMPT.versions }; };
    for (const [label, target, edit, text] of [
      ['Save the change', base, 'mine ', 'mine'], ['Restore factory', base + '/restore', 'mine', 'seed'], ['Confirm', base + '/decide', null, 'proposed'],
    ]) {
      const c = await openClient(process.argv[2], '#/settings/secretary/_core/persona', function (method, path) {
        return { body: method !== 'GET' && path === target ? saved(text) : structuredClone(ANSWERS[path]) };
      });
      const area = c.window.document.getElementById('prompt-text');
      if (edit !== null) area.value = edit;
      await c.pressIn(c.main, label);
      assert.equal(area.value, text, label);
    }
  },

  async 'a prompt: a new text, the factory text, an earlier version and both answers to a proposal'() {
    const base = '/api/core-prompts/persona';
    assert.deepEqual(await written('#/settings/secretary/_core/persona', async function (p) {
      p.by('prompt-text').value = 'mine';
      await p.press('Save the change');
      await p.press('Restore factory');
      await p.press('Use this version');
      await p.press('Confirm');
      await p.press('Reject');
    }), [
      ['PUT', base, { text: 'mine' }], ['POST', base + '/restore', {}], ['POST', base + '/restore', { version: 1 }],
      ['POST', base + '/decide', { version: 3, confirm: true }], ['POST', base + '/decide', { version: 3, confirm: false }],
    ]);
  },

  async 'each page marks its sub-tab, and the prompts stand behind the warning'() {
    for (const [hash, tab] of [
      ['', '#/settings'], ['/plugins', '#/settings/plugins'], ['/plugins/alpha', '#/settings/plugins'],
      ['/connectors', '#/settings/connectors'], ['/connectors/watch', '#/settings/connectors'],
      ['/models', '#/settings/models'], ['/secretary', '#/settings/secretary'],
    ]) {
      await written('#/settings' + hash, function (p) {
        const current = withAttr(p.c.main.querySelector('nav.subtabs'), 'aria-current', 'page');
        assert.deepEqual(current.map(function (a) { return a.getAttribute('href'); }), [tab], hash);
        assert.equal(p.c.main.querySelectorAll('p.warn').length, hash === '/secretary' ? 1 : 0, hash);
      });
    }
  },

  async 'the search saves a plugin\'s setting in place'() {
    assert.deepEqual(await written('#/settings', async function (p) {
      p.c.window.setTimeout = function (run, ms) { if (ms < 1000) run(); return 0; };
      p.by('set-search').value = 'limit';
      p.by('set-search').dispatch('input');
      await p.c.settle();
      await p.save('Label of limit', '1700');
    }), [['POST', '/api/plugins/alpha/settings', { key: 'limit', value: '1700', valid_from: TODAY }]]);
  },
};

await runTests('settings', tests);
