import assert from 'node:assert/strict';
import { join } from 'node:path';
import test from 'node:test';

import { bundleElectronEntry, withTempWorkspace } from '../../../scripts/electron-harness.mjs';
import { placeSharp, runElectronFixture } from './electron-fixture.test-helper.mjs';

const runFixture = ({ native, software, sharp }) =>
  withTempWorkspace(
    'mixdog-page-picture-',
    async (directory) => {
      await placeSharp(directory, sharp);
      const outfile = join(directory, 'page-picture.mjs');
      await bundleElectronEntry({
        entry: new URL('./test-fixtures/page-picture.ts', import.meta.url),
        outfile,
        external: ['electron', 'ws'],
      });
      return runElectronFixture(outfile, 'PAGE_PICTURE', {
        PAGE_PICTURE_DIRECTORY: directory,
        PAGE_PICTURE_NATIVE: native ? '1' : '0',
        PAGE_PICTURE_SOFTWARE: software ? '1' : '0',
      });
    },
    { maxRetries: 10, retryDelay: 150 }
  );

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
