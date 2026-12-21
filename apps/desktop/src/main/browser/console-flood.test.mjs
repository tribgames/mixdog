import assert from 'node:assert/strict';
import { EventEmitter } from 'node:events';
import { test } from 'node:test';

import { createEngineEventSink, createEngineEvents } from '../host/browser-engine/events.ts';
import { createGuestDebuggerAttachment } from './cdp-debugger-attach.ts';
import { createBrowserCdpEventRouter } from './cdp-event-router.ts';
import { boundedConsoleCall } from './console-format.ts';
import { BrowserGuestStateStore } from './host-state.ts';
import { createBrowserGuestCdp } from './cdp.ts';
import { waitUntil } from '../../shared/core-src/runtime/shared/wait-until.test-support.mjs';

/** `console.log(big)` of the issue: an array of 50 objects, each nested preview behind a counting getter. */
function floodCall(walked, timestamp) {
  const properties = Array.from({ length: 50 }, (_, i) => {
    const property = { name: String(i), type: 'object', value: 'Object' };
    Object.defineProperty(property, 'valuePreview', {
      enumerable: true,
      get() {
        walked.count += 1;
        return { properties: [{ name: 'c', type: 'string', value: 'x'.repeat(100) }] };
      },
    });
    return property;
  });
  return {
    type: 'log',
    timestamp,
    executionContextId: 1,
    args: [
      {
        type: 'object',
        subtype: 'array',
        description: 'Array(50)',
        preview: { type: 'object', subtype: 'array', description: 'Array(50)', overflow: false, properties },
      },
      { type: 'string', value: 'y'.repeat(50_000) },
    ],
    stackTrace: { callFrames: [{ url: '' }, { url: 'https://flood.test/app.js', lineNumber: 4 }] },
  };
}

function engineHarness() {
  const state = new BrowserGuestStateStore();
  const sent = [];
  let redactions = 0;
  const events = createEngineEvents(
    { notify: (_method, params) => sent.push(params) },
    {
      nextSeq: () => sent.length + 1,
      redact: (_pageId, text) => {
        redactions += 1;
        return text;
      },
      facts: (pageId) => ({ pageId }),
      schedule: () => () => undefined,
      now: () => 1,
    }
  );
  const route = createBrowserCdpEventRouter({
    state,
    engine: createEngineEventSink(
      events,
      () => 'p1',
      () => true
    ),
    sendCdp: async () => ({}),
    targetDetached: () => undefined,
    matchInterceptRule: () => undefined,
    permissionRefused: () => undefined,
    initializeTargetSession: async () => undefined,
    lifetimeSignal: () => new AbortController().signal,
  });
  const guest = { isDestroyed: () => false };
  const forwarded = () => {
    events.flush('p1');
    return sent.flatMap((batch) => batch.events);
  };
  return { state, route, guest, forwarded, redactions: () => redactions };
}

test('a console flood reaches the core as bounded text, without walking a preview, and trips once per document', () => {
  const h = engineHarness();
  const walked = { count: 0 };
  for (let n = 1; n <= 600; n += 1) h.route(h.guest, {}, 'Runtime.consoleAPICalled', floodCall(walked, n), undefined);
  assert.equal(walked.count, 0, 'no nested preview is read');
  const consoleEvents = h.forwarded().filter((event) => event.method === 'Runtime.consoleAPICalled');
  assert.equal(consoleEvents.length, 500, 'the calls past the limit are dropped');
  const first = consoleEvents[0].params;
  assert.equal(first.args.length, 1);
  assert.ok(first.args[0].value.startsWith('Array(50) {0: Object, '));
  assert.ok(first.args[0].value.length <= 8_000);
  assert.deepEqual(first.stackTrace, { callFrames: [{ url: 'https://flood.test/app.js', lineNumber: 4 }] });
  assert.ok(h.redactions() <= 500 * 4 + 10, `redactions stay a few per call (${h.redactions()})`);
  const notices = h.forwarded().filter((event) => event.method === 'Log.entryAdded');
  assert.equal(notices.length, 1, 'one notice, as a page error the core reports among new errors');
  assert.equal(notices[0].params.entry.level, 'error');
  assert.match(notices[0].params.entry.text, /console messages, exceptions and dialog notices are paused until it navigates/);

  // After the trip, the dialog bridge notice and execution contexts still route.
  h.route(
    h.guest,
    {},
    'Runtime.consoleAPICalled',
    { type: 'debug', timestamp: 700, args: [{ value: '__mixdogDialogDismissed' }, { value: 'alert' }, { value: 'hi' }] },
    undefined
  );
  assert.equal(h.state.for(h.guest).dismissedDialog?.message, 'hi');
  h.route(h.guest, {}, 'Runtime.executionContextCreated', { context: { id: 2, origin: 'https://flood.test' } }, undefined);
  h.route(h.guest, {}, 'Runtime.exceptionThrown', { timestamp: 701, exceptionDetails: { text: 'boom' } }, undefined);
  const after = h.forwarded().map((event) => event.method);
  assert.ok(after.includes('Runtime.executionContextCreated'));
  assert.ok(after.includes('Runtime.exceptionThrown'));

  // Navigation that only started (or was cancelled) leaves the flood in place; the committed document gets its console back.
  h.state.beginDocument(h.guest);
  h.route(h.guest, {}, 'Runtime.consoleAPICalled', floodCall(walked, 800), undefined);
  assert.equal(h.forwarded().filter((event) => event.method === 'Runtime.consoleAPICalled').length, 500);
  h.state.commitDocument(h.guest);
  h.route(h.guest, {}, 'Runtime.consoleAPICalled', floodCall(walked, 801), undefined);
  assert.equal(h.forwarded().filter((event) => event.method === 'Runtime.consoleAPICalled').length, 501);
});

test('a cut console text never keeps part of a stored credential or a token-shaped secret', () => {
  const secret = 'Sup3r-Secret-Passw0rd';
  const state = new BrowserGuestStateStore();
  const guest = {};
  state.rememberSecret(guest, secret);
  const call = (...texts) =>
    boundedConsoleCall(
      { type: 'log', args: texts.map((value) => ({ type: 'string', value })) },
      (text) => state.redactText(guest, text)
    ).args[0].value;
  const pad = 'a'.repeat(7_990);
  // The cut at 8,000 characters falls inside each secret.
  for (const [label, leaked, value] of [
    ['stored credential', secret.slice(0, 4), call(`${pad}${secret} tail`)],
    ['GitHub token', 'ghp_', call(`${pad} ghp_${'A'.repeat(36)} tail`)],
    ['bearer token', 'Bearer abc', call(`${pad}`, `Bearer abcdefghijklmnopqrstuvwxyz0123456789`)],
  ]) {
    assert.ok(value.length <= 8_000, label);
    assert.ok(!value.includes(leaked), `${label}: ${value.slice(7_980)}`);
  }
  assert.equal(call(`x ${secret.slice(0, 5)}`), `x ${secret.slice(0, 5)}`, 'an uncut text is untouched');
});

test('secrets in a later argument are masked whole even when earlier arguments fill the masked window', () => {
  const secret = 'Sup3r-Secret-Passw0rd';
  const state = new BrowserGuestStateStore();
  const guest = {};
  state.rememberSecret(guest, secret);
  const github = `ghp_${'A'.repeat(36)}`;
  // A long bearer token first: masked, it shrinks to a marker, so what follows lands inside the 8,000 kept characters.
  const first = `Bearer ${'x'.repeat(24_993)}`;
  // Joined, the stored credential would straddle the 32 KiB window and the token would lie past it.
  const second = `${'p'.repeat(32 * 1024 - first.length - 1 - 5)}${secret} ${github}`;
  const value = boundedConsoleCall(
    { type: 'log', args: [first, second].map((text) => ({ type: 'string', value: text })) },
    (text) => state.redactText(guest, text)
  ).args[0].value;
  assert.ok(value.length <= 8_000);
  for (const leaked of [secret.slice(0, 4), 'ghp_', 'xxxxxxxxxxxx']) assert.ok(!value.includes(leaked), leaked);
  assert.ok(value.includes('*'.repeat(secret.length)), 'the stored credential is masked whole');
  assert.ok(value.includes('[REDACTED_GITHUB_TOKEN]'), 'the token is masked whole');
});

test('host mode stops recording a flooding document until it navigates', () => {
  const state = new BrowserGuestStateStore();
  const route = createBrowserCdpEventRouter({
    state,
    sendCdp: async () => ({}),
    targetDetached: () => undefined,
    matchInterceptRule: () => undefined,
    permissionRefused: () => undefined,
    initializeTargetSession: async () => undefined,
    lifetimeSignal: () => new AbortController().signal,
  });
  const guest = { isDestroyed: () => false };
  const error = (n) => ({ type: 'error', timestamp: n, args: [{ type: 'string', value: `e${n}` }] });
  for (let n = 1; n <= 600; n += 1) route(guest, {}, 'Runtime.consoleAPICalled', error(n), undefined);
  const log = state.for(guest).console.format('all', '', 200);
  assert.ok(log.includes('error: e500'));
  assert.ok(!log.includes('error: e501'));
  assert.match(state.for(guest).console.newErrors(200).at(-1), /^error: console flood: .*paused until it navigates/);
  state.beginDocument(guest);
  route(guest, {}, 'Runtime.consoleAPICalled', error(900), undefined);
  assert.deepEqual(state.for(guest).console.newErrors(5), [], 'still the flooded page until a document commits');
  state.commitDocument(guest);
  route(guest, {}, 'Runtime.consoleAPICalled', error(901), undefined);
  assert.deepEqual(state.for(guest).console.newErrors(5), ['error: e901']);
});

/** A driven page over the real CDP stack; `hold(method, sessionId)` keeps that command pending until released. */
async function drivenPage() {
  const state = new BrowserGuestStateStore();
  const calls = [];
  const held = new Map();
  const onSend = [];
  let attached = false;
  const debug = Object.assign(new EventEmitter(), {
    isAttached: () => attached,
    attach: () => {
      attached = true;
    },
    detach: () => {
      attached = false;
      debug.emit('detach', {}, 'test detach');
    },
    sendCommand: (method, _params, sessionId) => {
      calls.push({ method, sessionId });
      for (const hook of onSend) hook(method, sessionId);
      const key = `${method}|${sessionId ?? ''}`;
      if (held.has(key)) return held.get(key).promise;
      return Promise.resolve({});
    },
  });
  const guest = Object.assign(new EventEmitter(), {
    debugger: debug,
    isDestroyed: () => false,
    getURL: () => 'https://flood.test/',
    getUserAgent: () => 'Fixture/1.0',
  });
  const cdp = createBrowserGuestCdp({ state, interceptFetchPatterns: () => [], matchInterceptRule: () => undefined });
  await cdp.guestDebugger(guest);
  const attachFrame = async (sessionId) => {
    debug.emit('message', {}, 'Target.attachedToTarget', {
      sessionId,
      targetInfo: { type: 'iframe', targetId: sessionId, url: 'https://frame.test' },
    });
  };
  await attachFrame('frame-1');
  await state.for(guest).cdpSessions.get('frame-1').ready;
  const count = (method, sessionId) => calls.filter((c) => c.method === method && c.sessionId === sessionId).length;
  const hold = (method, sessionId) => {
    const deferred = Promise.withResolvers();
    held.set(`${method}|${sessionId ?? ''}`, deferred);
    return () => {
      held.delete(`${method}|${sessionId ?? ''}`);
      deferred.resolve({});
    };
  };
  const walked = { count: 0 };
  const flood = (from, sessionId) => {
    for (let n = from; n < from + 600; n += 1) {
      debug.emit('message', {}, 'Runtime.consoleAPICalled', floodCall(walked, n), sessionId);
    }
  };
  const log = (text, timestamp, sessionId) =>
    debug.emit(
      'message',
      {},
      'Runtime.consoleAPICalled',
      { type: 'error', timestamp, args: [{ type: 'string', value: text }] },
      sessionId
    );
  return { state, guest, debug, cdp, count, hold, flood, log, attachFrame, onSend };
}

test('a flood mutes the console until a new document commits, which gets it back once with the console working', async () => {
  const p = await drivenPage();
  const release = p.cdp.drive(p.guest);
  await waitUntil(() => p.count('Runtime.enable', undefined) === 1 && p.count('Runtime.enable', 'frame-1') === 1);

  p.flood(1);
  for (const session of [undefined, 'frame-1']) {
    assert.equal(p.count('Runtime.disable', session), 1);
    assert.equal(p.count('Log.disable', session), 1);
  }
  assert.equal(p.count('Accessibility.disable', undefined), 0, 'only the console domains go off');
  // A frame attached while the flood holds is driven without its console.
  await p.attachFrame('frame-2');
  await waitUntil(() => p.count('Accessibility.enable', 'frame-2') === 1);
  assert.equal(p.count('Runtime.enable', 'frame-2'), 0);

  // A navigation starts; the old page floods on before its replacement commits.
  p.state.beginDocument(p.guest);
  p.flood(1_000);
  assert.equal(p.count('Runtime.enable', undefined), 1, 'nothing re-enabled at navigation start');
  assert.equal(p.count('Runtime.disable', undefined), 1, 'still muted: nothing sent again');
  // A cancelled navigation or a download commits nothing.
  p.state.beginDocument(p.guest);
  assert.equal(p.count('Runtime.enable', undefined), 1);

  p.state.commitDocument(p.guest);
  for (const session of [undefined, 'frame-1', 'frame-2']) {
    await waitUntil(() => p.count('Runtime.enable', session) >= 1 && p.count('Log.enable', session) >= 1);
  }
  assert.equal(p.count('Runtime.enable', undefined), 2);
  p.state.beginDocument(p.guest);
  p.state.commitDocument(p.guest);
  assert.equal(p.count('Runtime.enable', undefined), 2, 'brought back once');

  // The console works again: page errors, the dialog bridge's notice and execution contexts.
  p.log('after', 5_000);
  assert.deepEqual(p.state.for(p.guest).console.newErrors(5), ['error: after']);
  p.debug.emit('message', {}, 'Runtime.consoleAPICalled', {
    type: 'debug',
    timestamp: 5_001,
    args: [{ value: '__mixdogDialogDismissed' }, { value: 'confirm' }, { value: 'sure?' }],
  });
  assert.equal(p.state.for(p.guest).dismissedDialog?.message, 'sure?');
  p.debug.emit('message', {}, 'Runtime.executionContextCreated', {
    context: { id: 7, origin: 'chrome-extension://viewer' },
  });
  assert.ok(p.state.for(p.guest).browserComponentContexts.has(':7'));
  release();
  await p.cdp.detach(p.guest);
});

test('a page not driven when its new document commits skips the muted replay when driving resumes', async () => {
  const p = await drivenPage();
  const release = p.cdp.drive(p.guest);
  await waitUntil(() => p.count('Runtime.enable', undefined) === 1);
  p.flood(1);
  release();
  await p.cdp.stopDriving(p.guest);
  await waitUntil(() => p.count('Accessibility.disable', undefined) === 1);
  p.state.beginDocument(p.guest);
  p.state.commitDocument(p.guest);
  assert.equal(p.count('Runtime.enable', undefined), 1, 'not driven: nothing comes on');
  // Chromium replays what it kept from the muted stretch before answering Runtime.enable.
  p.onSend.push((method, sessionId) => {
    if (method === 'Runtime.enable' && !sessionId) p.log('kept from the muted page', 3_000);
  });
  const again = p.cdp.drive(p.guest);
  await waitUntil(() => p.count('Runtime.enable', undefined) === 2);
  await new Promise((resolve) => setImmediate(resolve));
  p.log('live', 4_000);
  assert.deepEqual(p.state.for(p.guest).console.newErrors(5), ['error: live']);
  assert.equal(p.state.for(p.guest).consoleFlood.tripped, false);
  again();
  await p.cdp.detach(p.guest);
});

test('what a new document logged while undriven is replayed on the next drive; the flooded document stays skipped', async () => {
  const p = await drivenPage();
  const release = p.cdp.drive(p.guest);
  await waitUntil(() => p.count('Runtime.enable', undefined) === 1);
  p.flood(1);
  assert.equal(p.count('Runtime.disable', undefined), 1, 'muted');
  release();
  await p.cdp.stopDriving(p.guest);
  await waitUntil(() => p.count('Accessibility.disable', undefined) === 1);
  const beforeCommit = Date.now() - 1_000;
  p.state.beginDocument(p.guest);
  p.state.commitDocument(p.guest);
  const afterCommit = Date.now() + 1_000;
  assert.equal(p.count('Runtime.enable', undefined), 1, 'not driven: nothing comes on');
  // Chromium replays, before answering Runtime.enable, what both documents left: the flooded one's entry and the new one's error.
  p.onSend.push((method, sessionId) => {
    if (method !== 'Runtime.enable' || sessionId) return;
    p.log('from the flooded page', beforeCommit);
    p.log('new page failed', afterCommit);
    p.debug.emit('message', {}, 'Runtime.consoleAPICalled', {
      type: 'debug',
      timestamp: afterCommit + 1,
      args: [{ value: '__mixdogDialogDismissed' }, { value: 'alert' }, { value: 'blocked' }],
    });
  });
  const again = p.cdp.drive(p.guest);
  await waitUntil(() => p.count('Runtime.enable', undefined) === 2);
  assert.deepEqual(p.state.for(p.guest).console.newErrors(5), ['error: new page failed']);
  assert.equal(p.state.for(p.guest).dismissedDialog?.message, 'blocked');
  again();
  await p.cdp.detach(p.guest);
});

test('a same-document navigation after the commit keeps what the new document logged for the next drive', async () => {
  const p = await drivenPage();
  const release = p.cdp.drive(p.guest);
  await waitUntil(() => p.count('Runtime.enable', undefined) === 1);
  p.flood(1);
  release();
  await p.cdp.stopDriving(p.guest);
  await waitUntil(() => p.count('Accessibility.disable', undefined) === 1);
  const pause = () => new Promise((resolve) => setTimeout(resolve, 5));
  p.state.beginDocument(p.guest);
  p.state.commitDocument(p.guest);
  await pause();
  const logged = Date.now();
  await pause();
  // A hash or pushState navigation of the new document, still undriven.
  p.state.beginDocument(p.guest, true);
  p.onSend.push((method, sessionId) => {
    if (method === 'Runtime.enable' && !sessionId) p.log('new page failed', logged);
  });
  const again = p.cdp.drive(p.guest);
  await waitUntil(() => p.count('Runtime.enable', undefined) === 2);
  assert.deepEqual(p.state.for(p.guest).console.newErrors(5), ['error: new page failed']);
  again();
  await p.cdp.detach(p.guest);
});

test('the mute is sent past a fenced page, and overlapping switches of one frame keep its replay skipped', async () => {
  const p = await drivenPage();
  const release = p.cdp.drive(p.guest);
  await waitUntil(() => p.count('Runtime.enable', 'frame-1') === 1);
  // An interrupted script leaves the page fenced until it settles.
  const settle = p.hold('Runtime.evaluate', undefined);
  const controller = new AbortController();
  const script = p.cdp.sendCdp(p.guest, p.debug, 'Runtime.evaluate', {}, 1_000, controller.signal);
  controller.abort(new Error('cancelled'));
  await assert.rejects(script, /cancelled/);
  p.flood(1);
  assert.equal(p.count('Runtime.disable', undefined), 1, 'sent while the fence holds');
  assert.equal(p.count('Runtime.disable', 'frame-1'), 1);
  settle();
  await p.cdp.waitForIdle(p.guest);

  // A frame attaches during the navigation: its own switch is still in flight when the commit re-enables it.
  const accessibility = p.hold('Accessibility.enable', 'frame-3');
  const runtime = p.hold('Runtime.enable', 'frame-3');
  await p.attachFrame('frame-3');
  await waitUntil(() => p.count('Accessibility.enable', 'frame-3') === 1);
  p.state.beginDocument(p.guest);
  p.state.commitDocument(p.guest);
  await waitUntil(() => p.count('Runtime.enable', 'frame-3') === 1);
  accessibility();
  await new Promise((resolve) => setImmediate(resolve));
  p.log('replayed from the flooded frame', 3_000, 'frame-3');
  assert.deepEqual(p.state.for(p.guest).console.newErrors(5), [], 'the replay is skipped while the re-enable is in flight');
  runtime();
  await new Promise((resolve) => setImmediate(resolve));
  p.log('live', 4_000, 'frame-3');
  assert.deepEqual(p.state.for(p.guest).console.newErrors(5), ['error: live']);
  release();
  await p.cdp.detach(p.guest);
});

test('a crashed page drops its debugger and message listener, keeping the crash as its fault', async () => {
  const state = new BrowserGuestStateStore();
  const debugger_ = Object.assign(new EventEmitter(), {
    attached: false,
    detaches: 0,
    attach() {
      this.attached = true;
    },
    isAttached() {
      return this.attached;
    },
    // Electron reports its own detach as a closed target.
    detach() {
      this.attached = false;
      this.detaches += 1;
      this.emit('detach', {}, 'target closed');
    },
  });
  const guest = Object.assign(new EventEmitter(), {
    debugger: debugger_,
    isDestroyed: () => false,
    getURL: () => 'https://flood.test/',
  });
  const routed = [];
  const attachment = createGuestDebuggerAttachment({
    state,
    onCdpEvent: (_guest, _cdp, name) => routed.push(name),
    initializeTargetSession: async () => undefined,
  });
  await attachment.guestDebugger(guest);
  assert.equal(debugger_.listenerCount('message'), 1);
  state.markCrashed(guest, 'renderer crashed');
  assert.equal(debugger_.detaches, 1);
  assert.equal(debugger_.listenerCount('message'), 0);
  assert.equal(attachment.lifetimeSignal(guest), undefined);
  assert.equal(state.for(guest).fault, 'renderer crashed');
  debugger_.emit('message', {}, 'Runtime.consoleAPICalled', {});
  assert.deepEqual(routed, []);
  // The next command after the reload attaches afresh.
  state.takeCrashed(guest);
  await attachment.guestDebugger(guest);
  assert.equal(debugger_.listenerCount('message'), 1);
});
