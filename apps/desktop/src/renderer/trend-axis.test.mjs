import assert from 'node:assert/strict';
import test from 'node:test';

import { fittingLabels } from './trend-axis.ts';

const labels = (width, ...lefts) => lefts.map((left) => ({ left, right: left + width }));
const card = { left: -4, right: 300 };

test('every label with room shows', () => {
  assert.deepEqual(fittingLabels(labels(40, 0, 60, 120), card, null), [true, true, true]);
  assert.deepEqual(fittingLabels([], card, null), []);
});

test('labels that meet are thinned evenly, and the last one stays', () => {
  assert.deepEqual(fittingLabels(labels(40, 0, 42, 84, 126), card, null), [false, true, false, true]);
  assert.deepEqual(fittingLabels(labels(90, 0, 42, 84, 126, 168), card, null), [false, true, false, false, true]);
});

test('a label past the card or against the now mark is left out', () => {
  assert.deepEqual(fittingLabels(labels(40, -5, 60, 120, 270), card, { left: 98, right: 118 }), [
    false,
    false,
    false,
    false,
  ]);
  assert.deepEqual(fittingLabels(labels(40, 0, 60, 200), card, { left: 110, right: 130 }), [true, true, true]);
});
