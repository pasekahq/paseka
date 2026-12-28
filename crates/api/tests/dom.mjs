// A small stand-in DOM for the dashboard's own code under Node: what `i18n.js`, `views.js` and `app.js` touch; and
// what the scripts on it share.
import assert from 'node:assert/strict';
import fs from 'node:fs';
import path from 'node:path';
import vm from 'node:vm';

export class Node {
  constructor() { this.parentNode = null; this.childNodes = []; }
  get isConnected() { return this.parentNode ? this.parentNode.isConnected : this instanceof Element && this.tagName === 'HTML'; }
  get firstChild() { return this.childNodes[0] || null; }
  appendChild(c) { if (c.parentNode) c.parentNode.removeChild(c); c.parentNode = this; this.childNodes.push(c); return c; }
  removeChild(c) { const i = this.childNodes.indexOf(c); if (i < 0) throw new Error('not a child'); this.childNodes.splice(i, 1); c.parentNode = null; return c; }
  replaceChild(n, o) { const i = this.childNodes.indexOf(o); if (i < 0) throw new Error('not a child'); if (n.parentNode) n.parentNode.removeChild(n); this.childNodes[i] = n; n.parentNode = this; o.parentNode = null; return o; }
  insertBefore(n, ref) { if (!ref) return this.appendChild(n); if (n.parentNode) n.parentNode.removeChild(n); this.childNodes.splice(this.childNodes.indexOf(ref), 0, n); n.parentNode = this; return n; }
  after(n) { const p = this.parentNode; const i = p.childNodes.indexOf(this); if (n.parentNode) n.parentNode.removeChild(n); p.childNodes.splice(i + 1, 0, n); n.parentNode = p; }
  remove() { if (this.parentNode) this.parentNode.removeChild(this); }
  get textContent() { return this.childNodes.map(function (c) { return c.textContent; }).join(''); }
  set textContent(v) { this.childNodes.forEach(function (c) { c.parentNode = null; }); this.childNodes = []; if (v !== '') this.appendChild(new Text(String(v))); }
}

export class Text extends Node {
  constructor(v) { super(); this.data = v; }
  get textContent() { return this.data; }
  set textContent(v) { this.data = String(v); }
}

export class Element extends Node {
  constructor(tag) {
    super();
    this.tagName = tag.toUpperCase();
    this.attrs = {};
    this.listeners = {};
    this.disabled = false;
    this.hidden = false;
    this.style = { setProperty: function (k, v) { this[k] = String(v); } };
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
  get id() { return this.getAttribute('id') || ''; }
  set id(v) { this.setAttribute('id', v); }
  setAttribute(k, v) { this.attrs[k] = String(v); }
  getAttribute(k) { return Object.prototype.hasOwnProperty.call(this.attrs, k) ? this.attrs[k] : null; }
  removeAttribute(k) { delete this.attrs[k]; }
  addEventListener(type, fn) { (this.listeners[type] = this.listeners[type] || []).push(fn); }
  removeEventListener() {}
  dispatch(type, event) { (this.listeners[type] || []).forEach(function (fn) { fn(event || {}); }); }
  click() { this.dispatch('click'); }
  focus() {}
  select() { this.selectionStart = 0; this.selectionEnd = String(this.value).length; }
  get children() { return this.childNodes.filter(function (c) { return c instanceof Element; }); }
  all() { return this.children.flatMap(function (c) { return [c].concat(c.all()); }); }
  // Only `tag`, `.class` and `tag.class` selectors: what the code under test asks.
  querySelectorAll(sel) {
    const [tag, ...classes] = sel.split('.');
    return this.all().filter(function (e) { return (!tag || e.tagName === tag.toUpperCase()) && classes.every(function (c) { return e.own.has(c); }); });
  }
  querySelector(sel) { return this.querySelectorAll(sel)[0] || null; }
}

// A `document` over `body`; `getElementById` searches the document element's tree.
export function makeDocument() {
  const html = new Element('html');
  const body = new Element('body');
  html.appendChild(body);
  const listeners = {};
  return {
    documentElement: html,
    hidden: false,
    body: body,
    activeElement: null,
    title: '',
    createElement: function (tag) { return new Element(tag); },
    createElementNS: function (ns, tag) { return new Element(tag); },
    createTextNode: function (v) { return new Text(v); },
    addEventListener: function (type, fn) { (listeners[type] = listeners[type] || []).push(fn); },
    removeEventListener: function (type, fn) { listeners[type] = (listeners[type] || []).filter(function (x) { return x !== fn; }); },
    dispatch: function (type) { (listeners[type] || []).slice().forEach(function (fn) { fn({}); }); },
    getElementById: function (id) { return html.all().find(function (e) { return e.id === id; }) || null; },
  };
}

// The elements under `root` whose attribute `k` is `v`.
export function withAttr(root, k, v) { return root.all().filter(function (e) { return e.getAttribute(k) === v; }); }

// The component `id` of a plugin's page under `main`, null when it is not drawn.
export function block(main, id) { return withAttr(main, 'id', 'c-' + id)[0] || null; }

// The text of each of `nodes`.
export function texts(nodes) { return nodes.map(function (n) { return n.textContent; }); }

// The real web view of the package `name`, found from the client's files in `dir`.
export function webView(dir, name) { return JSON.parse(fs.readFileSync(path.join(dir, '../../../../plugins/' + name + '/views/web.json'), 'utf8')); }

// A C12 `Stat`.
export function stat(value, unit, state = 'unknown', target = null, note) { return { value, unit, state, target, note }; }

// The API's answer that refuses a request.
export function refusal(status, code, message) { return { status, body: { refusal: { code, message } } }; }

// The answer of a connection that is lost.
export function lost() { return Promise.reject(new Error('lost')); }

// An `answer` that waits for `release(value)`.
export function held() {
  let release;
  const answer = new Promise(function (resolve) { release = resolve; });
  return { answer, release };
}

// A goal of `/api/goals`, changed by `more`.
export function goal(id, state, gist, more) {
  return Object.assign({ id, state, gist, done_when: 'condition ' + id, links: [], revision: 1, created_at: 1893000000 + id, journal: [] }, more);
}

// The answers every page asks for, on the logical day `today` with `plugins`, by path.
export function shell(today, plugins = []) {
  const settings = { today };
  return { '/api/bootstrap': { session: { language: 'en', version: 'test' }, settings, plugins }, '/api/settings': settings, '/api/plugins': plugins };
}

// A plugin of `GET /api/plugins`: a product that is on, with a page and one setting, changed by `more`.
export function plugin(name, more) {
  return Object.assign({ name, version: '1.0.0', class: 'product', enabled: true, title: 'The ' + name, summary: 'What it does.', tabs: ['web'], settings_count: 1, reads: [], writes: [] }, more);
}

// Runs each of `tests` by its name, prints the failed ones and exits 1 when there are any.
export async function runTests(title, tests) {
  let failed = 0;
  for (const [name, run] of Object.entries(tests)) {
    try { await run(); } catch (e) { failed += 1; console.error(name + ': ' + e.stack); }
  }
  if (failed) process.exit(1);
  console.log(title + ': all checks hold');
}

// Runs the client's files of `dir` in the page `window`, in the order of `index.html`.
export function loadClient(dir, window) {
  vm.createContext(window);
  for (const name of ['i18n.js', 'views.js', 'calendar.js', 'people.js', 'app.js']) vm.runInContext(fs.readFileSync(path.join(dir, name), 'utf8'), window, { filename: name });
}

// The client of `dir` opened at `hash` in English. `answer(method, target, body)` gives `{status, body}`, a promise of
// it, or a rejected promise for a lost connection; `target` is the path with its query less `lang`. `requests` holds
// each request as `[method, target, body]`, `targets(start)` the targets that begin with `start`; a timer fires only once `pass(ms)` has moved the page's clock over it.
export async function openClient(dir, hash, answer) {
  const document = makeDocument();
  document.documentElement.setAttribute('lang', 'en');
  for (const [tag, id] of [['a', 'skip'], ['header', 'top'], ['nav', 'nav'], ['main', 'main'], ['footer', 'foot']]) {
    const el = new Element(tag);
    el.setAttribute('id', id);
    document.body.appendChild(el);
  }
  const requests = [];
  const listeners = {};
  const timers = new Map();
  let now = 0;
  let lastTimer = 0;
  const fetch = async function (url, opts) {
    const target = url.replace(/[?&]lang=\w+$/, '');
    const sent = opts.body === undefined ? undefined : JSON.parse(opts.body);
    requests.push([opts.method, target, sent]);
    const { status = 200, body } = await answer(opts.method, target, sent);
    return { status, ok: status < 300, text: async function () { return JSON.stringify(body); } };
  };
  const window = {
    document, Node, Intl, console, fetch,
    location: { hash },
    history: { replaceState: function (state, title, url) { window.location.hash = url; } },
    addEventListener: function (type, fn) { (listeners[type] = listeners[type] || []).push(fn); },
    removeEventListener: function () {},
    setTimeout: function (fn, ms) { lastTimer += 1; timers.set(lastTimer, { fn, at: now + ms }); return lastTimer; },
    clearTimeout: function (id) { timers.delete(id); },
    setInterval: function () { return 0; },
    clearInterval: function () {},
    confirm: function () { return true; },
    performance: { now: function () { return 0; } },
    localStorage: { getItem: function () { return null; }, setItem: function () {} },
  };
  window.window = window;
  loadClient(dir, window);
  const settle = async function () { for (let i = 0; i < 30; i++) await new Promise(function (r) { setImmediate(r); }); };
  await settle();
  return {
    window, requests, settle,
    targets: function (start) { return requests.map(function (r) { return r[1]; }).filter(function (x) { return x.startsWith(start); }); },
    main: document.getElementById('main'),
    nav: document.getElementById('nav'),
    pass: async function (ms) {
      now += ms;
      for (const [id, timer] of Array.from(timers)) if (timer.at <= now && timers.delete(id)) timer.fn();
      await settle();
    },
    // Presses the button `label` under `root`.
    pressIn: async function (root, label) {
      const button = root.querySelectorAll('button').find(function (b) { return b.textContent === label; });
      assert.ok(button, 'the button ' + label);
      button.click();
      await settle();
    },
    // The page goes to the background and comes back to the front.
    comeBack: async function () {
      document.hidden = true;
      document.dispatch('visibilitychange');
      document.hidden = false;
      document.dispatch('visibilitychange');
      (listeners.focus || []).forEach(function (fn) { fn({}); });
      await settle();
    },
    go: async function (to) {
      window.location.hash = to;
      listeners.hashchange.forEach(function (fn) { fn({}); });
      await settle();
    },
  };
}
