import assert from 'node:assert/strict';
import { existsSync } from 'node:fs';
import { mkdir, mkdtemp, lutimes, readdir, rm, symlink, utimes, writeFile } from 'node:fs/promises';
import { tmpdir } from 'node:os';
import { join } from 'node:path';
import test from 'node:test';

import { pruneStaleTempDirs, STALE_TEMP_MS } from './stale-temp.mjs';

const DAY_MS = 24 * 60 * 60 * 1000;

async function tempRoot(t) {
  const root = await mkdtemp(join(tmpdir(), 'mixdog-stale-temp-test-'));
  t.after(() => rm(root, { recursive: true, force: true }));
  return root;
}

async function dirAged(root, name, ageMs) {
  const dir = join(root, name);
  await mkdir(join(dir, 'nested'), { recursive: true });
  await writeFile(join(dir, 'nested', 'file'), 'x');
  const when = new Date(Date.now() - ageMs);
  await utimes(dir, when, when);
  return dir;
}

test('the sweep removes stale dirs of the given prefixes and nothing else', async (t) => {
  const root = await tempRoot(t);
  await dirAged(root, 'mixdog-a-old', STALE_TEMP_MS + DAY_MS);
  await dirAged(root, 'mixdog-b-old', STALE_TEMP_MS + DAY_MS);
  await dirAged(root, 'mixdog-a-fresh', DAY_MS);
  await dirAged(root, 'unrelated-old', STALE_TEMP_MS + DAY_MS);
  pruneStaleTempDirs(['mixdog-a-', 'mixdog-b-'], { root });
  assert.deepEqual((await readdir(root)).sort(), ['mixdog-a-fresh', 'unrelated-old']);
});

test('the sweep skips old plain files and links that match a prefix', async (t) => {
  const root = await tempRoot(t);
  const keepOutside = await dirAged(root, 'outside-target', 0);
  const old = new Date(Date.now() - STALE_TEMP_MS - DAY_MS);
  await writeFile(join(root, 'mixdog-a-file'), 'x');
  await utimes(join(root, 'mixdog-a-file'), old, old);
  await symlink(keepOutside, join(root, 'mixdog-a-link'), 'junction');
  await lutimes(join(root, 'mixdog-a-link'), old, old);
  pruneStaleTempDirs(['mixdog-a-'], { root });
  assert.deepEqual((await readdir(root)).sort(), ['mixdog-a-file', 'mixdog-a-link', 'outside-target']);
  assert.equal(existsSync(join(keepOutside, 'nested', 'file')), true);
});
