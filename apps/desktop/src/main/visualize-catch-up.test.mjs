// What Visualize catches up on when it loads: every roster row and each session that changed since, by its live row where
// there is one, in one pass of lookups. Inputs are inline.
import assert from 'node:assert/strict';
import test from 'node:test';

import { visualizeCatchUpRows } from './visualize-catch-up.ts';

test('roster rows, overlaid by live rows, then sessions new since the roster that have a live row', () => {
  const roster = [
    { id: 'a', leadWorking: false },
    { id: 'b', leadWorking: false },
  ];
  const live = new Map([
    ['b', { id: 'b', leadWorking: true }],
    ['n', { id: 'n', leadWorking: true }],
  ]);
  assert.deepEqual(
    visualizeCatchUpRows(roster, new Set(['n', 'gone', 'a']), (id) => live.get(id)),
    [
      { id: 'a', leadWorking: false },
      { id: 'b', leadWorking: true },
      { id: 'n', leadWorking: true },
    ]
  );
  assert.deepEqual(visualizeCatchUpRows(roster, [], undefined), roster, 'no live rows: the roster as it is');
});

test('a roster refresh, when no live row answers, never searches the roster for each session', () => {
  const roster = Array.from({ length: 10_000 }, (_, i) => ({ id: `s${i}` }));
  roster.find = () => assert.fail('the roster is searched once per session');
  let asked = 0;
  const rows = visualizeCatchUpRows(roster, new Set(['late']), () => {
    asked += 1;
    return undefined;
  });
  assert.equal(rows.length, 10_000);
  assert.equal(asked, 10_001, 'each session asks for its live row once');
});
