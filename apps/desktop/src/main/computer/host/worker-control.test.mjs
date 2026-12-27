import assert from 'node:assert/strict';
import test from 'node:test';
import { killSessionWorkers } from './worker-control.ts';

const worker = (killed = false, kill = () => {}) => ({ killed, kill });

test('dispose kills every live worker, tolerates one already gone, and empties the table', () => {
  const kills = [];
  const workers = new Map([
    ['live', worker(false, () => kills.push('live'))],
    ['dead', worker(true, () => kills.push('dead'))],
    [
      'gone',
      worker(false, () => {
        throw new Error('ESRCH');
      }),
    ],
    ['last', worker(false, () => kills.push('last'))],
  ]);
  killSessionWorkers(workers);
  assert.deepEqual(kills, ['live', 'last']);
  assert.equal(workers.size, 0);
});
