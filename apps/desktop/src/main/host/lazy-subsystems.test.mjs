import assert from 'node:assert/strict';
import { EventEmitter } from 'node:events';
import { registerHooks } from 'node:module';
import { test } from 'node:test';

import { createComputerPresence } from '../computer/presence/mirror.ts';
import { ENGINE_NOTIFICATION_METHODS, ENGINE_REQUEST_METHODS } from './browser-engine/methods.ts';
import { serveLazyBrowserEngine } from './browser-engine-lazy.ts';
import { createInterceptTable } from './browser-engine/session.ts';
import { registerScreenIndicatorHost } from './screen-indicator.ts';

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

test('registerComputerHost invokes beforeLoad lazily and awaits async desktopHost sources', async () => {
  const wire = fakeConnection();
  let beforeLoads = 0;
  let commandCalls = 0;
  const stop = registerComputerHost(wire.connection, {
    mirror: createComputerPresence({ notifyPointerReleased: () => {}, now: () => 1 }),
    beforeLoad: async () => {
      beforeLoads += 1;
      await Promise.resolve();
    },
    permissions: {
      read: async () => ({ screen_capture: true, accessibility: true, input: true }),
      request: async () => {},
    },
    environment: {
      ready: new Promise(() => {}),
      sources: () => ({ power: new EventEmitter(), screen: new EventEmitter() }),
    },
    desktopHostScreen: async () => ({
      assertPublic: () => {},
      answer: async () => ({ ok: true }),
      displays: async () => [{ id: 'd1', width: 1920, height: 1080 }],
    }),
    desktopHostCommand: async () => {
      commandCalls += 1;
      await Promise.resolve();
      return {
        assertPublic: () => {},
        answerBridgeCommand: async () => ({ ok: true, value: { text: 'done' } }),
      };
    },
    desktopHostProcessFate: async () => ({
      readProcessFate: async () => ({ alive: true }),
    }),
    computerSwitch: createComputerSwitch(true),
  });

  assert.equal(beforeLoads, 0, 'beforeLoad does not run at registration');
  const displays = await wire.call('host/computer/displays', {});
  assert.equal(beforeLoads, 1, 'beforeLoad runs before first lazy computer handler');
  assert.deepEqual(displays, [{ id: 'd1', width: 1920, height: 1080 }]);

  const cmd = await wire.call('host/computer/command', { command: { action: 'ping' } });
  assert.equal(commandCalls, 1);
  assert.equal(cmd.ok, true);
  assert.equal(cmd.text, 'done');
  stop();
});

test('registerScreenIndicatorHost handles update and hide arriving while async show is loading', async () => {
  const wire = fakeConnection();
  const calls = [];
  let resolveShow;
  const closeAll = registerScreenIndicatorHost(wire.connection, (options) => {
    calls.push(['show', options.deviceLabel]);
    return new Promise((resolve) => {
      resolveShow = resolve;
    });
  });

  const showReq = wire.call('host/screen/indicator', {
    state: 'show',
    screenId: '1',
    clientLabel: 'Phone A',
    controlling: false,
  });
  await wire.call('host/screen/indicator', {
    state: 'update',
    screenId: '1',
    clientLabel: 'Phone B',
    controlling: true,
  });
  const handle = {
    update: (label) => calls.push(['update', label]),
    close: () => calls.push(['close']),
  };
  resolveShow(handle);
  await showReq;
  assert.deepEqual(calls, [
    ['show', 'Phone A'],
    ['update', 'Phone B'],
  ]);

  // Hide arriving while a second show is in flight closes the resolved handle cleanly.
  calls.length = 0;
  const showReq2 = wire.call('host/screen/indicator', {
    state: 'show',
    screenId: '2',
    clientLabel: 'Phone C',
    controlling: false,
  });
  await wire.call('host/screen/indicator', { state: 'hide', screenId: '2' });
  resolveShow(handle);
  await showReq2;
  assert.deepEqual(calls, [['show', 'Phone C'], ['close']]);
  closeAll();
});

test('P1b: registerScreenIndicatorHost stays usable across two reconnects (onClose does not latch)', async () => {
  const wire = fakeConnection();
  const events = [];
  let seq = 0;
  registerScreenIndicatorHost(wire.connection, async (options) => {
    const id = ++seq;
    events.push(['show', id, options.deviceLabel]);
    return {
      update: (label) => events.push(['update', id, label]),
      close: () => events.push(['close', id]),
    };
  });

  // Connection 1: show then disconnect.
  await wire.call('host/screen/indicator', {
    state: 'show',
    screenId: '1',
    clientLabel: 'Phone 1',
    controlling: false,
  });
  assert.deepEqual(events, [['show', 1, 'Phone 1']]);
  wire.close();
  assert.deepEqual(events, [
    ['show', 1, 'Phone 1'],
    ['close', 1],
  ]);

  // Reconnect 1: indicator must stay open (not immediately closed by latched state).
  events.length = 0;
  await wire.call('host/screen/indicator', { state: 'show', screenId: '1', clientLabel: 'Phone 2', controlling: true });
  assert.deepEqual(events, [['show', 2, 'Phone 2']]);
  wire.close();
  assert.deepEqual(events, [
    ['show', 2, 'Phone 2'],
    ['close', 2],
  ]);

  // Reconnect 2: still works after a second disconnect.
  events.length = 0;
  await wire.call('host/screen/indicator', { state: 'show', screenId: '1', clientLabel: 'Phone 3', controlling: true });
  await wire.call('host/screen/indicator', {
    state: 'update',
    screenId: '1',
    clientLabel: 'Phone 3b',
    controlling: true,
  });
  assert.deepEqual(events, [
    ['show', 3, 'Phone 3'],
    ['update', 3, 'Phone 3b'],
  ]);
  wire.close();
  assert.deepEqual(events, [
    ['show', 3, 'Phone 3'],
    ['update', 3, 'Phone 3b'],
    ['close', 3],
  ]);
});

test('P1c: registerComputerHost runs lazy handler close hooks on every reconnect, even after a pre-load drop', async () => {
  const wire = fakeConnection();
  let closeCalls = 0;
  let registrations = 0;
  const stop = registerComputerHost(wire.connection, {
    mirror: createComputerPresence({ notifyPointerReleased: () => {}, now: () => 1 }),
    loadHandlersModule: async () => ({
      registerComputerHandlers(virtual) {
        registrations += 1;
        virtual.onClose(() => {
          closeCalls += 1;
        });
        virtual.handleRequest('host/computer/displays', async () => [{ id: 'd1', width: 1920, height: 1080 }]);
      },
    }),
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

  // Drop before first load must not cause the later-registered closer to fire immediately on registration.
  wire.close();
  assert.equal(closeCalls, 0);

  await wire.call('host/computer/displays', {});
  assert.equal(registrations, 1);
  assert.equal(closeCalls, 0, 'closer does not fire immediately after an earlier pre-load disconnect');

  // First drop after load.
  wire.close();
  assert.equal(closeCalls, 1, 'closer runs on first disconnect after load');

  // Second drop after reconnect.
  await wire.call('host/computer/displays', {});
  wire.close();
  assert.equal(closeCalls, 2, 'closer runs again on second disconnect (not spliced away)');
  stop();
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

test('P2 & P3: serveLazyBrowserEngine retries after module load rejection and recreates engine on notification base change', async () => {
  const wire = fakeConnection();
  let moduleAttempts = 0;
  const created = [];
  const fakeModule = {
    createBrowserEngine(_connection, ports) {
      let engaged = false;
      const lane = {
        base: ports.base,
        stopped: 0,
        notificationsReceived: [],
        engage: () => {
          engaged = true;
        },
        engaged: () => engaged,
        stop: () => {
          engaged = false;
          lane.stopped += 1;
        },
        requests: new Map([['host/browser/pages/list', async () => ({ pages: [ports.base.id] })]]),
        notifications: new Map([['host/browser/lease/release', (params) => lane.notificationsReceived.push(params)]]),
      };
      created.push(lane);
      return lane;
    },
  };

  let currentPorts = { base: { id: 'win-1' } };
  serveLazyBrowserEngine(wire.connection, () => currentPorts, {
    loadEngineModule: async () => {
      moduleAttempts += 1;
      if (moduleAttempts === 1) throw new Error('transient engine import failure');
      return fakeModule;
    },
  });

  await assert.rejects(wire.call('host/browser/pages/list', {}), /transient engine import failure/);
  assert.equal(moduleAttempts, 1);

  const first = await wire.call('host/browser/pages/list', {});
  assert.deepEqual(first, { pages: ['win-1'] });
  assert.equal(moduleAttempts, 2);
  assert.equal(created.length, 1);

  // Window recreated: ports() now returns a new base; notification fast path must swap lanes.
  currentPorts = { base: { id: 'win-2' } };
  wire.push('host/browser/lease/release', { sessionId: 's1' });
  assert.equal(created.length, 2, 'new engine lane created for new base');
  assert.equal(created[0].stopped, 1, 'previous engine lane stopped on base change');
  assert.deepEqual(created[1].notificationsReceived, [{ sessionId: 's1' }]);
});
