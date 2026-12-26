import assert from 'node:assert/strict';
import { mkdir } from 'node:fs/promises';
import { join } from 'node:path';
import test from 'node:test';
import { fileURLToPath } from 'node:url';

import { build } from 'esbuild';

import { bundleElectronEntry, withoutSeparateSurfaces, withTempWorkspace } from '../../../scripts/electron-harness.mjs';
import { placeSharp, runElectronFixture } from './electron-fixture.test-helper.mjs';

const source = (path) => fileURLToPath(new URL(path, import.meta.url));

const runFixture = (native, scene = '') =>
  withTempWorkspace(
    'mixdog-part-windows-',
    async (directory) => {
      // As the app is built: the pages' own preload is found beside the main process's folder.
      const outfile = join(directory, 'main', 'part-windows.mjs');
      await mkdir(join(directory, 'main'));
      await Promise.all([
        placeSharp(join(directory, 'main')),
        build({
          entryPoints: [source('../../renderer/test-support/browser-part-windows.tsx')],
          outfile: join(directory, 'pane.js'),
          ...{ bundle: true, platform: 'browser', format: 'iife', jsx: 'automatic', logLevel: 'error' },
          plugins: [withoutSeparateSurfaces],
          // The approval cards' code view loads the editor when one opens.
          external: ['monaco-editor'],
          define: { 'process.env.NODE_ENV': '"production"' },
        }),
        build({
          entryPoints: [source('./test-fixtures/part-windows-preload.ts')],
          outfile: join(directory, 'preload.cjs'),
          ...{ bundle: true, platform: 'node', format: 'cjs', external: ['electron'], logLevel: 'error' },
        }),
        build({
          entryPoints: [source('../../preload/browser-page.ts')],
          outfile: join(directory, 'preload', 'browser-page.js'),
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
        PART_WINDOWS_CASE: scene,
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
    assert.equal(seen.filled, true, 'a page the window itself presents fills the display with it');
    if (native) {
      const { fromApp, givenUp, fromElsewhere, own } = seen.drags;
      assert.deepEqual(fromApp, [null, 'moves'], 'a tab dragged takes the page out until it is let go');
      assert.deepEqual(fromElsewhere, [null, null, 'moves'], 'and so does what comes from outside, first over the page');
      assert.equal(givenUp, 'moves', 'or goes again from there');
      assert.ok(seen.escaped < 1000, `Escape gives the window back from a page that hangs: ${seen.escaped} ms`);
      assert.deepEqual(own, ['moves', 'moves'], 'the page keeps what it drags itself');
    }
    assert.equal(seen.ownShown, false, 'its own window stays hidden after its fullscreen');
    assert.equal(seen.worked, true, 'the agent went on while it moved');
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

test('the page’s own view keeps the app’s keys, approvals and a syllable, and gives way to pictures for good', {
  timeout: 90_000,
  skip: process.platform !== 'win32' && 'Windows only',
}, async () => {
  const seen = await runFixture(true, 'keeps');
  assert.ok(seen.approval.ms < 400, `it takes the place without a picture: ${seen.approval.ms} ms`);
  assert.deepEqual([seen.approval.allowed, seen.approval.pressed], [1, 0], 'its click is not the page’s');
  assert.deepEqual(seen.keys.app, ['j'], 'one of the app’s; the zoom is the pane’s own');
  assert.deepEqual(seen.keys.page, ['b', 'a'], 'and the rest is the page’s');
  assert.match(seen.agent[0], /moves1/, 'the agent clicks and reads while it is out of sight');
  assert.equal(seen.agent[1], true);
  assert.deepEqual(seen.composed, { events: [['compositionstart', ''], ['compositionend', '하']], text: '하' });
  assert.equal(seen.after.native, null);
  assert.deepEqual(seen.after.lines, [{ reason: 'gpu-process-killed', pages: 1, pictured: 1 }]);
});

test('an empty page taken out shows as one, not as a display that stopped', {
  timeout: 90_000,
  skip: process.platform !== 'win32' && 'Windows only',
}, async () => {
  const seen = await runFixture(false, 'blank');
  assert.equal(seen.url, 'about:blank');
  for (const shown of [seen.panel, seen.window]) {
    assert.deepEqual(
      shown.filter((what) => !['none', 'picture'].includes(what)),
      [],
      'no notice'
    );
    assert.equal(shown.at(-1), 'picture');
  }
  assert.equal(seen.fits, true);
});
