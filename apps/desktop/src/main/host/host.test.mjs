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
import { createComputerPillSource } from './computer-pill.ts';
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

test('PC dialog marks publish as ids only, are restored on claim, and clear with the last dialog', async () => {
  const { wire, host } = build();
  await host.claim();
  host.reports.browserApprovalSessions(['s1']);
  wire.close();
  await host.claim();
  host.reports.browserApprovalSessions([]);
  const marks = wire.sent.requests.filter(
    ([method, params]) => method === 'host/state/set' && params.key === 'browserDialogApprovalSessions'
  );
  assert.deepEqual(
    marks.map(([, params]) => params.value),
    [[], ['s1'], ['s1'], []]
  );
});

test('open sign-in hand-overs are published for every client, restored on claim, and cleared with the last one', async () => {
  const { wire, host } = build();
  const takeovers = () =>
    wire.sent.requests
      .filter(([method, params]) => method === 'host/state/set' && params.key === 'loginTakeover')
      .map(([, params]) => params.value);
  await host.claim();
  await flush();
  const refused = { s1: { id: 'itm_1', opened: true, refusedProvider: 'Google' } };
  host.reports.loginTakeovers({ s1: { id: 'itm_1', opened: false } });
  await flush();
  // Told in one breath: the core gets the last of them last, whatever was in between.
  host.reports.loginTakeovers({ s1: { id: 'itm_1', opened: true } });
  host.reports.loginTakeovers({ s1: { id: 'itm_1', opened: true, tabGone: true } });
  host.reports.loginTakeovers(refused);
  await flush();
  assert.deepEqual(takeovers().slice(0, 2), [{}, { s1: { id: 'itm_1', opened: false } }]);
  assert.deepEqual(takeovers().at(-1), refused);
  const before = takeovers().length;
  wire.close();
  await host.claim();
  await flush();
  assert.deepEqual(takeovers().slice(before), [refused]);
  host.reports.loginTakeovers({});
  await flush();
  assert.deepEqual(takeovers().at(-1), {});
});

test('view frames start the lease, send X17 JPEG frames only while viewed, and stop on off', async () => {
  const { wire, host, calls } = build();
  const request = { maxWidth: 800, maxHeight: 600 };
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

test('each frame goes out as its facts in host/browser/frame, the picture announced without data, before its X17 picture', async () => {
  const { wire, host } = build();
  wire.push('host/browser/viewFrames', {
    tabId: 's1',
    streamId: 7,
    on: true,
    request: { maxWidth: 800, maxHeight: 600 },
  });
  await flush();
  const sent = [];
  wire.connection.notify = (method, params) => sent.push(['notify', method, params]);
  wire.connection.sendBinary = (frame) => sent.push(['binary', frame.length]);
  const facts = { frameId: 'f1', sessionId: 's1', seq: 3, documentId: 'd1', width: 640, height: 480 };
  await host.publishRemoteFrame({
    ...facts,
    image: { mimeType: 'image/jpeg', data: Buffer.from([1, 2, 3]).toString('base64') },
    fitSettled: true,
  });
  await host.publishRemoteFrame({ ...facts, seq: 4 });
  await host.publishRemoteFrame({ ...facts, sessionId: 'other', image: { mimeType: 'image/jpeg', data: 'AQID' } });
  assert.deepEqual(sent, [
    [
      'notify',
      'host/browser/frame',
      { tabId: 's1', frame: { ...facts, image: { mimeType: 'image/jpeg' }, fitSettled: true } },
    ],
    ['binary', 16 + 3],
    ['notify', 'host/browser/frame', { tabId: 's1', frame: { ...facts, seq: 4 } }],
    // A tab nobody views has no stream: its facts go, no picture follows.
    [
      'notify',
      'host/browser/frame',
      { tabId: 'other', frame: { ...facts, sessionId: 'other', image: { mimeType: 'image/jpeg' } } },
    ],
  ]);
});

test('a live view that cannot start is reported, as nothing answers the notification', async () => {
  const { wire, calls } = build();
  calls.failStream = true;
  wire.push('host/browser/viewFrames', {
    tabId: 's9',
    streamId: 1,
    on: true,
    request: { maxWidth: 10, maxHeight: 10 },
  });
  await flush();
  assert.deepEqual(calls.viewFailures, ['no page']);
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

test('the computer host answers the internal-window and pointer requests it does not serve yet (the lease is computer-lease.test.mjs)', async () => {
  const { wire } = build();
  assert.deepEqual(await wire.call('host/computer/internalWindows', {}), { windowIds: [] });
  const events = [{ x: 1, y: 2, held: false, phase: 'move', mode: 'background', windowId: 'hwnd:0x3' }];
  assert.equal(await wire.call('host/computer/pointerFeedback', { sessionId: 's1', events }), null);
});

test('the core computer host handlers are always served: a core that does not drive the computer never calls them', async () => {
  const coreComputerMethods = [
    'host/computer/cursorPrepare',
    'host/computer/appWindows',
    'host/computer/appInput',
    'host/computer/pixels',
    'host/computer/permissions',
    'host/computer/command',
    'host/computer/processFate',
  ];
  const { wire } = build();
  const served = wire.connection.servedMethods();
  assert.deepEqual(
    served.filter((method) => coreComputerMethods.includes(method)),
    [...coreComputerMethods].sort()
  );
  // The claim names them, so the core routes them here.
  assert.ok(coreComputerMethods.every((method) => served.includes(method)));
  // No overlay is bound here, so the arrow cannot be prepared.
  assert.deepEqual(await wire.call('host/computer/cursorPrepare', { sessionThreadId: 's1', x: 1, y: 2 }), {
    state: 'unavailable',
  });
});

test('the server window handlers are served whenever the host has windows, and the windows capability is declared', async () => {
  const { HOST_CAPABILITIES } = await import('./connection.ts');
  assert.equal(HOST_CAPABILITIES.windows, true);
  const { wire, host } = build({ windows: { open: async () => true, close() {}, focus() {} } });
  const served = wire.connection.servedMethods();
  for (const method of ['host/window/open', 'host/window/close', 'host/window/focus'])
    assert.ok(served.includes(method), method);
  assert.ok(host.windowHost);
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

test('the core asks whether this PC shows toasts and how long it has been idle', async () => {
  const { wire } = build();
  assert.deepEqual(await wire.call('host/notification/status', {}), { supported: true, idleSeconds: 42 });
});

test('power, update state and remote target reports; state is re-sent after a claim', async () => {
  const { wire, host } = build();
  host.reports.power('suspend');
  host.reports.updateState({ phase: 'idle' });
  await host.reports.setRemoteTarget({ endpoint: 'ws://127.0.0.1:9/rpc', token: 't' });
  assert.deepEqual(wire.sent.notifications, [
    ['host/power', { event: 'suspend' }],
    ['host/update/report', { state: { phase: 'idle' } }],
  ]);
  assert.deepEqual(wire.sent.requests[0], ['host/remoteTarget/set', { endpoint: 'ws://127.0.0.1:9/rpc', token: 't' }]);
  await host.claim();
  assert.equal(wire.sent.notifications.length, 3);
  assert.deepEqual(await wire.call('host/update/command', { action: 'check' }), { checked: true });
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

test('visualize state is sent on a claim and on each change, and its commands and the file methods are served', async () => {
  const { wire, host } = build();
  await host.claim();
  const states = () =>
    wire.sent.requests.filter(([method, params]) => method === 'host/state/set' && params.key === 'visualize');
  // The claim sends the list `hostSnapshot()` returns, `active: null` included.
  const first = states()[0][1].value;
  assert.deepEqual(first, [{ sessionId: 's1', tabs: [], active: null }]);
  assert.equal(states().length, 1);
  await host.publishVisualize({ sessionId: 's1', reveal: true });
  const second = states()[1][1].value;
  assert.deepEqual(second, { sessionId: 's1', reveal: true });
  assert.deepEqual(await wire.call('host/visualize/command', { sessionId: 's1', action: 'open' }), {
    text: 'ran',
    command: { sessionId: 's1', action: 'open' },
  });
  assert.deepEqual(await wire.call('host/capture/fileSnapshot', { root: '/p', rel: 'a.html', grant: true }), {
    root: '/p',
    rel: 'a.html',
    grant: true,
  });
});

test("a device export draws through the service's exportForDevice and answers its path", async () => {
  const { wire, calls } = build();
  const input = { sessionId: 's1', tabId: 'v1', format: 'png', pane: 0, forDevice: true };
  assert.deepEqual(await wire.call('host/visualize/command', { sessionId: 's1', cwd: '/p', action: 'export', input }), {
    path: '/tmp/mixdog-visualize-export-a/pane.png',
  });
  assert.deepEqual(calls.exported, [{ sessionId: 's1', tabId: 'v1', action: 'export', format: 'png', pane: 0 }]);
  // The project export has no device form (remote-visualize.ts: 'export format is invalid.').
  await assert.rejects(
    wire.call('host/visualize/command', { action: 'export', input: { ...input, format: 'project' } }),
    (error) => /export format is invalid\./.test(error.message)
  );
  // An export without the mark is the tool's own export, run by xecute.
  const plain = await wire.call('host/visualize/command', {
    sessionId: 's1',
    action: 'export',
    input: { format: 'png' },
  });
  assert.equal(plain.text, 'ran');
  assert.equal(calls.exported.length, 1);
});

test('an inline pane’s source, left out of the tabs the core keeps, is handed to it piece by piece', async () => {
  const { wire } = build();
  const read = (tabId, offset) =>
    wire.call('host/visualize/command', { action: 'paneInline', input: { sessionId: 's1', tabId, pane: 0, offset } });
  assert.deepEqual(await read('v1', 0), { source: 'graph TD', more: false });
  const first = await read('long', 0);
  assert.equal(first.more, true);
  const rest = await read('long', first.source.length);
  assert.equal(rest.more, false);
  assert.equal(first.source + rest.source, `${'x'.repeat(39_999)}😀end`);
  assert.equal(JSON.parse(JSON.stringify(rest.source)).startsWith('😀'), true, 'no pair is split');
});

test('a panel tab command, sent with its session in input, runs as the window’s own command', async () => {
  const { wire, calls } = build();
  const reopened = await wire.call('host/visualize/command', {
    action: 'reopen',
    input: { sessionId: 's1', tabId: 'preview', targets: ['options.html'] },
  });
  assert.equal(reopened, null);
  assert.deepEqual(
    await wire.call('host/visualize/command', {
      action: 'thumbnail',
      input: { sessionId: 's1', tabId: 'v1', version: 2 },
    }),
    { thumbnail: 'data:image/png;base64,AAAA' }
  );
  assert.deepEqual(calls.panel, [
    { sessionId: 's1', tabId: 'preview', action: 'reopen', targets: ['options.html'] },
    { sessionId: 's1', tabId: 'v1', action: 'thumbnail', version: 2 },
  ]);
  await assert.rejects(
    wire.call('host/visualize/command', { action: 'open', input: { sessionId: 's1', targets: ['a.html'] } }),
    (error) => /visualize command action must be/.test(error.message)
  );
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

test('an install that fails after the answer is reported, not discarded', async () => {
  const flush = () => new Promise((resolve) => setImmediate(resolve));
  const { wire, calls } = build();
  calls.updater.install = async () => {
    throw new Error('installer could not start');
  };
  assert.deepEqual(await wire.call('host/update/command', { action: 'install' }), {
    status: 'ready',
    version: '2.0.0',
  });
  assert.deepEqual(calls.installFailures, [], 'the caller is answered before the install runs');
  await flush();
  await flush();
  assert.deepEqual(calls.installFailures, ['installer could not start']);
  // A synchronous throw is reported the same way.
  calls.updater.install = () => {
    throw new Error('no controller');
  };
  await wire.call('host/update/command', { action: 'install' });
  await flush();
  await flush();
  assert.deepEqual(calls.installFailures, ['installer could not start', 'no controller']);
});

test('update check falls back to the current state, as the updater does with no controller', async () => {
  const { wire, calls } = build();
  calls.updater.checkResult = undefined;
  calls.updater.state = { status: 'disabled' };
  assert.deepEqual(await wire.call('host/update/command', { action: 'check' }), { status: 'disabled' });
  await assert.rejects(wire.call('host/update/command', { action: 'zap' }), (error) => error.code === -32602);
});

test('a request that answers nothing answers null, as the window-process request path does', async () => {
  const { wire } = build();
  assert.equal(await wire.call('host/browser/command', { action: 'release', input: { id: 'main-browser-1' } }), null);
  // The pointer-event path answers the same way: `remoteBrowserControl`'s void is null.
  const gesture = { type: 'back', documentId: 'p1:2' };
  assert.equal(await wire.call('host/browser/command', { action: 'input', input: gesture, threadId: 'th1' }), null);
});

test('a failed claim-time visualize snapshot is reported, not swallowed', async () => {
  const { wire, host, calls } = build();
  wire.sent.failVisualize = true;
  await host.claim();
  await new Promise((resolve) => setImmediate(resolve));
  assert.deepEqual(calls.publishFailures, ['core refused the state']);
  // A failing snapshot() is reported the same way.
  const second = build({
    visualize: () => ({
      execute: async () => ({}),
      snapshot: () => {
        throw new Error('snapshot unavailable');
      },
    }),
  });
  await second.host.claim();
  await new Promise((resolve) => setImmediate(resolve));
  assert.deepEqual(second.calls.publishFailures, ['snapshot unavailable']);
});

test('a phone gesture runs end to end through the host channel, in order, off the tool validator', async () => {
  const { wire, calls } = build();
  const gesture = (phase) => ({
    type: 'pointer',
    documentId: 'p1:2',
    phase,
    x: 10,
    y: 20,
    button: 'left',
    buttons: 1,
    modifiers: 0,
    clickCount: 1,
  });
  const sends = ['mousePressed', 'mouseReleased'].map((phase) =>
    wire.call('host/browser/command', { action: 'input', threadId: 'th1', input: gesture(phase) })
  );
  const results = await Promise.all(sends);
  assert.deepEqual(results, [null, null]);
  assert.deepEqual(
    calls.controls.map(([id, control]) => [id, control.type, control.phase]),
    [
      ['th1', 'pointer', 'mousePressed'],
      ['th1', 'pointer', 'mouseReleased'],
    ]
  );
  assert.deepEqual(calls.executed, [], 'input never reaches the tool runner');
  await wire.call('host/browser/command', { action: 'input', threadId: 'th1', input: { type: 'back' } });
  assert.deepEqual(calls.controls.at(-1), ['th1', { type: 'back' }]);
  await assert.rejects(
    wire.call('host/browser/command', { action: 'input', threadId: 'th1', input: { type: 'bogus' } }),
    (error) => error.code === -32602
  );
  await assert.rejects(
    wire.call('host/browser/command', {
      action: 'input',
      threadId: 'th1',
      input: { type: 'navigate', url: 'https://x.test/' },
    }),
    (error) => error.code === -32000 && !error.message.includes('secret')
  );
});

test('the pill snapshot carries cleanupState, so an idle one neither stops nor sticks', () => {
  const source = createComputerPillSource(() => 5);
  assert.equal(source.snapshot().cleanupState, 'ready');
  source.apply({
    active: false,
    observeOnly: false,
    controller: null,
    sessionThreadId: null,
    sessions: [],
    cleanupState: 'failed',
  });
  assert.equal(source.snapshot().cleanupState, 'failed');
  source.apply({ active: false, observeOnly: false, controller: null, sessionThreadId: null, sessions: [] });
  assert.equal(source.snapshot().cleanupState, 'ready');
});

test('the computer pill source turns section values into snapshots', () => {
  const source = createComputerPillSource(() => 5);
  const seen = [];
  const off = source.subscribe((snapshot) => seen.push(snapshot));
  source.apply({
    active: true,
    observeOnly: false,
    controller: 'agent',
    sessionThreadId: 'th1',
    sessions: [{ sessionThreadId: 'th1', observeOnly: false }],
  });
  source.apply({ active: false, observeOnly: false, controller: null, sessionThreadId: null, sessions: [] });
  off();
  source.apply({
    active: true,
    observeOnly: true,
    controller: null,
    sessionThreadId: 'th2',
    sessions: [{ sessionThreadId: 'th2', observeOnly: true }],
  });
  assert.deepEqual(
    seen.map((s) => [s.revision, s.presentSessionIds]),
    [
      [1, ['th1']],
      [2, []],
    ]
  );
  assert.equal(seen[0].activities[0].sessionId, 'th1');
});

test('the computer pill source keeps every open session, oldest first', () => {
  const source = createComputerPillSource(() => 5);
  source.apply({
    active: true,
    observeOnly: true,
    controller: null,
    sessionThreadId: 'thB',
    sessions: [
      { sessionThreadId: 'thA', observeOnly: false },
      { sessionThreadId: 'thB', observeOnly: true },
    ],
  });
  const snapshot = source.snapshot();
  assert.deepEqual(snapshot.presentSessionIds, ['thA', 'thB']);
  assert.deepEqual(
    snapshot.activities.map((a) => [a.sessionId, a.action]),
    [
      ['thA', 'control'],
      ['thB', 'observe'],
    ]
  );
});
