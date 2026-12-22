import assert from 'node:assert/strict';
import { EventEmitter } from 'node:events';
import test from 'node:test';
import { runInNewContext } from 'node:vm';
import { createBrowserGuestCdp } from './cdp.ts';
import { CHROME_LIKENESS_SCRIPT } from './chrome-likeness.ts';
import { DIALOG_BRIDGE_SCRIPT } from './dialog-bridge.ts';
import { createBrowserRemoteHostMethods } from './host-methods.ts';
import { browserDocumentId, BrowserGuestStateStore } from './host-state.ts';
import { MAX_CHILD_CDP_SESSIONS } from './host-types.ts';
import { createBrowserLocalPageControl } from './local-page-control.ts';
import { createPageSurfaceControl } from './page-surface-control.ts';
import { createBrowserRemoteControl } from './remote-control.ts';
import { formatPageReport } from './snapshot-format.ts';
import { createLeases } from '../host/browser-engine/lease.ts';
import { waitUntil } from '../../shared/core-src/runtime/shared/wait-until.test-support.mjs';

function fixture(
  send = async () => ({}),
  matchInterceptRule = () => undefined,
  pageGuardScripts = undefined,
  rendererPeers = undefined,
  lingerMs = undefined
) {
  const state = new BrowserGuestStateStore(rendererPeers);
  const calls = [];
  const guest = new EventEmitter();
  let attached = false;
  let destroyed = false;
  const debug = Object.assign(new EventEmitter(), {
    isAttached: () => attached,
    attach: () => {
      attached = true;
    },
    detach: () => {
      attached = false;
      debug.emit('detach', {}, 'test detach');
    },
    sendCommand: (method, params, sessionId) => {
      calls.push({ method, params, sessionId });
      return send(method, params, sessionId);
    },
  });
  Object.assign(guest, {
    debugger: debug,
    isDestroyed: () => destroyed,
    getURL: () => 'about:blank',
    getUserAgent: () => 'Fixture/1.0',
    destroy: () => {
      destroyed = true;
      guest.emit('destroyed');
    },
  });
  const cdp = createBrowserGuestCdp({
    state,
    interceptFetchPatterns: () => [],
    matchInterceptRule,
    pageGuardScripts,
    lingerMs,
  });
  const attachChild = (id) =>
    debug.emit('message', {}, 'Target.attachedToTarget', {
      sessionId: id,
      targetInfo: { type: 'iframe', targetId: id, url: 'https://frame.test' },
    });
  return { state, guest, debug, cdp, calls, attachChild };
}

for (const bridged of [false, true]) {
  test(`a ${bridged ? 'bridged' : 'native'} startup dialog can be answered before blocked initialization`, {
    timeout: 3000,
  }, async (t) => {
    const initialization = Promise.withResolvers();
    const answerMethod = bridged ? 'Fetch.fulfillRequest' : 'Page.handleJavaScriptDialog';
    const f = fixture(async (method) => {
      if (method === 'Page.addScriptToEvaluateOnNewDocument') return initialization.promise;
      if (method === answerMethod) initialization.resolve({});
      return {};
    });
    t.after(async () => {
      initialization.resolve({});
      await f.cdp.detach(f.guest);
    });
    let ready = false;
    const normal = f.cdp.guestDebugger(f.guest).then(() => {
      ready = true;
    });
    await waitUntil(() => f.calls.some((call) => call.method === 'Page.addScriptToEvaluateOnNewDocument'));
    f.state.for(f.guest).pendingDialog = {
      type: 'alert',
      message: 'onload',
      openedAt: Date.now(),
      ...(bridged ? { bridgeRequestId: 'dialog-request' } : {}),
    };
    assert.equal(ready, false);
    await f.cdp.call(
      f.guest,
      answerMethod,
      bridged ? { requestId: 'dialog-request', responseCode: 200 } : { accept: true }
    );
    await normal;
    assert.equal(ready, true);
    assert.equal(f.calls.filter((call) => call.method === answerMethod).length, 1);
  });
}

test('policy guards reach the root document and every child frame, and stay absent without a policy', async () => {
  const guarded = fixture(
    async () => ({}),
    () => undefined,
    () => ['/* guard */']
  );
  await guarded.cdp.guestDebugger(guarded.guest);
  guarded.attachChild('frame-1');
  const guardInjections = () =>
    guarded.calls.filter(
      (call) => call.method === 'Page.addScriptToEvaluateOnNewDocument' && call.params.source === '/* guard */'
    );
  await waitUntil(() => guardInjections().length >= 2, { message: 'guard injected into root and child frame' });
  const injected = guardInjections();
  // An iframe runs its own realm: a guard only on the root leaves it open.
  assert.deepEqual(
    injected.map((call) => call.sessionId),
    [undefined, 'frame-1']
  );
  assert.equal(
    injected.every((call) => call.params.runImmediately === true),
    true
  );

  const unrestricted = fixture();
  await unrestricted.cdp.guestDebugger(unrestricted.guest);
  await waitUntil(() => unrestricted.calls.some((call) => call.method === 'Page.addScriptToEvaluateOnNewDocument'), {
    message: 'dialog bridge installed',
  });
  const sources = unrestricted.calls
    .filter((call) => call.method === 'Page.addScriptToEvaluateOnNewDocument')
    .map((call) => call.params.source);
  assert.deepEqual(
    sources,
    [DIALOG_BRIDGE_SCRIPT, CHROME_LIKENESS_SCRIPT],
    'only the dialog bridge and the browser identity are installed without a policy'
  );
});

test('a page only browsed shows no script, log or accessibility observation; driving brings them up and back down', async () => {
  const f = fixture(undefined, undefined, undefined, undefined, 30);
  await f.cdp.guestDebugger(f.guest);
  f.attachChild('frame-1');
  await f.state.for(f.guest).cdpSessions.get('frame-1').ready;
  await waitUntil(() => f.calls.some((call) => call.method === 'Network.enable' && call.sessionId === 'frame-1'));
  const driven = ['Runtime.enable', 'Log.enable', 'Accessibility.enable'];
  const calls = (methods, sessionId) =>
    f.calls.filter((call) => methods.includes(call.method) && call.sessionId === sessionId).map((call) => call.method);
  assert.deepEqual(calls(driven, undefined), [], 'nothing a page could notice while a person browses');

  const release = f.cdp.drive(f.guest);
  await waitUntil(() => calls(driven, 'frame-1').length === 3, { message: 'child frame driven' });
  assert.deepEqual(calls(driven, undefined).sort(), [...driven].sort());
  f.attachChild('frame-2');
  await waitUntil(() => calls(driven, 'frame-2').length === 3, { message: 'a frame attached while driving is driven' });
  release();
  const stopped = ['Runtime.disable', 'Log.disable', 'Accessibility.disable'];
  await waitUntil(() => calls(stopped, undefined).length === 3 && calls(stopped, 'frame-1').length === 3, {
    message: 'driving domains go down after the linger',
  });
  await f.cdp.detach(f.guest);
});

test('console entries a re-enabled domain replays are recorded once', async () => {
  const f = fixture();
  await f.cdp.guestDebugger(f.guest);
  const log = (text, timestamp) =>
    f.debug.emit('message', {}, 'Runtime.consoleAPICalled', {
      type: 'log',
      timestamp,
      args: [{ type: 'string', value: text }],
    });
  log('first', 100);
  const record = f.state.for(f.guest);
  // Switching the domain back on replays what the page logged so far.
  record.consoleReplay.floor.set('|runtime', record.consoleReplay.seen.get('|runtime'));
  log('first', 100);
  log('while idle', 200);
  record.consoleReplay.floor.delete('|runtime');
  log('first', 100);
  const logged = record.console.format('all', '', 10);
  assert.equal(logged.match(/log: first/g).length, 2, 'only the replay is skipped, never a live entry');
  assert.match(logged, /while idle/);
  await f.cdp.detach(f.guest);
});

test('root observes frames without recursive auto-attach or forced excess-frame detach', async () => {
  const f = fixture();
  await f.cdp.guestDebugger(f.guest);
  for (let i = 0; i <= MAX_CHILD_CDP_SESSIONS; i++) f.attachChild(`child-${i}`);
  await Promise.all([...f.state.for(f.guest).cdpSessions.values()].map((child) => child.ready));
  assert.equal(f.state.for(f.guest).cdpSessions.size, MAX_CHILD_CDP_SESSIONS);
  assert.deepEqual(
    f.calls.filter((call) => call.method === 'Target.setAutoAttach').map((call) => call.sessionId),
    [undefined]
  );
  assert.equal(
    f.calls.some((call) => call.method === 'Target.detachFromTarget'),
    false
  );
  assert.ok(f.calls.some((call) => call.method === 'Fetch.enable' && call.sessionId === 'child-0'));
  await f.cdp.detach(f.guest);
  assert.equal(f.state.for(f.guest).cdpSessions.size, 0);
});

test('intercept types use the Network request identity without conflating XHR or child sessions', async () => {
  const types = [];
  const f = fixture(undefined, (_guest, _url, type) => {
    types.push(type);
  });
  await f.cdp.guestDebugger(f.guest);
  const request = (type, sessionId) =>
    f.debug.emit(
      'message',
      {},
      'Network.requestWillBeSent',
      {
        requestId: 'request-1',
        type,
        request: { url: 'https://example.test/probe' },
      },
      sessionId
    );
  const paused = (networkId, resourceType, sessionId) =>
    f.debug.emit(
      'message',
      {},
      'Fetch.requestPaused',
      {
        requestId: 'pause-1',
        networkId,
        resourceType,
        request: { url: 'https://example.test/probe' },
        responseStatusCode: 200,
      },
      sessionId
    );
  request('Fetch');
  request('XHR', 'child-session');
  paused('request-1', 'XHR');
  paused('request-1', 'XHR', 'child-session');
  paused('unrecorded', 'Document');
  await waitUntil(() => types.length >= 3, { message: 'three intercept decisions' });
  assert.deepEqual(types, ['fetch', 'xhr', 'Document']);
  await f.cdp.detach(f.guest);
});

test("a mocked body is fulfilled under the server's own status line", async () => {
  const rule = { id: 'i1', pattern: '*/api*', matcher: /api/, resourceTypes: [], abort: false, body: 'mock', hits: 0 };
  const f = fixture(undefined, () => rule);
  await f.cdp.guestDebugger(f.guest);
  f.debug.emit('message', {}, 'Fetch.requestPaused', {
    requestId: 'pause-404',
    resourceType: 'Fetch',
    request: { url: 'https://example.test/api' },
    responseStatusCode: 404,
    responseStatusText: 'Not Found',
  });
  const fulfilled = await waitUntil(() => f.calls.find((call) => call.method === 'Fetch.fulfillRequest'), {
    message: 'mocked body fulfilled',
  });
  // Chromium applies whatever status the fulfilment names, so the server's has
  // to be handed back or a 404 would reach the page as a mocked 200.
  assert.equal(fulfilled.params.responseCode, 404);
  assert.equal(fulfilled.params.responsePhrase, 'Not Found');
  assert.equal(Buffer.from(fulfilled.params.body, 'base64').toString('utf8'), 'mock');
  await f.cdp.detach(f.guest);
});

test('a failing page script reports the position it threw at, not the message alone', async () => {
  const f = fixture(async (method) =>
    method === 'Runtime.evaluate'
      ? {
          exceptionDetails: {
            text: 'Uncaught',
            exception: {
              description: 'TypeError: nope\n    at <anonymous>:3:7\n    at run (<anonymous>:9:1)',
            },
          },
        }
      : {}
  );
  await f.cdp.guestDebugger(f.guest);
  await assert.rejects(f.cdp.evaluate(f.guest, 'null.x'), /^Error: TypeError: nope \(<anonymous>:3:7\)$/);
  await f.cdp.detach(f.guest);
});

test("resources the browser's own components load never surface as the page's failures", async () => {
  const f = fixture();
  await f.cdp.guestDebugger(f.guest);
  const started = (requestId, url) =>
    f.debug.emit('message', {}, 'Network.requestWillBeSent', {
      requestId,
      type: 'Stylesheet',
      request: { url, method: 'GET' },
    });
  const componentUrl = 'chrome-extension://mhjfbmdgcfjbbpaeojofohoefgiehjai/pdf_embedder.css';
  const refusal = 'navigation to example.test resolved to blocked private or internal address 0.0.0.0';
  f.state.for(f.guest);
  f.state.recordRefusedRequest(f.guest, 'https://example.test/app.css', refusal);
  started('page-1', 'https://example.test/app.css');
  started('component-1', componentUrl);
  for (const requestId of ['page-1', 'component-1']) {
    f.debug.emit('message', {}, 'Network.loadingFailed', { requestId, errorText: 'net::ERR_BLOCKED_BY_CLIENT' });
  }
  for (const url of ['https://example.test/app.css', componentUrl]) {
    f.debug.emit('message', {}, 'Log.entryAdded', {
      entry: { level: 'error', text: 'Failed to load resource: net::ERR_BLOCKED_BY_CLIENT', url },
    });
  }
  const diagnostics = f.state.for(f.guest);
  await waitUntil(() => diagnostics.networkFailures.length >= 1 && diagnostics.console.recentErrors(5).length >= 1, {
    message: 'page failure and console error recorded',
  });
  assert.equal(diagnostics.networkFailures.length, 1);
  assert.match(diagnostics.networkFailures[0], /app\.css/);
  // The host's own request policy is the only client that blocks here, so
  // the refusal says so, with the rule's reason, instead of a bare code.
  const explained = `ERR_BLOCKED_BY_CLIENT (Browser Use network policy: ${refusal})`;
  assert.ok(diagnostics.networkFailures[0].endsWith(explained), diagnostics.networkFailures[0]);
  const errors = diagnostics.console.recentErrors(5);
  assert.equal(errors.length, 1);
  assert.match(errors[0], /app\.css/);
  assert.ok(errors[0].includes(explained), errors[0]);
  await f.cdp.detach(f.guest);
});

test('a deadline reached behind an open dialog names the dialog instead of the deadline alone', async () => {
  const f = fixture((method) => (method === 'Runtime.evaluate' ? new Promise(() => undefined) : Promise.resolve({})));
  await f.cdp.guestDebugger(f.guest);
  await assert.rejects(f.cdp.call(f.guest, 'Runtime.evaluate', {}, undefined, { timeoutMs: 10 }), /timed out after/);

  f.debug.emit('message', {}, 'Page.javascriptDialogOpening', { type: 'alert', message: 'saved?' });
  await assert.rejects(
    f.cdp.call(f.guest, 'Runtime.evaluate', {}, undefined, { timeoutMs: 10 }),
    /an open alert dialog is blocking this page: "saved\?"[\s\S]*handle_dialog/
  );
  await f.cdp.detach(f.guest);
});

test("Chromium's per-window gesture (Page.windowOpen) is kept for the window-open decision, from any frame", async () => {
  const f = fixture();
  await f.cdp.guestDebugger(f.guest);
  f.debug.emit('message', {}, 'Page.windowOpen', { url: 'https://pay.example/easy', userGesture: true });
  // A payment layer's cross-origin frame opens it through its own session.
  f.debug.emit('message', {}, 'Page.windowOpen', { url: 'https://pg.example/pay', userGesture: false }, 'iframe-1');
  assert.deepEqual(
    f.state.for(f.guest).windowOpens.map(({ url, userGesture }) => [url, userGesture]),
    [
      ['https://pay.example/easy', true],
      ['https://pg.example/pay', false],
    ]
  );
  await f.cdp.detach(f.guest);
});

test('a cancelled request is recorded but never volunteered as a page failure', async () => {
  const f = fixture();
  await f.cdp.guestDebugger(f.guest);
  const started = (requestId, url) =>
    f.debug.emit('message', {}, 'Network.requestWillBeSent', {
      requestId,
      type: 'Document',
      request: { url, method: 'GET' },
    });
  started('download-1', 'https://example.test/report.pdf');
  started('broken-1', 'https://example.test/missing.css');
  // A download aborts its navigation on purpose; a name that does not resolve
  // is the page's own problem.
  f.debug.emit('message', {}, 'Network.loadingFailed', {
    requestId: 'download-1',
    errorText: 'net::ERR_ABORTED',
    canceled: true,
  });
  f.debug.emit('message', {}, 'Network.loadingFailed', {
    requestId: 'broken-1',
    errorText: 'net::ERR_NAME_NOT_RESOLVED',
  });
  const diagnostics = f.state.for(f.guest);
  await waitUntil(() => diagnostics.networkFailures.length >= 1, { message: 'broken request recorded' });
  assert.deepEqual(
    diagnostics.networkFailures.map((entry) => entry.replace(/^GET /, '')),
    ['https://example.test/missing.css — net::ERR_NAME_NOT_RESOLVED']
  );
  assert.equal(diagnostics.network.list({ query: 'report.pdf' }).total, 1, 'the cancelled request is still readable');
  await f.cdp.detach(f.guest);
});

test('detach during initialization prevents late auto-attach and permits a fresh connection', async () => {
  const pending = Promise.withResolvers();
  let hold = true;
  const f = fixture((method) => (method === 'Page.enable' && hold ? pending.promise : Promise.resolve({})));
  const ready = f.cdp.guestDebugger(f.guest);
  const rejected = assert.rejects(ready, /detach/);
  await waitUntil(() => f.calls.some((call) => call.method === 'Page.enable'), {
    message: 'initialization reached Page.enable',
  });
  await f.cdp.detach(f.guest);
  hold = false;
  const next = f.cdp.guestDebugger(f.guest);
  pending.resolve({});
  await rejected;
  await next;
  assert.equal(await f.cdp.guestDebugger(f.guest), f.debug);
  assert.equal(f.debug.listenerCount('message'), 1);
  assert.equal(f.calls.filter((call) => call.method === 'Target.setAutoAttach').length, 1);
  await f.cdp.detach(f.guest);
});

test('closing a page before its initial document commits never attaches the debugger', async () => {
  const pending = Promise.withResolvers();
  const f = fixture();
  f.guest.getURL = () => '';
  f.guest.loadURL = () => pending.promise;
  const ready = f.cdp.guestDebugger(f.guest);
  const rejected = assert.rejects(ready, /unavailable/);
  f.guest.destroy();
  pending.resolve();
  await rejected;
  assert.equal(f.debug.isAttached(), false);
  assert.deepEqual(f.calls, []);
});

test("a page another page opened is attached before its first document, keeping the opener's navigation", async () => {
  const f = fixture();
  // window.open already owns this page's first navigation: nothing committed yet.
  f.guest.getURL = () => '';
  let blankLoads = 0;
  f.guest.loadURL = async () => {
    blankLoads += 1;
  };
  await f.cdp.attachOpenedPage(f.guest);
  assert.equal(blankLoads, 0, 'about:blank would replace the navigation window.open started');
  assert.equal(f.debug.isAttached(), true);
  const methods = f.calls.filter((call) => call.sessionId === undefined).map((call) => call.method);
  // The bridge and its interception are in place for the first document, so
  // the dialog it opens while parsing reaches the pane instead of the OS.
  assert.ok(methods.includes('Page.enable'));
  assert.ok(methods.includes('Fetch.enable'));
  assert.ok(
    f.calls.some(
      (call) => call.method === 'Page.addScriptToEvaluateOnNewDocument' && call.params.source === DIALOG_BRIDGE_SCRIPT
    )
  );
  // Later callers reuse the attachment rather than blanking the page.
  await f.cdp.guestDebugger(f.guest);
  await f.cdp.waitForInitialDocument(f.guest);
  assert.equal(blankLoads, 0);
  await f.cdp.detach(f.guest);
});

test('frame removal during initialization does not start late observation domains', async () => {
  const pending = Promise.withResolvers();
  const f = fixture((method, _params, sessionId) =>
    method === 'Page.enable' && sessionId ? pending.promise : Promise.resolve({})
  );
  await f.cdp.guestDebugger(f.guest);
  f.attachChild('removed');
  const ready = f.state.for(f.guest).cdpSessions.get('removed').ready;
  f.debug.emit('message', {}, 'Target.detachedFromTarget', { sessionId: 'removed' });
  pending.resolve({});
  await ready;
  assert.equal(
    f.calls.some((call) => call.method === 'Network.enable' && call.sessionId === 'removed'),
    false
  );
  await f.cdp.detach(f.guest);
});

test("a call against a page held by a renderer peer's dialog names that page, not its dialog's text", async () => {
  const peer = {};
  const f = fixture(
    (method) => {
      if (method === 'Runtime.evaluate') return new Promise(() => undefined);
      // Held well past the input poll, as a blocked renderer holds it.
      if (method.startsWith('Input.')) return new Promise((resolve) => setTimeout(() => resolve({}), 300));
      return Promise.resolve({});
    },
    undefined,
    undefined,
    () => [peer]
  );
  await f.cdp.guestDebugger(f.guest);
  f.state.for(peer).pendingDialog = { type: 'confirm', message: 'Delete everything?', openedAt: 0 };
  const error = await f.cdp.call(f.guest, 'Runtime.evaluate', {}, undefined, { timeoutMs: 10 }).catch((e) => e);
  assert.match(
    error.message,
    new RegExp(
      `an open confirm dialog on page ${f.state.pageId(peer)}, which shares this page's renderer[\\s\\S]*handle_dialog on that page`
    )
  );
  assert.doesNotMatch(error.message, /Delete everything/, "the other page's text stays with it");
  const input = await Promise.race([
    f.cdp.sendCdpInput(f.guest, f.debug, 'Input.dispatchMouseEvent', { type: 'mousePressed' }),
    new Promise((resolve) => setTimeout(() => resolve('timed out'), 1_000)),
  ]);
  assert.equal(input, 'dialog', 'input returns as soon as the blocking dialog is known');
  await f.cdp.detach(f.guest);
});

test('a native dialog that closes by itself is reported once; a close never clears a bridged dialog', async () => {
  const f = fixture();
  await f.cdp.guestDebugger(f.guest);
  const record = f.state.for(f.guest);
  f.debug.emit('message', {}, 'Page.javascriptDialogOpening', { type: 'alert', message: 'too early' });
  assert.equal(record.pendingDialog.type, 'alert');
  f.debug.emit('message', {}, 'Page.javascriptDialogClosed', { result: false, userInput: '' });
  assert.equal(record.pendingDialog, null);
  assert.equal(record.dismissedDialog.reason, 'early');
  const report = formatPageReport(record);
  assert.match(report, /Dismissed alert dialog "too early": it opened before the browser was intercepting dialogs/);
  assert.doesNotMatch(formatPageReport(record), /Dismissed/, 'said once');

  const bridged = { type: 'confirm', message: 'held', openedAt: 0, bridgeRequestId: 'r1' };
  record.pendingDialog = bridged;
  f.debug.emit('message', {}, 'Page.javascriptDialogClosed', { result: false, userInput: '' });
  assert.equal(record.pendingDialog, bridged);
  await f.cdp.detach(f.guest);
});

test("a bridge request the page's policy refused becomes a dismissed notice, not a page log", async () => {
  const f = fixture();
  await f.cdp.guestDebugger(f.guest);
  // The bridge script's own console call, as the page's renderer makes it.
  const calls = [];
  class Refused {
    open() {}
    send() {
      throw new Error('Refused to connect: Content Security Policy');
    }
  }
  const page = {
    URL,
    URLSearchParams,
    XMLHttpRequest: Refused,
    location: { href: 'https://csp.test/' },
    console: { debug: (...args) => calls.push(args) },
    window: {},
  };
  runInNewContext(DIALOG_BRIDGE_SCRIPT, page);
  page.window.confirm('Proceed?');
  const toEvent = (type, args) => ({ type, args: args.map((value) => ({ type: 'string', value })) });
  f.debug.emit('message', {}, 'Runtime.consoleAPICalled', toEvent('debug', calls[0]));
  f.debug.emit('message', {}, 'Runtime.consoleAPICalled', toEvent('debug', ['page says hi']));
  const record = f.state.for(f.guest);
  assert.deepEqual(record.dismissedDialog, { type: 'confirm', message: 'Proceed?', reason: 'unreachable' });
  const logged = record.console.format('all', '', 10);
  assert.match(logged, /page says hi/, 'ordinary console calls are still recorded');
  assert.doesNotMatch(logged, /Proceed\?/, 'the notice is the host’s, not the page’s log');
  assert.match(formatPageReport(record), /Dismissed confirm dialog "Proceed\?": its request never reached the browser/);
  await f.cdp.detach(f.guest);
});

test('a page keeps the engine identity: no user agent override at any session, no probe on navigation', async () => {
  const f = fixture();
  await f.cdp.guestDebugger(f.guest);
  f.attachChild('frame-1');
  await f.state.for(f.guest).cdpSessions.get('frame-1').ready;
  f.debug.emit('message', {}, 'Page.frameNavigated', { frame: { id: 'main', url: 'https://site.test/' } });
  const methods = f.calls.map((call) => call.method);
  assert.equal(methods.includes('Network.setUserAgentOverride'), false);
  assert.equal(methods.includes('Runtime.evaluate'), false);
  await f.cdp.detach(f.guest);
});

for (const event of ['Inspector.targetCrashed', 'Target.targetCrashed']) {
  test(`a child session's ${event} ends that session and leaves the page alone`, async () => {
    const f = fixture();
    await f.cdp.guestDebugger(f.guest);
    f.attachChild('ad-frame');
    const record = f.state.for(f.guest);
    assert.equal(record.cdpSessions.has('ad-frame'), true);
    f.debug.emit('message', {}, event, { targetId: 'ad-frame' }, 'ad-frame');
    assert.equal(record.crashed, false);
    assert.equal(record.fault, '');
    assert.equal(f.state.takeCrashed(f.guest), false);
    if (event === 'Inspector.targetCrashed') assert.equal(record.cdpSessions.has('ad-frame'), false);
    await f.cdp.detach(f.guest);
  });
}

test("the page session's Inspector.targetCrashed still marks the page crashed", async () => {
  const f = fixture();
  await f.cdp.guestDebugger(f.guest);
  f.debug.emit('message', {}, 'Inspector.targetCrashed', {});
  const record = f.state.for(f.guest);
  assert.equal(record.crashed, true);
  assert.equal(record.fault, 'page target crashed');
  assert.equal(f.state.takeCrashed(f.guest), true);
  await f.cdp.detach(f.guest);
});

test('an unexpected debugger detach settles the prompts it held instead of leaving them pending', async () => {
  const f = fixture();
  await f.cdp.guestDebugger(f.guest);
  const record = f.state.for(f.guest);
  record.pendingDialog = { type: 'prompt', message: 'held', openedAt: 0, bridgeRequestId: 'r1' };
  record.pendingFileChooser = { mode: 'selectSingle', openedAt: 0 };
  f.debug.emit('detach', {}, 'replaced_with_devtools');
  assert.equal(record.pendingDialog, null);
  assert.equal(record.pendingFileChooser, null);
  assert.match(record.fault, /CDP detached: replaced_with_devtools/);
});

test('Chromium keeps a bounded amount of response bodies per page and per frame session', async () => {
  const f = fixture();
  await f.cdp.guestDebugger(f.guest);
  f.attachChild('frame-1');
  await waitUntil(() => f.calls.filter((call) => call.method === 'Network.enable').length >= 2);
  for (const call of f.calls.filter((entry) => entry.method === 'Network.enable')) {
    assert.ok(call.params.maxTotalBufferSize > 0 && call.params.maxTotalBufferSize <= 20_000_000);
    assert.ok(
      call.params.maxResourceBufferSize > 0 && call.params.maxResourceBufferSize <= call.params.maxTotalBufferSize
    );
  }
  await f.cdp.detach(f.guest);
});

test('WebAuthn suppression installs unverified CTAP2 authenticators across all transports only while driven, awaits setup, survives detach, and drops on takeover or linger', async () => {
  let enableGate = null;
  const f = fixture(
    async (method) => {
      if (method === 'WebAuthn.enable' && enableGate) await enableGate.promise;
      return {};
    },
    undefined,
    undefined,
    undefined,
    30
  );
  await f.cdp.guestDebugger(f.guest);
  f.attachChild('frame-1');
  await f.state.for(f.guest).cdpSessions.get('frame-1').ready;
  assert.deepEqual(
    f.calls.filter((call) => call.method.startsWith('WebAuthn.')),
    [],
    'a person-browsed tab never enables the WebAuthn virtual environment'
  );

  // Driving an already-attached page installs WebAuthn on the root session and gates guestDebugger on it.
  enableGate = Promise.withResolvers();
  const release = f.cdp.drive(f.guest);
  await waitUntil(() => f.calls.some((call) => call.method === 'WebAuthn.enable'));
  let debuggerReady = false;
  const waiting = f.cdp.guestDebugger(f.guest).then(() => {
    debuggerReady = true;
  });
  const pendingCheck = await Promise.race([
    waiting.then(() => 'ready'),
    new Promise((resolve) => setImmediate(() => resolve('pending'))),
  ]);
  assert.equal(pendingCheck, 'pending', 'guestDebugger waits until WebAuthn suppression is installed');
  assert.equal(debuggerReady, false);
  enableGate.resolve();
  enableGate = null;
  await waiting;
  assert.equal(debuggerReady, true);

  const webAuthnCalls = () => f.calls.filter((call) => call.method.startsWith('WebAuthn.'));
  assert.equal(
    webAuthnCalls().every((call) => call.sessionId === undefined),
    true,
    'WebAuthn commands target the root session only (never child frames)'
  );
  const enableCalls = webAuthnCalls().filter((call) => call.method === 'WebAuthn.enable');
  assert.deepEqual(
    enableCalls.map((call) => call.params),
    [{ enableUI: false }]
  );
  const added = webAuthnCalls()
    .filter((call) => call.method === 'WebAuthn.addVirtualAuthenticator')
    .map((call) => call.params.options);
  assert.deepEqual(added.map((opt) => opt.transport).sort(), ['ble', 'hybrid', 'internal', 'nfc', 'usb']);
  for (const options of added) {
    assert.equal(options.protocol, 'ctap2');
    assert.equal(options.hasResidentKey, true);
    assert.equal(options.hasUserVerification, true);
    assert.equal(options.isUserVerified, false);
    assert.equal(options.automaticPresenceSimulation, true);
  }

  // Re-attaching the debugger while still driven reinstalls WebAuthn on the new root session.
  f.debug.detach();
  await f.cdp.guestDebugger(f.guest);
  assert.equal(webAuthnCalls().filter((call) => call.method === 'WebAuthn.enable').length, 2);
  assert.equal(webAuthnCalls().filter((call) => call.method === 'WebAuthn.addVirtualAuthenticator').length, 10);

  // Without takeover, diagnostic domains drop after the 60s linger, while WebAuthn suppression stays on until takeover.
  release();
  await waitUntil(() => f.calls.some((call) => call.method === 'Runtime.disable'), {
    message: 'diagnostic domains disable after drive linger',
  });
  assert.equal(webAuthnCalls().filter((call) => call.method === 'WebAuthn.disable').length, 0);
  assert.equal(f.cdp.isWebAuthnSuppressed(f.guest), true);

  // Human takeover drops suppression immediately and acknowledges removal even while a drive hold is still live.
  const heldRelease = f.cdp.drive(f.guest);
  await f.cdp.stopDriving(f.guest);
  assert.equal(webAuthnCalls().filter((call) => call.method === 'WebAuthn.disable').length, 1);
  assert.equal(f.cdp.isWebAuthnSuppressed(f.guest), false);
  heldRelease();
  await f.cdp.detach(f.guest);
});

test('the passkey fence goes up again after a hand-over with nothing driving the page, on a debugger attached then or later', async () => {
  const f = fixture();
  const sent = (method) => f.calls.filter((call) => call.method === method).length;
  await f.cdp.guestDebugger(f.guest);
  f.cdp.drive(f.guest)();
  await f.cdp.waitForWebAuthn(f.guest);
  await f.cdp.stopDriving(f.guest);
  assert.equal(f.cdp.isWebAuthnSuppressed(f.guest), false);
  assert.equal(sent('WebAuthn.disable'), 1);
  f.calls.length = 0;
  f.cdp.suppressWebAuthn(f.guest);
  await f.cdp.waitForWebAuthn(f.guest);
  assert.equal(f.cdp.isWebAuthnSuppressed(f.guest), true);
  assert.deepEqual([sent('WebAuthn.enable'), sent('WebAuthn.addVirtualAuthenticator')], [1, 5]);
  assert.equal(sent('Runtime.enable'), 0, 'no observation comes with it');
  f.debug.detach();
  f.calls.length = 0;
  await f.cdp.guestDebugger(f.guest);
  assert.equal(sent('WebAuthn.enable'), 1);
  await f.cdp.detach(f.guest);
});

test('popup first-document Fetch request waits for WebAuthn suppression ack and aborts if enable fails', async () => {
  const state = new BrowserGuestStateStore();
  const makeGuest = (onSend, url = '') => {
    const guest = new EventEmitter();
    let attached = false;
    const calls = [];
    const debug = Object.assign(new EventEmitter(), {
      isAttached: () => attached,
      attach: () => {
        attached = true;
      },
      detach: () => {
        attached = false;
        debug.emit('detach', {}, 'test detach');
      },
      sendCommand: (method, params, sessionId) => {
        calls.push({ method, params, sessionId });
        return onSend ? onSend(method, params, sessionId) : Promise.resolve({});
      },
    });
    return {
      calls,
      debug,
      guest: Object.assign(guest, {
        debugger: debug,
        isDestroyed: () => false,
        getURL: () => url,
        getUserAgent: () => 'Fixture/1.0',
        loadURL: async () => assert.fail('popup must never be blanked with loadURL'),
      }),
    };
  };
  const cdp = createBrowserGuestCdp({
    state,
    interceptFetchPatterns: () => [],
    matchInterceptRule: () => undefined,
  });

  const opener = makeGuest(undefined, 'https://signin.test/');
  const release = cdp.drive(opener.guest);
  await cdp.guestDebugger(opener.guest);

  // Success path: first Document request stays paused until WebAuthn.enable + all 5 authenticators acknowledge.
  const enableGate = Promise.withResolvers();
  const authGate = Promise.withResolvers();
  const popup = makeGuest(async (method) => {
    if (method === 'WebAuthn.enable') return enableGate.promise;
    if (method === 'WebAuthn.addVirtualAuthenticator') return authGate.promise;
    return {};
  });
  cdp.inheritDrive(opener.guest, popup.guest);
  const attachDone = cdp.attachOpenedPage(popup.guest);
  await waitUntil(() =>
    popup.calls.some(
      (call) =>
        call.method === 'Fetch.enable' &&
        call.params.patterns.some((pattern) => pattern.resourceType === 'Document' && pattern.urlPattern === '*')
    )
  );
  popup.debug.emit('message', {}, 'Fetch.requestPaused', {
    requestId: 'doc-1',
    resourceType: 'Document',
    request: { url: 'https://signin.test/popup' },
  });
  await Promise.resolve();
  await Promise.resolve();
  assert.equal(
    popup.calls.some((call) => call.method === 'Fetch.continueRequest'),
    false,
    'first document must not continue before WebAuthn.enable acknowledges'
  );
  enableGate.resolve({});
  await waitUntil(() => popup.calls.filter((call) => call.method === 'WebAuthn.addVirtualAuthenticator').length === 5);
  assert.equal(
    popup.calls.some((call) => call.method === 'Fetch.continueRequest'),
    false,
    'first document must not continue before all virtual authenticators acknowledge'
  );
  authGate.resolve({});
  await attachDone;
  await waitUntil(() =>
    popup.calls.some((call) => call.method === 'Fetch.continueRequest' && call.params.requestId === 'doc-1')
  );

  // Failure path: if WebAuthn.enable rejects, the paused first Document is aborted rather than loaded unsuppressed.
  const failGate = Promise.withResolvers();
  const failingPopup = makeGuest(async (method) => {
    if (method === 'WebAuthn.enable') return failGate.promise;
    return {};
  });
  cdp.inheritDrive(opener.guest, failingPopup.guest);
  const failingAttach = cdp.attachOpenedPage(failingPopup.guest);
  await waitUntil(() => failingPopup.calls.some((call) => call.method === 'Fetch.enable'));
  failingPopup.debug.emit('message', {}, 'Fetch.requestPaused', {
    requestId: 'doc-fail',
    resourceType: 'Document',
    request: { url: 'https://signin.test/popup-fail' },
  });
  failGate.reject(new Error('enable rejected'));
  await assert.rejects(failingAttach, /enable rejected/);
  await waitUntil(() =>
    failingPopup.calls.some(
      (call) =>
        call.method === 'Fetch.failRequest' &&
        call.params.requestId === 'doc-fail' &&
        call.params.errorReason === 'Aborted'
    )
  );
  assert.equal(
    failingPopup.calls.some((call) => call.method === 'Fetch.continueRequest'),
    false
  );

  release();
  await cdp.detach(opener.guest);
  await cdp.detach(popup.guest);
  await cdp.detach(failingPopup.guest);
});

test('popups opened by a driven page inherit WebAuthn suppression on initial attach without blanking; person popups do not', async () => {
  const state = new BrowserGuestStateStore();
  const calls = [];
  const makeGuest = (label) => {
    const guest = new EventEmitter();
    let attached = false;
    let loads = 0;
    const debug = Object.assign(new EventEmitter(), {
      isAttached: () => attached,
      attach: () => {
        attached = true;
      },
      detach: () => {
        attached = false;
        debug.emit('detach', {}, 'test detach');
      },
      sendCommand: async (method, params, sessionId) => {
        calls.push({ label, method, params, sessionId });
        return {};
      },
    });
    return Object.assign(guest, {
      debugger: debug,
      isDestroyed: () => false,
      getURL: () => 'https://signin.test/',
      getUserAgent: () => 'Fixture/1.0',
      loadURL: async () => {
        loads += 1;
      },
      loads: () => loads,
    });
  };
  const cdp = createBrowserGuestCdp({
    state,
    interceptFetchPatterns: () => [],
    matchInterceptRule: () => undefined,
    lingerMs: 500,
  });

  const agentOpener = makeGuest('agent-opener');
  const agentPopup = makeGuest('agent-popup');
  const release = cdp.drive(agentOpener);
  await cdp.guestDebugger(agentOpener);
  cdp.inheritDrive(agentOpener, agentPopup);
  await cdp.attachOpenedPage(agentPopup);
  assert.equal(agentPopup.loads(), 0, 'opened popup is never blanked with about:blank');
  const popupWebAuthn = calls.filter((call) => call.label === 'agent-popup' && call.method.startsWith('WebAuthn.'));
  assert.deepEqual(
    popupWebAuthn.filter((call) => call.method === 'WebAuthn.enable').map((call) => call.params),
    [{ enableUI: false }]
  );
  assert.deepEqual(
    popupWebAuthn
      .filter((call) => call.method === 'WebAuthn.addVirtualAuthenticator')
      .map((call) => call.params.options.transport)
      .sort(),
    ['ble', 'hybrid', 'internal', 'nfc', 'usb']
  );

  const personOpener = makeGuest('person-opener');
  const personPopup = makeGuest('person-popup');
  await cdp.guestDebugger(personOpener);
  cdp.inheritDrive(personOpener, personPopup);
  await cdp.attachOpenedPage(personPopup);
  assert.deepEqual(
    calls.filter((call) => call.label === 'person-popup' && call.method.startsWith('WebAuthn.')),
    [],
    'popups opened by an undriven person tab never suppress WebAuthn'
  );

  release();
  await cdp.detach(agentOpener);
  await cdp.detach(agentPopup);
  await cdp.detach(personOpener);
  await cdp.detach(personPopup);
});

test('rejected WebAuthn.enable/disable block callers; only domain-unavailable is tolerated; stuck evaluate never blocks disable', async () => {
  const stuckEval = Promise.withResolvers();
  let failEnableOnce = true;
  let failDisableOnce = true;
  const f = fixture(async (method) => {
    if (method === 'Runtime.evaluate') return stuckEval.promise;
    if (method === 'WebAuthn.enable' && failEnableOnce) {
      failEnableOnce = false;
      throw new Error('transient enable failure');
    }
    if (method === 'WebAuthn.disable' && failDisableOnce) {
      failDisableOnce = false;
      throw new Error('transient disable failure');
    }
    return {};
  });

  // Rejected WebAuthn.enable blocks agent commands (guestDebugger rejects rather than running unsuppressed).
  const firstRelease = f.cdp.drive(f.guest);
  await assert.rejects(f.cdp.guestDebugger(f.guest), /transient enable failure/);
  assert.equal(
    f.calls.filter((call) => call.method === 'WebAuthn.enable').length,
    1,
    'WebAuthn.enable must be attempted'
  );
  assert.equal(
    f.calls.some((call) => call.method === 'WebAuthn.addVirtualAuthenticator'),
    false,
    'virtual authenticators are skipped when WebAuthn.enable fails'
  );
  assert.match(f.state.for(f.guest).console.format('all', '', 10), /WebAuthn\.enable failed: transient enable failure/);
  firstRelease();

  // A subsequent drive retries and succeeds once Chromium acknowledges enable + all 5 authenticators.
  const secondRelease = f.cdp.drive(f.guest);
  await f.cdp.guestDebugger(f.guest);
  assert.equal(f.calls.filter((call) => call.method === 'WebAuthn.enable').length, 2);
  assert.equal(f.calls.filter((call) => call.method === 'WebAuthn.addVirtualAuthenticator').length, 5);

  // Start a Runtime.evaluate that never settles and abort it so the page-execution fence is active.
  const ac = new AbortController();
  const evalPromise = f.cdp.evaluate(f.guest, 'while(true){}', ac.signal).catch(() => undefined);
  await waitUntil(() => f.calls.some((call) => call.method === 'Runtime.evaluate'));
  ac.abort();
  await evalPromise;

  // Confirm the page-execution fence blocks ordinary page commands while Runtime.evaluate is stuck.
  const fencedCall = f.cdp.call(f.guest, 'Page.reload', {}, AbortSignal.abort());
  await assert.rejects(fencedCall);
  assert.equal(
    f.calls.some((call) => call.method === 'Page.reload'),
    false
  );

  // Takeover while fenced AND while the drive hold is still live: WebAuthn.disable bypasses the fence immediately;
  // a rejected disable rejects stopDriving and keeps suppression flagged until a retry is acknowledged.
  await assert.rejects(f.cdp.stopDriving(f.guest), /transient disable failure/);
  assert.equal(f.calls.filter((call) => call.method === 'WebAuthn.disable').length, 1);
  assert.equal(f.cdp.isWebAuthnSuppressed(f.guest), true);
  assert.match(
    f.state.for(f.guest).console.format('all', '', 10),
    /WebAuthn\.disable failed: transient disable failure/
  );

  await f.cdp.stopDriving(f.guest);
  assert.equal(f.calls.filter((call) => call.method === 'WebAuthn.disable').length, 2);
  assert.equal(f.cdp.isWebAuthnSuppressed(f.guest), false);

  secondRelease();
  stuckEval.resolve({ result: { value: undefined } });
  await f.cdp.detach(f.guest);

  // Protocol domain-unavailable (-32601 / method not found) is distinguished explicitly and tolerated.
  const unsupported = fixture(async (method) => {
    if (method === 'WebAuthn.enable') {
      throw Object.assign(new Error("'WebAuthn.enable' wasn't found"), { code: -32601 });
    }
    return {};
  });
  const releaseUnsupported = unsupported.cdp.drive(unsupported.guest);
  await unsupported.cdp.guestDebugger(unsupported.guest);
  await unsupported.cdp.waitForWebAuthn(unsupported.guest);
  assert.equal(unsupported.cdp.isWebAuthnSuppressed(unsupported.guest), false);
  assert.equal(
    unsupported.calls.some((call) => call.method === 'WebAuthn.addVirtualAuthenticator'),
    false
  );
  await unsupported.cdp.stopDriving(unsupported.guest);
  assert.equal(
    unsupported.calls.some((call) => call.method === 'WebAuthn.disable'),
    false
  );
  releaseUnsupported();
  await unsupported.cdp.detach(unsupported.guest);

  // Operational failure on addVirtualAuthenticator also blocks the agent command.
  const partialFail = fixture(async (method, params) => {
    if (method === 'WebAuthn.addVirtualAuthenticator' && params?.options?.transport === 'usb') {
      throw new Error('usb authenticator rejected');
    }
    return {};
  });
  const releasePartial = partialFail.cdp.drive(partialFail.guest);
  await assert.rejects(partialFail.cdp.guestDebugger(partialFail.guest), /usb authenticator rejected/);
  releasePartial();
  await partialFail.cdp.detach(partialFail.guest);
});

test('phone and PC relayed takeover with an agent lease still held wait for WebAuthn.disable ack and block on disable failure', async () => {
  for (const mode of ['phone', 'pc']) {
    let disableGate = Promise.withResolvers();
    let rejectDisable = false;
    const f = fixture(async (method) => {
      if (method === 'WebAuthn.disable') {
        if (rejectDisable) throw new Error('disable refused');
        return disableGate.promise;
      }
      return {};
    });
    const sessions = { currentGuest: () => f.guest };
    const pageId = f.state.pageId(f.guest);
    const documentId = browserDocumentId(f.state, f.guest);
    const connection = {
      notify() {},
      handleNotification() {},
      onClose() {},
    };
    const leases = createLeases(
      connection,
      { page: (id) => (id === pageId ? { guest: f.guest, state: f.state.for(f.guest) } : undefined) },
      undefined,
      (id) => (id === pageId ? f.cdp.drive(f.guest) : undefined)
    );
    const dispatched = [];
    const surfaceControl = createPageSurfaceControl(
      {
        state: f.state,
        cdp: f.cdp,
        urlPolicy: {},
        ensureGuest: async () => f.guest,
        assertUrl: async () => undefined,
        dispatchInput: async (_guest, method, params) => {
          dispatched.push({ method, params });
          return 'completed';
        },
        tabs: { list: () => [], create() {}, select() {}, close() {} },
      },
      {
        paneSizes: new Map(),
        paneZooms: new Map(),
        invalidateGeometry() {},
        resizeGuest() {},
        presenting: () => true,
      }
    );
    const remote = createBrowserRemoteControl({
      state: f.state,
      cdp: f.cdp,
      urlPolicy: {},
      currentGuest: () => f.guest,
      ensureGuest: async () => f.guest,
      assertResolvedUrlAllowed: async () => undefined,
      dispatchPageInput: async (_guest, input) => {
        dispatched.push({ method: 'remote-input', type: input.type });
      },
      tabs: { list: () => [], create() {}, select() {}, close() {} },
      publishFrame: async () => undefined,
      captureFrame: async () => null,
    });
    const remoteMethods = createBrowserRemoteHostMethods({
      remote,
      remoteTabs: { list: () => [], watch: () => [], open: async () => ({}) },
      display: { setRemoteViewing() {} },
      sessions,
      state: f.state,
      queue: {
        executeSerialized: () => assert.fail('phone input on an existing page must use the lease/local route'),
        executeLocal: () => assert.fail('engine mode must use engine.leases.executeLocal'),
        interruptForLocal() {},
      },
      engine: { isEngineMode: () => true, leases },
      host: () => assert.fail('unexpected host delegation'),
    });
    const localControl = createBrowserLocalPageControl({
      currentGuest: () => f.guest,
      state: f.state,
      retainGuest() {},
      queue: {
        executeLocal: () => assert.fail('engine mode must use engine.leases.executeLocal'),
        interruptForLocal() {},
        holdLocal: () => () => {},
      },
      control: surfaceControl,
      bounded: f.cdp.bounded,
      engine: { isEngineMode: () => true, leases },
    });

    // Agent acquires lease and keeps it held while person clicks.
    const leaseId = await leases.acquire(pageId, 'cmd-1', 30_000);
    await f.cdp.guestDebugger(f.guest);
    assert.equal(leases.leaseOn(pageId), leaseId);
    assert.equal(f.cdp.isWebAuthnSuppressed(f.guest), true);

    const pointer = {
      type: 'pointer',
      phase: 'mousePressed',
      x: 40,
      y: 20,
      button: 'left',
      buttons: 1,
      modifiers: 0,
      clickCount: 1,
      documentId,
    };
    const takeover = mode === 'phone' ? remoteMethods.remoteBrowserControl('s1', pointer) : localControl('s1', pointer);
    await waitUntil(() => f.calls.some((call) => call.method === 'WebAuthn.disable'));
    assert.equal(leases.leaseOn(pageId), undefined, `${mode} takeover must drop the held agent lease`);
    assert.equal(
      dispatched.length,
      0,
      `${mode} input must not reach the page while WebAuthn.disable is unacknowledged`
    );
    disableGate.resolve({});
    await takeover;
    assert.equal(dispatched.length, 1, `${mode} input reaches the page once WebAuthn.disable is acknowledged`);
    assert.equal(f.cdp.isWebAuthnSuppressed(f.guest), false);

    // Rejected WebAuthn.disable must block the person's input rather than delivering it onto the virtual environment.
    dispatched.length = 0;
    const releaseAgain = f.cdp.drive(f.guest);
    await f.cdp.waitForWebAuthn(f.guest);
    rejectDisable = true;
    const blocked = mode === 'phone' ? remoteMethods.remoteBrowserControl('s1', pointer) : localControl('s1', pointer);
    await assert.rejects(blocked, /disable refused/);
    assert.equal(dispatched.length, 0, `${mode} input must never reach the page when WebAuthn.disable rejects`);
    assert.equal(f.cdp.isWebAuthnSuppressed(f.guest), true);
    releaseAgain();
    await f.cdp.detach(f.guest);
  }
});
