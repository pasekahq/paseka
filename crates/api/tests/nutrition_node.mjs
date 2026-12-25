// The nine values of food on the nutrition page under Node: the dashboard's own files on the stand-in DOM of `dom.mjs`,
// drawing the nutrition package's real `views/web.json` with synthetic answers: the day with each goal, a past day by
// its link, the week with its average, and an opened meal; an unknown value a dash, a sum that lacks a part marked, a known zero 0.
// usage: node nutrition_node.mjs <dir of the client's files>; exit 0 when every check holds.
import assert from 'node:assert/strict';

import { block, held, openClient, plugin, runTests, shell, stat, texts, webView, withAttr } from './dom.mjs';

const TODAY = '2030-01-15';
const VIEW = webView(process.argv[2], 'nutrition');
const KEYS = ['energy_kcal', 'protein_g', 'fat_g', 'carbs_g', 'sat_fat_g', 'free_sugar_g', 'fibre_g', 'caffeine_mg', 'salt_g'];
const NOTE = 'not complete: some items have no value';
const PARTIAL = 'the sum is not complete: some values are not known';

const valued = function (list) { return Object.fromEntries(KEYS.map(function (k, i) { return [k, list[i]]; })); };
// Totals as the plugin answers them; the keys of `partial` lack a part.
const totals = function (list, partial) {
  return Object.fromEntries(KEYS.map(function (k, i) { return [k, { value: list[i], complete: list[i] !== null && !(partial || []).includes(k), estimated: false }]; }));
};
const DAY = {
  day: TODAY,
  stats: {
    energy_kcal: stat(2400, 'kcal', 'over', { min: 1900, max: 2200 }), protein_g: stat(80, 'g', 'under', { min: 110 }),
    fat_g: stat(37.5, 'g', 'met', { min: 30, max: 60 }), carbs_g: stat(98, 'g'),
    sat_fat_g: stat(12, 'g'), sat_fat_share: stat(4.5, '%', 'met', { max: 10 }),
    free_sugar_g: stat(0, 'g'), free_sugar_share: stat(0, '%', 'met', { max: 10 }),
    fibre_g: stat(7, 'g', 'under', { min: 30 }), caffeine_mg: stat(80, 'mg', 'unknown', null, NOTE), salt_g: stat(null, 'g'),
  },
  meals: [
    { meal_id: 1, local_at: TODAY + ' 09:00', words: 'moon porridge and a comet coffee', totals: totals([400, 12, 9, 60, 3, 0, 6, 80, null], ['caffeine_mg']),
      items: [{ description: 'moon porridge', amount: 200, unit: 'g', values: valued([395, 11.5, 9, 60, 3, 0, 6, null, null]) },
        { description: 'comet coffee', amount: 150, unit: 'ml', values: valued([5, 0.5, 0, 0, 0, 0, 0, 80, 0]) }] },
    { meal_id: 2, local_at: TODAY + ' 13:00', words: 'star soup', totals: totals([2000, 68, 28.5, 38, 9, 0, 1, 0, 1.5]) },
  ],
  totals: totals([2400, 80, 37.5, 98, 12, 0, 7, 80, null], ['caffeine_mg']),
};
const WEEK = {
  days: [
    { day: '2030-01-13', totals: Object.assign(valued([2000, 100, 60, 200, 15, 20, 30, 0, 4]), { sat_fat_share: 6.8, free_sugar_share: 4 }), states: { sat_fat_share: 'met' }, partial: [] },
    { day: '2030-01-14', totals: Object.assign(valued([1800, 90, 50, 180, 25, 45, 20, 120, null]), { sat_fat_share: 12.5, free_sugar_share: 10 }), states: { sat_fat_share: 'over' }, partial: ['caffeine_mg'] },
    { day: TODAY, totals: Object.assign(valued([2400, 80, 37.5, 98, 12, 0, 7, 80, null]), { sat_fat_share: 4.5, free_sugar_share: 0 }), states: {}, partial: ['caffeine_mg'] },
  ],
  sums: { caffeine_mg: { sum: 0, complete_days: 1 } },
  sums_partial: ['caffeine_mg', 'salt_g'],
  averages: { energy_kcal: 1900, protein_g: 95, fat_g: 55, carbs_g: 190, sat_fat_g: 20, free_sugar_g: 32.5, fibre_g: 25, caffeine_mg: 0, sat_fat_share: 9.5, free_sugar_share: 6.8 },
  averages_days: { caffeine_mg: 1 },
  totals_without_today: true,
};
const ANSWERS = { nutrition_day: DAY, nutrition_period: WEEK, nutrition_waiting: { waiting: [] } };

async function open() {
  const nutrition = plugin('nutrition');
  const answers = Object.assign({ '/api/plugins/nutrition/view/web': VIEW }, shell(TODAY, [nutrition]));
  return openClient(process.argv[2], '#/tab/nutrition', function (method, target, body) {
    if (target === '/api/plugins/nutrition/calls') return { body: { results: body.calls.map(function (c) { return { status: 200, body: ANSWERS[c.tool] }; }) } };
    const one = target.split('/api/plugins/nutrition/call/')[1];
    return { body: one ? ANSWERS[one] : answers[target] };
  });
}

// The page opened at `hash`, each day's fibre being its number in the month; the view's answer waits for
// `viewAnswer`.
async function openDays(hash, viewAnswer) {
  const nutrition = plugin('nutrition');
  const answers = shell(TODAY, [nutrition]);
  const dayOf = function (day) {
    return Object.assign({}, DAY, { day: day, stats: Object.assign({}, DAY.stats, { fibre_g: stat(Number(day.slice(8)), 'g') }) });
  };
  return openClient(process.argv[2], hash, async function (method, target, body) {
    if (target === '/api/plugins/nutrition/view/web') { await viewAnswer; return { body: VIEW }; }
    if (target === '/api/plugins/nutrition/calls') {
      return { body: { results: body.calls.map(function (c) { return { status: 200, body: c.tool === 'nutrition_day' ? dayOf(c.args.day) : ANSWERS[c.tool] }; }) } };
    }
    const one = target.split('/api/plugins/nutrition/call/')[1];
    if (one) return { body: one === 'nutrition_day' ? dayOf(body.day) : ANSWERS[one] };
    if (target.startsWith('/api/days')) return { body: { plugins: [] } };
    return { body: answers[target] };
  });
}

// The day of the day bar and the fibre drawn for it.
function shownDay(client) {
  const picker = withAttr(client.main, 'id', 'day')[0];
  const fibre = block(client.main, 'day').querySelector('p.sum-rest').children.find(function (part) { return part.textContent.startsWith('Fibre'); });
  return picker.value + ' ' + fibre.textContent;
}

const tests = {
  async 'a past day opened by its link shows that day with its fibre and caffeine'() {
    const client = await openDays('#/tab/nutrition?day=2030-01-12');
    assert.equal(shownDay(client), '2030-01-12 Fibre 12 g');
    assert.match(block(client.main, 'day').querySelector('p.sum-rest').textContent, /Caffeine 80 mg/);
  },

  async 'each link shows its own day, whichever day was open before'() {
    const client = await openDays('#/tab/nutrition?day=2030-01-12');
    await client.go('#/tab/nutrition?day=2030-01-10');
    assert.equal(shownDay(client), '2030-01-10 Fibre 10 g');
    await client.go('#/calendar');
    await client.go('#/tab/nutrition?day=2030-01-11');
    assert.equal(shownDay(client), '2030-01-11 Fibre 11 g');
    await client.go('#/tab/nutrition?day=' + TODAY);
    assert.equal(shownDay(client), TODAY + ' Fibre 15 g');
  },

  async 'a page left before its view came does not take the day of the next link'() {
    const view = held();
    const client = await openDays('#/tab/nutrition?day=2030-01-12', view.answer);
    await client.go('#/calendar');
    view.release();
    await client.settle();
    await client.go('#/tab/nutrition?day=2030-01-10');
    assert.equal(shownDay(client), '2030-01-10 Fibre 10 g');
  },

  async 'the arrows and the day picker move on from the day of the link, and a redraw keeps the day they chose'() {
    const client = await openDays('#/tab/nutrition?day=2030-01-12');
    await client.pressIn(client.main, '›');
    assert.equal(shownDay(client), '2030-01-13 Fibre 13 g');
    await client.pressIn(client.main, '‹');
    await client.pressIn(client.main, '‹');
    assert.equal(shownDay(client), '2030-01-11 Fibre 11 g');
    const picker = withAttr(client.main, 'id', 'day')[0];
    picker.value = '2030-01-09';
    picker.dispatch('change');
    await client.settle();
    assert.equal(shownDay(client), '2030-01-09 Fibre 9 g');
    await client.pressIn(client.main, '›');
    assert.equal(shownDay(client), '2030-01-10 Fibre 10 g');
    // The tab's own link names no day: the chosen one stays.
    await client.go('#/tab/nutrition');
    assert.equal(shownDay(client), '2030-01-10 Fibre 10 g');
  },

  async 'the day shows all nine values at once, each with its goal, and says that the caffeine is not complete'() {
    const day = block((await open()).main, 'day');
    assert.equal(day.querySelector('p.sum-main').textContent, '2,400 kcal · protein 80 g');
    assert.equal(day.querySelector('p.sum-goals').textContent, 'Energy: target 1,900–2,200 kcal · Protein: target from 110 g');
    assert.deepEqual(day.querySelector('p.sum-rest').children.map(function (part) {
      return texts(part.children).join('|');
    }), [
      'Fat |37.5| g|target 30–60 g', 'Carbs |98| g',
      'Saturated fat |12| g', 'Saturated fat |4.5| %|target up to 10 %',
      'Free sugar |0| g', 'Free sugar |0| %|target up to 10 %',
      'Fibre |7| g|target from 30 g', 'Caffeine |80| mg|' + NOTE, 'Salt |—',
    ]);
    assert.equal(day.querySelector('button'), null);
  },

  async 'the week has all nine values of each day and an average with a dash for the salt nobody knows'() {
    const week = block((await open()).main, 'week');
    week.querySelector('button.matrix-more').click();
    assert.deepEqual(texts(week.querySelector('thead').querySelectorAll('th')), ['Day', 'Energy kcal', 'Protein g', 'Fat g', 'Carbs g',
      'Saturated fat g', 'Saturated fat % of energy', 'Free sugar g', 'Free sugar % of energy', 'Fibre g', 'Caffeine mg', 'Salt g']);
    const rows = week.querySelector('tbody').querySelectorAll('tr').map(function (tr) { return texts(tr.querySelectorAll('td')); });
    assert.deepEqual(rows, [
      ['2,000', '100', '60', '200', '15', '6.8', '20', '4', '30', '0', '4'],
      ['1,800', '90', '50', '180', '25', '12.5', '45', '10', '20', '≥120', '—'],
      ['2,400', '80', '37.5', '98', '12', '4.5', '0', '0', '7', '≥80', '—'],
    ]);
    const lines = week.querySelector('tfoot').querySelectorAll('tr');
    assert.equal(lines[1].querySelector('th').textContent, 'Average without today');
    assert.deepEqual(texts(lines[1].querySelectorAll('td')), ['1,900', '95', '55', '190', '20', '9.5', '32.5', '6.8', '25', '0', '—']);
    assert.deepEqual(texts(lines[0].querySelectorAll('td')).slice(-2), ['≥0', '—']);
  },

  async 'the line about sums that are not complete stands under the week only while its table shows one'() {
    const week = block((await open()).main, 'week');
    const line = function () { return week.querySelector('p.partial-line'); };
    assert.equal(line().hidden, true);
    week.querySelector('button.matrix-more').click();
    assert.equal(line().hidden, false);
    assert.equal(line().textContent, '≥ ' + PARTIAL);
  },

  async 'a meal opens to all nine values of its own and of each item, the unknown ones a dash'() {
    const [porridge, soup] = block((await open()).main, 'meals').querySelectorAll('details.rec-details');
    const head = ['Energy 400 kcal', 'Protein 12 g', 'Fat 9 g', 'Carbs 60 g'];
    assert.deepEqual(texts(porridge.querySelector('summary').querySelectorAll('span.kv')), head);
    assert.deepEqual(texts(porridge.querySelector('p.rec-rest').querySelectorAll('span.kv')),
      ['Saturated fat 3 g', 'Free sugar 0 g', 'Fibre 6 g', 'Caffeine ≥80 mg', 'Salt —']);
    assert.deepEqual(porridge.querySelectorAll('li.rec-item').map(function (li) { return texts(li.querySelectorAll('span.kv')).slice(4); }), [
      ['Saturated fat 3 g', 'Free sugar 0 g', 'Fibre 6 g', 'Caffeine —', 'Salt —'],
      ['Saturated fat 0 g', 'Free sugar 0 g', 'Fibre 0 g', 'Caffeine 80 mg', 'Salt 0 g'],
    ]);
    // A meal answered without its items still opens to its own values.
    assert.equal(soup.querySelector('ul.rec-items'), null);
    assert.equal(soup.querySelector('p.rec-rest').querySelectorAll('span.kv').length, 5);
  },
};

await runTests('nutrition', tests);
