import assert from 'node:assert/strict';
import test from 'node:test';

import { modelsOf, sharedFigures, valueRows } from '../test-support/shared-stats-fixture.mjs';
import { daysTold } from './stats-curves.tsx';
import {
  evenedOf,
  levelOn,
  levelsOf,
  plansOf,
  readStatsFigures,
  sharesOf,
  speedSort,
  speedsOf,
  valueOn,
  valuesOf,
} from './stats-figures.ts';
import { routeFor } from './stats-routes.ts';

const read = (over) => readStatsFigures(sharedFigures(7, over));

test('figures of another version or kind are no figures', () => {
  assert.equal(readStatsFigures({ ...sharedFigures(), v: 2 }), null);
  assert.equal(readStatsFigures({ ...sharedFigures(), kind: 'other' }), null);
  assert.equal(readStatsFigures(undefined), null);
});

test('a part the server left out is an empty list', () => {
  const { value, trend, languages, picks } = readStatsFigures({ v: 1, kind: 'mixdog-stats' });
  assert.deepEqual([value, trend, languages, picks], [[], [], [], {}]);
});

test('a limit that changed is a step; a day that is off is none', () => {
  assert.deepEqual(levelsOf([45, 44, 45, 45, 39, 39, 38, 39]), [
    { ago: 7, factor: 45 },
    { ago: 3, factor: 39 },
  ]);
  assert.equal(levelsOf([45, 45, 44, 52, 45, 45, 45]).length, 1);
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
  assert.deepEqual(speedSort(figures.speed.all, { key: 'kept', turned: true }), { key: 'taskLimit', turned: false });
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
