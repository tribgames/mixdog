import assert from 'node:assert/strict';
import { join } from 'node:path';
import test from 'node:test';
import { fileURLToPath } from 'node:url';

import { build } from 'esbuild';

import { bundleElectronEntry, withoutSeparateSurfaces, withTempWorkspace } from '../../../scripts/electron-harness.mjs';
import { placeSharp, runElectronFixture } from './electron-fixture.test-helper.mjs';

const source = (path) => fileURLToPath(new URL(path, import.meta.url));

const runFixture = (native) =>
  withTempWorkspace(
    'mixdog-part-windows-',
    async (directory) => {
      const outfile = join(directory, 'part-windows.mjs');
      await Promise.all([
        placeSharp(directory),
        build({
          entryPoints: [source('../../renderer/test-support/browser-part-windows.tsx')],
          outfile: join(directory, 'pane.js'),
          ...{ bundle: true, platform: 'browser', format: 'iife', jsx: 'automatic', logLevel: 'error' },
          plugins: [withoutSeparateSurfaces],
          define: { 'process.env.NODE_ENV': '"production"' },
        }),
        build({
          entryPoints: [source('./test-fixtures/part-windows-preload.ts')],
          outfile: join(directory, 'preload.cjs'),
          ...{ bundle: true, platform: 'node', format: 'cjs', external: ['electron'], logLevel: 'error' },
        }),
        bundleElectronEntry({
          entry: new URL('./test-fixtures/part-windows.ts', import.meta.url),
          outfile,
          external: ['electron', 'ws'],
        }),
      ]);
      return runElectronFixture(outfile, 'PART_WINDOWS', {
        PART_WINDOWS_DIRECTORY: directory,
        PART_WINDOWS_NATIVE: native ? '1' : '0',
      });
    },
    { maxRetries: 10, retryDelay: 150 }
  );

for (const native of [false, true]) {
  test(`a tab goes to a window of its own and back as the page it was (${native ? 'native view' : 'offscreen'})`, {
    timeout: 90_000,
    skip: process.platform !== 'win32' && 'Windows only',
  }, async () => {
    const seen = await runFixture(native);
    assert.deepEqual(seen.before, ['half', 700, 3, '#later']);
    assert.deepEqual(seen.out.facts, seen.before, 'nothing of it was lost on the way out');
    assert.deepEqual(seen.out.strip, [['moves', true]]);
    assert.deepEqual(seen.out.selected, ['stays'], 'the panel shows its other tab');
    assert.equal(seen.out.mainKept, true);
    assert.equal(seen.blanks, 0, 'a resize leaves no gap without a picture');
    assert.deepEqual(seen.reloaded, { drawn: 'moves', fits: true }, 'the main window started over');
    assert.match(seen.answered, /moves 700/, 'the agent drives it there');
    assert.equal(seen.withPopup.length, 2);
    assert.deepEqual(seen.mainTabs, ['stays', 'moves'], 'the pop-up is not the panel’s');
    assert.deepEqual(seen.back.facts, seen.before, 'nor on the way back');
    assert.deepEqual(seen.back.strip, [
      ['stays', false],
      ['moves', true],
    ]);
    assert.equal(seen.back.same, true);
    assert.equal(seen.closed, true, 'its last tab closed ends the part');
    assert.deepEqual(seen.left, [['stays', true]]);
    assert.equal(seen.loads['/moves'], 1, 'loaded once');
    assert.equal(seen.conversationShows.fits, true);
    assert.ok(Math.abs(seen.conversationShows.zoom - 1.5) < 0.01, 'its zoom is that of the panel there');
    assert.deepEqual(
      seen.conversationShows.tabs.find(([, selected]) => selected),
      ['moves', true],
      'the agent’s page shows beside its conversation'
    );
    assert.equal(seen.counted.length, 3, 'and ran on through both moves');
  });
}
