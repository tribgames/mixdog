import assert from 'node:assert/strict';
import { mkdtempSync, rmSync } from 'node:fs';
import { tmpdir } from 'node:os';
import { join } from 'node:path';
import test from 'node:test';

import { shortOfSpace } from './require-free-space.mjs';

const GIB = 1024 ** 3;

test('a volume below the need is named with what it has, and one at the need passes', (t) => {
  const dir = mkdtempSync(join(tmpdir(), 'mixdog-free-space-'));
  t.after(() => rmSync(dir, { recursive: true, force: true }));
  assert.deepEqual(
    shortOfSpace(30, [dir], () => 30 * GIB),
    []
  );
  assert.deepEqual(
    shortOfSpace(30, [dir], () => 0.2 * GIB),
    [`${dir}: 0.2 GiB free, 30 GiB needed`]
  );
});

test('a build folder that does not exist yet is judged by the nearest folder that does', (t) => {
  const dir = mkdtempSync(join(tmpdir(), 'mixdog-free-space-'));
  t.after(() => rmSync(dir, { recursive: true, force: true }));
  const asked = [];
  const fresh = join(dir, 'target', 'release');
  shortOfSpace(1, [fresh], (folder) => {
    asked.push(folder);
    return 2 * GIB;
  });
  assert.deepEqual(asked, [dir]);
});
