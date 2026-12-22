import assert from 'node:assert/strict';
import { execFile } from 'node:child_process';
import { mkdir, mkdtemp, rm, writeFile } from 'node:fs/promises';
import { createRequire } from 'node:module';
import { tmpdir } from 'node:os';
import { join } from 'node:path';
import { promisify } from 'node:util';
import test from 'node:test';

import electron from 'electron';

import { bundleElectronEntry, electronProcessEnv } from '../../../scripts/electron-harness.mjs';

/** `sharp`: whether the image worker finds it from the bundle's own folder. */
async function runFixture({ native, software, sharp }) {
  const directory = await mkdtemp(join(tmpdir(), 'mixdog-page-picture-'));
  try {
    await mkdir(join(directory, 'node_modules/sharp'), { recursive: true });
    const real = JSON.stringify(createRequire(import.meta.url).resolve('sharp'));
    await writeFile(
      join(directory, 'node_modules/sharp/index.js'),
      sharp ? `module.exports = require(${real});` : "throw new Error('no sharp here');"
    );
    const entry = join(directory, 'page-picture.mjs');
    await bundleElectronEntry({
      entry: new URL('./test-fixtures/page-picture.ts', import.meta.url),
      outfile: entry,
      external: ['electron', 'ws'],
    });
    const run = await promisify(execFile)(electron, [entry], {
      env: electronProcessEnv({
        PAGE_PICTURE_DIRECTORY: directory,
        PAGE_PICTURE_NATIVE: native ? '1' : '0',
        PAGE_PICTURE_SOFTWARE: software ? '1' : '0',
      }),
      windowsHide: true,
      timeout: 60_000,
      maxBuffer: 8 * 1024 * 1024,
    }).catch((error) => error);
    const stdout = String(run.stdout ?? '');
    const evidence = `\n--- stdout ---\n${stdout.slice(-4000)}\n--- stderr ---\n${String(run.stderr ?? '').slice(-8000)}`;
    assert.ok(!(run instanceof Error), `fixture failed: ${String(run.message).split('\n')[0]}${evidence}`);
    const marker = stdout.split('PAGE_PICTURE_RESULT ')[1];
    assert.ok(marker, `fixture exited without a PAGE_PICTURE_RESULT marker${evidence}`);
    return JSON.parse(marker.split('\n')[0]);
  } finally {
    await rm(directory, { recursive: true, force: true, maxRetries: 10, retryDelay: 150 });
  }
}

/** The page's own green, as the JPEG keeps it. */
const green = (pixel, label) => {
  assert.ok(pixel, `${label}: no picture`);
  for (const [at, channel] of [0x0a, 0x7d, 0x3c].entries()) {
    assert.ok(Math.abs(pixel[at] - channel) <= 6, `${label}: ${pixel}`);
  }
};

for (const setup of [{ sharp: false }, { software: true, sharp: true }, { native: true, sharp: true }]) {
  const name = `${setup.native ? 'native view' : 'offscreen'}, ${setup.software ? 'software' : 'GPU'}, ${setup.sharp ? 'with' : 'without'} sharp`;
  test(`every page the agent opens gets its picture, but for what the user types (${name})`, {
    timeout: 90_000,
    skip: process.platform !== 'win32' && 'Windows only',
  }, async () => {
    const results = await runFixture(setup);
    green(results.plain.taken, 'never shown');
    assert.equal(results.plain.painting, false, 'and nothing keeps painting it');
    green(results.hanging, 'a frame that never answers');
    assert.equal(results.password, null, 'a filled password, in a frame of another site');
    assert.equal(results.sandboxed, null, 'a filled password, in a frame that runs no script');
    assert.deepEqual(results.handedOver.during, [null, null], 'the page and its popup while they are the user’s');
    assert.deepEqual(results.handedOver.ended, [null, null], 'nor what they showed, once handed back');
    green(results.handedOver.later, 'the page it goes to after');
    green(results.typed.before, 'before the hand-over');
    assert.deepEqual([results.typed.after, results.typed.file], [null, null], 'deleted: something was typed there');
    assert.equal(results.untyped, true, 'kept: nothing was');
    assert.equal(results.unpaintable.before, null);
    green(results.unpaintable.after, 'taken as it paints again');
    assert.deepEqual(
      results.icons,
      [
        [32, 200, 30, 40, 255],
        [32, 255, 255, 255, 255],
        [32, 200, 30, 40, 255],
      ],
      'the icon of an ICO: its 32 px bitmap, the two icons declared before it being unusable, or its PNG, or where it moved to, but for a file of this PC'
    );
  });
}
