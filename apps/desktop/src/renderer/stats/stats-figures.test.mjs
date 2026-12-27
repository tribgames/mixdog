import assert from 'node:assert/strict';
import test from 'node:test';

import { sharedFigures } from '../test-support/shared-stats-fixture.mjs';
import { byLead, picksOf, readStatsFigures, sharesOf, speedsOf, valuesOf } from './stats-figures.ts';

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
    share: {
      lead: { rows: [null, 7, { ...row, share: '40' }, { ...row, rank: 0 }, { ...row, extra: 1 }, row] },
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
  assert.deepEqual(plain(figures.share.get('lead')), [row]);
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

test('an amount beyond what it can be is not known', () => {
  const facts = ['kept', 'taskTokens', 'taskLimit', 'taskMs', 'tokS'];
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

test('a plan has the published figure of each day, and a change where its new level is reached', () => {
  const planOf = (...course) => {
    const value = [{ provider: 'openai', tier: 'plus', usd: 20, factor: 60, course }];
    const [{ plans }] = valuesOf(readStatsFigures(sharedFigures(30, { value })));
    const [{ was, factor, changes, days }] = plain(plans);
    return { was, factor, changes, days };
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
  assert.deepEqual([changed.was, changed.factor, changed.changes], [52, 129, [{ ago: 3, factor: 129 }]]);
  for (const odd of [
    [129, ...level],
    [...level, 129, ...level],
    [...level, 129],
  ])
    assert.deepEqual(planOf(...odd).changes, [], `${odd}`);
});

test('no name in the figures or of an agent is one an object has', () => {
  const row = { model: 'a', maker: 'openai', share: 1, rank: 1 };
  const own = JSON.parse(`{"__proto__": [${JSON.stringify(row)}], "worker": [${JSON.stringify(row)}]}`);
  const figures = read({ share: own, speed: own });
  for (const name of ['constructor', 'toString', 'hasOwnProperty']) {
    assert.deepEqual(picksOf(figures, name), []);
    assert.deepEqual(speedsOf(figures, name, { key: 'kept', turned: false }), []);
  }
  assert.deepEqual([sharesOf(figures), byLead(figures)({ model: 'a' }, { model: 'b' })], [[], 0]);
  assert.equal(picksOf(figures, 'worker').length, 1);
});
