import assert from 'node:assert/strict';
import test from 'node:test';

import {
  usagePinRowHeight,
  usagePinStackFits,
  usagePinStackHeight,
  usagePinVisibleCount,
} from './rail-usage-pin-room.ts';

test('a slot with its figure is taller, so fewer fit the same rail', () => {
  const rail = { navHeight: 100, settingsHeight: 44, total: 5, limit: 5, railHeight: 100 + 44 + 220 };
  assert.equal(usagePinVisibleCount({ ...rail, rowHeight: usagePinRowHeight(false, false) }), 5);
  assert.equal(usagePinRowHeight(true, false), 55);
  assert.equal(usagePinRowHeight(true, true), 59);
  // 3 x 55 + 24 of chevrons fits 220; 4 x 55 does not.
  assert.equal(usagePinVisibleCount({ ...rail, rowHeight: usagePinRowHeight(true, false) }), 3);
});

test('visible slots honour the limit, shrink on a short rail and reserve chevron room', () => {
  const base = { navHeight: 100, settingsHeight: 44, total: 8, limit: 5 };
  // Five 44px slots = 220, plus two 12px chevrons.
  assert.equal(usagePinVisibleCount({ ...base, railHeight: 100 + 44 + 220 + 24 }), 5);
  assert.equal(usagePinVisibleCount({ ...base, railHeight: 100 + 44 + 220 + 23 }), 4);
  // Everything shown needs no chevrons.
  assert.equal(usagePinVisibleCount({ ...base, total: 3, limit: 5, railHeight: 100 + 44 + 132 }), 3);
  // Not even one slot (44 + 24) fits: the pie fallback.
  assert.equal(usagePinVisibleCount({ ...base, railHeight: 100 + 44 + 67 }), 0);
  assert.equal(usagePinVisibleCount({ ...base, limit: 3, railHeight: 5000 }), 3);
});

test('the pinned usage stack folds to the glyph once the rail runs short', () => {
  // Three slots on the 44px rail pitch.
  assert.equal(usagePinStackHeight(3), 132);
  assert.equal(usagePinStackHeight(0), 0);
  const base = { navHeight: 8 * 44, settingsHeight: 44, rowCount: 3 };
  assert.equal(usagePinStackFits({ ...base, railHeight: 352 + 132 + 44 }), true);
  assert.equal(usagePinStackFits({ ...base, railHeight: 352 + 132 + 43 }), false);
  // Nothing pinned never folds anything.
  assert.equal(usagePinStackFits({ ...base, rowCount: 0, railHeight: 100 }), true);
});
