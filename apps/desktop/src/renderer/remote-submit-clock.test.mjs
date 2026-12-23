// A phone send whose answer is late or lost, through the layers it crosses on the phone: the composer (use-composer-submission.ts),
// the shim's DesktopApi and its budget (remote-shim-api.ts, recoverable-creation.ts), the router and its call deadline
// (remote-shim-protocol.ts, remote-shim-call-watch.ts), the chat adapter, and the real protocol client over its mock transport.
// The core is a scripted double of the Rust core's wire answers (it runs each send once and answers `op/status` from what it
// ran). The send link (phone-boot.ts `sendLink`) is a double that reads the page flags the test sets and the real client's status.
import assert from 'node:assert/strict';
import { readFileSync } from 'node:fs';
import test from 'node:test';
import React, { act, useRef, useState } from 'react';
import { createRoot } from 'react-dom/client';

import { installTestDom } from './test-support/test-dom.mjs';

installTestDom(null, {
  html: '<html><body></body></html>',
  jsdom: { url: 'https://mixdog.test/' },
  expose: ['localStorage', 'location', 'sessionStorage', 'navigator'],
});
// The page's timers are the global ones, which each test's mock clock drives.
Object.assign(window, {
  setTimeout: (...args) => setTimeout(...args),
  clearTimeout: (handle) => clearTimeout(handle),
});

const { connect, sessionReducer, sessionStateOf } = await import('../../../../packages/protocol-client/src/index.ts');
const { MockNetwork } = await import('../../../../packages/protocol-client/src/mock.ts');
const { phoneChatAdapter } = await import('./remote-protocol-chat.ts');
const { createProtocolRouter } = await import('./remote-shim-protocol.ts');
const { liveClock } = await import('./remote-shim-call-watch.ts');
const { createRemoteApi } = await import('./remote-shim-api.ts');
const { createRemoteShimContext } = await import('./remote-shim-state.ts');
const { remoteConnectionInterruptedError } = await import('./remote-connection-state.ts');
const { useComposerSubmission } = await import('./use-composer-submission.ts');
const { forgetComposerScope, takeRejectedComposerSubmissionRecoveries } = await import('./composer-draft.ts');
const { pastedTextFields } = await import('./composer-support.tsx');

const protocolOptions = JSON.parse(
  readFileSync(new URL('../../../../packages/protocol-client/conformance/options.json', import.meta.url), 'utf8')
);
const TIMED_OUT = 'New task acknowledgement timed out. Your message is retained for retry.';
const INTERRUPTED = 'The connection was interrupted. Your message has been kept for retry.';

const settle = async () => {
  for (let i = 0; i < 20; i += 1) await new Promise((resolve) => setImmediate(resolve));
};
const until = async (what, reached) => {
  for (let i = 0; i < 200; i += 1) {
    if (reached()) return;
    await settle();
  }
  assert.fail(`never reached: ${what}`);
};
/** `ms` of the page's clock, a second at a time, each followed by the work it set off. */
const advance = async (t, ms) => {
  for (let left = ms; left > 0; left -= 1_000) {
    t.mock.timers.tick(Math.min(1_000, left));
    await settle();
  }
};
/** Lets a send (a composer's, or any `{ sending }`) end, on the page's clock, within a few seconds. */
const finish = async (t, { sending }) => {
  let done = false;
  void sending.then(
    () => (done = true),
    () => (done = true)
  );
  await act(async () => {
    for (let i = 0; i < 300 && !done; i += 1) {
      t.mock.timers.tick(10);
      await settle();
    }
  });
  assert.ok(done, 'the send settled');
};

const row = (id) => ({
  id,
  preview: '',
  title: '',
  updatedAt: 1,
  messageCount: 0,
  cwd: '/w',
  classification: {},
  projectPath: null,
});

/** The core double. `script(request, { conn, answer })` answers or withholds a request itself (true) or leaves it to the
 *  defaults: `op/status` from what the core ran, `thread/resume` with a snapshot, anything else `{}`. */
function coreDouble(net) {
  let back = Promise.resolve();
  let giveBack = () => undefined;
  let subscriptions = 0;
  const core = {
    sent: [],
    /** The result of each send the core ran, by op id. */
    ran: new Map(),
    script: () => false,
    of: (method) => core.sent.filter((request) => request.method === method),
    /** The connection the phone holds now. */
    conn: undefined,
    /** The phone's network goes: its link drops now, and a redial waits until `reconnect`. */
    lose(conn = core.conn) {
      back = new Promise((resolve) => (giveBack = resolve));
      conn.serverClose(1006, 'network lost');
    },
    reconnect: () => giveBack(),
    /** What the client's redial waits for. */
    network: () => back,
  };
  const attach = (conn, request) => {
    const epoch = `e${++subscriptions}`;
    const { threadId } = request.params;
    conn.serverSend({
      id: request.id,
      result: {
        thread: row(threadId),
        subscription: { id: `s${subscriptions}`, mode: 'snapshot', epoch, startSeq: 1 },
      },
    });
    conn.serverSend({
      method: 'thread/snapshot',
      params: { thread: row(threadId), items: [], state: { title: 'T' }, hasOlder: false },
      feed: { id: threadId, epoch, seq: 1 },
    });
  };
  const serve = async (conn) => {
    for (;;) {
      const request = JSON.parse(await conn.nextSent());
      if (request.method === 'initialize') {
        conn.serverSend({ id: request.id, result: { ...protocolOptions.initializeResult, serverInstanceId: 's1' } });
        continue;
      }
      if (request.id === undefined) continue;
      core.sent.push(request);
      const answer = (result) => conn.serverSend({ id: request.id, result });
      if (core.script(request, { conn, answer })) continue;
      if (request.method === 'op/status')
        answer({
          ops: request.params.opIds.map((opId) =>
            core.ran.has(opId) ? { opId, state: 'applied', result: core.ran.get(opId) } : { opId, state: 'notApplied' }
          ),
        });
      else if (request.method === 'thread/resume') attach(conn, request);
      else answer({});
    }
  };
  void (async () => {
    for (;;) {
      core.conn = await net.accept();
      void serve(core.conn);
    }
  })();
  return core;
}

/** A PC the phone can be paired with: a core double behind its own network, and the phone's client of it. */
async function pairedPc() {
  const net = new MockNetwork();
  const core = coreDouble(net);
  const client = await connect({
    target: { id: 'local' },
    connector: net,
    clientInfo: protocolOptions.clientInfo,
    capabilities: protocolOptions.capabilities,
    threadReducer: sessionReducer,
    clock: { sleep: () => core.network() },
    random: () => 0,
    // A fold that never spends its turn's time is done within one `settle()`.
    turn: { now: () => 0 },
  });
  return { core, client };
}

/** The phone's DesktopApi over the real router, chat adapter and protocol client, on the test's mock clock. `synced` is the
 *  connection's view sync, which the router's gate and the budget's recovery wait for (default: synced). */
async function phoneRig(t, { synced } = {}) {
  t.mock.timers.enable({ apis: ['setTimeout', 'Date'], now: 1_000_000 });
  const page = { visible: true, suspended: false };
  const listeners = new Set();
  const changed = () => {
    for (const listener of [...listeners]) listener();
  };
  const pcs = [];
  const pair = async () => {
    const pc = await pairedPc();
    t.after(() => pc.client.close());
    pc.client.on((event) => {
      if (event.type === 'status') changed();
    });
    pcs.push(pc);
    return pc;
  };
  await pair();
  const current = () => pcs.at(-1);
  // phone-boot.ts `sendLink`, from the page flags the test sets and the status of the client of the PC paired now.
  const pending = [];
  const sendLink = () => {
    const pc = current();
    const present = () => page.visible && !page.suspended;
    return {
      pending: (over) => void pending.push(over),
      present,
      live: () => present() && pc === current() && pc.client.status.state === 'ready',
      ended: () => pc !== current() || pc.client.status.state === 'closed',
      onChange: (listener) => {
        listeners.add(listener);
        return () => void listeners.delete(listener);
      },
    };
  };
  const ctx = createRemoteShimContext();
  const ready = Promise.resolve();
  const viewSynced = synced ?? (() => ready);
  const router = createProtocolRouter([phoneChatAdapter()], {
    host: { ctx, client: () => current().client, declareLane() {} },
    started: () => ready,
    synced: viewSynced,
    appSynced: () => ready,
    probe() {},
    silentSince: () => false,
  });
  // Every call the page's DesktopApi makes, by method: each send attempt is one.
  const calls = [];
  Object.assign(ctx, {
    phone: { start: () => ready, synced: viewSynced, sendLink },
    fanOut: (listeners, value) => {
      for (const listener of [...listeners]) listener(value);
    },
    connect: () => ready,
    invoke: router.call,
    call: (method, params, attempt) => {
      calls.push(method);
      return router.call(method, params, attempt);
    },
    readCatalog: (_catalog, method) => router.call(method, []),
    fire: router.fire,
    laneSubscription: (_lane, listeners, listener) => {
      listeners.add(listener);
      return () => listeners.delete(listener);
    },
  });
  return {
    api: createRemoteApi(ctx),
    /** The core of the PC paired now. */
    get core() {
      return current().core;
    },
    /** Every PC the page was paired with, in order. */
    pcs,
    attempts: (method) => calls.filter((called) => called === method).length,
    /** The signals of the sends the link was told are pending, each aborted once its send is over. */
    pending,
    /** What still follows the send link (clocks, waits). */
    followers: () => listeners.size,
    /** The phone is put away: hidden, and suspended by the native app. */
    away: () => {
      page.visible = false;
      page.suspended = true;
      changed();
    },
    /** Hidden, the socket still up. */
    hide: () => {
      page.visible = false;
      changed();
    },
    front: () => {
      page.visible = true;
      page.suspended = false;
      changed();
    },
    /** The page is paired with another PC (phone-boot.ts `resetPairing`, then a new pairing); the old PC's client stays open. */
    repair: async () => {
      const pc = await pair();
      changed();
      return pc;
    },
  };
}

/** A composer sending through `submit` (the app's pane submit) and stopping through `abort`. */
async function mountComposer(t, { scope, sessionId, draft, attachments = [], submit, abort = async () => ({}) }) {
  const view = { errors: [], notices: [] };
  function Composer() {
    const [text, setDraft] = useState(draft);
    const draftRef = useRef(text);
    draftRef.current = text;
    const attachmentsRef = useRef(attachments);
    view.draft = text;
    Object.assign(
      view,
      useComposerSubmission({
        turnBusy: Boolean(sessionId),
        commandBusy: false,
        recoveryScope: scope,
        textarea: useRef(null),
        draftRef,
        attachmentsRef,
        pendingLoads: { current: 0 },
        transitioningRef: useRef(false),
        composingRef: useRef(false),
        submittingRef: useRef(false),
        submissionRetryRef: useRef(null),
        mountedRef: useRef(true),
        historyNavigation: useRef({ index: -1, seed: '' }),
        setDraft,
        setSubmitting() {},
        setSubmissionRecoveryVersion() {},
        clearNotice() {},
        showNotice: (message) => view.notices.push(message),
        setAttachmentError: (message) => {
          if (message) view.errors.push(message);
        },
        removeAttachments: (ids) => {
          attachmentsRef.current = attachmentsRef.current.filter((attachment) => !ids.has(attachment.id));
        },
        mergeRestoredAttachments: (_attachments, restored) => restored,
        restoredAttachments: (_value, restored) => ({ attachments: [], text: restored }),
        executeSlash: async () => false,
        rememberPrompt() {},
        submit,
        abort,
        sessionId,
      })
    );
    return null;
  }
  const host = document.createElement('main');
  document.body.append(host);
  const root = createRoot(host);
  await act(async () => root.render(React.createElement(Composer)));
  t.after(async () => {
    await act(async () => root.unmount());
    host.remove();
    forgetComposerScope(scope);
  });
  /** Send is pressed (the send is `view.sending`); resolves once `out()` holds (its request reached the core). */
  view.press = async (out) => {
    await act(async () => {
      view.sending = view.send();
      await until('the send reached the core', out);
    });
  };
  return view;
}

const chip = { id: 1, kind: 'text', mimeType: 'text/plain', source: 'paste', ...pastedTextFields(1, 'one\ntwo') };

test('a steer with a chip whose reply is lost, away past the budget and in front before the network is back, is one message', async (t) => {
  const phone = await phoneRig(t);
  // The core runs the steer, and the phone's network goes before the reply leaves.
  phone.core.script = (request, { conn }) => {
    if (request.method !== 'turn/start') return false;
    phone.core.ran.set(request.params.opId, { accepted: true });
    phone.core.lose(conn);
    return true;
  };
  const composer = await mountComposer(t, {
    scope: 'steer-lost',
    sessionId: 's1',
    draft: `look at ${chip.token}`,
    attachments: [chip],
    submit: (content, options) => phone.api.submitToSession('s1', content, options),
  });
  await composer.press(() => phone.core.of('turn/start').length === 1);
  phone.away();
  await advance(t, 130_000);
  phone.front();
  await advance(t, 10_000);
  assert.deepEqual(composer.errors, [], 'nothing failed while no answer could reach the phone');
  phone.core.reconnect();
  await finish(t, composer);
  const steers = phone.core.of('turn/start');
  assert.equal(steers.length, 1, 'one message');
  assert.equal(steers[0].params.input.options.pastedTexts['1'].text, chip.data, 'the chip went with it');
  assert.deepEqual(composer.errors, [], 'no timeout notice');
  assert.equal(composer.draft, '', 'no copy back in the editor');
  assert.deepEqual(takeRejectedComposerSubmissionRecoveries('steer-lost'), [], 'nothing kept to restore');
});

test('a new task whose reply is lost, away past the budget and in front before the network is back, is one task', async (t) => {
  const phone = await phoneRig(t);
  phone.core.script = (request, { conn }) => {
    if (request.method !== 'thread/start') return false;
    phone.core.ran.set(request.params.opId, { thread: row('t-new') });
    phone.core.lose(conn);
    return true;
  };
  const composer = await mountComposer(t, {
    scope: 'new-task-lost',
    draft: 'start something',
    submit: async (content, options) => (await phone.api.submitNewTask(content, options, {})).accepted,
  });
  await composer.press(() => phone.core.of('thread/start').length === 1);
  phone.away();
  await advance(t, 130_000);
  phone.front();
  await advance(t, 10_000);
  assert.deepEqual(composer.errors, [], 'nothing failed while no answer could reach the phone');
  phone.core.reconnect();
  await finish(t, composer);
  assert.equal(phone.core.of('thread/start').length, 1, 'one task');
  assert.deepEqual(composer.errors, [], 'no timeout notice');
  assert.equal(composer.draft, '', 'no copy back in the editor');
  assert.deepEqual(takeRejectedComposerSubmissionRecoveries('new-task-lost'), [], 'nothing kept to restore');
});

test('a steer whose reply is lost, in front while the network stays down past the budget, is one message once it is back', async (t) => {
  const phone = await phoneRig(t);
  phone.core.script = (request, { conn }) => {
    if (request.method !== 'turn/start') return false;
    phone.core.ran.set(request.params.opId, { accepted: true });
    phone.core.lose(conn);
    return true;
  };
  const composer = await mountComposer(t, {
    scope: 'steer-lost-in-front',
    sessionId: 's1',
    draft: 'the core has it',
    submit: (content, options) => phone.api.submitToSession('s1', content, options),
  });
  await composer.press(() => phone.core.of('turn/start').length === 1);
  await advance(t, 130_000);
  assert.deepEqual(composer.errors, [], 'no timeout while no answer could reach the page');
  phone.core.reconnect();
  await finish(t, composer);
  assert.equal(phone.core.of('turn/start').length, 1, 'one turn');
  assert.deepEqual(composer.errors, [], 'no timeout notice');
  assert.equal(composer.draft, '', 'the prompt is not put back');
  assert.deepEqual(takeRejectedComposerSubmissionRecoveries('steer-lost-in-front'), [], 'nothing kept to restore');
});

test('a steer answered while the page is hidden with its socket up is taken, however long it was hidden', async (t) => {
  const phone = await phoneRig(t);
  let reply;
  phone.core.script = (request, { answer }) => {
    if (request.method !== 'turn/start') return false;
    reply = () => answer({ accepted: true });
    return true;
  };
  const composer = await mountComposer(t, {
    scope: 'steer-hidden',
    sessionId: 's1',
    draft: 'while hidden',
    submit: (content, options) => phone.api.submitToSession('s1', content, options),
  });
  await composer.press(() => reply !== undefined);
  assert.deepEqual(
    phone.pending.map((over) => over.aborted),
    [false],
    'the link is told of the send while it is out'
  );
  phone.hide();
  await advance(t, 130_000);
  assert.deepEqual(composer.errors, [], 'nothing failed while the page was hidden');
  reply();
  await finish(t, composer);
  assert.deepEqual(
    phone.pending.map((over) => over.aborted),
    [true],
    'and that it is over'
  );
  assert.equal(phone.core.of('turn/start').length, 1, 'one message');
  assert.deepEqual(composer.errors, []);
  assert.equal(composer.draft, '');
  assert.deepEqual(takeRejectedComposerSubmissionRecoveries('steer-hidden'), []);
});

test('a core that stays silent on a live link still fails the steer once its budget is spent', async (t) => {
  const phone = await phoneRig(t);
  phone.core.script = (request) => request.method === 'turn/start';
  const composer = await mountComposer(t, {
    scope: 'steer-silent',
    sessionId: 's1',
    draft: 'into the void',
    submit: (content, options) => phone.api.submitToSession('s1', content, options),
  });
  await composer.press(() => phone.core.of('turn/start').length === 1);
  await advance(t, 110_000);
  assert.deepEqual(composer.errors, [], 'still inside the budget');
  await advance(t, 15_000);
  await finish(t, composer);
  assert.deepEqual(composer.errors, [TIMED_OUT]);
  assert.deepEqual(
    takeRejectedComposerSubmissionRecoveries('steer-silent').map((recovery) => recovery.text),
    ['into the void'],
    'the message is kept for retry'
  );
});

test('a send whose pairing is replaced while its reply is lost fails at once and is not sent again', async (t) => {
  const phone = await phoneRig(t);
  phone.core.script = (request, { conn }) => {
    if (request.method !== 'turn/start') return false;
    phone.core.ran.set(request.params.opId, { accepted: true });
    phone.core.lose(conn);
    return true;
  };
  const composer = await mountComposer(t, {
    scope: 'steer-repaired',
    sessionId: 's1',
    draft: 'to the old PC',
    submit: (content, options) => phone.api.submitToSession('s1', content, options),
  });
  await composer.press(() => phone.core.of('turn/start').length === 1);
  const [first] = phone.pcs;
  const second = await phone.repair();
  await finish(t, composer);
  assert.deepEqual(composer.errors, [INTERRUPTED]);
  assert.equal(first.core.of('turn/start').length, 1);
  assert.equal(second.core.of('turn/start').length, 0);
  assert.deepEqual(
    takeRejectedComposerSubmissionRecoveries('steer-repaired').map((recovery) => recovery.text),
    ['to the old PC']
  );
});

test('a send made in front of an unreachable PC fails at its budget as v1.5.0 did, and never goes out later', async (t) => {
  let unreachable = true;
  const phone = await phoneRig(t, {
    synced: () => (unreachable ? Promise.reject(remoteConnectionInterruptedError()) : Promise.resolve()),
  });
  phone.core.lose();
  const composer = await mountComposer(t, {
    scope: 'steer-offline',
    sessionId: 's1',
    draft: 'nobody home',
    submit: (content, options) => phone.api.submitToSession('s1', content, options),
  });
  await composer.press(() => phone.attempts('submitToSession') === 1);
  await advance(t, 110_000);
  assert.deepEqual(composer.errors, [], 'still inside the budget');
  await advance(t, 15_000);
  await finish(t, composer);
  assert.deepEqual(composer.errors, [TIMED_OUT], 'the page was in front: the time counted');
  assert.deepEqual(
    takeRejectedComposerSubmissionRecoveries('steer-offline').map((recovery) => recovery.text),
    ['nobody home'],
    'the text is kept for retry'
  );
  unreachable = false;
  phone.core.reconnect();
  await advance(t, 5_000);
  assert.equal(phone.attempts('submitToSession'), 1, 'no attempt while the link was down');
  assert.equal(phone.core.of('turn/start').length, 0, 'nothing went out once it was back');
  assert.equal(phone.followers(), 0, 'nothing of the send still waits for the link');
});

/** The core holds the answer to a rename, which holds the connection's write lane; `release` answers it. */
async function holdWriteLane(phone, core = phone.core) {
  const lane = {};
  core.script = (request, { answer }) => {
    if (request.method !== 'thread/name/set') return false;
    lane.release = () => answer({});
    return true;
  };
  phone.api.renameSession('s0', 'busy').catch(() => undefined);
  await until('the rename holds the write lane', () => lane.release !== undefined);
  return lane;
}

test('a send queued behind a busy write lane whose budget runs out meanwhile is never sent once the lane frees', async (t) => {
  const phone = await phoneRig(t);
  const lane = await holdWriteLane(phone);
  const composer = await mountComposer(t, {
    scope: 'steer-queued',
    sessionId: 's1',
    draft: 'behind the rename',
    submit: (content, options) => phone.api.submitToSession('s1', content, options),
  });
  await composer.press(() => phone.attempts('submitToSession') === 1);
  await advance(t, 125_000);
  await finish(t, composer);
  assert.deepEqual(composer.errors, [TIMED_OUT]);
  assert.ok(phone.attempts('submitToSession') > 1, 'its retries queued behind the rename too');
  lane.release();
  await advance(t, 5_000);
  assert.equal(phone.core.of('turn/start').length, 0, 'the PC never received it');
});

test('a send queued behind a busy write lane when the pairing is replaced reaches neither PC once the lane frees', async (t) => {
  const phone = await phoneRig(t);
  const [first] = phone.pcs;
  const lane = await holdWriteLane(phone, first.core);
  const composer = await mountComposer(t, {
    scope: 'steer-queued-repaired',
    sessionId: 's1',
    draft: 'behind the rename',
    submit: (content, options) => phone.api.submitToSession('s1', content, options),
  });
  await composer.press(() => phone.attempts('submitToSession') === 1);
  const second = await phone.repair();
  await finish(t, composer);
  assert.deepEqual(composer.errors, [INTERRUPTED]);
  lane.release();
  await advance(t, 5_000);
  assert.equal(first.core.of('turn/start').length, 0, 'not the PC it was made for, once it was given up on');
  assert.equal(second.core.of('turn/start').length, 0, 'not the PC that replaced it');
});

test('a steer whose read before it is held past its budget never writes the steer once the read is answered', async (t) => {
  const phone = await phoneRig(t);
  // The phone follows the thread, so a steer first reads the thread's latest rows (remote-chat-host.ts `staleView`).
  await phone.api.prefetchSession('s1');
  await advance(t, 1_000);
  assert.ok(sessionStateOf(phone.pcs[0].client, 's1')?.items, 'the thread is followed');
  let answerRead;
  phone.core.script = (request, { answer }) => {
    if (request.method !== 'thread/items/list') return false;
    answerRead ??= () => answer({ data: [] });
    return true;
  };
  const composer = await mountComposer(t, {
    scope: 'steer-preflight',
    sessionId: 's1',
    draft: 'after the read',
    submit: (content, options) => phone.api.submitToSession('s1', content, options),
  });
  await composer.press(() => answerRead !== undefined);
  await advance(t, 125_000);
  await finish(t, composer);
  assert.deepEqual(composer.errors, [TIMED_OUT]);
  answerRead();
  await advance(t, 5_000);
  assert.equal(phone.core.of('turn/start').length, 0, 'the PC never received it');
});

test('a steer the core fenced, whose op/status answers after its budget ran out, is not issued again', async (t) => {
  const phone = await phoneRig(t);
  let answerStatus;
  phone.core.script = (request, { conn, answer }) => {
    if (request.method === 'turn/start') {
      // The first steer is lost with the link before the core runs it; the core answers nothing else of it.
      if (phone.core.of('turn/start').length === 1) phone.core.lose(conn);
      return true;
    }
    if (request.method !== 'op/status') return false;
    answerStatus = () => answer({ ops: request.params.opIds.map((opId) => ({ opId, state: 'notApplied' })) });
    return true;
  };
  const composer = await mountComposer(t, {
    scope: 'steer-fenced',
    sessionId: 's1',
    draft: 'fenced',
    submit: (content, options) => phone.api.submitToSession('s1', content, options),
  });
  await composer.press(() => phone.core.of('turn/start').length === 1);
  phone.core.reconnect();
  await until('the client asks what became of the steer', () => answerStatus !== undefined);
  await advance(t, 125_000);
  await finish(t, composer);
  assert.deepEqual(composer.errors, [TIMED_OUT]);
  answerStatus();
  await advance(t, 5_000);
  assert.equal(phone.core.of('turn/start').length, 1, 'no new steer once its send had ended');
});

/** The document reads as hidden; returns the visibility listeners the page holds. */
function hiddenDocument(t) {
  const watching = new Set();
  const { addEventListener, removeEventListener } = document;
  document.addEventListener = (type, listener, options) => {
    if (type === 'visibilitychange') watching.add(listener);
    addEventListener.call(document, type, listener, options);
  };
  document.removeEventListener = (type, listener, options) => {
    if (type === 'visibilitychange') watching.delete(listener);
    removeEventListener.call(document, type, listener, options);
  };
  Object.defineProperty(document, 'visibilityState', { configurable: true, get: () => 'hidden' });
  t.after(() => {
    delete document.addEventListener;
    delete document.removeEventListener;
    delete document.visibilityState;
  });
  return watching;
}

test('a new task waiting for the page to be shown again lets go of the page once its send has ended', async (t) => {
  const phone = await phoneRig(t, { synced: () => Promise.reject(remoteConnectionInterruptedError()) });
  const watching = hiddenDocument(t);
  phone.hide();
  const sending = phone.api.submitNewTask('start while hidden', { id: 'hidden-task' }, {});
  const failed = assert.rejects(sending, { code: 'MIXDOG_REMOTE_CONNECTION_INTERRUPTED' });
  await until('the new task waits for the page', () => watching.size === 1);
  await phone.repair();
  await failed;
  assert.equal(watching.size, 0, 'the wait for the page was let go');
  assert.equal(phone.followers(), 0, 'nothing of the send still follows the link');
  assert.equal(phone.attempts('submitNewTask'), 1);
});

test('a hidden new task whose attempt fails only after its send has ended waits for nothing', async (t) => {
  const gate = Promise.withResolvers();
  const phone = await phoneRig(t, { synced: () => gate.promise });
  const watching = hiddenDocument(t);
  phone.hide();
  const sending = phone.api.submitNewTask('start while hidden', { id: 'late-task' }, {});
  const failed = assert.rejects(sending, { code: 'MIXDOG_REMOTE_CONNECTION_INTERRUPTED' });
  await settle();
  await phone.repair();
  await failed;
  gate.reject(remoteConnectionInterruptedError());
  await settle();
  assert.equal(watching.size, 0, 'no wait for the page');
  assert.equal(phone.followers(), 0, 'nothing of the send follows the link');
  assert.equal(phone.attempts('submitNewTask'), 1);
});

test('a send interrupted while the page is suspended and its reconnects fail is tried again only once its link is live', async (t) => {
  // The view sync the send waits for: held while the send is at the router's gate, then failing as interrupted for as long as
  // the phone cannot reconnect (phone-boot.ts `synced` while the page is suspended).
  let held = Promise.withResolvers();
  let unreachable = false;
  const phone = await phoneRig(t, {
    synced: () => (unreachable ? Promise.reject(remoteConnectionInterruptedError()) : held.promise),
  });
  const sending = phone.api.submitToSession('s1', 'while away', { id: 'away-1' });
  let settled = false;
  void sending.then(() => (settled = true));
  assert.equal(phone.attempts('submitToSession'), 1, 'the send');
  phone.away();
  phone.core.lose();
  unreachable = true;
  held.reject(remoteConnectionInterruptedError());
  await advance(t, 600_000);
  assert.equal(phone.attempts('submitToSession'), 1, 'no attempt while nothing could be received');
  assert.equal(settled, false, 'the send is still owed');
  unreachable = false;
  held = { promise: Promise.resolve() };
  phone.front();
  phone.core.reconnect();
  await finish(t, { sending });
  assert.equal(await sending, true);
  assert.equal(phone.attempts('submitToSession'), 2, 'one attempt once the link is live');
  assert.equal(phone.core.of('turn/start').length, 1, 'one message');
});

test('a Stop of a steer whose lost reply was settled on return puts the prompt back once, by its hand-back', async (t) => {
  const phone = await phoneRig(t);
  phone.core.script = (request, { conn, answer }) => {
    if (request.method === 'turn/start') {
      phone.core.ran.set(request.params.opId, { accepted: true });
      phone.core.lose(conn);
      return true;
    }
    if (request.method !== 'turn/interrupt') return false;
    // The core's Stop of the queued steer: its reply hands the prompt back (handle.rs `stop`).
    const { submissionId } = request.params;
    answer({
      cancelRequested: true,
      restoreText: 'stop me',
      restoreId: `restore-1-${submissionId}`,
      restoredSubmissionIds: [submissionId],
    });
    return true;
  };
  const composer = await mountComposer(t, {
    scope: 'steer-stopped',
    sessionId: 's1',
    draft: 'stop me',
    submit: (content, options) => phone.api.submitToSession('s1', content, options),
    abort: (options) => phone.api.abortSession('s1', options),
  });
  await composer.press(() => phone.core.of('turn/start').length === 1);
  phone.away();
  await advance(t, 130_000);
  phone.front();
  phone.core.reconnect();
  await finish(t, composer);
  const [steer] = phone.core.of('turn/start');
  await act(async () => composer.stop(false, steer.params.input.options.clientSubmissionId));
  assert.equal(phone.core.of('turn/interrupt').length, 1, 'the Stop reached the core');
  assert.equal(composer.draft, 'stop me', 'the hand-back put the prompt back once');
  assert.deepEqual(composer.errors, [], 'no failed send');
  assert.deepEqual(composer.notices, []);
  assert.deepEqual(takeRejectedComposerSubmissionRecoveries('steer-stopped'), [], 'no failed-send copy');
  assert.equal(phone.core.of('turn/start').length, 1);
});

/** Timers and a clock the test moves by hand. */
function handClock() {
  const hand = { at: 0, queued: new Map(), handles: 0 };
  hand.timers = {
    setTimeout: (run, ms) => {
      hand.queued.set(++hand.handles, { run, due: hand.at + ms });
      return hand.handles;
    },
    clearTimeout: (handle) => hand.queued.delete(handle),
  };
  /** Moves the clock to `at` and runs what is due, late by however far it moved. */
  hand.runAt = (at) => {
    hand.at = at;
    for (const [handle, timer] of [...hand.queued]) if (timer.due <= at && hand.queued.delete(handle)) timer.run();
  };
  return hand;
}

test('a timer of a running clock that runs late still fires: time on a page in front counts in full', () => {
  const hand = handClock();
  const clock = liveClock(
    () => true,
    () => () => undefined,
    hand.timers,
    () => hand.at
  );
  let fired = 0;
  clock.setTimeout(() => (fired += 1), 120_000);
  hand.runAt(121_100);
  assert.equal(fired, 1);
});

test('a live timer keeps what is left of it across each pause and is never started again', () => {
  const hand = handClock();
  let live = true;
  const listeners = new Set();
  const onChange = (listener) => {
    listeners.add(listener);
    return () => listeners.delete(listener);
  };
  const flap = (next) => {
    live = next;
    for (const listener of listeners) listener();
  };
  const clock = liveClock(
    () => live,
    onChange,
    hand.timers,
    () => hand.at
  );
  let fired = 0;
  clock.setTimeout(() => (fired += 1), 120_000);
  for (let flaps = 0; flaps < 3; flaps += 1) {
    hand.runAt(hand.at + 39_000);
    flap(false);
    hand.runAt(hand.at + 500_000);
    flap(true);
  }
  assert.equal(fired, 0, '117 s live');
  hand.runAt(hand.at + 2_999);
  assert.equal(fired, 0);
  hand.runAt(hand.at + 1);
  assert.equal(fired, 1, 'fired at 120 s of live time');
});
