import assert from 'node:assert/strict';
import { readFileSync } from 'node:fs';
import test from 'node:test';

import i18n from '../i18n.ts';
import { modelsOf, sharedFigures, valueRows } from '../test-support/shared-stats-fixture.mjs';
import { heights } from './stats-charts.tsx';
import { daysTold } from './stats-curves.tsx';
import {
  byLead,
  evenedOf,
  levelOn,
  levelsOf,
  picksOf,
  plansOf,
  readStatsFigures,
  sharesOf,
  speedSort,
  speedsOf,
  statsAgents,
  subscriptionOf,
  valueOn,
  valuesOf,
} from './stats-figures.ts';
import { dollars, duration, percent, points, seconds, times, tokens } from './stats-format.ts';
import { routeFor } from './stats-routes.ts';

const read = (over) => readStatsFigures(sharedFigures(7, over));

test('figures of a period there is not are no figures', () => {
  for (const period of [undefined, null, 0, 14, '7', 1e9])
    assert.equal(readStatsFigures({ ...sharedFigures(), period }), null, String(period));
});

test('figures of another version or kind are no figures', () => {
  assert.equal(readStatsFigures({ ...sharedFigures(), v: 2 }), null);
  assert.equal(readStatsFigures({ ...sharedFigures(), kind: 'other' }), null);
  assert.equal(readStatsFigures(undefined), null);
});

test('figures whose last day is no day cannot be told by day', () => {
  for (const to of [undefined, null, 20_261_224, '', '24.12.2026', '2026-13-01', '2026-02-30', '2026-12-24T10:00'])
    assert.equal(readStatsFigures({ ...sharedFigures(), to }), null, String(to));
});

const plain = (value) => JSON.parse(JSON.stringify(value));

test('what does not fit is left out, and what is not known has no figure', () => {
  const row = { model: 'a', maker: 'openai', share: 40, rank: 1 };
  const figures = read({
    picks: { lead: { rows: [null, 7, { ...row, share: '40' }, { ...row, rank: 0 }, { ...row, extra: 1 }, row] } },
    share: {
      all: {
        rows: [
          { ...row, share: 101 },
          { ...row, move: 'up', gain: null, course: [1, null, 'x'] },
        ],
      },
    },
    speed: { all: [{ model: 'a', kept: null, taskMs: null, taskLimit: 0, tokS: -1 }, { kept: 80 }] },
    sweet: [{ model: 'a' }, { model: 'b', sweet: null, efforts: [{ effort: 'low', kept: 80, limit: null }, {}] }],
    plans: {
      rows: [
        { provider: 'openai', share: 60 },
        { provider: 'a"]', share: 40, tiers: [] },
      ],
    },
    mix: {
      rows: [
        { share: 60, rank: 1 },
        { members: [], share: 40, rank: 2, move: null },
      ],
    },
    value: [{ provider: 'openai', tier: 'plus', usd: 20, factor: null }],
    extensions: [{ id: 'git', on: 90, used: 'x', rank: 1 }],
  });
  const { sweet, plans, mix, value, extensions } = plain(figures);
  assert.deepEqual(plain([...figures.picks]), [['lead', [row]]]);
  assert.deepEqual(plain(figures.share.get('all')), [{ ...row, course: [null, null, null, null, 1, null, null] }]);
  assert.deepEqual(plain(figures.speed.get('all')), [{ model: 'a', maker: '', taskLimit: 0 }]);
  assert.deepEqual(sweet, [
    { model: 'a', maker: '', efforts: [] },
    { model: 'b', maker: '', sweet: null, efforts: [{ effort: 'low', kept: 80 }] },
  ]);
  assert.deepEqual(plans, [{ provider: 'openai', share: 60, tiers: [] }]);
  assert.deepEqual(mix, [{ members: [], share: 40, rank: 2, move: null }]);
  assert.deepEqual([value, extensions], [[], []]);
});

const many = (count, row) => Array.from({ length: count }, (_, index) => row(index));

test('a list holds a hundred rows, and as many as fit', () => {
  const row = (index) => ({ model: `m-${index}`, maker: 'openai', kept: 80, share: 1, rank: (index % 100) + 1 });
  const rows = [...many(50, () => null), ...many(300, row)];
  const ids = many(300, (index) => ({ id: `a-${index}`, on: 1, used: 1, rank: 1 }));
  const tiers = many(300, (index) => ({ tier: `t-${index}`, share: 1 }));
  const efforts = many(300, (index) => ({ effort: `e-${index}`, kept: 80 }));
  const figures = read({
    ...{ picks: { lead: { rows } }, share: { all: { rows } }, speed: { all: rows }, trend: rows },
    languages: many(300, (index) => ({ lang: `l-${index}`, rows })),
    sweet: rows.map((one) => one && { ...one, efforts }),
    plans: { rows: many(300, (index) => ({ provider: `p-${index}`, share: 1, tiers })) },
    mix: { rows: many(300, (index) => ({ members: [`p-${index}`], share: 1, rank: 1 })) },
    ...{ extensions: ids, connectors: { rows: ids } },
    value: many(300, (index) => ({ provider: `p-${index}`, tier: 'x', usd: 20, factor: 9 })),
  });
  const lists = [
    ...[figures.picks.get('lead'), figures.share.get('all'), figures.speed.get('all'), figures.trend],
    ...[figures.languages, figures.languages[0].rows, figures.sweet, figures.sweet[0].efforts],
    ...[figures.plans, figures.plans[0].tiers, figures.mix, figures.extensions, figures.connectors, figures.value],
  ];
  assert.deepEqual(
    lists.map(({ length }) => length),
    lists.map(() => 100)
  );
  assert.equal(figures.trend[99].model, 'm-99');
});

test('a course has the days of the period, the last ones; a single day has none', () => {
  const row = { model: 'a', maker: 'openai', share: 1, rank: 1 };
  const given = (course) => ({
    share: { all: [{ ...row, course }] },
    trend: [{ ...row, kept: course, taskMs: course, tokS: course }],
    value: [{ provider: 'openai', tier: 'plus', usd: 20, factor: 9, course }],
  });
  const courses = (period, course) => {
    const { share, trend, value } = readStatsFigures(sharedFigures(period, given(course)));
    return [share.get('all')[0].course, trend[0].kept, trend[0].taskMs, trend[0].tokS, value[0].course];
  };
  const alike = (course) => Array(5).fill(course);
  const long = many(90, (day) => day);
  assert.deepEqual(courses(7, long), alike(long.slice(-7)));
  assert.deepEqual(courses(30, long), alike(long.slice(-30)));
  assert.deepEqual(courses(7, [4, 5]), alike([null, null, null, null, null, 4, 5]));
  assert.deepEqual(courses(1, [4]), alike(undefined));
});

test('an amount beyond what it can be is not known', () => {
  const facts = ['kept', 'taskTokens', 'taskLimit', 'taskMs', 'tokS', 'ttftMs'];
  const all = (value) => Object.fromEntries(facts.map((fact) => [fact, value]));
  for (const wrong of [1e300, Number.MAX_VALUE, Number.POSITIVE_INFINITY, Number.NaN, 1e11, -1, 1e-300]) {
    const { speed, sweet, value, share, extensions } = read({
      speed: { all: [{ model: 'a', ...all(wrong) }] },
      sweet: [{ model: 'a', efforts: [{ effort: 'low', kept: 80, limit: wrong, ms: wrong, tokens: wrong }] }],
      value: [
        { provider: 'openai', tier: 'plus', usd: wrong, factor: 9 },
        { provider: 'openai', tier: 'pro', usd: 20, factor: wrong },
        { provider: 'xai', tier: 'plus', usd: 20, factor: 9, course: [wrong, 9] },
      ],
      share: {
        all: [
          { model: 'a', share: 1, rank: 1, move: wrong * 1e3, gain: wrong * 1e3 },
          { model: 'b', share: 1, rank: wrong },
        ],
      },
      extensions: [{ id: 'git', on: wrong, used: 1, rank: 1 }],
    });
    assert.deepEqual(plain(speed.get('all')), [{ model: 'a', maker: '' }], `${wrong}`);
    assert.deepEqual(plain(sweet[0].efforts), [{ effort: 'low', kept: 80 }], `${wrong}`);
    assert.deepEqual(
      value.map(({ provider, course }) => [provider, course.at(-2)]),
      [['xai', null]],
      `${wrong}`
    );
    assert.equal(share.get('all').length, 1, `${wrong}`);
    if (Math.abs(wrong) > 1e-9)
      assert.deepEqual([share.get('all')[0].move, share.get('all')[0].gain], [undefined, undefined]);
    assert.deepEqual(extensions, [], `${wrong}`);
  }
});

test('what the server can publish at its ends is known', () => {
  const row = { taskTokens: 50_000_000, taskLimit: 4000, taskMs: 86_400_000, tokS: 20_000, ttftMs: 600_000, kept: 100 };
  const { speed, value } = read({
    speed: { all: [{ model: 'a', maker: 'xai', ...row }] },
    value: [{ provider: 'meta', tier: 'power', usd: 1, factor: 435_000 }],
  });
  assert.deepEqual(plain(speed.get('all')), [{ model: 'a', maker: 'xai', ...row }]);
  assert.equal(value[0].factor, 435_000);
});

test('a combination is of four at most; more are told as one', () => {
  const members = ['a', 'b', 'c', 'd', 'e'];
  const { mix } = read({
    mix: [
      { members, share: 1, rank: 1 },
      { members: members.slice(1), share: 1, rank: 2 },
    ],
  });
  assert.deepEqual(
    mix.map((row) => row.members),
    [members.slice(1)]
  );
});

test('no name in the figures or of an agent is one an object has', () => {
  const row = { model: 'a', maker: 'openai', share: 1, rank: 1 };
  const own = JSON.parse(`{"__proto__": [${JSON.stringify(row)}], "worker": [${JSON.stringify(row)}]}`);
  const figures = read({ picks: own, share: own, speed: own });
  for (const name of ['constructor', 'toString', 'hasOwnProperty']) {
    assert.deepEqual(picksOf(figures, name), []);
    assert.deepEqual(speedsOf(figures, name, { key: 'kept', turned: false }), []);
  }
  assert.deepEqual([sharesOf(figures), byLead(figures)({ model: 'a' }, { model: 'b' })], [[], 0]);
  assert.equal(picksOf(figures, 'worker').length, 1);
});

test('parts fill their height however many and small they are, and none is without', () => {
  for (const [parts, total, least] of [
    [[5, 0, 0, 0, 0, 0, 0, 0, 0], 28, 4],
    [[99.2, ...many(8, () => 0.1)], 28, 4],
    [[0, 0, 0.1, 0, 0, 0, 0, 0, 0, 0], 28, 4],
    [many(100, (index) => (index ? 0 : 100)), 28, 4],
    [many(50, () => 0), 28, 4],
    [many(3, () => 0.1), 66, 22],
    [[60, 30, 10], 694, 28],
    [[], 28, 4],
  ]) {
    const all = heights(parts, total, least);
    const low = Math.min(least, total / parts.length);
    assert.equal(all.length, parts.length);
    assert.ok(
      all.every((one) => one >= low - 1e-9),
      `${parts}: ${all}`
    );
    if (parts.length) assert.ok(Math.abs(all.reduce((sum, one) => sum + one, 0) - total) < 1e-6, `${parts}: ${all}`);
  }
  assert.deepEqual(heights([50, 50, 0], 100, 20), [40, 40, 20]);
});

test('a figure that is null stands below, whichever way round', () => {
  const figures = read({
    speed: {
      all: [
        { model: 'a', taskMs: null },
        { model: 'b', taskMs: 5 },
      ],
    },
  });
  for (const turned of [false, true])
    assert.deepEqual(
      speedsOf(figures, 'all', { key: 'taskMs', turned }).map(({ model }) => model),
      ['b', 'a']
    );
});

test('nothing in all is shared out as nothing', () => {
  const row = { maker: 'openai', share: 0, rank: 1 };
  const figures = read({
    share: { all: { rows: [{ ...row, model: 'a', course: [0, 0] }] } },
    plans: { rows: [{ provider: 'openai', share: 0, tiers: [{ tier: 'plus', share: 0 }] }] },
  });
  const [{ share, course }] = sharesOf(figures, () => true);
  assert.deepEqual([share, course.slice(-2)], [0, [0, 0]]);
  assert.deepEqual(plansOf(figures), [{ provider: 'openai', share: 0, plans: [{ tier: 'plus', share: 0 }] }]);
});

test('a part the server left out is an empty list', () => {
  const { value, trend, languages, picks } = readStatsFigures({
    ...{ v: 1, kind: 'mixdog-stats', period: 7, to: '2026-12-24' },
  });
  assert.deepEqual([value, trend, languages, picks], [[], [], [], new Map()]);
});

test('a limit that changed is a step; a day that is off is none', () => {
  assert.deepEqual(levelsOf([45, 44, 45, 45, 39, 39, 38, 39]), [
    { ago: 7, factor: 45 },
    { ago: 3, factor: 39 },
  ]);
  assert.equal(levelsOf([45, 45, 44, 52, 45, 45, 45]).length, 1);
});

/** The levels as they are defined, each stretch looked at anew. */
function levelsByDefinition(course) {
  const middle = (values) => [...values].sort((a, b) => a - b)[values.length >> 1] ?? 0;
  const days = course.flatMap((value, at) => (value === null ? [] : [{ value, at }]));
  const values = days.map(({ value }) => value);
  const price = middle(values) * 0.12;
  const least = [0];
  const from = [0];
  for (let end = 1; end <= values.length; end++) {
    least[end] = Infinity;
    for (let start = 0; start < end; start++) {
      if (start && end - start < 2) continue;
      const part = values.slice(start, end);
      const level = middle(part);
      const cost = least[start] + price + part.reduce((sum, value) => sum + Math.abs(value - level), 0);
      if (cost < least[end]) [least[end], from[end]] = [cost, start];
    }
  }
  const levels = [];
  for (let end = values.length; end > 0; end = from[end]) {
    const start = from[end];
    levels.unshift({ ago: course.length - 1 - days[start].at, factor: middle(values.slice(start, end)) });
  }
  return levels.filter(({ factor }, index) => !index || factor !== levels[index - 1].factor);
}

test('the levels of any course are the cheapest there are', () => {
  let seed = 7;
  const next = (below) => {
    seed = (seed * 48_271) % 2_147_483_647;
    return seed % below;
  };
  for (let round = 0; round < 300; round++) {
    const course = Array.from({ length: next(31) }, (_, day) =>
      next(9) ? 20 + (day > 12 ? next(30) : 0) + next(4) : null
    );
    assert.deepEqual(levelsOf(course), levelsByDefinition(course), JSON.stringify(course));
  }
});

test('a line runs from its first known day to its last, and over a single missing one', () => {
  const line = evenedOf([null, null, 40, 40, null, 40, 40, null]);
  assert.deepEqual(
    line.map(({ ago }) => ago),
    [5, 4, 3, 2, 1]
  );
  assert.ok(line.every(({ value }) => value === 40));
  assert.equal(valueOn(line, 6), null);
  assert.equal(valueOn(line, 0), null);
  assert.equal(valueOn(line, 3), 40);
  assert.deepEqual(evenedOf([null, null]), []);
});

test('the value of a plan is what its limit gives now, on a day what it gave then', () => {
  const [row] = valueRows(1);
  const [{ plans }] = valuesOf(read({ value: [{ ...row, factor: 44, course: [45, 45, 45, 45, 39, 39, 39] }] }));
  assert.equal(plans[0].factor, 39);
  assert.equal(levelOn(plans[0], 2), 39);
  assert.equal(levelOn(plans[0], 3), 45);
});

test('providers without a figure are left out, plans stand best first', () => {
  const values = valuesOf(read({ value: valueRows(8).filter(({ provider }) => provider !== 'anthropic') }));
  assert.equal(values.length, 7);
  for (const { plans } of values) {
    const factors = plans.map(({ factor }) => factor);
    assert.deepEqual(
      factors,
      [...factors].sort((a, b) => b - a)
    );
  }
});

test('plans add up to their provider and providers to 100, however many there are', () => {
  for (const count of [1, 2, 3, 6]) {
    const groups = plansOf(read({ plans: { rows: sharedFigures().plans.rows.slice(0, count) } }));
    const tenths = groups.map(({ share }) => Math.round(share * 10));
    assert.equal(
      tenths.reduce((all, one) => all + one, 0),
      1000
    );
    groups.forEach(({ plans }, index) => {
      assert.equal(
        plans.reduce((all, { share }) => all + Math.round(share * 10), 0),
        tenths[index]
      );
    });
  }
});

test('a provider whose plans are held back keeps its share', () => {
  const [group] = plansOf(read({ plans: { rows: [{ provider: 'openai', share: 100, tiers: [] }] } }));
  assert.deepEqual(group, { provider: 'openai', share: 100, plans: [{ tier: '', share: 100 }] });
});

test('chosen models are ranked and shared out among themselves', () => {
  const rows = sharesOf(read(), ({ maker }) => maker !== 'openai');
  assert.deepEqual(
    rows.map(({ rank }) => rank),
    [1, 2]
  );
  assert.equal(Math.round(rows[0].share + rows[1].share), 100);
});

test('what was not measured stands below, whichever way round', () => {
  const figures = read({
    speed: { all: [{ model: 'a', taskLimit: 3 }, { model: 'b' }, { model: 'c', taskLimit: 1 }] },
  });
  const order = (turned) => speedsOf(figures, 'all', { key: 'taskLimit', turned }).map(({ model }) => model);
  assert.deepEqual(order(false), ['c', 'a', 'b']);
  assert.deepEqual(order(true), ['a', 'c', 'b']);
  assert.deepEqual(speedSort(figures.speed.get('all'), { key: 'kept', turned: true }), {
    key: 'taskLimit',
    turned: false,
  });
});

test('the agents are those of this app, in the order of its Workflows page', () => {
  const live = [
    ...['maintainer', 'explore', 'worker', 'security'].map((id) => ({ id, label: `The ${id}` })),
    ...[
      { id: 'mine', label: 'Mine', custom: true },
      { id: 'ann', label: 'Ann', contact: true },
    ],
  ].map((agent) => ({ custom: false, contact: false, ...agent }));
  assert.deepEqual(
    statsAgents(live, read()).map(({ name }) => name),
    ['Lead', 'Web Search', 'The explore', 'The maintainer', 'The worker', 'The security']
  );
  assert.deepEqual(
    statsAgents([], read({ picks: { lead: [], 'heavy-worker': [], explore: [] } })).map(({ name }) => name),
    ['Lead', 'Web Search', 'Explore', 'Heavy Worker']
  );
});

test('a subscription has the name and the mark this app has for its provider', () => {
  const told = ['openai', 'xai', 'meta', 'command-code', 'new-one'].map((id) => subscriptionOf(id));
  assert.deepEqual(
    told.map(({ name }) => name),
    ['OpenAI', 'Grok', 'Muse', 'Command Code', 'New One']
  );
  assert.deepEqual(
    told.map(({ icon }) => icon),
    ['openai-oauth', 'grok-oauth', 'muse-code-oauth', 'command-code-oauth', '']
  );
});

test('figures are written in the language of the app', async () => {
  const said = () => [
    ...[percent(12.34), percent(100), percent(0), percent(0.04), points(-2.4), points(3)],
    ...[tokens(213_000), seconds(2400), duration(400_000), duration(400), dollars(1280), times(9.5)],
  ];
  assert.deepEqual(said(), [
    ...['12.3%', '100%', '0%', '0.04%', '−2.4 pts', '+3.0 pts'],
    ...['213K', '2.4s', '6m 40s', '0.4s', '$1,280', '9.5×'],
  ]);
  for (const [language, expected] of [
    [
      'ko',
      ['12.3%', '100%', '0%', '0.04%', '−2.4%p', '+3.0%p', '213K', '2.4초', '6분 40초', '0.4초', '$1,280', '9.5배'],
    ],
    [
      'de',
      [
        '12,3%',
        '100%',
        '0%',
        '0,04%',
        '−2,4 Pkt.',
        '+3,0 Pkt.',
        '213K',
        '2,4 s',
        '6 Min. 40 Sek.',
        '0,4 Sek.',
        '1.280 $',
        '9,5×',
      ],
    ],
  ]) {
    const words = JSON.parse(readFileSync(new URL(`../locales/${language}.json`, import.meta.url), 'utf8'));
    i18n.addResourceBundle(language, 'translation', words);
    await i18n.changeLanguage(language);
    try {
      assert.deepEqual(
        said().map((one) => one.replace(/[\u00a0\u202f]/g, ' ')),
        expected
      );
    } finally {
      await i18n.changeLanguage('en');
    }
  }
});

test('the days under a chart never run into one another', () => {
  for (const wide of [188, 308, 422, 460, 496])
    for (const last of [0, 7])
      for (let long = 1; long <= 29; long++) {
        const span = last + long;
        const told = daysTold(span, last, wide).sort((a, b) => a - b);
        for (let index = 1; index < told.length; index++) {
          const apart = ((told[index] - told[index - 1]) * wide) / span;
          assert.ok(apart >= (told[index] === span ? 80 : 60), `${wide} px, ${span} days, ${last}: ${told}`);
        }
      }
});

test('a recommendation is offered through what is connected only', () => {
  const opus = { model: 'claude-opus-5-6', effort: 'high' };
  const astra = { model: 'gpt-6.3-astra', effort: 'high' };
  const by = (connected, wanted, current) => routeFor(wanted, modelsOf(connected), current);
  assert.deepEqual(by(['anthropic'], opus), { provider: 'anthropic-oauth', ...opus });
  assert.equal(by(['anthropic'], astra), null);
  assert.deepEqual(by(['openai'], astra), { provider: 'openai-oauth', ...astra });
  assert.equal(by(['openai'], opus), null);
  assert.deepEqual(by(['antigravity'], opus), { provider: 'antigravity-oauth', ...opus });
  assert.equal(by([], opus), null);
  assert.equal(by(['anthropic', 'antigravity'], opus, { provider: 'antigravity-oauth' }).provider, 'antigravity-oauth');
  assert.deepEqual(by(['anthropic'], { ...opus, effort: 'max' }), { provider: 'anthropic-oauth', model: opus.model });
});
