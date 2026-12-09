// Text settings in Settings > Plugins under Node, from the dashboard's own `i18n.js` and `views.js` on the stand-in DOM
// of `dom.mjs`: a `text` setting is a one-line input of at most 200 characters, a `text_long` one a textarea of at most
// 4000 whose saved value keeps its line breaks, both sent by the settings call; a refusal of the host is the error line.
// usage: node text_settings_node.mjs <dir of i18n.js and views.js>; exit 0 when every check holds.
import fs from 'node:fs';
import path from 'node:path';
import vm from 'node:vm';

import { Node, makeDocument } from './dom.mjs';

const window = {
  setTimeout: function () {},
  clearTimeout: function () {},
  performance: { now: function () { return 0; } },
  localStorage: { getItem: function () { return null; }, setItem: function () {} },
};
const document = makeDocument();
const sandbox = { window, document, Node, Intl, console };
vm.createContext(sandbox);
const dir = process.argv[2];
for (const name of ['i18n.js', 'views.js']) vm.runInContext(fs.readFileSync(path.join(dir, name), 'utf8'), sandbox, { filename: name });
const V = window.PasekaViews;
const I = window.PasekaI18n;
I.setLang('ru');

const failures = [];
function check(ok, what) { if (!ok) failures.push(what); }
async function settle() { for (let i = 0; i < 5; i++) await new Promise(function (r) { setImmediate(r); }); }

const calls = [];
let refuse = null;
const api = function (method, url, body) {
  calls.push({ method: method, url: url, body: body });
  return refuse ? Promise.reject(new Error(refuse)) : Promise.resolve({});
};
const form = V.settingsForm('notes', [
  { key: 'greeting', type: 'text', label: { en: 'Greeting', ru: 'Приветствие' }, value: 'Hello' },
  { key: 'reply_prompt', type: 'text_long', label: { en: 'Reply prompt', ru: 'Подсказка ответа' }, value: 'First line\nSecond line' },
], { api: api, today: '2026-01-05' });
const [textRow, longRow] = form.children;

const input = textRow.querySelector('input');
check(input !== null && input.getAttribute('type') === 'text', 'text: a one-line input');
check(textRow.querySelector('textarea') === null, 'text: no textarea');
if (input) {
  check(input.getAttribute('maxlength') === '200', 'text: maxlength 200, got ' + input.getAttribute('maxlength'));
  check(input.value === 'Hello', 'text: the input holds the value, got ' + JSON.stringify(input.value));
}

const area = longRow.querySelector('textarea');
check(area !== null, 'text_long: a textarea');
check(longRow.querySelector('input') === null, 'text_long: no one-line input');
if (area) {
  check(area.getAttribute('maxlength') === '4000', 'text_long: maxlength 4000, got ' + area.getAttribute('maxlength'));
  check(area.value === 'First line\nSecond line', 'text_long: the textarea holds the value with its line break, got ' + JSON.stringify(area.value));
  area.value = 'One\nTwo\n\nFour';
  longRow.querySelector('button').click();
  await settle();
  const sent = calls[calls.length - 1];
  check(calls.length === 1 && sent.method === 'POST' && sent.url === '/api/plugins/notes/settings', 'text_long: saved by the settings call, got ' + JSON.stringify(calls));
  check(sent && sent.body.key === 'reply_prompt' && sent.body.value === 'One\nTwo\n\nFour', 'text_long: the saved value keeps its line breaks, got ' + JSON.stringify(sent && sent.body));
  check(longRow.querySelector('span.form-status').textContent === I.t('settings_saved'), 'text_long: the note says saved');
}

if (input) {
  input.value = 'Good morning';
  refuse = 'value is longer than 200 characters';
  textRow.querySelector('button').click();
  await settle();
  const sent = calls[calls.length - 1];
  check(sent.body.key === 'greeting' && sent.body.value === 'Good morning', 'text: the value is sent, got ' + JSON.stringify(sent.body));
  const note = textRow.querySelector('span.form-status').textContent;
  check(note === I.t('component_failed', { m: refuse }), 'text: a refusal of the host is the error line, got «' + note + '»');
}

if (failures.length) { console.error(failures.join('\n')); process.exit(1); }
console.log('text settings: all checks hold');
