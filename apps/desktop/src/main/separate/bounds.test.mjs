import assert from 'node:assert/strict';
import { mkdtemp, writeFile } from 'node:fs/promises';
import { tmpdir } from 'node:os';
import { join } from 'node:path';
import test from 'node:test';

import { carriedSize, createSeparateBounds, openingBounds, restingBounds, SEPARATE_SIZES } from './bounds.ts';

const screens = { workAreaFor: () => ({ x: 0, y: 0, width: 1920, height: 1040 }) };
const main = { x: 200, y: 100, width: 1200, height: 860 };

test('settings open centred on the main window whatever was kept, and fit a small screen', () => {
  const last = { x: 0, y: 0, width: 500, height: 500 };
  const { width, height } = SEPARATE_SIZES.settings.open;
  assert.deepEqual(openingBounds('settings', { main, last, open: 0 }, screens), {
    x: 200 + (1200 - width) / 2,
    y: Math.round(100 + (860 - height) / 2),
    width,
    height,
  });
  const small = { workAreaFor: () => ({ x: 0, y: 0, width: 900, height: 600 }) };
  assert.deepEqual(openingBounds('settings', { main, last, open: 0 }, small), { x: 0, y: 0, width: 900, height: 600 });
});

test('a kind opens where it last stood, brought onto a screen that is there', () => {
  const gone = { x: 4000, y: 200, width: 800, height: 600 };
  assert.deepEqual(openingBounds('terminal', { main, last: gone, open: 0 }, screens), {
    x: 1120,
    y: 200,
    width: 800,
    height: 600,
  });
  assert.deepEqual(carriedSize('terminal', { width: 10, height: 10 }, gone), SEPARATE_SIZES.terminal.min);
});

test('a window let go past the edges keeps a piece of its title bar on the screen', () => {
  const rested = restingBounds({ x: -5000, y: -80, width: 800, height: 600 }, screens);
  assert.ok(rested.x + rested.width >= 240);
  assert.equal(rested.y, 0);
  assert.ok(restingBounds({ x: 5000, y: 5000, width: 800, height: 600 }, screens).y < 1040);
});

test('the place of each kind is kept in the profile, never that of settings', async () => {
  const file = join(await mkdtemp(join(tmpdir(), 'mx-separate-')), 'separate.json');
  const failures = [];
  const place = { x: 1, y: 2, width: 700, height: 500 };
  const bounds = createSeparateBounds(file, (stage) => failures.push(stage));
  bounds.remember('terminal', place);
  bounds.remember('settings', place);
  await bounds.flush();
  const read = createSeparateBounds(file, (stage) => failures.push(stage));
  assert.deepEqual(read.last('terminal'), place);
  assert.equal(read.last('settings'), undefined);
  assert.deepEqual(failures, []);
  await writeFile(file, '{');
  assert.equal(createSeparateBounds(file, (stage) => failures.push(stage)).last('terminal'), undefined);
  assert.deepEqual(failures, ['read']);
});
