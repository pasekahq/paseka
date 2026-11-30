// The paseka dashboard (ADR-0130 section 5): hash routing over the pages Home, Functions, a tab
// per enabled plugin drawn from its view spec, Settings and Advanced. The logic lives behind
// /api/; this file only shows it.
'use strict';

(function () {
  const I = window.PasekaI18n;
  const V = window.PasekaViews;
  const t = I.t;
  const h = V.h;

  const THEMES = ['tetrad', 'schitok', 'spisok'];
  const store = {
    get: function (key) { try { return window.localStorage.getItem('paseka.' + key); } catch (e) { return null; } },
    set: function (key, value) { try { window.localStorage.setItem('paseka.' + key, value); } catch (e) { /* private mode */ } },
  };

  const state = {
    session: null,
    settings: null,
    plugins: null,
    pluginsError: null,
    day: null,
    waitingCount: null,
    justOn: null,
  };

  // ---------- theme and language ----------

  function applyTheme(name) {
    const theme = THEMES.indexOf(name) >= 0 ? name : THEMES[0];
    document.getElementById('theme').setAttribute('href', '/theme-' + theme + '.css');
    document.documentElement.setAttribute('data-theme', theme);
    return theme;
  }

  function currentTheme() { return document.documentElement.getAttribute('data-theme') || THEMES[0]; }

  function applyLang(lang) {
    I.setLang(lang);
    document.documentElement.setAttribute('lang', I.lang());
    document.title = t('brand');
  }

  applyTheme(store.get('theme'));
  applyLang(store.get('lang') || document.documentElement.getAttribute('lang') || 'ru');

  // ---------- the API ----------

  function api(method, path, body) {
    const opts = { method: method, headers: { Accept: 'application/json' }, credentials: 'same-origin' };
    if (body !== undefined) {
      opts.headers['Content-Type'] = 'application/json';
      opts.body = JSON.stringify(body);
    }
    const url = path + (path.indexOf('?') >= 0 ? '&' : '?') + 'lang=' + I.lang();
    return fetch(url, opts).then(function (response) {
      if (response.status === 204) return null;
      return response.text().then(function (text) {
        let data = null;
        try { data = text ? JSON.parse(text) : null; } catch (e) { data = null; }
        if (response.ok) return data;
        const refusal = data && data.refusal ? data.refusal : { code: 'http_' + response.status, message: 'HTTP ' + response.status };
        const err = new Error(refusal.message || refusal.code);
        err.code = refusal.code;
        err.status = response.status;
        if (response.status === 401 && refusal.code === 'session') {
          state.session = null;
          showLogin();
        }
        throw err;
      });
    }, function (e) {
      const err = new Error(e && e.message ? e.message : 'network');
      err.code = 'network';
      throw err;
    });
  }

  function callTool(plugin, tool, args) {
    return api('POST', '/api/plugins/' + encodeURIComponent(plugin) + '/call/' + encodeURIComponent(tool), args || {});
  }

  // ---------- days ----------

  // The owner's logical day in `engine.timezone`, shifted by `engine.day_start` (ADR-0126 section 6).
  function logicalToday() {
    const tz = state.settings && state.settings.timezone;
    const start = (state.settings && state.settings.day_start) || '00:00';
    const hm = start.split(':');
    const minutes = (Number(hm[0]) || 0) * 60 + (Number(hm[1]) || 0);
    const shifted = new Date(Date.now() - minutes * 60000);
    const opts = { year: 'numeric', month: '2-digit', day: '2-digit' };
    if (tz) opts.timeZone = tz;
    try { return new Intl.DateTimeFormat('en-CA', opts).format(shifted); } catch (e) { return shifted.toISOString().slice(0, 10); }
  }

  function addDays(day, n) {
    const d = new Date(day + 'T12:00:00Z');
    d.setUTCDate(d.getUTCDate() + n);
    return d.toISOString().slice(0, 10);
  }

  function substitute(value, day, today) {
    if (value === '$day') return day;
    if (value === '$today') return today;
    if (Array.isArray(value)) return value.map(function (v) { return substitute(v, day, today); });
    if (value && typeof value === 'object') {
      const out = {};
      Object.keys(value).forEach(function (k) { out[k] = substitute(value[k], day, today); });
      return out;
    }
    return value;
  }

  // ---------- plugins and navigation ----------

  function loadPlugins() {
    return api('GET', '/api/plugins').then(function (list) {
      state.plugins = Array.isArray(list) ? list : [];
      state.pluginsError = null;
    }, function (err) {
      if (err.status === 401) throw err;
      state.plugins = null;
      state.pluginsError = err;
    });
  }

  function plugin(name) {
    return (state.plugins || []).find(function (p) { return p.name === name; }) || null;
  }

  function pluginTitle(name) {
    const p = plugin(name);
    return p ? p.title : name;
  }

  function hasTab(p) { return p.enabled && (!Array.isArray(p.tabs) || p.tabs.indexOf('web') >= 0); }

  function route() {
    const hash = decodeURIComponent((window.location.hash || '').replace(/^#/, ''));
    const parts = hash.split('/').filter(Boolean);
    return parts;
  }

  function navLink(href, label, extra, current) {
    return h('a.tab' + (extra || ''), { href: href, 'aria-current': current ? 'page' : null }, label);
  }

  function renderNav() {
    const nav = document.getElementById('nav');
    V.clear(nav);
    if (!state.session) { nav.hidden = true; return; }
    nav.hidden = false;
    nav.setAttribute('aria-label', t('nav_label'));
    const parts = route();
    const at = parts[0] || '';
    const count = state.waitingCount ? h('span.tab-count', { text: String(state.waitingCount), 'aria-label': t('home_waiting_count', { n: state.waitingCount }) }) : null;
    const core = h('div.nav-group.nav-core', null,
      navLink('#/', [h('span.tab-label', { text: t('nav_home') }), count], '.tab-fixed', at === ''),
      navLink('#/functions', h('span.tab-label', { text: t('nav_functions') }), '.tab-fixed', at === 'functions'));
    const tabs = h('div.nav-group.nav-plugins', { 'aria-label': t('nav_tabs') });
    (state.plugins || []).filter(function (p) { return p.class !== 'developer' && hasTab(p); }).forEach(function (p) {
      const link = navLink('#/tab/' + encodeURIComponent(p.name), h('span.tab-label', { text: p.title }), '.tab-plugin', at === 'tab' && parts[1] === p.name);
      link.setAttribute('data-plugin', p.name);
      if (state.justOn === p.name) link.classList.add('tab-new');
      tabs.appendChild(link);
    });
    const dev = h('div.nav-group.nav-dev');
    (state.plugins || []).filter(function (p) { return p.class === 'developer' && hasTab(p); }).forEach(function (p) {
      dev.appendChild(navLink('#/tab/' + encodeURIComponent(p.name), h('span.tab-label', { text: p.title }), '.tab-plugin.tab-dev', at === 'tab' && parts[1] === p.name));
    });
    const more = h('div.nav-group.nav-more', null,
      navLink('#/settings', h('span.tab-label', { text: t('nav_settings') }), '.tab-fixed', at === 'settings'),
      navLink('#/advanced', h('span.tab-label', { text: t('nav_advanced') }), '.tab-fixed.tab-quiet', at === 'advanced'));
    V.append(nav, [h('div.nav-in', null, core, tabs, dev.childNodes.length ? dev : null, more)]);
    state.justOn = null;
  }

  function renderFoot() {
    const foot = document.getElementById('foot');
    V.clear(foot);
    if (!state.session) return;
    V.append(foot, [
      h('span.foot-version', { text: t('version', { v: state.session.version }) }),
      h('button.linkish', { type: 'button', text: t('logout'), onclick: logout }),
    ]);
  }

  function renderTop() {
    const top = document.getElementById('top');
    V.clear(top);
    V.append(top, [h('span.brand', { text: t('brand') })]);
  }

  // ---------- pages ----------

  function page(title, lead) {
    const main = document.getElementById('main');
    V.clear(main);
    const head = h('header.page-head', null, h('h1.h1', { text: title }), lead ? h('p.lead', { text: lead }) : null);
    main.appendChild(head);
    return main;
  }

  function block(title, cls) {
    return h('section.blk' + (cls || ''), null, title ? h('h2.h2', { text: title }) : null);
  }

  function hostDown(main) {
    if (state.pluginsError) main.appendChild(h('p.notice.notice-warn', { text: t('host_down', { m: state.pluginsError.message }) }));
  }

  function homeDate() {
    return V.dayLabel(logicalToday());
  }

  function renderHome() {
    const main = page(capitalize(homeDate()));
    const waiting = block(t('home_waiting'), '.blk-waiting');
    const list = h('div.waiting-box', null, h('p.muted', { text: t('loading') }));
    waiting.appendChild(list);
    const done = block(t('home_done'), '.blk-done');
    const next = block(t('home_next'), '.blk-next');
    V.append(main, [h('div.home', null, waiting, h('div.home-side', null, done, next))]);
    api('GET', '/api/home').then(function (home) {
      V.clear(list);
      if (home.waiting_refusal) {
        list.appendChild(h('p.notice.notice-warn', { text: t('home_waiting_failed', { m: home.waiting_refusal.message }) }));
      } else {
        const entries = Array.isArray(home.waiting) ? home.waiting : [];
        state.waitingCount = entries.length;
        renderNav();
        if (!entries.length) {
          list.appendChild(h('p.empty', { text: t('home_waiting_none') }));
        } else {
          V.append(list, [
            h('p.lead.waiting-lead', null, h('b', { text: t('home_waiting_count', { n: entries.length }) }), '. ', t('home_waiting_where')),
            V.waitingList(entries, answerWaiting),
          ]);
        }
      }
      [[done, home.done, home.done_reason], [next, home.next, home.next_reason]].forEach(function (triple) {
        if (Array.isArray(triple[1])) {
          triple[0].appendChild(triple[1].length ? h('ul.plain-list', null, triple[1].map(function (x) { return h('li', { text: I.text(x.text || x.title || x) }); })) : h('p.empty', { text: t('empty_list') }));
        } else {
          triple[0].appendChild(h('p.muted.not-available', { text: t('home_not_available') }));
        }
      });
    }, function (err) {
      if (err.status === 401) return;
      V.clear(list);
      list.appendChild(h('p.notice.notice-warn', { text: t('error', { m: err.message }) }));
    });
  }

  // A waiting question answered from Home: the `write_tool` of the plugin's `waiting` component.
  function answerWaiting(entry, option) {
    return api('GET', '/api/plugins/' + encodeURIComponent(entry.plugin) + '/view/web').then(function (spec) {
      const comp = (spec.components || []).find(function (c) { return c.type === 'waiting'; });
      if (!comp || !(comp.write_tool || comp.tool)) {
        const err = new Error(entry.plugin);
        err.code = 'no_answer_tool';
        throw err;
      }
      return callTool(comp.plugin || entry.plugin, comp.write_tool || comp.tool, { id: entry.id, answer: option });
    }).then(function (result) {
      state.waitingCount = Math.max(0, (state.waitingCount || 1) - 1);
      renderNav();
      return result;
    });
  }

  function toggleSwitch(p, onDone) {
    const id = 'sw-' + p.name;
    const input = h('input.switch', { type: 'checkbox', role: 'switch', id: id, checked: p.enabled });
    input.addEventListener('change', function () {
      const want = input.checked;
      input.disabled = true;
      api('POST', '/api/plugins/' + encodeURIComponent(p.name) + '/toggle', { enabled: want }).then(function (entry) {
        const fresh = entry && typeof entry === 'object' ? Object.assign({}, p, entry) : Object.assign({}, p, { enabled: want });
        const list = state.plugins || [];
        const at = list.findIndex(function (x) { return x.name === p.name; });
        if (at >= 0) list[at] = fresh;
        if (fresh.enabled) state.justOn = p.name;
        renderNav();
        input.disabled = false;
        onDone(fresh, null);
      }, function (err) {
        input.checked = !want;
        input.disabled = false;
        onDone(p, err);
      });
    });
    return input;
  }

  function pluginCard(p) {
    const note = h('p.fn-note', { role: 'status' });
    const stateText = h('span.fn-state' + (p.enabled ? '.is-on' : ''), { text: p.enabled ? t('fn_on') : t('fn_off') });
    const sw = toggleSwitch(p, function (fresh, err) {
      if (err) { note.textContent = t('fn_failed', { m: err.message }); return; }
      stateText.textContent = fresh.enabled ? t('fn_on') : t('fn_off');
      stateText.classList.toggle('is-on', fresh.enabled);
      card.classList.toggle('is-on', fresh.enabled);
      note.textContent = fresh.enabled ? t('fn_on_note', { t: fresh.title }) : t('fn_off_note');
    });
    const card = h('li.fn' + (p.enabled ? '.is-on' : '') + (p.class === 'developer' ? '.fn-dev' : ''), { 'data-plugin': p.name },
      h('div.fn-head', null,
        h('label.fn-name', { for: sw.id, text: p.title }),
        h('span.fn-switch', null, sw, stateText)),
      h('p.fn-summary', { text: p.summary }),
      h('p.fn-meta.small.muted', null,
        t('fn_data_kept'), ' ',
        t('fn_version', { v: p.version }),
        p.settings_count ? ', ' + t('fn_settings_count', { n: p.settings_count }) : ''),
      note);
    return card;
  }

  function renderFunctions() {
    const main = page(t('fn_title'), t('fn_lead'));
    hostDown(main);
    if (!state.plugins) return;
    const product = state.plugins.filter(function (p) { return p.class !== 'developer'; });
    const dev = state.plugins.filter(function (p) { return p.class === 'developer'; });
    if (!product.length && !dev.length) { main.appendChild(h('p.empty', { text: t('fn_none') })); return; }
    if (product.length) main.appendChild(h('ul.fns', null, product.map(pluginCard)));
    if (dev.length) {
      const b = block(t('fn_dev_title'), '.blk-dev');
      V.append(b, [h('p.muted', { text: t('fn_dev_lead') }), h('ul.fns.fns-dev', null, dev.map(pluginCard))]);
      main.appendChild(b);
    }
  }

  function renderOff(p) {
    const main = page(t('tab_off_title', { t: p.title }), t('tab_off_text'));
    main.querySelector('.page-head').classList.add('is-off');
    const note = h('p.fn-note', { role: 'status' });
    const button = h('button.btn.btn-primary', {
      type: 'button',
      text: t('fn_turn_on'),
      onclick: function () {
        button.disabled = true;
        api('POST', '/api/plugins/' + encodeURIComponent(p.name) + '/toggle', { enabled: true }).then(function (entry) {
          Object.assign(p, entry || { enabled: true });
          state.justOn = p.name;
          render();
        }, function (err) { button.disabled = false; note.textContent = t('fn_failed', { m: err.message }); });
      },
    });
    V.append(main, [h('div.off-actions', null, button), note]);
  }

  function renderTab(name) {
    if (!state.plugins) { const main = page(name); hostDown(main); return; }
    const p = plugin(name);
    if (!p) { page(t('tab_unknown')); return; }
    if (!p.enabled) { renderOff(p); return; }
    const main = page(p.title);
    const dayBar = h('div.daybar');
    const body = h('div.view');
    V.append(main, [dayBar, body]);
    api('GET', '/api/plugins/' + encodeURIComponent(name) + '/view/web').then(function (spec) {
      const today = logicalToday();
      if (!state.day) state.day = today;
      const draw = function () {
        const ctx = {
          plugin: name,
          day: state.day,
          today: today,
          api: api,
          callTool: callTool,
          pluginTitle: pluginTitle,
          substitute: function (args) { return substitute(args, state.day, today); },
          call: function (comp, extra) {
            const args = Object.assign({}, substitute(comp.args || {}, state.day, today), extra || {});
            return callTool(comp.plugin || name, comp.tool, args);
          },
          refresh: draw,
        };
        if (V.usesDay(spec)) drawDayBar(dayBar, today, draw);
        V.renderView(body, spec, ctx);
      };
      draw();
    }, function (err) {
      if (err.status === 401) return;
      if (err.code === 'off') { p.enabled = false; renderNav(); renderOff(p); return; }
      body.appendChild(h('p.notice.notice-warn', { text: t('error', { m: err.message }) }));
    });
  }

  function drawDayBar(bar, today, redraw) {
    V.clear(bar);
    const picker = h('input.day-input', { type: 'date', id: 'day', value: state.day, max: today });
    picker.addEventListener('change', function () {
      if (/^\d{4}-\d{2}-\d{2}$/.test(picker.value)) { state.day = picker.value; redraw(); }
    });
    const move = function (n) { return function () { state.day = addDays(state.day, n); redraw(); }; };
    V.append(bar, [
      h('button.btn.btn-icon', { type: 'button', 'aria-label': t('day_prev'), text: '‹', onclick: move(-1) }),
      h('label.day-label', { for: 'day' }, h('span.day-name', { text: capitalize(V.dayLabel(state.day)) })),
      picker,
      h('button.btn.btn-icon', { type: 'button', 'aria-label': t('day_next'), text: '›', onclick: move(1), disabled: state.day >= today }),
      state.day !== today ? h('button.linkish', { type: 'button', text: t('day_today'), onclick: function () { state.day = today; redraw(); } }) : null,
    ]);
  }

  function renderSettings() {
    const main = page(t('set_title'));
    // Look: theme and language, this browser's preferences.
    const look = block(t('set_look'));
    const themes = h('fieldset.choice', null, h('legend.field-label', { text: t('set_theme') }), THEMES.map(function (name) {
      const input = h('input', { type: 'radio', name: 'theme', id: 'theme-' + name, value: name, checked: currentTheme() === name });
      input.addEventListener('change', function () { store.set('theme', applyTheme(name)); });
      return h('label.choice-item', { for: input.id }, input,
        h('span.choice-text', null, h('b', { text: t('set_theme_' + name) }), h('span.small.muted', { text: ' ' + t('set_theme_' + name + '_d') })));
    }));
    const langSelect = h('select', { id: 'lang' }, I.LANGS.map(function (l) { return h('option', { value: l, text: l === 'ru' ? 'Русский' : 'English' }); }));
    langSelect.value = I.lang();
    langSelect.addEventListener('change', function () {
      store.set('lang', langSelect.value);
      applyLang(langSelect.value);
      renderChrome();
      loadPlugins().then(render, render);
    });
    V.append(look, [themes, h('div.field', null, h('label.field-label', { for: 'lang', text: t('set_language') }), langSelect,
      h('p.small.muted', { text: t('set_language_note', { l: state.session ? state.session.language : '' }) }))]);
    main.appendChild(look);

    // Time: from paseka.toml, read-only.
    const s = state.settings || {};
    const time = block(t('set_core'));
    V.append(time, [
      h('dl.kvs', null,
        h('dt', { text: t('set_timezone') }), h('dd', { text: s.timezone || t('set_unset_tz') }),
        h('dt', { text: t('set_day_start') }), h('dd', null, s.day_start || t('set_unset_day'), h('span.small.muted', { text: ' ' + t('set_day_start_note') }))),
      h('p.small.muted', { text: t('set_readonly') }),
    ]);
    main.appendChild(time);

    // Plugin settings through the host.
    const plugs = (state.plugins || []).filter(function (p) { return p.enabled && p.settings_count > 0; });
    if (plugs.length) {
      const b = block(t('set_plugins'));
      const today = logicalToday();
      plugs.forEach(function (p) {
        const box = h('div.plugin-settings', null, h('h3.h3', { text: p.title }), h('p.muted', { text: t('loading') }));
        b.appendChild(box);
        api('GET', '/api/plugins/' + encodeURIComponent(p.name) + '/settings').then(function (entries) {
          box.removeChild(box.lastChild);
          box.appendChild(V.settingsForm(p.name, Array.isArray(entries) ? entries : [], { api: api, today: today }));
        }, function (err) {
          box.removeChild(box.lastChild);
          box.appendChild(h('p.comp-error', { text: t('error', { m: err.message }) }));
        });
      });
      main.appendChild(b);
    }
    hostDown(main);

    // Server and model: the owner's own server; no plan, no price.
    const server = block(t('set_server'));
    V.append(server, [
      h('p', { text: t('set_server_text') }),
      h('p', { text: t('set_model') }),
      h('p', { text: t('set_backup') }),
      h('p.small.muted', null, t('version', { v: s.version || (state.session && state.session.version) || '' }), '. ',
        h('a', { href: 'https://github.com/pasekahq/paseka', rel: 'noopener noreferrer', text: t('set_source') })),
    ]);
    main.appendChild(server);

    const session = block(t('set_session'));
    V.append(session, [h('p.muted', { text: t('set_session_text') }), h('button.btn', { type: 'button', text: t('logout'), onclick: logout })]);
    main.appendChild(session);
  }

  function warning() {
    return h('p.warn', { role: 'note', text: I.WARNING });
  }

  function renderAdvanced() {
    const main = page(t('adv_title'));
    V.append(main, [warning(), h('p.lead', { text: t('adv_lead') })]);
    const box = h('div.prompts', null, h('p.muted', { text: t('loading') }));
    main.appendChild(box);
    api('GET', '/api/prompts').then(function (list) {
      V.clear(box);
      list = Array.isArray(list) ? list : [];
      if (!list.length) { box.appendChild(h('p.empty', { text: t('adv_none') })); return; }
      box.appendChild(h('ul.prompt-list', null, list.map(function (p) {
        return h('li.prompt-item' + (p.overridden ? '.is-modified' : ''), null,
          h('a.prompt-link', { href: '#/advanced/' + encodeURIComponent(p.plugin) + '/' + encodeURIComponent(p.id), text: p.title || p.id }),
          h('span.small.muted', { text: ' ' + pluginTitle(p.plugin) + ', ' }),
          h('span.prompt-state' + (p.overridden ? '.is-modified' : ''), { text: p.overridden ? t('adv_modified') : t('adv_factory') }),
          p.made_against_older_factory ? h('p.small.prompt-older', { text: t('adv_older') }) : null);
      })));
    }, function (err) {
      if (err.status === 401) return;
      V.clear(box);
      box.appendChild(h('p.notice.notice-warn', { text: t('error', { m: err.message }) }));
    });
  }

  // A line diff (longest common subsequence) of two texts: [['=', line] | ['-', line] | ['+', line]].
  function lineDiff(a, b) {
    const x = a.split('\n');
    const y = b.split('\n');
    if (x.length * y.length > 4000000) return x.map(function (l) { return ['-', l]; }).concat(y.map(function (l) { return ['+', l]; }));
    const n = x.length;
    const m = y.length;
    const table = [];
    for (let i = 0; i <= n; i++) table.push(new Uint32Array(m + 1));
    for (let i = n - 1; i >= 0; i--) {
      for (let j = m - 1; j >= 0; j--) {
        table[i][j] = x[i] === y[j] ? table[i + 1][j + 1] + 1 : Math.max(table[i + 1][j], table[i][j + 1]);
      }
    }
    const out = [];
    let i = 0;
    let j = 0;
    while (i < n && j < m) {
      if (x[i] === y[j]) { out.push(['=', x[i]]); i++; j++; } else if (table[i + 1][j] >= table[i][j + 1]) { out.push(['-', x[i]]); i++; } else { out.push(['+', y[j]]); j++; }
    }
    while (i < n) out.push(['-', x[i++]]);
    while (j < m) out.push(['+', y[j++]]);
    return out;
  }

  function drawDiff(box, factory, text) {
    V.clear(box);
    const diff = lineDiff(factory, text);
    if (diff.every(function (d) { return d[0] === '='; })) {
      box.appendChild(h('p.empty', { text: t('adv_diff_none') }));
      return;
    }
    box.appendChild(h('div.diff', { role: 'region', 'aria-label': t('adv_diff') }, diff.filter(function (d, k) {
      // Keep changed lines and one line of context around them.
      if (d[0] !== '=') return true;
      return (diff[k - 1] && diff[k - 1][0] !== '=') || (diff[k + 1] && diff[k + 1][0] !== '=');
    }).map(function (d) {
      if (d[0] === '-') return h('del.d-line.d-del', { text: d[1] || ' ' });
      if (d[0] === '+') return h('ins.d-line.d-ins', { text: d[1] || ' ' });
      return h('span.d-line.d-same', { text: d[1] || ' ' });
    })));
  }

  function renderPrompt(pluginName, id) {
    const main = page(id);
    const head = main.querySelector('.h1');
    V.append(main, [h('p.crumb', null, h('a', { href: '#/advanced', text: t('adv_back') })), warning()]);
    const status = h('p.form-status', { role: 'status' });
    const area = h('textarea.prompt-text', { id: 'prompt-text', rows: '16', spellcheck: 'false' });
    const diffBox = h('div.diff-box');
    const state2 = { factory: '' };
    const show = function (p) {
      state2.factory = p.factory_text || '';
      area.value = p.text || '';
      head.textContent = id + (p.overridden ? ' (' + t('adv_modified') + ')' : '');
      drawDiff(diffBox, state2.factory, area.value);
    };
    area.addEventListener('input', function () { drawDiff(diffBox, state2.factory, area.value); });
    const base = '/api/prompts/' + encodeURIComponent(pluginName) + '/' + encodeURIComponent(id);
    const save = h('button.btn.btn-primary', {
      type: 'button',
      text: t('adv_save'),
      onclick: function () {
        status.textContent = t('loading');
        api('PUT', base, { text: area.value }).then(function (p) { show(p); status.textContent = t('adv_saved'); },
          function (err) { status.textContent = t('adv_failed', { m: err.message }); });
      },
    });
    const restore = h('button.btn.btn-danger', {
      type: 'button',
      text: t('adv_restore'),
      onclick: function () {
        if (!window.confirm(t('adv_restore_confirm'))) return;
        status.textContent = t('loading');
        api('POST', base + '/restore', {}).then(function (p) { show(p); status.textContent = t('adv_restored'); },
          function (err) { status.textContent = t('adv_failed', { m: err.message }); });
      },
    });
    const checkNote = h('p.small.muted.check-note', { id: 'check-note', text: t('adv_check_na') });
    const check = h('button.btn', { type: 'button', text: t('adv_check'), disabled: !(state.session && state.session.prompt_check), 'aria-describedby': 'check-note' });
    V.append(main, [
      h('div.field', null, h('label.field-label', { for: area.id, text: t('adv_text') }), area),
      h('div.form-actions', null, save, restore, check),
      checkNote,
      status,
      h('section.blk', null, h('h2.h2', { text: t('adv_diff') }), diffBox),
    ]);
    api('GET', base).then(show, function (err) {
      if (err.status === 401) return;
      status.textContent = t('error', { m: err.message });
    });
  }

  // ---------- sign-in ----------

  function showLogin(reason) {
    state.session = null;
    renderChrome();
    const main = page(t('login_title'), reason ? t(reason) : t('login_needed'));
    V.append(main, [
      reason ? h('p', { text: t('login_again') }) : null,
      h('p', { text: t('login_how') }),
      h('pre.command', null, h('code', { text: t('login_command') })),
    ]);
  }

  function login(token) {
    page(t('login_title'), t('login_working'));
    api('POST', '/api/login', { token: token }).then(function () {
      window.history.replaceState(null, '', '#/');
      boot();
    }, function (err) {
      window.history.replaceState(null, '', '#/');
      showLogin(err.code === 'login_expired' ? 'login_expired' : 'login_refused');
    });
  }

  function logout() {
    api('POST', '/api/logout', {}).then(function () { showLogin(); }, function () { showLogin(); });
  }

  // ---------- routing ----------

  function capitalize(text) { return text ? text.charAt(0).toUpperCase() + text.slice(1) : text; }

  function renderChrome() {
    renderTop();
    renderNav();
    renderFoot();
    const skip = document.getElementById('skip');
    if (skip) skip.textContent = t('skip');
  }

  function render() {
    const parts = route();
    if (parts[0] === 'login' && parts[1]) { login(parts[1]); return; }
    if (!state.session) return;
    renderChrome();
    switch (parts[0] || '') {
      case '': renderHome(); break;
      case 'functions': renderFunctions(); break;
      case 'tab': renderTab(parts[1] || ''); break;
      case 'settings': renderSettings(); break;
      case 'advanced':
        if (parts[1] && parts[2]) renderPrompt(parts[1], parts[2]); else renderAdvanced();
        break;
      default: renderHome();
    }
    const main = document.getElementById('main');
    if (main && document.activeElement && document.activeElement !== document.body) main.focus({ preventScroll: true });
  }

  function boot() {
    const parts = route();
    if (parts[0] === 'login' && parts[1]) { login(parts[1]); return; }
    renderTop();
    page(t('brand'), t('loading'));
    api('GET', '/api/session').then(function (session) {
      state.session = session;
      if (!store.get('lang')) applyLang(session.language);
      return api('GET', '/api/settings').then(function (settings) { state.settings = settings; });
    }).then(loadPlugins).then(render, function (err) {
      if (err.status === 401) return;
      page(t('brand'), t('error', { m: err.message }));
    });
  }

  document.getElementById('skip').addEventListener('click', function (ev) {
    ev.preventDefault();
    document.getElementById('main').focus();
  });

  window.PasekaApp = {
    timezone: function () { return state.settings ? state.settings.timezone : null; },
    lineDiff: lineDiff,
  };

  window.addEventListener('hashchange', function () {
    const parts = route();
    if (parts[0] === 'login') { render(); return; }
    if (parts[0] !== 'tab') state.day = null;
    if (parts[0] === 'functions' || parts[0] === 'tab' || parts[0] === '') {
      loadPlugins().then(render, render);
    } else {
      render();
    }
  });
  boot();
})();
