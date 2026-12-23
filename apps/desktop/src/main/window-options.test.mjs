import assert from 'node:assert/strict';
import fs, { mkdtempSync, readFileSync, rmSync, writeFileSync } from 'node:fs';
import fsp from 'node:fs/promises';
import { syncBuiltinESMExports } from 'node:module';
import { tmpdir } from 'node:os';
import { join } from 'node:path';
import test from 'node:test';

import {
  _markMicaWindowForTest,
  configureTitleBarThemePersistence,
  DESKTOP_BACKGROUND_COLOR,
  DESKTOP_LIGHT_BACKGROUND_COLOR,
  setDesktopTitleBarTheme,
  setWindowTitleBarBand,
} from './window-options.ts';

function fakeWindow() {
  const backgrounds = [];
  const overlays = [];
  return {
    backgrounds,
    overlays,
    setBackgroundColor(color) {
      backgrounds.push(color);
    },
    setTitleBarOverlay(overlay) {
      overlays.push(overlay);
    },
  };
}

test('setWindowTitleBarBand updates opaque background colors on non-Mica windows', () => {
  const window = fakeWindow();
  setWindowTitleBarBand(window, true);
  setWindowTitleBarBand(window, false);
  assert.deepEqual(window.backgrounds, [DESKTOP_LIGHT_BACKGROUND_COLOR, DESKTOP_BACKGROUND_COLOR]);
  if (process.platform === 'win32' || process.platform === 'linux') {
    assert.deepEqual(
      window.overlays.map((overlay) => overlay.symbolColor),
      ['black', 'white']
    );
  }
});

test('setWindowTitleBarBand preserves clear Mica background matching setDesktopTitleBarTheme', () => {
  const window = fakeWindow();
  _markMicaWindowForTest(window);

  setDesktopTitleBarTheme(window, 'light');
  setWindowTitleBarBand(window, true);
  setWindowTitleBarBand(window, false);

  assert.deepEqual(window.backgrounds, ['#00000000', '#00000000', '#00000000']);
  if (process.platform === 'win32' || process.platform === 'linux') {
    assert.deepEqual(
      window.overlays.map((overlay) => overlay.symbolColor),
      ['black', 'black', 'white']
    );
  }
});

test('a full disk keeps the saved title bar theme, and a later change is still saved', async (t) => {
  const directory = mkdtempSync(join(tmpdir(), 'mixdog-titlebar-theme-'));
  t.after(() => rmSync(directory, { recursive: true, force: true }));
  const path = join(directory, 'desktop-titlebar-theme');
  writeFileSync(path, 'light');
  configureTitleBarThemePersistence(path);

  const full = () => Object.assign(new Error('ENOSPC: no space left on device, write'), { code: 'ENOSPC' });
  const failed = Promise.withResolvers();
  const saved = Promise.withResolvers();
  let diskFull = true;
  const { writeFile } = fs;
  const { open, rename } = fsp;
  const mocks = [
    t.mock.method(fs, 'writeFile', (target, data, done) =>
      writeFile(target, String(data).slice(0, 1), () => {
        done(full());
        failed.resolve();
      })
    ),
    t.mock.method(fsp, 'open', async (...args) => {
      const handle = await open(...args);
      const write = handle.writeFile.bind(handle);
      handle.writeFile = async (data, ...rest) => {
        if (!diskFull) return write(data, ...rest);
        await write(String(data).slice(0, 1), ...rest);
        failed.resolve();
        throw full();
      };
      return handle;
    }),
    t.mock.method(fsp, 'rename', async (from, to) => {
      await rename(from, to);
      if (to === path) saved.resolve();
    }),
  ];
  syncBuiltinESMExports();
  t.after(() => {
    for (const mock of mocks) mock.mock.restore();
    syncBuiltinESMExports();
  });

  setDesktopTitleBarTheme(fakeWindow(), 'dark');
  await failed.promise;
  assert.equal(readFileSync(path, 'utf8'), 'light');

  diskFull = false;
  setDesktopTitleBarTheme(fakeWindow(), 'dark');
  await saved.promise;
  assert.equal(readFileSync(path, 'utf8'), 'dark');
});

test('macOS windows enable the Window Controls Overlay around the traffic lights', async () => {
  const original = Object.getOwnPropertyDescriptor(process, 'platform');
  Object.defineProperty(process, 'platform', { ...original, value: 'darwin' });
  try {
    const { DESKTOP_TITLEBAR_WINDOW_OPTIONS } = await import('./window-options.ts?platform=darwin');
    assert.equal(DESKTOP_TITLEBAR_WINDOW_OPTIONS.titleBarStyle, 'hidden');
    assert.equal(DESKTOP_TITLEBAR_WINDOW_OPTIONS.titleBarOverlay, true);
    assert.equal('frame' in DESKTOP_TITLEBAR_WINDOW_OPTIONS, false);
  } finally {
    Object.defineProperty(process, 'platform', original);
  }
});
