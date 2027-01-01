import assert from 'node:assert/strict';
import test from 'node:test';

import { figuresOfDay, sharedFigures } from '../test-support/shared-stats-fixture.mjs';
import {
  modelLines,
  partedNames,
  planCurve,
  plansOf,
  readStatsFigures,
  risingOf,
  sharesOf,
  speedsOf,
  valuesOf,
} from './stats-figures.ts';
import { byPercent, people, points, sharePercent } from './stats-format.ts';

const read = (over) => readStatsFigures(sharedFigures(7, over), 7);

test('figures of other days than the ones that were asked for are no figures', () => {
  for (const period of [undefined, null, 0, 1, 14, 30, '7', 1e9])
    assert.equal(readStatsFigures({ ...sharedFigures(), period }, 7), null, String(period));
  assert.equal(readStatsFigures(figuresOfDay('2026-12-21'), '2026-12-21').to, '2026-12-21');
  assert.equal(readStatsFigures(figuresOfDay('2026-12-21'), '2026-12-22'), null);
});

test('figures of another version or kind are no figures', () => {
  assert.equal(readStatsFigures({ ...sharedFigures(), v: 2 }, 7), null);
  assert.equal(readStatsFigures({ ...sharedFigures(), kind: 'other' }, 7), null);
  assert.equal(readStatsFigures(undefined, 7), null);
});

test('figures whose last day is no day cannot be told by day', () => {
  for (const to of [undefined, null, 20_261_224, '', '24.12.2026', '2026-13-01', '2026-02-30', '2026-12-24T10:00'])
    assert.equal(readStatsFigures({ ...sharedFigures(), to }, 7), null, String(to));
});

const plain = (value) => JSON.parse(JSON.stringify(value));

test('what does not fit is left out, and what is not known has no figure', () => {
  const row = { model: 'a', maker: 'openai', share: 40, rank: 1 };
  const figures = read({
    share: {
      lead: { rows: [null, 7, { ...row, share: '40' }, { ...row, rank: 0 }, { ...row, extra: 1 }, row] },
      all: {
        rows: [
          { ...row, share: 101 },
          { ...row, move: 'up', course: [1, null, 'x'] },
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
    value: [
      { provider: 'openai', tier: 'plus', usd: 20, worth: 400, factor: null },
      { provider: 'openai', tier: 'pro', usd: 20, factor: 20 },
    ],
    extensions: [{ id: 'git', on: 90, used: 'x', rank: 1 }],
  });
  const { sweet, plans, mix, value, extensions } = plain(figures);
  assert.deepEqual(plain(figures.share.get('lead')), [row]);
  assert.deepEqual(plain(figures.share.get('all')), [{ ...row, course: [null, null, null, null, 1, null, null] }]);
  assert.deepEqual(plain(figures.speed.get('all')), [{ model: 'a', maker: '', taskLimit: 0, efforts: [] }]);
  assert.deepEqual(sweet, [
    { model: 'a', maker: '', efforts: [] },
    { model: 'b', maker: '', efforts: [{ effort: 'low', kept: 80 }] },
  ]);
  assert.deepEqual(plans, [{ provider: 'openai', share: 60, tiers: [] }]);
  assert.deepEqual(mix, [{ members: [], share: 40, rank: 2, move: null }]);
  assert.deepEqual([value, extensions], [[], []]);
});

test('a provider has its plans, and only its own share where those of its plans are not known', () => {
  const tiers = [
    { tier: 'pro', share: 25 },
    { tier: 'ultra', share: 75 },
  ];
  const rows = [
    { provider: 'anthropic', share: 60, tiers },
    { provider: 'openai', share: 40, tiers: [] },
  ];
  assert.deepEqual(
    plansOf(read({ plans: { rows } })).map(({ share, plans }) => [share, plans.map((row) => [row.tier, row.share])]),
    [
      [
        60,
        [
          ['ultra', 45],
          ['pro', 15],
        ],
      ],
      [40, []],
    ]
  );
});

test('an amount beyond what it can be is not known', () => {
  const facts = ['kept', 'taskTokens', 'taskLimit', 'taskMs', 'tokS'];
  const all = (value) => Object.fromEntries(facts.map((fact) => [fact, value]));
  for (const wrong of [1e300, Number.MAX_VALUE, Number.POSITIVE_INFINITY, Number.NaN, 1e11, -1, 1e-300]) {
    const { speed, sweet, value, share, extensions } = read({
      speed: { all: [{ model: 'a', ...all(wrong) }] },
      sweet: [{ model: 'a', efforts: [{ effort: 'low', kept: 80, limit: wrong, ms: wrong, tokens: wrong }] }],
      value: [
        { provider: 'openai', tier: 'plus', usd: wrong, worth: 180, factor: 9 },
        { provider: 'openai', tier: 'pro', usd: 20, worth: 180, factor: wrong },
        { provider: 'openai', tier: 'max', usd: 20, worth: wrong, factor: 9 },
        { provider: 'xai', tier: 'plus', usd: 20, worth: 180, factor: 9, course: [wrong, 9] },
      ],
      share: {
        all: [
          { model: 'a', share: 1, rank: 1, move: wrong * 1e3 },
          { model: 'b', share: 1, rank: wrong },
        ],
      },
      extensions: [{ id: 'git', on: wrong, used: 1, rank: 1 }],
    });
    assert.deepEqual(plain(speed.get('all')), [{ model: 'a', maker: '', efforts: [] }], `${wrong}`);
    assert.deepEqual(plain(sweet[0].efforts), [{ effort: 'low', kept: 80 }], `${wrong}`);
    assert.deepEqual(
      value.map(({ provider, course }) => [provider, course.at(-2)]),
      [['xai', null]],
      `${wrong}`
    );
    assert.equal(share.get('all').length, 1, `${wrong}`);
    if (Math.abs(wrong) > 1e-9) assert.equal(share.get('all')[0].move, undefined);
    assert.deepEqual(extensions, [], `${wrong}`);
  }
});

test('models are ranked in one list with each of their efforts, and a row without the figure has no place', () => {
  // What is told of a model altogether is no row where it has efforts.
  const row = (model, maker, kept, ...efforts) => ({ model, maker, effort: 'high', kept, efforts });
  const all = [
    row('a', 'openai', 99, { effort: 'low', kept: 70 }, { effort: 'high', kept: 90 }),
    row('b', 'xai', 85),
    row('c', 'openai', 99, { effort: 'low', taskMs: 95 }),
  ];
  const told = (turned, filter) =>
    speedsOf(read({ speed: { all } }), 'all', { key: 'kept', turned }, filter).map(({ model, effort, rank }) =>
      [model, effort, rank].join(' ')
    );
  assert.deepEqual(told(false), ['a high 1', 'b  2', 'a low 3', 'c low ']);
  assert.equal(told(true)[0], 'a low 3', 'a place is the same whichever way the column is turned');
  assert.deepEqual(
    told(false, ({ maker }) => maker === 'openai'),
    ['a high 1', 'a low 2', 'c low ']
  );
});

test('a curve begins with the first two days in a row, and has the figure and the place that model performance has', () => {
  const efforts = [
    ['low', 70, [null, 98, null, 60, 61, 62, null]],
    ['high', 90, [null, null, null, null, null, 99, 98]],
    ['max', 95, [null, null, null, null, null, null, 97]],
    ['none', 50, undefined],
  ];
  const figures = read({
    speed: { all: [{ model: 'a', kept: 80, efforts: efforts.map(([effort, kept]) => ({ effort, kept })) }] },
    trend: [
      {
        model: 'a',
        kept: [91, null, 80, 81, null, 82, 83],
        efforts: efforts.map(([effort, , kept]) => ({ effort, kept })),
      },
    ],
  });
  const linesOf = (from) =>
    modelLines(from, 'kept').map(({ model, lines }) => [
      model,
      ...lines.map(({ effort, value, rank, days }) => [effort, value, rank, days.map(({ ago }) => ago)]),
    ]);
  assert.deepEqual(linesOf(figures), [
    ['a', ['max', 95, 1, []], ['high', 90, 2, [1, 0]], ['low', 70, 3, [3, 2, 1]], ['none', 50, 4, []]],
  ]);
  const speed = { all: ['b', 'a'].map((model, at) => ({ model, kept: 80 + at })) };
  const trend = [{ model: 'a', kept: [91, null, 80, 81, null, 82, 83] }];
  assert.deepEqual(linesOf(read({ speed, trend })), [
    ['a', [undefined, 81, 1, [4, 3, 1, 0]]],
    ['b', [undefined, 80, 2, []]],
  ]);
});

test('a filter leaves models out and changes nothing that is told of the others but their place', () => {
  const row = (model, maker, share, rank, course) => ({ model, maker, share, rank, move: 1, course });
  const course = [6, 1, 0, null, 3, 4, 5];
  const all = [row('a', 'xai', 75, 1, course), row('b', 'openai', 20, 2, course), row('c', 'openai', 5, 3, course)];
  const figures = read({ share: { all } });
  const of = (rows) => rows.map(({ model, share, rank, move, course }) => [model, share, rank, move, course]);
  assert.deepEqual(of(sharesOf(figures, ({ maker }) => maker === 'openai')), [
    ['b', 20, 1, 1, course],
    ['c', 5, 2, 1, course],
  ]);
});

test('the model that rose the most is told from the first to the last day that has shares', () => {
  const risen = (...courses) => {
    const all = courses.map((course, at) => ({ model: `m-${at}`, share: 30, rank: at + 1, course }));
    return risingOf(read({ share: { all } }));
  };
  const none = [null, null];
  assert.deepEqual(
    risen(
      [...none, 60, 90, 52.1, null, null],
      [...none, null, 5, 13.4, null, null],
      [...none, 40, 5, 34.5, null, null]
    ),
    { model: 'm-1', rise: 13.4 }
  );
  assert.equal(risen([...none, 60, 90, 60, null, null]), null);
  assert.equal(risen(undefined), undefined);
});

test('what was used is no 0%, and no difference is told where there is none', () => {
  assert.deepEqual([0, 0.4, 3, 99.96, 100].map(sharePercent), ['<0.1%', '0.4%', '3.0%', '100%', '100%']);
  assert.deepEqual([0, 1, 41].map(people), ['<1%', '1%', '41%']);
  assert.deepEqual(
    [byPercent(5, 0), byPercent(1001, 1000), byPercent(999, 1000), byPercent(3, 2)],
    ['', '', '', '+50%']
  );
  assert.deepEqual([points(0), points(88 - 91), points(33.8)], ['', '−3 pts', '+33.8 pts']);
});

test('a plan has the published figure of each day, and a change where its new level is reached', () => {
  const planOf = (...course) => {
    const value = [{ provider: 'openai', tier: 'plus', usd: 20, worth: 1200, factor: 60, course }];
    const [{ plans }] = valuesOf(readStatsFigures(sharedFigures(30, { value }), 30));
    assert.equal(plans[0].factor, 60, 'its own figure is the published one, whatever the days say');
    return planCurve(plans[0]);
  };
  const level = [54, 55, 40, 52, 59, 54, 44, 51, 50, 45];
  const changed = planOf(...level, 69, 88, null, 129, 130, 129, 133);
  assert.deepEqual(
    changed.days.map(({ value }) => value),
    [...level, 69, 88, 129, 130, 129, 133]
  );
  assert.deepEqual(
    changed.days.slice(-5).map(({ ago }) => ago),
    [5, 3, 2, 1, 0]
  );
  assert.deepEqual([changed.was, changed.changes], [52, [{ ago: 3, factor: 129 }]]);
  for (const odd of [
    [129, ...level],
    [...level, 129, ...level],
    [...level, 129],
  ])
    assert.deepEqual(planOf(...odd).changes, [], `${odd}`);
});

test('a name is parted from its family, but not where two would then be called the same', () => {
  const parted = (...models) => partedNames(models).map(({ family, own }) => [family, own]);
  assert.deepEqual(parted('claude-opus-5-6', 'gpt-6.3-astra', 'gemini-4-neon', 'gemini-2.5-pro', 'glm-5.4'), [
    ['Claude ', 'Opus 5.6'],
    ['GPT-6.3 ', 'Astra'],
    ['Gemini 4 ', 'Neon'],
    ['Gemini 2.5 ', 'Pro'],
    ['', 'GLM-5.4'],
  ]);
  assert.deepEqual(parted('gemini-2.5-pro', 'gemini-4-pro', 'gemini-4-neon'), [
    ['', 'Gemini 2.5 Pro'],
    ['', 'Gemini 4 Pro'],
    ['Gemini 4 ', 'Neon'],
  ]);
});

test('no name in the figures or of an agent is one an object has', () => {
  const row = { model: 'a', maker: 'openai', share: 1, rank: 1 };
  const own = JSON.parse(`{"__proto__": [${JSON.stringify(row)}], "worker": [${JSON.stringify(row)}]}`);
  const figures = read({ share: own, speed: own });
  for (const name of ['constructor', 'toString', 'hasOwnProperty']) {
    assert.deepEqual(sharesOf(figures, undefined, name), []);
    assert.deepEqual(speedsOf(figures, name, { key: 'kept', turned: false }), []);
  }
  assert.equal(sharesOf(figures, undefined, 'worker').length, 1);
});
