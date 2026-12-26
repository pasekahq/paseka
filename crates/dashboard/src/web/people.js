// People and a person's card (ADR-0130 section 5), drawn from the garden's answers behind /api/people. The page judges
// no value and changes only the owner's mark. `app` holds what the pages of `app.js` share.
'use strict';

window.PasekaPeople = function (app) {
  const I = window.PasekaI18n;
  const V = window.PasekaViews;
  const t = I.t;
  const h = V.h;
  const api = app.api;

  const TYPED_MS = 300;
  const PAGE = 50;
  // The garden's bound of a page.
  const MAX_PAGE = 200;
  const SHOWN = 12;
  // The refusals another try would get again.
  const FINAL = ['not_configured', 'not_found', 'invalid', 'invalid_request', 'unknown_method', 'forbidden'];
  // The names of the chats a source comes from.
  const CHATS = { chatgpt: 'ChatGPT', claude: 'Claude', gemini: 'Gemini' };
  // The id of the owner's own entity.
  const OWNER = 'owner';
  // The topics of the owner's values in the order of their page; the last holds a topic not listed here.
  const TOPICS = ['main', 'documents', 'health', 'money', 'tastes', 'other'];

  function personHref(id) { return '#/people/' + encodeURIComponent(id); }

  // The name of `person`, leading to their card.
  function personLink(person) { return h('a', { href: personHref(person.entity), text: person.name }); }

  function personPath(id) { return '/api/people/' + encodeURIComponent(id); }

  function listPath(q, offset) {
    return '/api/people?limit=' + PAGE + '&offset=' + offset + (q ? '&q=' + encodeURIComponent(q) : '');
  }

  function factsPath(id, part, offset, limit) {
    return personPath(id) + '/facts?part=' + part + '&limit=' + limit + '&offset=' + offset;
  }

  // What the page of person `id`, or the list searched for `q`, asks first.
  function firstPath(id, q) { return id ? personPath(id) : listPath((q || '').trim(), 0); }

  // `answer` with its list `key`; throws for any other answer.
  function listed(answer, key) {
    if (!answer || !Array.isArray(answer[key])) throw new Error(t('people_odd'));
    return answer;
  }

  // What to show for a failed read said by the string `key`, and by `unknown` when the garden has no such person.
  function failure(key, unknown) {
    return function (err, retry) {
      const words = err.code === 'not_configured' ? t('people_off') : err.code === 'not_found' ? t(unknown || 'person_unknown') : t(key, { m: err.message });
      return app.readFailed(words, again(err, retry));
    };
  }

  // `retry` when another try after `err` can help, else null.
  function again(err, retry) { return FINAL.indexOf(err.code) < 0 ? retry : null; }

  function moreButton(read) { return h('button.btn.btn-small', { type: 'button', text: t('people_more'), onclick: read }); }

  function cutNote(cut) { return cut ? h('p.small.muted', { text: t('person_cut') }) : null; }

  // A count of what is listed, `+` when the server cut the list.
  function countText(n, cut) { return n + (cut ? '+' : ''); }

  function ownerNote(person) { return person.owner ? h('p.small.person-you', { text: t('person_you') }) : null; }

  function summaryText(summary) { return summary.statements.map(function (x) { return x.text; }).join(' '); }

  // Counts the reads sent and the marks settled, so that an answer older than a mark does not undo it.
  let clock = 0;

  // The owner's mark on `person`: a button and the line of what went wrong. A press locks the button until the garden
  // has said the mark; after a refusal or a lost answer it is read again. `mark.settled(was, now)` follows each change,
  // and `aside` gets the words when the line is no longer on the page.
  function star(person, aside) {
    const button = h('button.star', { type: 'button', 'aria-label': t('person_star', { n: person.name }), title: t('person_star_title') });
    const note = h('div.star-note', { role: 'status' });
    const mark = { button: button, note: note, busy: false, at: 0, settled: function () {} };
    let on = person.important;

    const show = function () {
      mark.busy = false;
      button.textContent = on ? '★' : '☆';
      button.setAttribute('aria-pressed', on ? 'true' : 'false');
      button.disabled = false;
      button.hidden = false;
    };
    const say = function (words, shown) {
      V.clear(note);
      V.append(note, shown);
      if (words && !note.isConnected) aside(person.name + ': ' + words);
    };
    const settle = function (now, words) {
      const was = on;
      on = now;
      clock += 1;
      mark.at = clock;
      show();
      say(words, words ? h('p.small', { text: words }) : null);
      if (app.focusLost()) button.focus();
      mark.settled(was, on);
    };

    const reread = function (words) {
      api('GET', personPath(person.entity)).then(function (now) {
        settle(listed(now, 'attributes').important, words + ' ' + t('person_mark_true'));
      }).then(null, function (err) {
        if (err.status === 401) return;
        button.hidden = true;
        const all = words + ' ' + t('person_mark_unread', { m: err.message });
        const failed = app.readFailed(all, again(err, function () {
          say('', h('p.small.muted', { text: t('loading') }));
          reread(words);
        }));
        say(all, failed);
        const retry = failed.querySelector('button');
        if (retry && app.focusLost()) retry.focus();
      });
    };

    button.addEventListener('click', function () {
      mark.busy = true;
      button.disabled = true;
      say('', null);
      api('POST', personPath(person.entity) + '/important', { important: !on }).then(function (answer) {
        settle(answer.important, '');
      }).then(null, function (err) {
        // An answer that cannot be read has no code.
        if (err.status !== 401) reread(!err.code || app.unanswered(err) ? t('aim_lost') : t('aim_refused', { m: err.message }));
      });
    });
    show();
    return mark;
  }

  // ---------- the list ----------

  function tile(person, mark) {
    return h('li.fn.person', { 'data-person': person.entity },
      h('div.fn-head', null, h('h2.fn-name', null, h('a.fn-open', { href: personHref(person.entity), text: person.name })), mark.button),
      ownerNote(person),
      person.summary ? h('p.small.muted.person-lines', { text: summaryText(person.summary) }) : null,
      mark.note);
  }

  // The people found for `query`, all without one, in the server's order. Each search fills a list of its own, which
  // takes the place of the one shown only while it is the newest.
  function renderPeople(query) {
    const main = app.page(t('nav_people'));
    main.setAttribute('data-page', 'people');
    let asked = (query || '').trim();
    let newest = null;
    let timer = null;
    const marks = {};
    const input = h('input', { type: 'search', id: 'people-q', value: asked, autocomplete: 'off', placeholder: t('people_search') });
    const form = h('form.catalogue-search', { role: 'search' }, h('label.sr', { for: input.id, text: t('people_search') }), input);
    const said = h('p.small.muted.people-said', { role: 'status' });
    const found = h('div.people-found');

    const start = function () {
      const box = h('div.people-list');
      const list = h('ul.fns');
      const next = h('div.people-next');
      const known = new Set();
      const q = asked;
      let seen = 0;
      let cleared = 0;
      let sent = 0;
      const place = function () {
        if (box !== newest || box.parentNode) return;
        V.clear(found);
        found.appendChild(box);
      };
      // A star has one button, which a list that is no longer the newest must not take from the one shown.
      const whileNewest = function (draw) {
        return function (answer, retry) { return box === newest ? draw(answer, retry) : null; };
      };
      const read = function () {
        // A person whose mark was cleared may have moved behind the people read so far, and others up by one each.
        seen = Math.max(0, seen - cleared);
        cleared = 0;
        clock += 1;
        sent = clock;
        return api('GET', listPath(q, seen));
      };
      const add = function (page) {
        listed(page, 'people').people.forEach(function (person) {
          if (known.has(person.entity)) return;
          known.add(person.entity);
          const last = marks[person.entity];
          const mark = last && (last.busy || last.at > sent) ? last : star(person, function (words) { said.textContent = words; });
          mark.settled = function (was, now) { if (was && !now) cleared += 1; };
          marks[person.entity] = mark;
          list.appendChild(tile(person, mark));
        });
        seen += page.people.length;
        said.textContent = !page.total ? '' : page.more ? t('people_shown', { k: known.size, n: page.total }) : t('people_total', { n: page.total });
        return page.more ? moreButton(function () { app.fillBox(next, read, whileNewest(add), whileNewest(failure('people_failed')), true); }) : null;
      };
      newest = box;
      said.textContent = t('loading');
      app.fillBox(box, function () { return read().finally(place); }, whileNewest(function (page) {
        const more = add(page);
        if (!page.people.length) return h('p.empty', { text: q ? t('people_none_found', { q: q }) : t('people_none') });
        V.append(next, more);
        return [list, next];
      }), whileNewest(function (err, retry) {
        said.textContent = '';
        return failure('people_failed')(err, retry);
      }));
    };

    const search = function () {
      window.clearTimeout(timer);
      const typed = input.value.trim();
      // The page may have been left while the timer ran.
      if (!form.parentNode || typed === asked) return;
      asked = typed;
      window.history.replaceState(null, '', '#/people' + (typed ? '?q=' + encodeURIComponent(typed) : ''));
      start();
    };
    input.addEventListener('input', function () {
      window.clearTimeout(timer);
      timer = window.setTimeout(search, TYPED_MS);
    });
    form.addEventListener('submit', function (ev) { ev.preventDefault(); search(); });
    V.append(main, [form, said, found]);
    start();
  }

  // ---------- a person's card ----------

  function dayOf(local) { return app.dayText(local.slice(0, 10)); }

  // An attribute's name as the facts carry it, `birth_date`, in words.
  function attributeName(name) { return app.capitalize(name.replace(/[_-]+/g, ' ').trim()) || name; }

  // One reference of a source in words, or none for a mark of the garden's own; an id says nothing to a reader.
  function sourcePart(ref) {
    const chat = /^chat:([^/]+)/.exec(ref);
    const message = /^(?:telegram )?msg[: ]\s*(\w+)/i.exec(ref);
    const note = /([^/#]+?)\.md(?:\.part-\d+\.md)?(?:#(.+))?$/.exec(ref);
    if (/^archive:/.test(ref)) return t('source_archive');
    if (chat) return t('source_chat', { n: CHATS[chat[1]] || chat[1] });
    if (message) return t('source_message', { n: message[1] });
    if (/\bhive:/.test(ref)) return t('source_agent');
    if (/^undo:/.test(ref)) return '';
    if (note) return t('source_note', { n: note[1] }) + (note[2] ? ', ' + note[2].trim() : '');
    return ref;
  }

  // The references `ref` of a fact, apart by `;`, in words, each once and without a hash.
  function sourceText(ref) {
    const parts = ref.split(';').map(function (part) {
      return sourcePart(part.trim()).replace(/(?:\w+:)?[0-9a-f]{16,}/gi, '').trim();
    });
    return Array.from(new Set(parts)).filter(Boolean).join(', ') || t('source_archive');
  }

  // Where a fact comes from, after the words of its dates.
  function origin(when, ref) { return app.sourceLine(when, { link: ref, source: sourceText(ref) }); }

  function factDates(fact) {
    return fact.valid_to_local ? t('person_from_to', { a: dayOf(fact.valid_from_local), b: dayOf(fact.valid_to_local) }) : t('person_from', { d: dayOf(fact.valid_from_local) });
  }

  function factItem(fact) {
    return h('li', null, h('p.person-text', { text: fact.fact }), origin(factDates(fact), fact.source_ref));
  }

  // The value an attribute has now and when a source last said it, under a heading of the level `level`.
  function valueItem(item, level) {
    return h('li', null, h(level + '.aim-h', { text: attributeName(item.attribute) }), h('p.person-text', { text: item.fact.fact }),
      origin(t('person_stated', { d: dayOf(item.stated_local) }), item.fact.source_ref));
  }

  function valueList(items, level) {
    return V.fold(h('ul.person-list'), items.map(function (item) { return valueItem(item, level); }), SHOWN);
  }

  // The owner's values under their topics; a topic without values is left out.
  function valuesByTopic(items) {
    const other = TOPICS[TOPICS.length - 1];
    return h('div.person-topics', null, TOPICS.map(function (topic) {
      const own = items.filter(function (item) { return (TOPICS.indexOf(item.topic) < 0 ? other : item.topic) === topic; });
      return own.length ? h('section', null, h('h3.h3', { text: t('person_topic_' + topic) }), valueList(own, 'h4')) : null;
    }));
  }

  function conflictItem(item) {
    const candidate = item.candidate;
    return h('li', null,
      h('p.person-text', null, h('b', { text: t('person_conflict_new') + ' ' }), candidate.fact),
      origin(candidate.valid_from_local ? factDates(candidate) : '', candidate.source_ref),
      item.conflicting_fact ? h('p.person-text', null, h('b', { text: t('person_conflict_held') + ' ' }), item.conflicting_fact) : null,
      h('p.small', { text: t('person_conflict_why', { r: item.note || app.tOr('person_reason_' + item.reason, item.reason) }) }),
      h('p.small.muted', { text: t('person_conflict_since', { d: dayOf(item.queued_local) }) }));
  }

  function goalItem(goal) {
    return h('li.aim', { 'data-goal': goal.id }, h('p.aim-title', null, h('a', { href: '#/goals', text: goal.gist })),
      app.aimMarks(goal, app.logicalToday()), goal.next_step ? h('p.small.aim-step', { text: app.stepText(goal.next_step) }) : null);
  }

  function goalsShown(found) {
    const cut = found.cut ? h('p.notice', { text: t('aim_cut') }) : null;
    if (!found.aims.length) return cut || h('p.empty', { text: t('person_goals_none') });
    return [cut, V.fold(h('ul.aim-list'), found.aims.sort(app.aimOrder).map(goalItem), SHOWN)];
  }

  // A block folded under `title` and `count`; `fill` draws its body when it is first opened.
  function folded(title, cls, count, fill) {
    const fold = app.foldBlock(title, cls);
    let drawn = false;
    fold.count.textContent = count;
    fold.el.addEventListener('toggle', function () {
      if (!fold.el.open || drawn) return;
      drawn = true;
      fill(fold.box);
    });
    return fold.el;
  }

  // The attributes of `person` by whether the garden confirms them. An unconfirmed one takes all its facts with it, the
  // value and the others: `apart` holds their ids, and `unsure` says that the server's cut may have left out some.
  function byConfirmation(person) {
    const unconfirmed = person.attributes.filter(function (item) { return item.unconfirmed; });
    return {
      confirmed: person.attributes.filter(function (item) { return !item.unconfirmed; }),
      unconfirmed: unconfirmed,
      apart: new Set(unconfirmed.flatMap(function (item) { return [item.fact.fact_id].concat(item.others); })),
      unsure: person.attributes_cut || unconfirmed.some(function (item) { return item.others_cut; }),
    };
  }

  // One part of the facts in pages, `count` of them by the card; those of the ids `apart` stand elsewhere on the card,
  // and `unsure` says that more of them may be here.
  function factsPart(id, part, count, apart, unsure) {
    const number = h('span.h2-note', { text: ' ' + (count - apart.size) });
    const list = h('ul.person-list');
    const next = h('div.facts-next');
    let seen = 0;
    const read = function () { return api('GET', factsPath(id, part, seen, PAGE)); };
    const add = function (page) {
      V.append(list, listed(page, 'facts').facts.filter(function (fact) { return !apart.has(fact.fact_id); }).map(factItem));
      seen += page.facts.length;
      number.textContent = ' ' + (page.total - apart.size);
      return page.more ? moreButton(function () { app.fillBox(next, read, add, failure('person_facts_failed'), true); }) : null;
    };
    app.fillBox(next, read, add, failure('person_facts_failed'));
    return h('section.facts-' + part, null, h('h3.h3', null, t('person_facts_' + part), number), list, next,
      apart.size ? h('p.small.muted', { text: t('person_facts_apart', { n: apart.size }) }) : null,
      unsure ? h('p.small.muted', { text: t('person_facts_unsure') }) : null);
  }

  // The current facts of `ids` by id, read page by page until all are found.
  function factsById(id, ids) {
    const found = {};
    const read = function (offset) {
      return api('GET', factsPath(id, 'current', offset, MAX_PAGE)).then(function (page) {
        listed(page, 'facts').facts.forEach(function (fact) { found[fact.fact_id] = fact; });
        return page.more && ids.some(function (x) { return !found[x]; }) ? read(offset + page.facts.length) : found;
      });
    };
    return ids.length ? read(0) : Promise.resolve(found);
  }

  function hasVersions(item) { return item.others.length || item.others_cut; }

  function versionIds(attributes) { return attributes.flatMap(function (item) { return item.others; }); }

  // The other facts of the attribute `item`; one the garden no longer lists as current is only counted.
  function versionsOf(item, found) {
    const facts = item.others.map(function (x) { return found[x]; }).filter(Boolean);
    const gone = item.others.length - facts.length;
    return [facts.length ? h('ul.person-list', null, facts.map(factItem)) : null,
      gone ? h('p.small.muted', { text: t('person_versions_gone', { n: gone }) }) : null, cutNote(item.others_cut)];
  }

  // The `unconfirmed` attributes of the person `id`, each value with its other versions under it once they are read.
  function unconfirmedShown(id, unconfirmed) {
    const more = h('div');
    const items = unconfirmed.map(function (item) {
      const el = valueItem(item, 'h3');
      const under = h('div.person-under');
      el.appendChild(under);
      return { item: item, el: el, under: under };
    });
    const many = items.filter(function (x) { return hasVersions(x.item); });
    if (many.length) {
      app.fillBox(more, function () { return factsById(id, versionIds(unconfirmed)); }, function (found) {
        many.forEach(function (x) { V.append(x.under, [h('p.small', { text: t('person_versions_under') }), versionsOf(x.item, found)]); });
        return null;
      }, failure('person_facts_failed'));
    }
    return [h('ul.person-list', null, items.map(function (x) { return x.el; })), more];
  }

  function folds(person, known) {
    const facts = person.current - known.apart.size + person.upcoming + person.past;
    const many = known.confirmed.filter(hasVersions);
    const ids = versionIds(many);
    const conflicts = person.contradictions;
    return h('div.person-folds', null,
      facts > 0 ? folded(t('person_facts'), '.person-facts', countText(facts), function (box) {
        V.append(box, [
          person.current ? factsPart(person.entity, 'current', person.current, known.apart, known.unsure) : null,
          person.upcoming ? factsPart(person.entity, 'upcoming', person.upcoming, new Set(), false) : null,
          person.past ? factsPart(person.entity, 'past', person.past, new Set(), false) : null,
        ]);
      }) : null,
      many.length ? folded(t('person_versions'), '.person-versions', countText(ids.length, person.attributes_cut || many.some(function (item) { return item.others_cut; })), function (box) {
        app.fillBox(box, function () { return factsById(person.entity, ids); }, function (found) {
          return many.map(function (item) { return h('section', null, h('h3.h3', { text: attributeName(item.attribute) }), versionsOf(item, found)); });
        }, failure('person_facts_failed'));
      }) : null,
      conflicts.length || person.contradictions_cut ? folded(t('person_conflicts'), '.person-conflicts', countText(conflicts.length, person.contradictions_cut), function (box) {
        V.append(box, [h('ul.person-list', null, conflicts.map(conflictItem)), cutNote(person.contradictions_cut)]);
      }) : null,
      known.unconfirmed.length ? folded(t('person_unconfirmed'), '.person-unconfirmed', countText(known.apart.size, known.unsure), function (box) {
        V.append(box, [h('p.small.muted', { text: t('person_unconfirmed_note') }), unconfirmedShown(person.entity, known.unconfirmed), cutNote(person.attributes_cut)]);
      }) : null);
  }

  // The card of the person `id` stands for, also when that is someone merged away. The goals are read apart from the
  // rest, so neither waits for the other or hides it. The owner, whom no goal is linked to, has their values by topic
  // and no goals.
  function renderPerson(id) {
    const main = app.page(t(id === OWNER ? 'nav_me' : 'person_title'));
    main.setAttribute('data-page', 'person');
    const head = main.querySelector('.page-head');
    const body = h('div.person-card');
    V.append(main, [h('p.crumb', null, h('a', { href: '#/people', text: t('person_back') })), body]);
    const goals = app.block(t('nav_goals'), '.person-goals');
    const goalsBox = h('div');
    goals.appendChild(goalsBox);

    app.fillBox(body, function () {
      if (id !== OWNER) app.fillBox(goalsBox, function () { return app.liveAims(personPath(id) + '/goals'); }, goalsShown, failure('today_goals_failed'));
      return api('GET', personPath(id));
    }, function (person) {
      listed(person, 'attributes');
      const mark = star(person, function () {});
      const known = byConfirmation(person);
      head.classList.add('has-link');
      head.querySelector('.h1').textContent = person.name;
      head.appendChild(mark.button);
      const summary = app.block(t('person_summary'), '.person-summary');
      const written = person.summary ? person.summary.written_local : '';
      V.append(summary, person.summary ? [h('p.person-text', { text: summaryText(person.summary) }),
        h('p.small.muted', { text: t('person_written', { t: app.momentText(written) }) })] : h('p.empty', { text: t('person_summary_none') }));
      const values = app.block(t('person_values'), '.person-values');
      V.append(values, [known.confirmed.length ? person.owner ? valuesByTopic(known.confirmed) : valueList(known.confirmed, 'h3')
        : h('p.empty', { text: t(person.current + person.upcoming + person.past ? 'person_values_none' : 'person_facts_none') }), cutNote(person.attributes_cut)]);
      return [mark.note, ownerNote(person),
        person.aliases.length ? h('p.small.muted.person-aliases', { text: t('person_aliases', { a: person.aliases.join(', ') }) + (person.aliases_cut ? ' ' + t('person_cut') : '') }) : null,
        h('div.cols', null, h('div.col', null, summary, values), person.owner ? null : h('div.col', null, goals)),
        folds(person, known)];
    }, failure('person_failed', id === OWNER ? 'person_you_unknown' : null));
  }

  return { OWNER: OWNER, firstPath: firstPath, personHref: personHref, personLink: personLink, renderPeople: renderPeople, renderPerson: renderPerson };
};
