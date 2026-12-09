// An item's `url` and `copy` under Node, from the dashboard's own `i18n.js` and `views.js` on the stand-in DOM of
// `dom.mjs`: a list item, a ledger record and a waiting entry with an `https://` url show a link that opens in a new
// tab, any other url shows none; `copy` shows a button that writes the text through the clipboard and says so for a
// moment, and without a clipboard the text stands selected in a read-only field.
// usage: node links_node.mjs <dir of i18n.js and views.js>; exit 0 when every check holds.
import fs from 'node:fs';
import path from 'node:path';
import vm from 'node:vm';

import { Node, Element, makeDocument } from './dom.mjs';

const timers = [];
const window = {
  setTimeout: function (fn) { timers.push(fn); return timers.length; },
  clearTimeout: function () {},
  performance: { now: function () { return 0; } },
  localStorage: { getItem: function () { return null; }, setItem: function () {} },
  navigator: {},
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

const HTTPS = 'https://example.org/item/1';
const BAD = ['http://example.org/item/2', 'javascript:alert(1)', 42];

async function render(type, result) {
  const box = new Element('div');
  await V.RENDERERS[type]({ id: 'c1', type: type, tool: 'demo_list' }, { day: '2026-01-05', call: function () { return Promise.resolve(result); } }, box);
  return box;
}

// The `li` of each shown item in the order given, the link or none of each.
function checkLinks(name, items) {
  const first = items[0].querySelectorAll('a.item-link');
  check(first.length === 1, name + ': an https url gives one link, got ' + first.length);
  const a = first[0];
  if (a) {
    check(a.getAttribute('href') === HTTPS, name + ': the link goes to the url, got ' + a.getAttribute('href'));
    check(a.getAttribute('target') === '_blank', name + ': the link opens in a new tab');
    check(a.getAttribute('rel') === 'noopener noreferrer', name + ': the link has rel="noopener noreferrer", got ' + a.getAttribute('rel'));
    check(a.textContent === I.t('item_open'), name + ': the link is labelled by its key, got «' + a.textContent + '»');
  }
  items.slice(1).forEach(function (li, k) {
    check(li.querySelectorAll('a').length === 0, name + ': the url ' + JSON.stringify(BAD[k]) + ' gives no link');
  });
}

const listBox = await render('list', { items: [{ text: 'first', url: HTTPS, copy: 'code-1' }].concat(BAD.map(function (u, k) { return { text: 'other ' + k, url: u }; })) });
checkLinks('list', listBox.querySelectorAll('li'));
check(listBox.querySelector('p.comp-error') === null, 'list: a bad url is no error');

const ledgerBox = await render('ledger', { records: [{ text: 'first', time: '09:00', url: HTTPS, copy: 'code-1' }].concat(BAD.map(function (u, k) { return { text: 'other ' + k, time: '1' + k + ':00', url: u }; })) });
checkLinks('ledger', ledgerBox.querySelectorAll('li.rec'));

const waiting = V.waitingList([{ plugin: 'demo', id: 1, question: 'First?', options: ['Yes'], url: HTTPS, copy: 'code-1' }]
  .concat(BAD.map(function (u, k) { return { plugin: 'demo', id: 2 + k, question: 'Other?', options: ['Yes'], url: u }; })), function () { return Promise.resolve({}); });
checkLinks('waiting', waiting.querySelectorAll('li.q'));

for (const [name, box] of [['list', listBox], ['ledger', ledgerBox], ['waiting', waiting]]) {
  const buttons = box.querySelectorAll('button.item-copy');
  check(buttons.length === 1, name + ': only the item with copy has a copy button, got ' + buttons.length);
  if (buttons[0]) check(buttons[0].textContent === I.t('item_copy'), name + ': the button is labelled by its key, got «' + buttons[0].textContent + '»');
}

// With a clipboard: the text is written, the button says "copied", then turns back.
{
  const copied = [];
  window.navigator = { clipboard: { writeText: function (v) { copied.push(v); return Promise.resolve(); } } };
  const button = listBox.querySelector('button.item-copy');
  button.click();
  await settle();
  check(copied.length === 1 && copied[0] === 'code-1', 'clipboard: the copy text is written, got ' + JSON.stringify(copied));
  check(button.textContent === I.t('item_copied') && button.classList.contains('is-copied'), 'clipboard: the button shows the copied state, got «' + button.textContent + '»');
  while (timers.length) timers.shift()();
  check(button.textContent === I.t('item_copy') && !button.classList.contains('is-copied'), 'clipboard: the copied state passes');
  check(listBox.querySelector('input.item-copy-field') === null, 'clipboard: no fallback field');
}

// Without a clipboard, and with one that refuses: the text selected in a read-only field, no error.
for (const [name, navigator] of [['no clipboard', {}], ['refused', { clipboard: { writeText: function () { return Promise.reject(new Error('denied')); } } }]]) {
  window.navigator = navigator;
  const box = await render('list', { items: [{ text: 'first', copy: 'code-2' }] });
  box.querySelector('button.item-copy').click();
  await settle();
  const field = box.querySelector('input.item-copy-field');
  check(field !== null, name + ': a field shows the text');
  if (field) {
    check(field.value === 'code-2', name + ': the field holds the copy text, got ' + JSON.stringify(field.value));
    check(field.getAttribute('readonly') !== null, name + ': the field is read-only');
    check(field.selectionStart === 0 && field.selectionEnd === 'code-2'.length, name + ': the text is selected');
  }
  check(box.querySelector('button.item-copy') === null, name + ': the field takes the button\'s place');
  check(box.querySelector('p.comp-error') === null, name + ': no error');
}

if (failures.length) { console.error(failures.join('\n')); process.exit(1); }
console.log('links: all checks hold');
