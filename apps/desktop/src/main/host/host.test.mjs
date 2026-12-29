import assert from 'node:assert/strict';
import { EventEmitter } from 'node:events';
import { registerHooks } from 'node:module';
import { test } from 'node:test';

import {
  normalizeBrowserCredentialId,
  normalizeBrowserHistoryQuery,
  normalizeBrowserImportRequest,
  normalizeRemoteBrowserTabId,
} from '../../shared/remote-browser.ts';
import { normalizeRemoteTabUrl } from '../remote-browser-methods.ts';
import { withHumanOnlyApproval } from '../human-only-approval.ts';
import { createComputerPresence } from '../computer/presence/mirror.ts';
import { toBrowserCommand } from './browser-command.ts';
import { encodeMediaFrame } from './media-frame.ts';

// The core computer host's modules (computer-app-windows.ts, computer-command.ts) read Electron's screen and windows
// at import; outside Electron these stand-ins answer (nothing here drives a window).
registerHooks({
  resolve(specifier, context, next) {
    return specifier === 'electron'
      ? {
          url: 'data:text/javascript,export default "";export const screen = {};export const BrowserWindow = { getAllWindows: () => [] };',
          shortCircuit: true,
        }
      : next(specifier, context);
  },
});
const { createDesktopHost } = await import('./index.ts');
const { createComputerSwitch } = await import('./computer-scope.ts');

function pair() {
  const requests = new Map();
  const notifications = new Map();
  const closers = [];
  const sent = { requests: [], notifications: [], binary: [], holds: 0 };
  const connection = {
    request: async (method, params) => {
      sent.requests.push([method, params]);
      if (params?.key === 'visualize' && sent.failVisualize) throw new Error('core refused the state');
      return method === 'host/humanOnly/begin' ? { holdId: `hold-${++sent.holds}` } : {};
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
    sent,
    call: (method, params, signal = new AbortController().signal) => requests.get(method)(params, signal),
    push: (method, params) => notifications.get(method)(params),
    close: () =>
      closers.forEach((listener) => {
        listener();
      }),
  };
}

/** The updater: `state` and `busy` are what a test sets; installs are recorded. */
function updaterFixture(calls) {
  const updater = {
    state: { status: 'ready', version: '2.0.0' },
    busy: false,
    checkResult: { checked: true },
    check: async () => updater.checkResult,
    getState: () => updater.state,
    confirmBusy: async () => {
      calls.updates.push('confirmBusy');
      if (updater.busy) updater.state = { status: 'ready', version: '2.0.0', busy: true };
      return updater.busy;
    },
    install: async (confirmed) => void calls.updates.push(`install:${confirmed}`),
  };
  calls.updater = updater;
  return updater;
}

const flush = () => new Promise((resolve) => setImmediate(resolve));

function build(overrides = {}) {
  const wire = pair();
  const calls = {
    viewFailures: [],
    installFailures: [],
    updates: [],
    publishFailures: [],
    remote: [],
    controls: [],
    stream: [],
    executed: [],
    exported: [],
    panel: [],
    lifecycle: [],
    toasts: [],
    sounds: 0,
    activations: 0,
    captured: [],
    computerOff: false,
  };
  const clicks = [];
  const shows = [];
  const host = createDesktopHost({
    connection: wire.connection,
    hostId: 'host-1',
    browser: () => ({
      runner: {
        execute: async (command, signal) => {
          calls.executed.push(command);
          if (command.action === 'evaluate') throw new Error('failed at https://u:secret@x.test/');
          if (command.action === 'wait')
            await new Promise((_resolve, reject) =>
              signal.addEventListener('abort', () => reject(new Error('aborted')))
            );
          return { text: 'ok' };
        },
        begin: () => calls.lifecycle.push('begin'),
        ready: () => calls.lifecycle.push('ready'),
        inactive: () => calls.lifecycle.push('inactive'),
        end: () => calls.lifecycle.push('end'),
      },
      view: {
        remoteBrowserStream: async (id, options) => {
          if (calls.failStream) throw new Error('no page');
          calls.stream.push([id, options]);
        },
        remoteBrowserControl: async (id, control) => {
          calls.controls.push([id, control]);
          if (control.type === 'navigate') throw new Error('refused https://u:secret@x.test/');
        },
      },
      remote: async (method, args) => {
        calls.remote.push([method, args]);
        // `release` answers nothing (BrowserHost.releaseSession returns void).
        return method === 'release' ? undefined : [{ method }];
      },
      tabs: {
        remoteTabsWatch: (on) => {
          calls.lifecycle.push(`watch:${on}`);
          return [{ id: 'main-browser-1', title: 'T', url: 'https://a.test/', loading: false }];
        },
      },
    }),
    onVisualizePublishFailed: (error) => calls.publishFailures.push(error.message),
    onBrowserViewFailed: (error) => calls.viewFailures.push(error.message),
    onUpdaterInstallFailed: (error) => calls.installFailures.push(error.message),
    visualize: () => ({
      execute: async (command) => ({ text: 'ran', command }),
      command: async (command) => {
        calls.panel.push(command);
        return command.action === 'thumbnail' ? { thumbnail: 'data:image/png;base64,AAAA' } : undefined;
      },
      exportForDevice: async (command) => {
        calls.exported.push(command);
        return { path: '/tmp/mixdog-visualize-export-a/pane.png' };
      },
      paneText: async (_sessionId, tabId) => ({ text: tabId === 'long' ? `${'x'.repeat(39_999)}😀end` : 'graph TD' }),
      snapshot: () => [{ sessionId: 's1', tabs: [], active: null }],
    }),
    files: () => ({
      captureFileSnapshot: async (root, rel, grant) => ({ root, rel, grant }),
    }),
    resolveProxy: async (url) =>
      url.includes('bad') ? Promise.reject(new Error('PAC http://u:p@pac/x')) : `PROXY ${url}`,
    computer: {
      mirror: createComputerPresence({ notifyPointerReleased: () => {}, now: () => 1 }),
      permissions: { read: () => ({}), request: () => undefined },
      environment: {
        ready: new Promise(() => {}),
        sources: () => ({ power: new EventEmitter(), screen: new EventEmitter() }),
      },
      desktopHostCommand: () => null,
      desktopHostProcessFate: () => null,
      computerSwitch: createComputerSwitch(true),
      desktopHostScreen: () =>
        calls.computerOff
          ? null
          : {
              assertPublic: (command) => {
                if (command?.action === 'launch')
                  throw new Error('invalid_action: computer bridge action is not available');
              },
              answer: async (command) => {
                calls.captured.push(command);
                return command.screen === 9
                  ? { ok: false, error: 'screen must be an integer from 0 to 0' }
                  : { ok: true, value: { text: '{"ok":true}', image: { mimeType: 'image/jpeg', data: 'AA==' } } };
              },
              displays: () => [{ index: 0, id: '1', primary: true, scale_factor: 1, width: 2, height: 2 }],
            },
    },
    notifications: {
      createNotification: (content) => {
        const toast = {
          content,
          show() {},
          on: (event, fn) => {
            if (event === 'click') clicks.push(fn);
            if (event === 'show') shows.push(fn);
          },
        };
        calls.toasts.push(toast);
        return toast;
      },
      playSound: async () => void calls.sounds++,
      activate: () => void calls.activations++,
      isSupported: () => true,
      idleSeconds: () => 42,
    },
    updater: updaterFixture(calls),
    ...overrides,
  });
  return { wire, host, calls, clicks, shows };
}

test('a browser command runs on the thread as session and answers the tool result', async () => {
  const { wire, calls } = build();
  const result = await wire.call('host/browser/command', {
    action: 'snapshot',
    input: { turn_id: 3 },
    threadId: 'th1',
  });
  assert.deepEqual(result, { text: 'ok' });
  assert.deepEqual(calls.executed[0], { turn_id: 3, action: 'snapshot', session_id: 'th1' });
});

test('a failing command is an error with the message redacted', async () => {
  const { wire } = build();
  await assert.rejects(
    wire.call('host/browser/command', { action: 'evaluate', threadId: 't' }),
    (error) => error.code === -32000 && !error.message.includes('secret')
  );
  assert.throws(
    () => toBrowserCommand({ input: {} }),
    (error) => error.code === -32602
  );
});

test('an abandoned command aborts and a closed claimed connection stops the browser', async () => {
  const { wire, host, calls } = build();
  await host.claim();
  // The claim names every host/* method this desktop serves.
  assert.deepEqual(wire.sent.requests[0], [
    'host/claim',
    { hostId: 'host-1', serves: wire.connection.servedMethods() },
  ]);
  assert.ok(wire.sent.requests[0][1].serves.includes('host/browser/command'));
  assert.deepEqual(calls.lifecycle, ['begin', 'ready', 'watch:true']);
  assert.deepEqual(wire.sent.requests[1], [
    'host/state/set',
    {
      key: 'browserTabs',
      value: { tabs: [{ id: 'main-browser-1', title: 'T', url: 'https://a.test/', loading: false }] },
    },
  ]);
  await host.publishRemoteTabs([]);
  assert.deepEqual(
    wire.sent.requests[3][1],
    { key: 'loginTakeover', value: {} },
    'no hand-over of an earlier run stays'
  );
  assert.equal(wire.sent.requests[4][1].key, 'visualize', 'the visualize state follows the claim');
  assert.deepEqual(wire.sent.requests[5], ['host/state/set', { key: 'browserTabs', value: { tabs: [] } }]);
  const abort = new AbortController();
  const pending = wire.call('host/browser/command', { action: 'wait', threadId: 't' }, abort.signal);
  abort.abort();
  await assert.rejects(pending);
  wire.close();
  // The named background pages survive the reconnect: the runner is neither ended nor its reclaim stopped.
  assert.deepEqual(calls.lifecycle.slice(3), ['watch:false']);
});

test('view frames start the lease, send X17 JPEG frames only while viewed, and stop on off', async () => {
  const { wire, host, calls } = build();
  const request = { maxWidth: 800, maxHeight: 600, video: { intervalMs: 30, light: false } };
  // A notification in the protocol (server → host): pushed, never answered.
  wire.push('host/browser/viewFrames', { tabId: 's1', streamId: 7, on: true, request });
  await flush();
  assert.deepEqual(calls.stream, [['s1', request]]);
  const frame = (sessionId, extra = {}) => ({
    sessionId,
    width: 640,
    height: 480,
    image: { mimeType: 'image/jpeg', data: Buffer.from([1, 2, 3]).toString('base64') },
    ...extra,
  });
  await host.publishRemoteFrame(frame('other'));
  await host.publishRemoteFrame(frame('s1', { fitSettled: true }));
  assert.equal(wire.sent.binary.length, 1);
  assert.deepEqual(
    [...wire.sent.binary[0]],
    [...encodeMediaFrame({ flags: 1, streamId: 7, width: 640, height: 480 }, Uint8Array.of(1, 2, 3))]
  );
  assert.deepEqual([...wire.sent.binary[0].slice(0, 16)], [1, 1, 0, 0, 0, 7, 2, 128, 1, 224, 1, 0, 0, 0, 0, 0]);
  wire.push('host/browser/viewFrames', { tabId: 's1', streamId: 7, on: false });
  await flush();
  assert.deepEqual(calls.stream.at(-1), ['s1', null]);
  await host.publishRemoteFrame(frame('s1'));
  assert.equal(wire.sent.binary.length, 1);
  // An invalid notification throws at the handler; a stream that cannot start is reported.
  assert.throws(
    () => wire.push('host/browser/viewFrames', { tabId: 's1', on: true }),
    (e) => e.code === -32602
  );
});

test('system proxy answers rules for http(s) origins and a failure by name only', async () => {
  const { wire } = build();
  assert.deepEqual(await wire.call('host/systemProxy/resolve', { url: 'https://api.test/v1?x=1' }), {
    rules: 'PROXY https://api.test',
  });
  await assert.rejects(wire.call('host/systemProxy/resolve', { url: 'file:///x' }), (error) => error.code === -32602);
  await assert.rejects(
    wire.call('host/systemProxy/resolve', { url: 'https://bad.test' }),
    (error) => error.message === 'Error'
  );
});

test('computer reads answer the host reply as it is, its refusal by message, and nothing while Computer Use is off', async () => {
  const { wire, calls } = build();
  const command = { action: 'capture', mode: 'vision', screen: 0, session_id: 's1' };
  assert.deepEqual(await wire.call('host/computer/capture', { command }), {
    text: '{"ok":true}',
    image: { mimeType: 'image/jpeg', data: 'AA==' },
  });
  assert.deepEqual(calls.captured, [command]);
  await assert.rejects(
    wire.call('host/computer/capture', { command: { ...command, screen: 9 } }),
    (error) => error.code === -32000 && error.message === 'screen must be an integer from 0 to 0'
  );
  await assert.rejects(
    wire.call('host/computer/capture', { command: { action: 'launch' } }),
    (error) => error.code === -32602
  );
  await assert.rejects(
    wire.call('host/computer/capture', { command: { action: 'list_windows' } }),
    (error) => error.code === -32602
  );
  assert.deepEqual(await wire.call('host/computer/displays', {}), [
    { index: 0, id: '1', primary: true, scale_factor: 1, width: 2, height: 2 },
  ]);
  calls.computerOff = true;
  const unavailable = (error) => error.code === -32000 && error.message.startsWith('computer use is unavailable;');
  await assert.rejects(wire.call('host/computer/capture', { command }), unavailable);
  await assert.rejects(wire.call('host/computer/displays', {}), unavailable);
});

test('a human-only approval holds the core over the host connection until it ends', async () => {
  const { wire } = build();
  const begin = ['host/humanOnly/begin', { label: 'Allow all actions' }];
  const answered = await withHumanOnlyApproval(
    async () => {
      assert.deepEqual(wire.sent.requests, [begin], 'held before the dialog opens');
      return 'answered';
    },
    undefined,
    'Allow all actions'
  );
  assert.equal(answered, 'answered');
  assert.deepEqual(wire.sent.requests, [begin, ['host/humanOnly/end', { holdId: 'hold-1' }]]);
});

test('a dialog still open when the connection closes holds the core again at the next claim', async () => {
  const { wire, host } = build();
  const begin = ['host/humanOnly/begin', { label: 'Allow all actions' }];
  const holds = () => wire.sent.requests.filter(([method]) => method.startsWith('host/humanOnly/'));
  let close;
  const approval = withHumanOnlyApproval(
    () => new Promise((resolve) => (close = resolve)),
    undefined,
    'Allow all actions'
  );
  await flush();
  assert.deepEqual(holds(), [begin]);
  // The core ended hold-1 with the connection; the next claim declares the dialog again first.
  wire.close();
  await host.claim();
  assert.deepEqual(wire.sent.requests.slice(0, 2), [begin, begin]);
  assert.equal(wire.sent.requests[2][0], 'host/claim');
  close('answered');
  assert.equal(await approval, 'answered');
  assert.deepEqual(
    holds(),
    [begin, begin, ['host/humanOnly/end', { holdId: 'hold-2' }]],
    'only the live hold is ended'
  );
  // Nothing is open any more: a later claim declares nothing.
  wire.close();
  await host.claim();
  assert.equal(holds().length, 3);
});

test('a shown notification plays its sound and a click reports the thread', () => {
  const { wire, calls, clicks, shows } = build();
  wire.push('host/notification/show', { title: 'T', body: 'B', threadId: 'th9', sound: 'default', volume: 50 });
  assert.deepEqual(calls.toasts[0].content, { title: 'T', body: 'B' });
  // The sound belongs to the toast the OS showed: it plays when the toast's `show` event fires.
  assert.equal(calls.sounds, 0);
  shows.forEach((fn) => {
    fn();
  });
  assert.equal(calls.sounds, 1);
  clicks.forEach((fn) => {
    fn();
  });
  assert.equal(calls.activations, 1);
  assert.deepEqual(wire.sent.notifications, [['host/notification/clicked', { threadId: 'th9' }]]);
});

test('non-tool browser requests get the argument checks, and a malformed one gets the normalizer message', async () => {
  const { wire, calls } = build();
  const call = (action, input, threadId = 'th1') => wire.call('host/browser/command', { action, input, threadId });
  const nodeMessage = (run) => {
    try {
      run();
    } catch (error) {
      return error.message;
    }
    throw new Error('expected a throw');
  };
  // Malformed values: invalid params carrying exactly the message the normalizer throws.
  const bad = [
    ['history', { query: 'x'.repeat(501) }, () => normalizeBrowserHistoryQuery('x'.repeat(501))],
    ['history', { query: 7 }, () => normalizeBrowserHistoryQuery(7)],
    ['release', { id: 'not-main' }, () => normalizeRemoteBrowserTabId('not-main')],
    ['credentialFill', { credentialId: 'zz' }, () => normalizeBrowserCredentialId('zz')],
    ['tabOpen', { url: '' }, () => normalizeRemoteTabUrl('')],
    ['importStart', {}, () => normalizeBrowserImportRequest({})],
  ];
  for (const [action, input, node] of bad) {
    await assert.rejects(call(action, input), (error) => {
      assert.equal(error.code, -32602);
      assert.equal(error.message, nodeMessage(node));
      return true;
    });
  }
  assert.deepEqual(calls.remote, [], 'nothing malformed reaches the window process');
  // Well-formed: the arguments are forwarded unchanged.
  assert.deepEqual(await call('history', { query: 'docs' }), [{ method: 'history' }]);
  await call('tabOpen', { url: 'https://a.test/' });
  await call('release', { id: 'main-browser-1' });
  await call('credentialFill', { credentialId: 'a'.repeat(24) });
  await call('credentialSuggestions');
  assert.deepEqual(calls.remote, [
    ['history', ['docs']],
    ['tabOpen', ['https://a.test/']],
    ['release', ['main-browser-1']],
    ['credentialFill', ['th1', 'a'.repeat(24)]],
    ['credentialSuggestions', ['th1']],
  ]);
  assert.deepEqual(calls.executed, [], 'none of these is a tool action');
});

test('update install answers the state taken before installing, and installs only when ready and not held', async () => {
  const flush = () => new Promise((resolve) => setImmediate(resolve));
  const { wire, calls } = build();
  const { updater } = calls;
  // Ready, unconfirmed, nothing running: the ready state is answered, then it installs.
  assert.deepEqual(await wire.call('host/update/command', { action: 'install' }), {
    status: 'ready',
    version: '2.0.0',
  });
  assert.deepEqual(calls.updates, ['confirmBusy'], 'the install waits until the caller is answered');
  await flush();
  assert.deepEqual(calls.updates, ['confirmBusy', 'install:false']);
  // Busy (agent tasks running): the answer is the state saying why, and nothing installs.
  calls.updates.length = 0;
  updater.busy = true;
  assert.deepEqual(await wire.call('host/update/command', { action: 'install' }), {
    status: 'ready',
    version: '2.0.0',
    busy: true,
  });
  await flush();
  assert.deepEqual(calls.updates, ['confirmBusy']);
  // Confirmed: installs past the busy state without asking.
  calls.updates.length = 0;
  updater.state = { status: 'ready', version: '2.0.0' };
  await wire.call('host/update/command', { action: 'install', confirmed: true });
  await flush();
  assert.deepEqual(calls.updates, ['install:true']);
  // Not ready (downloading, idle, disabled): the state is answered and nothing installs.
  calls.updates.length = 0;
  updater.state = { status: 'downloading' };
  assert.deepEqual(await wire.call('host/update/command', { action: 'install', confirmed: true }), {
    status: 'downloading',
  });
  await flush();
  assert.deepEqual(calls.updates, []);
});
