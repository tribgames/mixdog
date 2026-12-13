import assert from 'node:assert/strict';
import test from 'node:test';

import { migratedAtOf } from './section-reads.ts';

// The store, with no document, writes one stamped now on its first load; a document
// whose `migratedAt` is missing or not a safe integer reads 0.
test('migratedAtOf: no document is now, a document without a valid stamp is 0, a stamp is itself', () => {
  assert.equal(migratedAtOf(undefined, 777), 777);
  assert.equal(migratedAtOf({ devices: {} }, 777), 0);
  assert.equal(migratedAtOf({ migratedAt: 1.5 }, 777), 0);
  assert.equal(migratedAtOf({ migratedAt: '5' }, 777), 0);
  assert.equal(migratedAtOf({ migratedAt: 1_000 }, 777), 1_000);
});
