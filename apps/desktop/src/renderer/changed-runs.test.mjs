import assert from 'node:assert/strict';
import test from 'node:test';

import { changedRuns } from './changed-runs.ts';

const runs = (before, after) =>
  changedRuns([...before], [...after]).map(({ from, to, start, end }) => [from, to, start, end]);

test('the runs are what differs, and nothing between them', () => {
  assert.deepEqual(runs('abc', 'abc'), []);
  assert.deepEqual(runs('', 'ab'), [[0, 0, 0, 2]]);
  assert.deepEqual(runs('abc', 'xabc'), [[0, 0, 0, 1]]);
  assert.deepEqual(runs('abc', 'abcx'), [[3, 3, 3, 4]]);
  // Two places changed: what stands between them is kept, items it has twice included.
  assert.deepEqual(runs('a--b-c-d', 'xa--b-c-y'), [
    [0, 0, 0, 1],
    [7, 8, 8, 9],
  ]);
  assert.deepEqual(runs('abcdef', 'aXcdYYf'), [
    [1, 2, 1, 2],
    [4, 5, 4, 6],
  ]);
});

test('the runs rebuild the newer list, whatever the two are', () => {
  let seed = 7;
  const random = (limit) => {
    seed = (seed * 1103515245 + 12345) % 2147483648;
    return seed % limit;
  };
  const list = () => Array.from({ length: random(12) }, () => 'abcdefg-'[random(8)]);
  for (let round = 0; round < 2000; round += 1) {
    const before = list();
    const after = list();
    const built = [];
    let at = 0;
    for (const { from, to, start, end } of changedRuns(before, after)) {
      built.push(...before.slice(at, from));
      assert.equal(built.length, start);
      built.push(...after.slice(start, end));
      at = to;
    }
    built.push(...before.slice(at));
    assert.deepEqual(built, after);
  }
});
