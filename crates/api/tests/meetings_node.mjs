// The day's meetings and the agents' proposals on Today under Node: the dashboard's own files on the stand-in DOM of
// `dom.mjs` with synthetic answers of `GET /api/days/<day>/meetings` and `GET /api/home`.
// usage: node meetings_node.mjs <dir of the client's files>; exit 0 when every check holds.
import assert from 'node:assert/strict';

import { held, openClient, refusal, runTests, shell } from './dom.mjs';

const TODAY = '2030-01-15';
const MEETINGS = '/api/days/' + TODAY + '/meetings';
const HOME = { today: TODAY, waiting: [], prompt_proposals: [], goals: [{ id: 1, gist: 'The permit is issued', due: TODAY }] };
const meeting = function (start, end, more) {
  return Object.assign({ title: 'Review', all_day: false, start, end, starts_before: false, ends_after: false }, more);
};
const allDay = function (title, more) { return Object.assign({ title, all_day: true, starts_before: false, ends_after: false }, more); };
const connected = function (meetings, more) { return { body: { date: TODAY, state: 'connected', meetings, more: Boolean(more) } }; };
const FAILED = { body: { date: TODAY, state: 'failed', reason: 'the calendar did not answer in time' } };

// Today with `answer()` as the meetings' answer and `home` as the rest of the page's data.
async function open(answer, home) {
  const answers = Object.assign({ '/api/home': Object.assign({}, HOME, home) }, shell(TODAY));
  const client = await openClient(process.argv[2], '#/', function (method, target) {
    if (target === MEETINGS) return answer();
    return { body: answers[target] || { plugins: [], aims: [] } };
  });
  client.box = function () { return client.main.querySelector('section.blk-meetings'); };
  client.said = function () { return client.box().querySelectorAll('p').map(function (p) { return p.textContent; }); };
  client.items = function () { return client.box().querySelectorAll('li.meeting').map(function (li) { return li.children.map(function (c) { return c.textContent; }); }); };
  client.asked = function () { return client.requests.filter(function (r) { return r[1] === MEETINGS; }).length; };
  client.waiting = function () { return client.main.querySelector('div.waiting-box'); };
  client.sub = function () { return client.main.querySelector('p.today-sub').textContent; };
  return client;
}

const answering = function (answer) { return function () { return answer; }; };

const tests = {
  async 'the page is drawn while the meetings are out, and opening it again asks nothing more'() {
    const wait = held();
    const c = await open(function () { return wait.answer; });
    const drawn = function () {
      assert.deepEqual(c.said(), ['Loading…']);
      assert.equal(c.main.querySelectorAll('li.today-goal').length, 1);
      assert.equal(c.waiting().textContent, 'No questions: everything is answered.');
      assert.ok(c.main.querySelector('div.today-week-box').querySelector('table'));
    };
    drawn();
    await c.go('#/goals');
    await c.go('#/');
    drawn();
    assert.equal(c.asked(), 1);
    wait.release(connected([meeting(TODAY + ' 09:00', TODAY + ' 10:00')]));
    await c.settle();
    assert.deepEqual(c.items(), [['09:00–10:00', 'Review']]);
    await c.go('#/');
    assert.equal(c.asked(), 2);
  },

  async 'a calendar that is not connected links to the connectors, a day without meetings does not'() {
    const off = await open(answering({ body: { date: TODAY, state: 'not_connected' } }));
    assert.deepEqual(off.said(), ['No calendar is connected. Connect a calendar']);
    assert.equal(off.box().querySelector('a').getAttribute('href'), '#/settings/connectors');
    const free = await open(answering(connected([])));
    assert.deepEqual(free.said(), ['No meetings today.']);
    assert.equal(free.box().querySelector('a'), null);
  },

  async 'a failed calendar says why and is asked again by "Try again"'() {
    let answer = FAILED;
    const c = await open(function () { return answer; });
    assert.deepEqual(c.said(), ['The meetings did not load: the calendar did not answer in time']);
    await c.pressIn(c.box(), 'Try again');
    assert.deepEqual(c.said(), ['The meetings did not load: the calendar did not answer in time']);
    const wait = held();
    answer = wait.answer;
    await c.pressIn(c.box(), 'Try again');
    assert.deepEqual([c.said(), c.box().querySelector('button')], [['Loading…'], null]);
    wait.release(connected([]));
    await c.settle();
    assert.deepEqual([c.said(), c.asked()], [['No meetings today.'], 3]);
  },

  async 'a refusal, a lost connection and an odd answer are failures, never "no meetings"'() {
    const cases = [
      [answering(refusal(404, 'not_configured', 'the engine is not configured')), 'the engine is not configured'],
      [answering(refusal(503, 'unavailable', 'the engine does not answer')), 'the engine does not answer'],
      [answering(refusal(502, 'internal', 'the engine\'s answer is not C6')), 'the engine\'s answer is not C6'],
      [function () { return Promise.reject(new Error('connection lost')); }, 'connection lost'],
      [answering({ body: null }), 'the server\'s answer is not the day\'s meetings'],
      [answering({ body: { date: TODAY, state: 'connected' } }), 'the server\'s answer is not the day\'s meetings'],
    ];
    for (const [answer, why] of cases) {
      const c = await open(answer);
      assert.deepEqual(c.said(), ['The meetings did not load: ' + why]);
      assert.equal(c.box().querySelector('button').textContent, 'Try again');
      assert.equal(c.main.querySelectorAll('li.today-goal').length, 1, 'the goals stay');
    }
  },

  async 'all-day meetings say so, and a time of another day comes with its date'() {
    const c = await open(answering(connected([
      allDay('Holiday'),
      allDay('Fair', { starts_before: true, ends_after: true }),
      allDay('Last day', { starts_before: true }),
      allDay('First day', { ends_after: true }),
      meeting('2030-01-14 22:00', TODAY + ' 06:00', { title: 'Night shift', starts_before: true, place: 'Dock 4' }),
      meeting('2030-01-13 12:00', '2030-01-17 12:00', { title: 'Trip', starts_before: true, ends_after: true }),
      meeting(TODAY + ' 09:00', TODAY + ' 09:15', { title: 'Stand-up' }),
      meeting(TODAY + ' 17:00', TODAY + ' 17:15', { title: 'Stand-up' }),
      meeting(TODAY + ' 21:00', '2030-01-16 00:00', { title: undefined }),
      meeting(TODAY + ' 23:00', '2030-01-16 01:00', { title: 'Release', ends_after: true }),
    ])));
    assert.deepEqual(c.items(), [
      ['all day', 'Holiday'],
      ['all day, began earlier, goes on tomorrow', 'Fair'],
      ['all day, began earlier', 'Last day'],
      ['all day, goes on tomorrow', 'First day'],
      ['Mon, Jan 14, 22:00 – 06:00', 'Night shift', 'Dock 4'],
      ['Sun, Jan 13, 12:00 – Thu, Jan 17, 12:00', 'Trip'],
      ['09:00–09:15', 'Stand-up'],
      ['17:00–17:15', 'Stand-up'],
      ['21:00–00:00', 'No title'],
      ['23:00 – Wed, Jan 16, 01:00', 'Release'],
    ]);
  },

  async 'a cut list says so, and is never "no meetings"'() {
    const MORE = 'Not all are here: the calendar has more meetings today.';
    const c = await open(answering(connected([allDay('Holiday')], true)));
    assert.deepEqual([c.items().length, c.said().slice(-1)], [1, [MORE]]);
    const none = await open(answering(connected([], true)));
    assert.deepEqual(none.said(), [MORE]);
  },

  async 'a title and a place are whole and text, never markup or a link'() {
    const title = '<img src=x onerror=alert(1)>' + 'x'.repeat(172);
    const c = await open(answering(connected([meeting(TODAY + ' 09:00', TODAY + ' 10:00', { title, place: 'https://example.invalid/room' })])));
    assert.deepEqual(c.items(), [['09:00–10:00', title, 'https://example.invalid/room']]);
    assert.deepEqual(['img', 'a'].map(function (tag) { return c.box().querySelector(tag); }), [null, null]);
  },

  async 'refused proposals are said, and nothing claims that no question waits'() {
    const refused = { prompt_proposals: null, prompt_proposals_refusal: { code: 'unavailable', message: 'the engine does not answer' } };
    const why = 'Could not read the agents\' proposals: the engine does not answer';
    const c = await open(answering(connected([])), refused);
    assert.equal(c.waiting().textContent, why);
    assert.equal(c.sub(), '1 thing due today or tomorrow');
    const asked = await open(answering(connected([])), Object.assign({ waiting: [{ plugin: 'nutrition', id: 1, question: 'One piece?', options: ['yes'] }] }, refused));
    assert.equal(asked.waiting().querySelectorAll('li.q').length, 1);
    assert.equal(asked.waiting().querySelector('p.notice-warn').textContent, why);
    assert.equal(asked.sub(), '1 thing due today or tomorrow · 1 question waits for you');
  },
};

await runTests('meetings', tests);
