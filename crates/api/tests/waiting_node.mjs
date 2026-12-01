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

class Node {
  constructor() { this.parentNode = null; this.childNodes = []; }
  get firstChild() { return this.childNodes[0] || null; }
  appendChild(c) { if (c.parentNode) c.parentNode.removeChild(c); c.parentNode = this; this.childNodes.push(c); return c; }
  removeChild(c) { const i = this.childNodes.indexOf(c); if (i < 0) throw new Error('not a child'); this.childNodes.splice(i, 1); c.parentNode = null; return c; }
  replaceChild(n, o) { const i = this.childNodes.indexOf(o); if (i < 0) throw new Error('not a child'); if (n.parentNode) n.parentNode.removeChild(n); this.childNodes[i] = n; n.parentNode = this; o.parentNode = null; return o; }
  insertBefore(n, ref) { if (!ref) return this.appendChild(n); if (n.parentNode) n.parentNode.removeChild(n); this.childNodes.splice(this.childNodes.indexOf(ref), 0, n); n.parentNode = this; return n; }
  get textContent() { return this.childNodes.map(function (c) { return c.textContent; }).join(''); }
  set textContent(v) { this.childNodes.forEach(function (c) { c.parentNode = null; }); this.childNodes = []; if (v !== '') this.appendChild(new Text(String(v))); }
}
class Text extends Node {
  constructor(v) { super(); this.data = v; }
  get textContent() { return this.data; }
  set textContent(v) { this.data = String(v); }
}
class Element extends Node {
  constructor(tag) {
    super();
    this.tagName = tag.toUpperCase();
    this.attrs = {};
    this.listeners = {};
    this.disabled = false;
    const own = new Set();
    this.classList = {
      add: function () { for (const c of arguments) own.add(c); },
      remove: function () { for (const c of arguments) own.delete(c); },
      contains: function (c) { return own.has(c); },
      toggle: function (c, on) { if (on === undefined ? !own.has(c) : on) own.add(c); else own.delete(c); },
    };
    this.own = own;
  }
  get className() { return Array.from(this.own).join(' '); }
  setAttribute(k, v) { this.attrs[k] = String(v); }
  getAttribute(k) { return Object.prototype.hasOwnProperty.call(this.attrs, k) ? this.attrs[k] : null; }
  addEventListener(type, fn) { (this.listeners[type] = this.listeners[type] || []).push(fn); }
  removeEventListener() {}
  click() { (this.listeners.click || []).forEach(function (fn) { fn({}); }); }
  get children() { return this.childNodes.filter(function (c) { return c instanceof Element; }); }
  all() { return this.children.flatMap(function (c) { return [c].concat(c.all()); }); }
  // Only `tag`, `.class` and `tag.class` selectors: what the code under test asks.
  querySelectorAll(sel) {
    const [tag, ...classes] = sel.split('.');
    return this.all().filter(function (e) { return (!tag || e.tagName === tag.toUpperCase()) && classes.every(function (c) { return e.own.has(c); }); });
  }
  querySelector(sel) { return this.querySelectorAll(sel)[0] || null; }
}

const timers = [];
const window = {
  setTimeout: function (fn) { timers.push(fn); return timers.length; },
  clearTimeout: function () {},
  performance: { now: function () { return 0; } },
  localStorage: { getItem: function () { return null; }, setItem: function () {} },
};
const document = {
  createElement: function (tag) { return new Element(tag); },
  createElementNS: function (ns, tag) { return new Element(tag); },
  createTextNode: function (v) { return new Text(v); },
};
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
