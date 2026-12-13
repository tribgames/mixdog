import assert from 'node:assert/strict';
import test from 'node:test';
import React, { act } from 'react';
import { installTestDom } from './test-support/test-dom.mjs';

const { root, restore } = installTestDom(null, {
  html: '<!doctype html><html><body><div id="root"></div></body></html>',
  // A desktop window's own origin: the preview store keeps its database there.
  jsdom: { url: 'http://localhost/' },
  globals: { navigator: { userAgent: 'Electron/43.0.0' } },
  rootId: 'root',
  expose: ['navigator', 'Node', 'Element', 'HTMLElement', 'Event', 'CustomEvent'],
});
test.after(() => restore());

const asked = [];
const timers = [];
window.setTimeout = (callback, delay) => {
  timers.push({ callback, delay });
  return timers.length;
};
window.clearTimeout = () => {};
window.mixdogDesktop = {
  bootContext: { bootId: 'boot-deferred-work' },
  perfLog() {},
  termProfiles: async () => {
    asked.push('termProfiles');
    return [];
  },
  getDesktopPetConfig: async () => {
    asked.push('getDesktopPetConfig');
    return { enabled: false };
  },
  subscribeDesktopPetConfig: () => () => {},
  publishDesktopPet() {},
};
// The preview database is opened by the legacy empty-session purge, and by nothing else here.
globalThis.indexedDB = {
  open() {
    asked.push('previewDatabase');
    return {};
  },
};

const { _resetStartupReadsForTest, holdStartupReads, releaseStartupReads } = await import('./startup-reads.ts');
_resetStartupReadsForTest();
holdStartupReads();
test.after(() => _resetStartupReadsForTest());
const { useLaunchTabMeasurements } = await import('./use-app-boot.ts');
const { SessionTerminalParkingHost } = await import('./session-terminal-surfaces.tsx');
const { useDesktopPetConfig } = await import('./desktop-pet-publisher.tsx');
await import('./image-preview-store.ts');

test('a launch with no terminal or pet shown asks neither anything, nor purges old previews, before the boot hold lets go', async () => {
  const controller = { setParkingHost() {} };
  function Shell() {
    useLaunchTabMeasurements();
    useDesktopPetConfig();
    return React.createElement(SessionTerminalParkingHost, { controller });
  }
  await act(async () => root.render(React.createElement(Shell)));
  await act(async () => new Promise((resolve) => queueMicrotask(resolve)));
  assert.ok(!timers.some(({ delay }) => delay === 3500), 'no launch tab measurement timers outside a measured boot');
  for (const { callback } of timers.splice(0)) callback();
  await act(async () => new Promise((resolve) => queueMicrotask(resolve)));
  assert.deepEqual(asked, [], 'no shell probe, pet setting or preview purge during the launch');

  // Released with no conversation painted (a window that shows only a file): the purge still runs.
  await act(async () => releaseStartupReads());
  await act(async () => new Promise((resolve) => queueMicrotask(resolve)));
  for (const { callback } of timers.splice(0)) callback();
  assert.deepEqual(asked.sort(), ['getDesktopPetConfig', 'previewDatabase'], 'after the hold; still no shell probe');
  await act(async () => root.unmount());
});
