import assert from 'node:assert/strict';
import { EventEmitter } from 'node:events';
import { registerHooks } from 'node:module';
import { test } from 'node:test';

import { createComputerPresence } from '../computer/presence/mirror.ts';
import { ENGINE_NOTIFICATION_METHODS, ENGINE_REQUEST_METHODS } from './browser-engine/methods.ts';
import { serveLazyBrowserEngine } from './browser-engine-lazy.ts';
import { createInterceptTable } from './browser-engine/session.ts';

registerHooks({
  resolve(specifier, context, next) {
    return specifier === 'electron'
      ? {
          url: 'data:text/javascript,export default "";export const screen = {};export const BrowserWindow = { getAllWindows: () => [] };export const app = {};',
          shortCircuit: true,
        }
      : next(specifier, context);
  },
});

const { createDesktopHost } = await import('./index.ts');
const { createComputerSwitch } = await import('./computer-scope.ts');
const { registerComputerHost } = await import('./register-s3.ts');

function fakeConnection() {
  const requests = new Map();
  const notifications = new Map();
  const closers = [];
  const sent = { requests: [], notifications: [], binary: [] };
  const connection = {
    request: async (method, params) => {
      sent.requests.push([method, params]);
      return {};
    },
    notify: (method, params) => sent.notifications.push([method, params]),
    sendBinary: (frame) => sent.binary.push(frame),
    handleRequest: (method, handler) => requests.set(method, handler),
    handleNotification: (method, handler) => notifications.set(method, handler),
    servedMethods: () => [...requests.keys(), ...notifications.keys()].sort(),
    onClose: (listener) => closers.push(listener),
  };
  return {
    connection,
    requests,
    notifications,
    sent,
    call: (method, params, signal = new AbortController().signal) => requests.get(method)(params, signal),
    push: (method, params) => notifications.get(method)(params),
    close: () => {
      for (const listener of closers) listener();
    },
  };
}

function makeEnginePorts() {
  const guests = [];
  const state = {
    onChange: () => () => {},
    pageId: (guest) => guest.pageId,
    for: (guest) => ({ pageId: guest.pageId }),
    slot: () => ({}),
    redactText: (_guest, text) => text,
  };
  return {
    base: {
      state,
      sessions: {
        visibleGuests: () => guests,
        allBackgroundEntries: () => [],
        backgroundPages: () => new Map(),
        sessionIdForGuest: () => undefined,
        currentGuest: () => undefined,
      },
      cdp: {},
      display: { isShown: () => true },
      documents: { collect: Object.assign(async () => [], { byFrame: async () => [] }) },
      urls: { validatedAgentUrl: async (raw) => raw },
      urlPolicy: {},
      partition: { session: {}, downloadLedger: { downloadsForSession: () => [] } },
      engineIntercept: createInterceptTable(),
      engineLane: { bind: () => () => {} },
    },
    tools: {
      dialogs: { handleDialog: async () => ({}) },
      input: {},
      snapshots: {},
      screenshots: {},
      refPoints: {},
    },
    lifecycle: {
      restoreSession: async () => {},
    },
    tabs: {},
    taskLifecycle: {},
    signIn: {},
    emulation: {},
    traceDirectory: () => '/traces',
    processMemoryMb: () => undefined,
  };
}

test('serveLazyBrowserEngine registers every engine method synchronously and resolves ports on first call', async () => {
  const wire = fakeConnection();
  let resolvePorts;
  let portCalls = 0;
  const lazy = serveLazyBrowserEngine(wire.connection, () => {
    portCalls += 1;
    return new Promise((resolve) => {
      resolvePorts = resolve;
    });
  });

  for (const method of ENGINE_REQUEST_METHODS) {
    assert.ok(wire.requests.has(method), `${method} registered synchronously`);
  }
  for (const method of ENGINE_NOTIFICATION_METHODS) {
    assert.ok(wire.notifications.has(method), `${method} registered synchronously`);
  }
  assert.equal(portCalls, 0, 'ports not requested before first call');
  assert.equal(lazy.engineMode(), false, 'engine mode off before first call');

  const firstCall = wire.call('host/browser/pages/list', { sessionId: 's1' });
  await Promise.resolve();
  assert.equal(portCalls, 1, 'ports requested once first engine call arrives');
  resolvePorts(makeEnginePorts());
  const listed = await firstCall;
  assert.deepEqual(listed, { pages: [] });
  assert.equal(lazy.engineMode(), true, 'engine mode engaged after first call');
});

test('createDesktopHost claims without loading browser/visualize and serves first commands once resolved', async () => {
  const wire = fakeConnection();
  let browserLoads = 0;
  let visualizeLoads = 0;
  let loadedBrowser = null;
  let loadedVisualize = null;
  const lifecycle = [];

  const makeBrowserRole = () => ({
    runner: {
      execute: async (command) => ({ ok: true, action: command.action }),
      begin: () => lifecycle.push('begin'),
      ready: () => lifecycle.push('ready'),
      inactive: () => lifecycle.push('inactive'),
      end: () => lifecycle.push('end'),
    },
    view: {
      remoteBrowserStream: async () => () => {},
      remoteBrowserControl: async () => null,
      streamedPage: () => null,
    },
    tabs: {
      remoteTabsWatch: (on) => {
        lifecycle.push(`watch:${on}`);
        return on ? [{ id: 'p1', title: 'Lazy', url: 'https://example.test/', loading: false }] : [];
      },
    },
    remote: async () => null,
    liveControl: { resize: async () => {}, widenVideo: () => {} },
    engine: makeEnginePorts(),
  });

  const makeVisualize = () => ({
    execute: async (command) => ({ ran: command.action }),
    exportForDevice: async () => null,
    snapshot: () => [],
  });

  const host = createDesktopHost({
    connection: wire.connection,
    hostId: 'lazy-host',
    browserLoaded: () => loadedBrowser,
    browser: async () => {
      browserLoads += 1;
      await Promise.resolve();
      loadedBrowser ??= makeBrowserRole();
      return loadedBrowser;
    },
    visualizeLoaded: () => loadedVisualize,
    visualize: async () => {
      visualizeLoads += 1;
      await Promise.resolve();
      loadedVisualize ??= makeVisualize();
      return loadedVisualize;
    },
    onVisualizePublishFailed: () => {},
    onBrowserViewFailed: () => {},
    files: () => ({ captureFileSnapshot: async () => ({}), trashItem: async () => {} }),
    resolveProxy: async () => 'DIRECT',
    computer: {
      mirror: createComputerPresence({ notifyPointerReleased: () => {}, now: () => 1 }),
      permissions: {
        read: async () => ({ screen_capture: true, accessibility: true, input: true }),
        request: () => {},
      },
      environment: {
        ready: new Promise(() => {}),
        sources: () => ({ power: new EventEmitter(), screen: new EventEmitter() }),
      },
      desktopHostScreen: () => null,
      desktopHostCommand: () => null,
      desktopHostProcessFate: () => null,
      computerSwitch: createComputerSwitch(true),
    },
    notifications: {
      createNotification: () => ({ on: () => {}, show: () => {}, close: () => {} }),
      activate: () => {},
      showsThread: () => false,
      diagnostic: () => {},
      translate: (k) => k,
      isSupported: () => true,
      idleSeconds: () => 0,
    },
    updater: {
      check: async () => ({ status: 'idle' }),
      getState: () => ({ status: 'idle' }),
      confirmBusy: () => false,
      install: () => {},
    },
  });

  await host.claim();
  assert.equal(browserLoads, 0, 'claim does not force browser load');
  assert.equal(visualizeLoads, 0, 'claim does not force visualize load');

  // Aborted command while browser loads lazily rejects without invoking runner.
  const abort = new AbortController();
  const aborted = wire.call('host/browser/command', { action: 'wait', threadId: 't1' }, abort.signal);
  abort.abort();
  await assert.rejects(aborted);

  // First live browser command succeeds seamlessly.
  const browserResult = await wire.call('host/browser/command', { action: 'status', threadId: 't1' });
  assert.deepEqual(browserResult, { ok: true, action: 'status' });
  assert.ok(browserLoads >= 1);

  // Attaching the lazily created browser after claim syncs lifecycle and remote tabs.
  host.attachBrowser(loadedBrowser);
  assert.deepEqual(lifecycle, ['begin', 'ready', 'watch:true']);

  // First visualize command loads lazily and returns result.
  const visResult = await wire.call('host/visualize/command', { sessionId: 's1', cwd: '/p', action: 'open' });
  assert.deepEqual(visResult, { ran: 'open' });
  assert.equal(visualizeLoads, 1);
});

test('P2: registerComputerHost resets cached load promise on failure so a subsequent call succeeds', async () => {
  const wire = fakeConnection();
  let beforeAttempts = 0;
  let moduleAttempts = 0;
  const stop = registerComputerHost(wire.connection, {
    mirror: createComputerPresence({ notifyPointerReleased: () => {}, now: () => 1 }),
    beforeLoad: async () => {
      beforeAttempts += 1;
      if (beforeAttempts === 1) throw new Error('transient beforeLoad failure');
    },
    loadHandlersModule: async () => {
      moduleAttempts += 1;
      if (moduleAttempts === 1) throw new Error('transient module import failure');
      return {
        registerComputerHandlers(virtual) {
          virtual.handleRequest('host/computer/displays', async () => [{ id: 'ok', width: 1280, height: 720 }]);
        },
      };
    },
    permissions: { read: async () => ({ screen_capture: true, accessibility: true, input: true }), request: () => {} },
    environment: {
      ready: new Promise(() => {}),
      sources: () => ({ power: new EventEmitter(), screen: new EventEmitter() }),
    },
    desktopHostScreen: () => null,
    desktopHostCommand: () => null,
    desktopHostProcessFate: () => null,
    computerSwitch: createComputerSwitch(true),
  });

  await assert.rejects(wire.call('host/computer/displays', {}), /transient beforeLoad failure/);
  await assert.rejects(wire.call('host/computer/displays', {}), /transient module import failure/);
  const displays = await wire.call('host/computer/displays', {});
  assert.deepEqual(displays, [{ id: 'ok', width: 1280, height: 720 }]);
  assert.equal(beforeAttempts, 3);
  assert.equal(moduleAttempts, 2);
  stop();
});
