import assert from 'node:assert/strict';
import { EventEmitter } from 'node:events';
import { test } from 'node:test';

import { createEngineEventSink, createEngineEvents } from '../host/browser-engine/events.ts';
import { createGuestDebuggerAttachment } from './cdp-debugger-attach.ts';
import { createBrowserCdpEventRouter } from './cdp-event-router.ts';
import { boundedConsoleCall } from './console-format.ts';
import { BrowserGuestStateStore } from './host-state.ts';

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

const routerFor = (state, engine) =>
  createBrowserCdpEventRouter({
    state,
    engine,
    sendCdp: async () => ({}),
    targetDetached: () => undefined,
    matchInterceptRule: () => undefined,
    permissionRefused: () => undefined,
    initializeTargetSession: async () => undefined,
    lifetimeSignal: () => new AbortController().signal,
  });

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
  const route = routerFor(
    state,
    createEngineEventSink(
      events,
      () => 'p1',
      () => true
    )
  );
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
  assert.match(
    notices[0].params.entry.text,
    /console messages, exceptions and dialog notices are paused until it navigates/
  );

  // After the trip, the dialog bridge notice and execution contexts still route.
  h.route(
    h.guest,
    {},
    'Runtime.consoleAPICalled',
    {
      type: 'debug',
      timestamp: 700,
      args: [{ value: '__mixdogDialogDismissed' }, { value: 'alert' }, { value: 'hi' }],
    },
    undefined
  );
  assert.equal(h.state.for(h.guest).dismissedDialog?.message, 'hi');
  h.route(
    h.guest,
    {},
    'Runtime.executionContextCreated',
    { context: { id: 2, origin: 'https://flood.test' } },
    undefined
  );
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
    boundedConsoleCall({ type: 'log', args: texts.map((value) => ({ type: 'string', value })) }, (text) =>
      state.redactText(guest, text)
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
