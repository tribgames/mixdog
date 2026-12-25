import assert from 'node:assert/strict';
import { mkdtempSync, rmSync } from 'node:fs';
import { registerHooks } from 'node:module';
import { tmpdir } from 'node:os';
import { join } from 'node:path';
import test from 'node:test';

const userData = mkdtempSync(join(tmpdir(), 'mixdog-host-events-'));
process.env.MIXDOG_DATA_DIR = join(userData, 'data');
test.after(() => rmSync(userData, { recursive: true, force: true }));

const emitter = () => ({ on() {}, once() {}, off() {}, removeListener() {} });
const named = ['BaseWindow', 'BrowserWindow', 'Menu', 'MenuItem', 'Notification', 'WebContentsView'];
const plain = ['clipboard', 'contentTracing', 'crashReporter', 'desktopCapturer', 'dialog', 'globalShortcut', 'net'];
globalThis.__hostEventsElectron = {
  ...Object.fromEntries(named.map((name) => [name, class {}])),
  ...Object.fromEntries(plain.map((name) => [name, {}])),
  app: {
    ...emitter(),
    getAppPath: () => userData,
    getPath: () => userData,
    userAgentFallback: 'Mixdog/1.0 Chrome/130.0.0.0 Electron/43.0.0',
    isHardwareAccelerationEnabled: () => false,
    getSystemLocale: () => 'en-US',
    getPreferredSystemLanguages: () => ['en-US'],
  },
  ipcMain: { ...emitter(), handle() {}, removeHandler() {} },
  nativeImage: { createFromBuffer: () => ({ isEmpty: () => true }) },
  nativeTheme: emitter(),
  powerMonitor: emitter(),
  powerSaveBlocker: {},
  protocol: {},
  safeStorage: { isEncryptionAvailable: () => false },
  screen: { ...emitter(), getPrimaryDisplay: () => ({ scaleFactor: 1 }), getAllDisplays: () => [] },
  session: { defaultSession: {}, fromPartition: () => ({}) },
  sharedTexture: {},
  shell: {},
  systemPreferences: {},
  utilityProcess: {},
  webContents: { getAllWebContents: () => [], fromFrame: () => null, fromId: () => null },
  webFrameMain: {},
};
const electron = Object.keys(globalThis.__hostEventsElectron)
  .map((name) => `export const ${name}=globalThis.__hostEventsElectron.${name};`)
  .join('');
registerHooks({
  resolve: (specifier, context, next) =>
    specifier === 'electron'
      ? { url: `data:text/javascript,${electron}`, shortCircuit: true }
      : next(specifier, context),
});

test('what the host tells the page of its window is told to the pages of its separate windows', async () => {
  const { createBrowserHost } = await import('./host.ts');
  const sent = [];
  const window = {
    ...emitter(),
    isDestroyed: () => false,
    webContents: {
      ...emitter(),
      isDestroyed: () => false,
      session: { setUserAgent() {} },
      send: (...event) => sent.push(event),
      mainFrame: {},
    },
  };
  const beside = [];
  const host = createBrowserHost(window, {
    hostId: 'host',
    remoteSession: false,
    onRendererEvent: (...event) => beside.push(event),
  });
  host.releaseSession('s1');
  assert.deepEqual(beside, [['mixdog:browser-session-released', 's1', 'gone']]);
  assert.deepEqual(sent, beside);
});
