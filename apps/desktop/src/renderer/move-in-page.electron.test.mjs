import assert from 'node:assert/strict';
import { writeFile } from 'node:fs/promises';
import { join } from 'node:path';
import test from 'node:test';
import { fileURLToPath } from 'node:url';

import { build } from 'esbuild';

import { withTempWorkspace } from '../../scripts/electron-harness.mjs';
import { runElectronFixture } from '../main/browser/electron-fixture.test-helper.mjs';

const bundle = async (path, options) =>
  (
    await build({
      entryPoints: [fileURLToPath(new URL(path, import.meta.url))],
      bundle: true,
      write: false,
      ...options,
    })
  ).outputFiles[0].text;

test("a panel moved more often than Chromium's frame limit keeps its pages and its process", {
  timeout: 90_000,
  skip: process.platform !== 'win32' && 'Windows only',
}, async () => {
  const moved = await withTempWorkspace(
    'mixdog-moved-frames-',
    async (directory) => {
      const main = join(directory, 'index.cjs');
      await writeFile(
        main,
        await bundle('./test-support/moved-frames.ts', { platform: 'node', format: 'cjs', external: ['electron'] })
      );
      return runElectronFixture(main, 'MOVED_FRAMES', {
        MOVED_FRAMES_DIRECTORY: directory,
        MOVED_FRAMES_SCRIPT: await bundle('./move-in-page.ts', { format: 'iife', globalName: 'moving' }),
      });
    },
    { maxRetries: 5, retryDelay: 200 }
  );
  assert.deepEqual(moved, {
    loads: 2,
    value: 'typed',
    focused: true,
    scrolled: 500,
    sameOrder: true,
    place: 'a',
  });
});
