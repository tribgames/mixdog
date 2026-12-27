import assert from 'node:assert/strict';
import { existsSync, mkdirSync, readdirSync, writeFileSync } from 'node:fs';
import { join } from 'node:path';
import test from 'node:test';

import { createVisualizeParkStore } from './park-store.ts';
import { makeTempRoot } from './test-fixtures/temp-root.mjs';

test('park store clears stale crash files on startup and removes parked JSON files on dispose', async () => {
  const root = makeTempRoot('mixdog-vis-park-clean-');
  const parkedDir = join(root, 'parked');
  mkdirSync(parkedDir, { recursive: true });
  const staleFile = join(parkedDir, 'stale-from-crash.json');
  writeFileSync(staleFile, '{"stale":true}', 'utf8');

  const store = createVisualizeParkStore(parkedDir);
  try {
    await store.settled();
    assert.equal(existsSync(staleFile), false, 'stale parked JSON file from prior crash is cleared on startup');

    await store.save('s1', { active: null, counter: 1, history: [], tabs: [] });
    const created = readdirSync(parkedDir).filter((name) => name.endsWith('.json'));
    assert.equal(created.length, 1, 'saved session wrote one parked JSON file');

    store.dispose();
    await store.settled();
    assert.deepEqual(
      readdirSync(parkedDir).filter((name) => name.endsWith('.json')),
      [],
      'dispose removes parked JSON files even in a persistent directory'
    );
  } finally {
    store.dispose();
  }
});
