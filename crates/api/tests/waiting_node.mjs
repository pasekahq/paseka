// "Waiting for you" under Node (the owner, msg:15263, msg:15313): `PasekaViews.waitingList` from the
// dashboard's own `i18n.js` and `views.js`, on a small stand-in DOM. A pressed answer turns green
// at once, while its call is still on its way; an answered question leaves
// the list; one the plugin refuses as already answered (`conflict`) leaves it the same way, in
// Russian and never as an error; any other failure keeps the question and says so in Russian
// without the plugin's English words.
// usage: node waiting_node.mjs <dir of i18n.js and views.js>; exit 0 when every check holds.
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
};
const document = makeDocument();
const sandbox = { window, document, Node, Intl, console };
vm.createContext(sandbox);
const dir = process.argv[2];
for (const name of ['i18n.js', 'views.js']) vm.runInContext(fs.readFileSync(path.join(dir, name), 'utf8'), sandbox, { filename: name });
const V = window.PasekaViews;
window.PasekaI18n.setLang('ru');

const failures = [];
function check(ok, what) { if (!ok) failures.push(what); }
async function settle() { for (let i = 0; i < 5; i++) await new Promise(function (r) { setImmediate(r); }); }
async function runTimers() { while (timers.length) { timers.shift()(); await settle(); } }

const entries = function () {
  return [
    { plugin: 'activity', id: 3, question: 'К какому виду относить пилатес?', options: ['Новый вид «пилатес»', 'Не записывать'] },
    { plugin: 'activity', id: 4, question: 'К какому виду относить ходьбу?', options: ['Новый вид «ходьба»', 'Не записывать'] },
  ];
};
function refusal(code, message) { const e = new Error(message); e.code = code; return e; }

async function scenario(name, outcome, expect) {
  const box = new Element('div');
  const gone = [];
  // The call stays on its way until the checks of the press are done (the owner waited 5 to 8 s).
  let release;
  const sent = new Promise(function (r) { release = r; });
  const list = V.waitingList(entries(), function () { return sent.then(outcome); }, function (entry) { gone.push(entry.id); });
  box.appendChild(list);
  const first = list.querySelectorAll('li.q')[0];
  first.querySelector('button').click();
  await settle();
  check(first.classList.contains('is-answered'), name + ': the pressed answer is green at once, before the call returns');
  check(first.querySelector('span.q-mark').textContent === '\u2713', name + ': its mark is ✓ at once');
  check(first.querySelectorAll('button').every(function (b) { return b.disabled; }), name + ': its options cannot be pressed twice');
  check(timers.length === 0, name + ': nothing leaves before the call returns');
  release();
  await settle();
  const note = first.querySelector('p.q-note').textContent;
  await expect(first, note, list, gone, box, name);
}

await scenario('answered', function () { return Promise.resolve({ ok: true }); }, async function (li, note, list, gone, box, name) {
  check(li.classList.contains('is-answered'), name + ': the answered question turns green (is-answered)');
  check(note.indexOf('Ответ записан') === 0, name + ': the note says the answer is saved, got «' + note + '»');
  await runTimers();
  check(list.querySelectorAll('li.q').length === 1, name + ': the answered question leaves the list');
  check(gone.length === 1 && gone[0] === 3, name + ': onGone hears question 3, got ' + JSON.stringify(gone));
});

await scenario('already answered', function () { return Promise.reject(refusal('conflict', 'question 3 is already answered')); }, async function (li, note, list, gone, box, name) {
  check(li.classList.contains('is-answered'), name + ': a question answered elsewhere turns green, not an error');
  check(note === 'На этот вопрос уже ответили.', name + ': a quiet Russian line, got «' + note + '»');
  check(!/already|not saved|не запис/i.test(note), name + ': no error words, got «' + note + '»');
  await runTimers();
  check(list.querySelectorAll('li.q').length === 1, name + ': the question leaves the list');
  check(gone.length === 1, name + ': onGone is called once, got ' + JSON.stringify(gone));
});

await scenario('gone', function () { return Promise.reject(refusal('not_found', 'no question 3')); }, async function (li, note, list, gone, box, name) {
  check(li.classList.contains('is-answered'), name + ': a question the plugin no longer has leaves quietly');
  await runTimers();
  check(list.querySelectorAll('li.q').length === 1, name + ': it leaves the list');
});

await scenario('failed', function () { return Promise.reject(refusal('internal', 'database is locked')); }, async function (li, note, list, gone, box, name) {
  check(!li.classList.contains('is-answered'), name + ': a failed answer turns back from green');
  check(li.querySelector('span.q-mark').textContent === '?', name + ': its mark is ? again');
  check(note.length > 0 && !/database|locked|[A-Za-z]{4,}/.test(note), name + ': the failure is said in Russian without the plugin\'s English, got «' + note + '»');
  check(li.querySelectorAll('button').every(function (b) { return !b.disabled; }), name + ': its options can be pressed again');
  await runTimers();
  check(list.querySelectorAll('li.q').length === 2 && gone.length === 0, name + ': nothing leaves the list');
});

// The last question leaving gives way to the "no questions" line.
{
  const box = new Element('div');
  const list = V.waitingList(entries().slice(0, 1), function () { return Promise.resolve({}); });
  box.appendChild(list);
  list.querySelector('button').click();
  await settle();
  await runTimers();
  check(box.querySelector('ul.waiting') === null, 'last: the empty list is gone');
  check(box.textContent === 'Вопросов нет: на всё ответили.', 'last: the "no questions" line shows, got «' + box.textContent + '»');
}

if (failures.length) { console.error(failures.join('\n')); process.exit(1); }
console.log('waiting: all checks hold');
