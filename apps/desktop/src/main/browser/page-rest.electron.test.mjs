import assert from 'node:assert/strict';
import { mkdir } from 'node:fs/promises';
import { join } from 'node:path';
import test from 'node:test';
import { fileURLToPath } from 'node:url';

import { build } from 'esbuild';

import { bundleElectronEntry, withTempWorkspace } from '../../../scripts/electron-harness.mjs';
import { placeSharp, runElectronFixture } from './electron-fixture.test-helper.mjs';

const runFixture = (native, scenes) =>
  withTempWorkspace(
    'mixdog-page-rest-',
    async (directory) => {
      // As the app is built: the pages' own preload is found beside the main process's folder.
      const outfile = join(directory, 'main', 'page-rest.mjs');
      await mkdir(join(directory, 'main'));
      await Promise.all([
        placeSharp(join(directory, 'main')),
        build({
          entryPoints: [fileURLToPath(new URL('../../preload/browser-page.ts', import.meta.url))],
          outfile: join(directory, 'preload', 'browser-page.js'),
          ...{ bundle: true, platform: 'node', format: 'cjs', external: ['electron'], logLevel: 'error' },
        }),
        bundleElectronEntry({
          entry: new URL('./test-fixtures/page-rest.ts', import.meta.url),
          outfile,
          external: ['electron', 'ws'],
        }),
      ]);
      return runElectronFixture(outfile, 'PAGE_REST', {
        PAGE_REST_DIRECTORY: directory,
        PAGE_REST_NATIVE: native ? '1' : '0',
        PAGE_REST_SCENES: scenes,
      });
    },
    { maxRetries: 10, retryDelay: 150 }
  );

const assertCurrent = (pictures) => {
  for (const [name, shots] of Object.entries(pictures)) {
    assert.ok(
      shots.flat().every((value) => Math.abs(value) <= 12),
      `${name}: the picture is of the page as it is now: ${JSON.stringify(shots)}`
    );
  }
};

const options = { timeout: 90_000, skip: process.platform !== 'win32' && 'Windows only' };

test('a page between commands rests unknown to itself, and is pictured as it is', options, async () => {
  const seen = await runFixture(true, 'menu framed pictures panel');
  for (const rest of seen.menu.rests) assert.deepEqual(rest, [false, 'hidden'], 'it really rests');
  assert.deepEqual([seen.menu.told, seen.menu.open], [[], true], 'a menu the agent opened stays open');
  assert.deepEqual(seen.menu.left, ['blur:open'], 'what the agent itself leaves is told');
  assert.deepEqual(seen.framed.told, [], 'nor is a frame that had the focus');
  assert.deepEqual(seen.framed.typed, ['x', []]);
  assert.deepEqual(seen.framed.left, ['blur:inner', 'focusout:inner', 'blur:window']);

  assertCurrent(seen.pictures);

  assert.deepEqual(seen.panel.minimised, [false, false, 'hidden'], 'in a minimised window it rests');
  assert.deepEqual(seen.panel.restored, ['visible', true], 'it comes back drawn');
  assert.deepEqual(seen.panel.drawnFirst, [true, true], 'not white first, restored or shown again');
  assert.ok(
    seen.panel.picture.every((value, index) => Math.abs(value - [30, 200, 80][index]) <= 12),
    `the panel's first picture is the page as it is: ${seen.panel.picture}`
  );
});

test(
  'a tab only the person uses is told that it is left, and is silent on this PC once a phone goes on',
  options,
  async () => {
    const seen = await runFixture(true, 'sound draft crashed');
    assert.deepEqual(seen.sound, { own: false, fromPhone: true, phoneAlone: true });

    assert.deepEqual(
      seen.draft,
      {
        persons: [
          [true, ['blur:window', 'visibilitychange:page']],
          [false, ['focus:window', 'visibilitychange:page']],
        ],
        firstStep: [true, [false, true]],
        agents: [
          [false, []],
          [false, []],
        ],
      },
      "a page only the person uses is told that it is left, as in any browser; an agent's is not"
    );
    assert.match(
      seen.crashed.answer,
      /pictured$/,
      `a crashed page is loaded anew for its picture: ${seen.crashed.answer}`
    );
    assert.ok(seen.crashed.ms < 8_000, `and not waited for: ${seen.crashed.ms} ms`);
  }
);

test(
  'a page in a call goes on drawing, busy or not, until its last track or connection ends, or its frame goes',
  options,
  async () => {
    const seen = await runFixture(true, 'call meeting listening dropped');
    assert.deepEqual(seen, {
      call: { draws: true, busyKeeps: true, copyKeeps: true },
      ...{ meeting: true, listening: [true, true], dropped: true },
    });
  }
);

test('where pages are pictures the agent’s are as current, and a popup rests too', options, async () => {
  const { pictures, popup } = await runFixture(false, 'pictures popup');
  assertCurrent(pictures);
  assert.deepEqual(popup, { rests: false, told: [true, false], driven: true });
});
