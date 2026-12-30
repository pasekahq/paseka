// A change on each page of Settings under Node: the dashboard's own files on the stand-in DOM of `dom.mjs` against
// synthetic answers. Each case makes the change as the owner does and compares the whole list of requests that write.
// usage: node settings_node.mjs <dir of the client's files>; exit 0 when every check holds.
import assert from 'node:assert/strict';
import fs from 'node:fs';
import path from 'node:path';

import { held, openClient, plugin, refusal, runTests, withAttr } from './dom.mjs';

const TODAY = '2030-01-15';
const PLUGINS = [plugin('alpha'), plugin('watch', { class: 'connector', tabs: ['settings'] })];
const setting = function (key, value, more) { return Object.assign({ key, type: 'text', value, default: value, label: 'Label of ' + key, dated: false }, more); };
const CORE = [
  setting('quiet_start', '23:00'), setting('quiet_end', '08:00'), setting('summary_time', '21:00'),
  setting('summary_style', 'brief', { type: 'enum', options: ['brief', 'assistant'], option_labels: ['Short', 'Assistant'] }), setting('morning_summary_time', '09:00'),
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
      await p.set('summary_style-assistant', true);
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
      core('summary_style', 'assistant'),
      core('goal_nudges', 'false'), core('goal_nudges_intensity', 'often'), core('goal_nudges_exclude', 'alpha'),
      core('goal_nudges_lone_message', 'true'), core('goal_nudges_max_per_day', '4'), core('aim_reminders', 'false'),
      core('aim_reminders_due_days', '2'), core('another', '6'),
    ]);
  },

  async 'General: a control whose save failed goes back to the stored value'() {
    let down = false;
    const c = await openClient(process.argv[2], '#/settings', function (method, target, body) {
      if (method === 'POST') return down ? refusal(503, 'unavailable', 'the host is down') : { body };
      return { body: structuredClone(ANSWERS[target]) };
    });
    const by = function (id) { return c.window.document.getElementById(id); };
    // Changes the control `id` to `on`; a radio leaves the others of its group, as a browser does.
    const set = async function (id, on) {
      const input = by(id);
      if (input.getAttribute('type') === 'radio') withAttr(c.main, 'name', input.getAttribute('name')).forEach(function (r) { r.checked = false; });
      input.checked = on;
      input.dispatch('change');
      await c.settle();
    };
    const all = ['goal_nudges', 'goal_nudges_intensity-normal', 'goal_nudges_intensity-often', 'gn-ex-alpha', 'goal_nudges_lone_message',
      'aim_reminders', 'summary_style-brief', 'summary_style-assistant'];
    const shown = function () { return all.filter(function (id) { return by(id).checked; }); };
    const change = async function () {
      for (const [id, on] of [['goal_nudges', false], ['goal_nudges_intensity-often', true], ['gn-ex-alpha', true],
        ['goal_nudges_lone_message', true], ['aim_reminders', false], ['summary_style-assistant', true]]) await set(id, on);
    };
    const before = ['goal_nudges', 'goal_nudges_intensity-normal', 'aim_reminders', 'summary_style-brief'];
    const after = ['goal_nudges_intensity-often', 'gn-ex-alpha', 'goal_nudges_lone_message', 'summary_style-assistant'];
    const off = function () { return c.main.querySelectorAll('.is-off').length; };
    assert.deepEqual(shown(), before);
    down = true;
    await change();
    assert.deepEqual([shown(), off()], [before, 0]);
    down = false;
    await change();
    assert.deepEqual([shown(), off()], [after, 1]);
    down = true;
    await set('goal_nudges', true);
    await set('goal_nudges_intensity-normal', true);
    await set('gn-ex-alpha', false);
    await set('goal_nudges_lone_message', false);
    await set('aim_reminders', true);
    await set('summary_style-brief', true);
    assert.deepEqual([shown(), off()], [after, 1], 'the last saved values, not those of the page\'s start');
  },

  async 'General: overlapping saves end at what the host stored last'() {
    const answers = [];
    const c = await openClient(process.argv[2], '#/settings', function (method, target, body) {
      if (method !== 'POST') return { body: structuredClone(ANSWERS[target]) };
      const one = held();
      answers.push({ ok: function () { one.release({ body }); }, fail: function () { one.release(refusal(503, 'unavailable', 'the host is down')); } });
      return one.answer;
    });
    const by = function (id) { return c.window.document.getElementById(id); };
    const set = async function (id, on) { by(id).checked = on; by(id).dispatch('change'); await c.settle(); };
    const boxes = function () { return ['goal_nudges_intensity-often', 'goal_nudges_intensity-normal', 'gn-ex-alpha', 'goal_nudges'].map(function (id) { return by(id).checked; }); };
    const radio = async function (on, off) { by('goal_nudges_intensity-' + off).checked = false; await set('goal_nudges_intensity-' + on, true); };
    const end = async function (how) { answers.at(-1)[how](); await c.settle(); };
    // Two choices of one setting: the second is sent only once the first is answered.
    for (const [first, second, shown] of [['ok', 'ok', 'normal'], ['ok', 'fail', 'often'], ['fail', 'ok', 'normal']]) {
      await radio('often', 'normal');
      await radio('normal', 'often');
      const sent = answers.length;
      await end(first);
      assert.equal(answers.length, sent + 1);
      assert.equal(by('goal_nudges_intensity-normal').checked, true, 'a choice still being saved stays');
      await end(second);
      assert.deepEqual(boxes().slice(0, 2), [shown === 'often', shown === 'normal'], first + ', ' + second);
      if (shown === 'often') { await radio('normal', 'often'); await end('ok'); }
    }
    await set('goal_nudges', false);
    await set('goal_nudges', true);
    await end('ok');
    await end('fail');
    assert.equal(by('goal_nudges').checked, false);
    assert.equal(c.main.querySelectorAll('.is-off').length, 1);
    // Different settings do not wait for each other.
    const sent = answers.length;
    await set('gn-ex-alpha', true);
    await set('goal_nudges_lone_message', true);
    assert.equal(answers.length, sent + 2);
  },

  // The host refuses a window whose two ends are equal (`check_core_setting`).
  async 'General: the quiet window is saved whole, its ends swapped too, and never spans nearly the whole day on the way'() {
    for (const [was, want] of [
      [['23:00', '08:00'], ['08:00', '23:00']], [['23:00', '08:00'], ['08:00', '12:00']], [['23:00', '08:00'], ['12:00', '23:00']],
      [['23:00', '08:00'], ['22:00', '08:00']], [['01:00', '02:00'], ['02:00', '01:00']], [['23:59', '00:00'], ['00:00', '23:59']], [['00:00', '00:02'], ['00:02', '00:00']],
    ]) {
      const stored = { quiet_start: was[0], quiet_end: was[1] };
      const lengths = [];
      const minutes = function (t) { return Number(t.slice(0, 2)) * 60 + Number(t.slice(3)); };
      const c = await openClient(process.argv[2], '#/settings', function (method, target, body) {
        if (target === '/api/core-settings' && method === 'GET') return { body: CORE.map(function (e) { return e.key in stored ? setting(e.key, stored[e.key]) : e; }) };
        if (method !== 'POST') return { body: structuredClone(ANSWERS[target]) };
        const next = Object.assign({}, stored, { [body.key]: body.value });
        if (next.quiet_start === next.quiet_end) return refusal(400, 'invalid', 'quiet_start and quiet_end must differ');
        Object.assign(stored, next);
        lengths.push((minutes(stored.quiet_end) - minutes(stored.quiet_start) + 1440) % 1440);
        return { body };
      });
      const start = c.window.document.getElementById('quiet-start');
      start.value = want[0];
      c.window.document.getElementById('quiet-end').value = want[1];
      await c.pressIn(start.parentNode, 'Save');
      assert.deepEqual(stored, { quiet_start: want[0], quiet_end: want[1] });
      assert.equal(start.parentNode.querySelector('span.form-status').textContent, 'Saved.');
      if (was[0] === '23:00') assert.ok(Math.max(...lengths) <= 20 * 60, was + ' to ' + want + ': ' + lengths);
    }
  },

  async 'every source type and unit of the shipped plugins has a text in both languages'() {
    const c = await openClient(process.argv[2], '#/settings', function (method, target) { return { body: structuredClone(ANSWERS[target]) }; });
    const plugins = path.join(process.argv[2], '../../../../plugins');
    const keys = new Set();
    for (const name of fs.readdirSync(plugins)) {
      for (const block of fs.readFileSync(path.join(plugins, name, 'plugin.toml'), 'utf8').split(/^(?=\[)/m)) {
        const type = block.startsWith('[[reads]]') && /^type = "(\w+)"/m.exec(block);
        if (type) keys.add('src_type_' + type[1]);
        const unit = /^unit = "([a-z]+)"/m.exec(block);
        if (unit) keys.add('unit_' + unit[1]);
      }
    }
    assert.ok(keys.has('src_type_sleep') && keys.has('unit_h'), Array.from(keys).join());
    const i18n = c.window.PasekaI18n;
    for (const key of keys) {
      i18n.setLang('en');
      assert.notEqual(i18n.t(key), key);
      // Without a Russian text `t` gives the English one.
      i18n.setLang('ru');
      assert.match(i18n.t(key), /[\u0400-\u04ff]/, key);
    }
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

  async 'a range: its two bounds, both empty to clear it, and one number stored before it was a range'() {
    const range = function (key, value) { return setting(key, value, { type: 'range', dated: true, valid_from: '2030-01-01' }); };
    const c = await openClient(process.argv[2], '#/settings/plugins/alpha', function (method, target) {
      if (target === '/api/plugins/alpha/settings') return { body: [range('sleep', '7.5-9'), range('weight', '81.5')] };
      return { body: structuredClone(ANSWERS[target]) };
    });
    const row = function (key) {
      const field = c.main.querySelectorAll('div.setting').find(function (e) { return e.textContent.startsWith('Label of ' + key); });
      const boxes = field.querySelectorAll('input');
      return {
        text: field.textContent,
        values: boxes.map(function (b) { return b.value; }),
        boxes,
        save: async function (min, max) { boxes[0].value = min; boxes[1].value = max; await c.pressIn(field, 'Save'); },
      };
    };
    assert.deepEqual(row('sleep').values, ['7.5', '9']);
    assert.doesNotMatch(row('sleep').text, /One number/);
    // The number may be the least or the most, so it is named and no box takes it.
    assert.deepEqual(row('weight').values, ['', '']);
    assert.match(row('weight').text, /One number now: 81\.5\./);
    // Empty boxes beside that number, or text that is no number, clear nothing: the host refuses what is sent.
    await row('weight').save('', '');
    row('sleep').boxes[0].validity = { badInput: true };
    await row('sleep').save('', '9');
    row('sleep').boxes[0].validity = { badInput: false };
    await row('weight').save('', '83');
    await row('weight').save('77', '83');
    await row('weight').save('', '');
    await row('sleep').save('', '');
    const sent = c.requests.filter(function (r) { return r[0] !== 'GET'; });
    assert.deepEqual(sent.map(function (r) { return [r[2].key, r[2].value]; }), [['weight', '81.5'], ['sleep', '-'], ['weight', '-83'], ['weight', '77-83'], ['weight', ''], ['sleep', '']]);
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

  async 'the language is offered by its own name and changes the page, its title and the skip link'() {
    const c = await openClient(process.argv[2], '#/settings', function (method, target) { return { body: structuredClone(ANSWERS[target]) }; });
    const { document, PasekaI18n: I } = c.window;
    const chrome = function () { return [document.documentElement.getAttribute('lang'), document.title, document.getElementById('skip').textContent]; };
    // The page names them before any script runs.
    const html = fs.readFileSync(path.join(process.argv[2], 'index.html'), 'utf8');
    assert.ok(html.includes('<title>' + I.t('brand') + '</title>') && html.includes('>' + I.t('skip') + '</a>'), 'index.html in English');
    assert.deepEqual(chrome(), ['en', I.t('brand'), I.t('skip')]);
    const select = document.getElementById('lang');
    assert.deepEqual(select.querySelectorAll('option').map(function (o) { return [o.value, o.textContent]; }),
      [['ru', '\u0420\u0443\u0441\u0441\u043a\u0438\u0439'], ['en', 'English']]);
    const english = chrome();
    select.value = 'ru';
    select.dispatch('change');
    await c.settle();
    assert.deepEqual(chrome(), ['ru', I.t('brand'), I.t('skip')]);
    assert.ok(chrome().every(function (text, i) { return text && text !== english[i]; }), 'every text of the page changed');
  },

  async 'the search finds the language by the own name of each, and the letter yo typed as ye'() {
    // A setting labelled with the Russian word for ice, which has the letter.
    const ice = setting('ice', '1', { label: '\u041b\u0451\u0434' });
    const c = await openClient(process.argv[2], '#/settings', function (method, target) {
      return { body: target === '/api/plugins/alpha/settings' ? [ice] : structuredClone(ANSWERS[target]) };
    });
    c.window.setTimeout = function (run, ms) { if (ms < 1000) run(); return 0; };
    const found = async function (typed) {
      const search = c.window.document.getElementById('set-search');
      search.value = typed;
      search.dispatch('input');
      await c.settle();
      const box = c.main.querySelector('div.search-results');
      const general = box.querySelectorAll('ul.search-general').flatMap(function (ul) { return ul.querySelectorAll('a'); });
      return [general.map(function (a) { return a.textContent; }), box.querySelectorAll('div.setting').length];
    };
    const language = c.window.PasekaI18n.t('set_language');
    assert.deepEqual(await found('english'), [[language], 0]);
    assert.deepEqual(await found('\u0440\u0443\u0441\u0441\u043a\u0438\u0439'), [[language], 0]);
    assert.deepEqual(await found('\u043b\u0435\u0434'), [[], 1]);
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
