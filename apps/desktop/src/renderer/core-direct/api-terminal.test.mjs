// createTerminalApi against a fake connection: every member sends the request main sent for the same IPC call (the former main ipc-terminal.ts and
// connections/terminal-host.ts over the shared routes), answers what main answered, and the feeds, sections and flow control
// behave as the terminal host did.
import assert from 'node:assert/strict';
import test from 'node:test';

import { createTerminalApi } from './api-terminal.ts';

const b64 = (text) => Buffer.from(text).toString('base64');

function setup({ answers = {}, sections = {}, deferredDetachTimeoutMs, client } = {}) {
  const calls = [];
  const notes = [];
  const eventListeners = new Set();
  const storeListeners = new Set();
  const replaced = new Set();
  const rig = { epoch: 'core-1' };
  const connection = {
    onEvent: (l) => {
      eventListeners.add(l);
      return () => eventListeners.delete(l);
    },
    onReplaced: (l) => {
      replaced.add(l);
      return () => replaced.delete(l);
    },
    onStoreChange: (l) => {
      storeListeners.add(l);
      return () => storeListeners.delete(l);
    },
    notify: (method, params) => notes.push({ method, params }),
    whenSynced: async () => undefined,
    whenAppSnapshot: async () => ({
      status: 'ready',
      entries: Object.entries(sections).map(([section, value]) => ({ section, key: null, revision: 1, value })),
    }),
    protocolClient: () => ({
      server: rig.server,
      store: {
        section: (name) => (name in sections ? { value: sections[name] } : undefined),
        appFeed: () => ({ id: 'app', epoch: rig.epoch, seq: 1 }),
      },
    }),
    ...(client ? { client } : {}),
  };
  const ctx = {
    connection,
    call: async (method, params) => {
      calls.push({ method, params });
      const answer = answers[method];
      if (typeof answer === 'function') return answer(params);
      return method in answers ? answer : {};
    },
  };
  const api = createTerminalApi(ctx, deferredDetachTimeoutMs === undefined ? undefined : { deferredDetachTimeoutMs });
  return Object.assign(rig, {
    api,
    connection,
    calls,
    notes,
    sections,
    emit: (event) =>
      eventListeners.forEach((l) => {
        l(event);
      }),
    store: (change) =>
      storeListeners.forEach((l) => {
        l(change);
      }),
    replace: () =>
      replaced.forEach((l) => {
        l();
      }),
  });
}
const delta = (tab, text, seq = 1) => ({
  type: 'notification',
  notification: {
    method: 'process/outputDelta',
    params: { processHandle: tab, bytesB64: b64(text) },
    feed: { id: `process:${tab}`, epoch: 'e1', seq },
  },
});
const wait = (ms) => new Promise((resolve) => setTimeout(resolve, ms));

test('the requests equal the ones main sent for the same IPC calls', async () => {
  const { api, calls, notes } = setup({
    answers: {
      'terminal/ensure': { id: 't1', replay: 'r', sizeOwner: null },
      'terminal/attach': { id: 't1', replay: 'r', subscription: { mode: 'snapshot', epoch: 'e1', startSeq: 1 } },
    },
  });
  await api.termEnsure('t1', '/r', 'bash');
  await api.termEnsure('', '', '');
  await api.termAttach('t2');
  await api.termProfiles();
  api.termFocus('t1', true);
  api.termFocus('', true);
  await api.termDispose('t1');
  api.termWrite('t1', 'ls\r');
  api.termWrite(undefined, undefined);
  api.termResize('t1', 80, 24);
  assert.deepEqual(
    calls.map((c) => [c.method, c.params]),
    [
      ['terminal/ensure', { tabId: 't1', options: { cwd: '/r', profile: 'bash' } }],
      ['terminal/attach', { tabId: 't1' }],
      ['terminal/ensure', { options: {} }],
      ['terminal/attach', { tabId: 't2' }],
      ['terminal/profiles', {}],
      ['terminal/focus', { tabId: 't1', focused: true }],
      ['feed/unsubscribe', { feedId: 'process:t1' }],
      ['terminal/dispose', { tabId: 't1' }],
    ]
  );
  assert.deepEqual(notes, [
    { method: 'terminal/input', params: { tabId: 't1', data: 'ls\r' } },
    { method: 'terminal/input', params: { tabId: '', data: '' } },
    { method: 'terminal/resize', params: { tabId: 't1', cols: 80, rows: 24 } },
  ]);
});

test('output of an attached tab reaches the page coalesced, other feeds and disposed tabs do not', async () => {
  const rig = setup({
    answers: {
      'terminal/attach': { id: 't1', replay: '', subscription: { mode: 'snapshot', epoch: 'e1', startSeq: 1 } },
    },
  });
  const seen = [];
  rig.api.subscribeTermData((event) => seen.push(event));
  await rig.api.termAttach('t1');
  rig.emit(delta('t1', 'one', 1));
  rig.emit(delta('t2', 'other', 1));
  rig.emit({
    type: 'notification',
    notification: {
      method: 'process/outputDelta',
      params: { processHandle: 't1', bytesB64: b64('relay') },
      feed: { id: 'process:relay', epoch: 'e', seq: 1 },
    },
  });
  await wait(30);
  assert.deepEqual(seen, [{ id: 't1', data: 'one' }]);
  await rig.api.termDispose('t1');
  rig.emit(delta('t1', 'late', 2));
  await wait(30);
  assert.equal(seen.length, 1);
});

/** A terminal as the core names it: its incarnation within the run `core`. */
const T = (incarnation, core = 'run-1') => ({ core, incarnation });
const named = (event, terminal) => ({
  ...event,
  notification: { ...event.notification, params: { ...event.notification.params, terminal } },
});

test('an ensure that names a later terminal of an attached tab attaches it again, and the earlier one never reaches its pane', async () => {
  const replies = [
    { id: 't1', replay: 'one', terminal: T(1), subscription: { mode: 'snapshot', epoch: 'e1', startSeq: 1 } },
    { id: 't1', replay: 'two', terminal: T(2), subscription: { mode: 'snapshot', epoch: 'e2', startSeq: 1 } },
  ];
  const rig = setup({
    answers: {
      'terminal/attach': () => replies.shift(),
      'terminal/ensure': { id: 't1', replay: 'two', terminal: T(2) },
    },
  });
  const seen = [];
  rig.api.subscribeTermData((event) => seen.push(event));
  await rig.api.termAttach('t1');
  rig.emit(named(delta('t1', 'one-live', 2), T(1)));
  await wait(15);
  // The shell exited and was respawned; its exit has not reached this window when the pane's ensure answers the next terminal.
  assert.deepEqual(await rig.api.termEnsure('t1', null, null), { id: 't1', replay: 'two', terminal: T(2) });
  assert.equal(rig.calls.filter((c) => c.method === 'terminal/attach').length, 2, 'the next terminal is attached');
  rig.emit(named(delta('t1', 'one-late', 3), T(1)));
  rig.emit({
    type: 'notification',
    notification: {
      method: 'process/exited',
      params: { processHandle: 't1', code: 0, terminal: T(1) },
      feed: { id: 'process:t1', epoch: 'e1', seq: 4 },
    },
  });
  const live = delta('t1', 'two-live', 2);
  rig.emit(
    named({ ...live, notification: { ...live.notification, feed: { id: 'process:t1', epoch: 'e2', seq: 2 } } }, T(2))
  );
  await wait(30);
  assert.equal(seen.map((event) => event.data).join(''), 'one-livetwo-live');
  rig.calls.length = 0;
  rig.replace();
  await wait(10);
  assert.deepEqual(
    rig.calls.map((c) => [c.method, c.params]),
    [['terminal/attach', { tabId: 't1', resumeFrom: { epoch: 'e2', seq: 2 } }]],
    "the earlier terminal's exit did not end the tab's reading"
  );
});

test('flow control: 256 KiB unacknowledged pauses the core, under 32 KiB resumes it', async () => {
  const rig = setup({
    answers: {
      'terminal/attach': { id: 't1', replay: '', subscription: { mode: 'snapshot', epoch: 'e1', startSeq: 1 } },
    },
  });
  const seen = [];
  rig.api.subscribeTermData((event) => seen.push(event));
  await rig.api.termAttach('t1');
  rig.emit(delta('t1', 'a'.repeat(300 * 1024), 1));
  await wait(30);
  const flow = () =>
    rig.calls
      .filter((c) => c.method === 'terminal/pause' || c.method === 'terminal/resume')
      .map((c) => [c.method, c.params]);
  assert.deepEqual(flow(), [['terminal/pause', { tabId: 't1' }]]);
  assert.equal(
    seen.reduce((sum, e) => sum + e.data.length, 0),
    256 * 1024
  );
  rig.api.termAcknowledge('t1', 256 * 1024);
  await wait(30);
  // The 44 KiB still unacknowledged is above the low mark.
  assert.equal(
    seen.reduce((sum, e) => sum + e.data.length, 0),
    300 * 1024
  );
  assert.equal(flow().length, 1);
  rig.api.termAcknowledge('t1', 44 * 1024);
  assert.deepEqual(flow(), [
    ['terminal/pause', { tabId: 't1' }],
    ['terminal/resume', { tabId: 't1' }],
  ]);
});

test('a new link attaches the tab again from its position and asks for the pause again; its replay is no redraw', async () => {
  const replies = [
    { id: 't1', replay: 'first', subscription: { mode: 'snapshot', epoch: 'e1', startSeq: 5 } },
    { id: 't1', replay: 'more', subscription: { mode: 'replay', epoch: 'e1', startSeq: 8 } },
  ];
  const rig = setup({ answers: { 'terminal/attach': () => replies.shift() } });
  const seen = [];
  rig.api.subscribeTermData((event) => seen.push(event));
  await rig.api.termAttach('t1');
  rig.emit(delta('t1', 'x'.repeat(300 * 1024), 7));
  await wait(30);
  rig.calls.length = 0;
  const before = seen.length;
  rig.replace();
  await wait(30);
  assert.deepEqual(
    rig.calls.map((c) => [c.method, c.params]),
    [
      ['terminal/attach', { tabId: 't1', resumeFrom: { epoch: 'e1', seq: 7 } }],
      ['terminal/pause', { tabId: 't1' }],
    ]
  );
  assert.equal(seen.length, before);
});

test('a new core whose list is empty takes no tab away; the same core’s does, also across a reconnect', async () => {
  const { getSessionTerminalTabs, openSessionTerminalTab } = await import('../session-terminal-tabs.ts');
  const rig = setup({ sections: {} });
  const list = (...ids) => {
    rig.sections.terminalTabs = ids.map((id) => ({ id: `session-terminal:kept${id}` }));
    rig.store({ type: 'appSnapshot' });
  };
  const shown = () => getSessionTerminalTabs('kept').tabs.map((tab) => tab.n);
  list('', ':2');
  const made = openSessionTerminalTab('kept').n;
  rig.emit({ type: 'status', status: { state: 'reconnecting', attempt: 0 } });
  rig.epoch = 'core-2';
  rig.emit({ type: 'status', status: { state: 'ready' } });
  list();
  assert.deepEqual(shown(), [1, 2, made]);
  list('', ':2');
  rig.emit({ type: 'status', status: { state: 'reconnecting', attempt: 0 } });
  rig.emit({ type: 'status', status: { state: 'ready' } });
  list('');
  assert.deepEqual(shown(), [1, made]);
});

test('termDetach while a reopened termEnsure is in flight does not disconnect the reopened feed', async () => {
  let ensureCount = 0;
  let resolveSecondEnsure;
  let rejectThirdEnsure;
  const rig = setup({
    answers: {
      'terminal/ensure': () => {
        ensureCount += 1;
        if (ensureCount === 1) return { id: 't1', replay: 'first', terminal: T(1) };
        if (ensureCount === 2) {
          return new Promise((resolve) => {
            resolveSecondEnsure = () => resolve({ id: 't1', replay: 'second', terminal: T(1) });
          });
        }
        return new Promise((_, reject) => {
          rejectThirdEnsure = () => reject(new Error('ensure failed'));
        });
      },
      'terminal/attach': {
        id: 't1',
        replay: 'first',
        terminal: T(1),
        subscription: { mode: 'snapshot', epoch: 'e1', startSeq: 1 },
      },
    },
  });
  const seen = [];
  rig.api.subscribeTermData((event) => seen.push(event));

  // Mount 1 finishes ensure/attach; Mount 2 begins a new termEnsure for the same tab.
  await rig.api.termEnsure('t1', null, null);
  const second = rig.api.termEnsure('t1', null, null);
  await wait(0);

  // Stale Mount 1 detaches while Mount 2's termEnsure is still in flight: feed must stay subscribed.
  rig.api.termDetach('t1');
  assert.equal(
    rig.calls.filter((c) => c.method === 'feed/unsubscribe').length,
    0,
    'detach defers while a reopened ensure is in flight'
  );

  resolveSecondEnsure();
  await second;
  rig.emit(named(delta('t1', 'still-streaming', 2), T(1)));
  await wait(30);
  assert.deepEqual(seen, [{ id: 't1', data: 'still-streaming' }]);

  // If a subsequent in-flight ensure rejects after a deferred detach, the feed still unsubscribes cleanly.
  const failing = rig.api.termEnsure('t1', null, null);
  await wait(0);
  rig.api.termDetach('t1');
  assert.equal(rig.calls.filter((c) => c.method === 'feed/unsubscribe').length, 0);
  rejectThirdEnsure();
  await assert.rejects(failing, /ensure failed/);
  assert.equal(
    rig.calls.filter((c) => c.method === 'feed/unsubscribe').length,
    1,
    'deferred detach runs when the in-flight ensure fails'
  );
});

test('a rejected refresh termAttach flushes buffered live deltas without dropping seq 1 or corrupting resumeFrom', async () => {
  let attachCalls = 0;
  let rejectRefresh;
  const rig = setup({
    answers: {
      'terminal/attach': () => {
        attachCalls += 1;
        if (attachCalls === 1) {
          return {
            id: 't1',
            replay: 'initial',
            terminal: T(1),
            subscription: { mode: 'snapshot', epoch: 'e1', startSeq: 1 },
          };
        }
        if (attachCalls === 2) {
          return new Promise((_resolve, reject) => {
            rejectRefresh = () => reject(new Error('refresh rpc failed'));
          });
        }
        return {
          id: 't1',
          replay: '',
          terminal: T(1),
          subscription: { mode: 'replay', epoch: 'e1', startSeq: 3 },
        };
      },
    },
  });
  const seen = [];
  rig.api.subscribeTermData((event) => seen.push(event));

  // Initial attach succeeds on e1 starting at seq 1.
  await rig.api.termAttach('t1');

  // Refresh attach starts on the same live link; live delta seq 1 arrives while refresh is in flight.
  const refresh = rig.api.termAttach('t1');
  await wait(0);
  rig.emit(named(delta('t1', 'seq1-live', 1), T(1)));

  // Refresh rejects: seq 1 must be delivered in order to the still-live subscription, never skipped.
  rejectRefresh();
  await assert.rejects(refresh, /refresh rpc failed/);
  rig.emit(named(delta('t1', 'seq2-live', 2), T(1)));
  await wait(30);
  assert.equal(seen.map((e) => e.data).join(''), 'seq1-liveseq2-live');

  // Reconnect resumes from seq 2, confirming resumeFrom stayed accurate.
  rig.calls.length = 0;
  rig.replace();
  await wait(10);
  assert.deepEqual(
    rig.calls.map((c) => [c.method, c.params]),
    [['terminal/attach', { tabId: 't1', resumeFrom: { epoch: 'e1', seq: 2 } }]]
  );
});

test('a failed first attach inside termEnsure stays wanted and recovers on link replacement', async () => {
  let attachCalls = 0;
  const rig = setup({
    answers: {
      'terminal/ensure': { id: 't1', replay: 'fallback-screen', terminal: T(1) },
      'terminal/attach': () => {
        attachCalls += 1;
        if (attachCalls === 1) throw new Error('link lost');
        return {
          id: 't1',
          replay: 'recovered-screen',
          terminal: T(1),
          subscription: { mode: 'snapshot', epoch: 'e2', startSeq: 1 },
        };
      },
    },
  });
  const seen = [];
  rig.api.subscribeTermData((event) => seen.push(event));

  // First attach hits a link drop; termEnsure answers the fallback session without losing reconnect recovery.
  assert.deepEqual(await rig.api.termEnsure('t1', null, null), {
    id: 't1',
    replay: 'fallback-screen',
    terminal: T(1),
  });
  assert.equal(attachCalls, 1);

  // Link replacement triggers a fresh terminal/attach for the wanted tab and redraws the recovered screen.
  rig.calls.length = 0;
  rig.replace();
  await wait(30);
  assert.deepEqual(
    rig.calls.map((c) => [c.method, c.params]),
    [['terminal/attach', { tabId: 't1' }]]
  );
  assert.deepEqual(seen, [{ id: 't1', data: 'recovered-screen', reset: true }]);

  // Live output on the recovered link streams normally.
  rig.emit(
    named(
      {
        ...delta('t1', 'after-recovery', 2),
        notification: {
          ...delta('t1', 'after-recovery', 2).notification,
          feed: { id: 'process:t1', epoch: 'e2', seq: 2 },
        },
      },
      T(1)
    )
  );
  await wait(30);
  assert.deepEqual(seen.at(-1), { id: 't1', data: 'after-recovery' });
});

test('a rejected relink clears current-link attached state so an overlapping termEnsure retries and honors deferred detach', async () => {
  let attachCalls = 0;
  let rejectRelink;
  let rejectEnsureAttach;
  let resolveOverlappingEnsure;
  const rig = setup({
    answers: {
      'terminal/ensure': () =>
        new Promise((resolve) => {
          resolveOverlappingEnsure = () => resolve({ id: 't1', replay: 'e2', terminal: T(1) });
        }),
      'terminal/attach': () => {
        attachCalls += 1;
        if (attachCalls === 1) {
          return {
            id: 't1',
            replay: 'link1',
            terminal: T(1),
            subscription: { mode: 'snapshot', epoch: 'e1', startSeq: 1 },
          };
        }
        if (attachCalls === 2) {
          return new Promise((_resolve, reject) => {
            rejectRelink = () => reject(new Error('relink failed'));
          });
        }
        return new Promise((_resolve, reject) => {
          rejectEnsureAttach = () => reject(new Error('retry attach failed'));
        });
      },
    },
  });

  // Tab is attached on Link 1.
  await rig.api.termAttach('t1');
  assert.equal(attachCalls, 1);

  // Link 1 is replaced -> current-link attached state clears immediately and relink attach #2 starts.
  rig.replace();
  await wait(0);
  assert.equal(attachCalls, 2);

  // Overlapping termEnsure starts while relink is failing, and termDetach arrives (deferred).
  const overlapping = rig.api.termEnsure('t1', null, null);
  await wait(0);
  rig.api.termDetach('t1');

  // Relink attach #2 rejects, then overlapping termEnsure resolves terminal/ensure.
  rejectRelink();
  await wait(0);
  resolveOverlappingEnsure();
  await wait(0);

  // Because Link 1's stale attached entry was cleared, termEnsure MUST NOT treat t1 as attached and must send attach #3.
  assert.equal(attachCalls, 3, 'overlapping ensure must not mistake previous-link state for an active attachment');

  // When attach #3 also rejects, the deferred detach executes and removes t1 from wanted.
  rejectEnsureAttach();
  assert.deepEqual(await overlapping, { id: 't1', replay: 'e2', terminal: T(1) });
  assert.equal(
    rig.calls.filter((c) => c.method === 'feed/unsubscribe').length,
    1,
    'deferred detach must run instead of being cleared by stale previous-link state'
  );
  rig.calls.length = 0;
  rig.replace();
  await wait(10);
  assert.deepEqual(rig.calls, []);
});

test('reconnect buffers post-snapshot frames and early exits for a replacement PTY incarnation arriving before relink reply', async () => {
  for (const withEarlyExit of [false, true]) {
    let attachCalls = 0;
    let resolveRelink;
    const rig = setup({
      answers: {
        'terminal/attach': () => {
          attachCalls += 1;
          if (attachCalls === 1) {
            return {
              id: 't1',
              replay: 'old-screen',
              terminal: T(1),
              subscription: { mode: 'snapshot', epoch: 'e1', startSeq: 1 },
            };
          }
          return new Promise((resolve) => {
            resolveRelink = () =>
              resolve({
                id: 't1',
                replay: 'new-screen|',
                terminal: T(2),
                subscription: { mode: 'snapshot', epoch: 'e2', startSeq: 1 },
              });
          });
        },
      },
    });
    const seen = [];
    rig.api.subscribeTermData((event) => seen.push(event));

    // Initial attach on incarnation T(1).
    await rig.api.termAttach('t1');

    // Link replaces -> relink sends terminal/attach with prior incarnation T(1).
    rig.replace();
    await wait(0);
    assert.equal(attachCalls, 2);

    // Before relink reply settles, old T(1) emits a late exit and replacement T(2) emits a post-snapshot frame (and optional early exit).
    rig.emit({
      type: 'notification',
      notification: {
        method: 'process/exited',
        params: { processHandle: 't1', code: 0, terminal: T(1) },
        feed: { id: 'process:t1', epoch: 'e1', seq: 2 },
      },
    });
    rig.emit(
      named(
        {
          ...delta('t1', 'replacement-first-frame', 1),
          notification: {
            ...delta('t1', 'replacement-first-frame', 1).notification,
            feed: { id: 'process:t1', epoch: 'e2', seq: 1 },
          },
        },
        T(2)
      )
    );
    if (withEarlyExit) {
      rig.emit({
        type: 'notification',
        notification: {
          method: 'process/exited',
          params: { processHandle: 't1', code: 0, terminal: T(2) },
          feed: { id: 'process:t1', epoch: 'e2', seq: 2 },
        },
      });
    }

    // Relink reply settles with replacement incarnation T(2).
    resolveRelink();
    await wait(30);

    assert.deepEqual(
      seen,
      [
        { id: 't1', data: 'new-screen|', reset: true },
        { id: 't1', data: 'replacement-first-frame' },
      ],
      `replacement PTY first frame must be delivered (withEarlyExit=${withEarlyExit})`
    );

    // If T(2) already exited early, the tab is no longer attached/wanted; otherwise it remains attached and resumes from e2 seq 1.
    assert.equal(rig.api.isTerminalAttached('t1'), !withEarlyExit);
    rig.calls.length = 0;
    rig.replace();
    await wait(10);
    if (withEarlyExit) {
      assert.deepEqual(rig.calls, [], 'early exit of replacement incarnation clears wanted state');
    } else {
      assert.deepEqual(
        rig.calls.map((c) => [c.method, c.params]),
        [['terminal/attach', { tabId: 't1', resumeFrom: { epoch: 'e2', seq: 1 } }]]
      );
    }
  }
});

test('surviving termEnsure keeps reconnect recovery when a shared aborting termAttach rejects on link loss', async () => {
  let attachCalls = 0;
  let rejectFirstAttach;
  let resolveFirstAttachStarted;
  const firstAttachStarted = new Promise((resolve) => {
    resolveFirstAttachStarted = resolve;
  });
  const rig = setup({
    answers: {
      'terminal/ensure': () => ({
        id: 't1',
        replay: 'fallback\r\n',
        terminal: T(1),
      }),
      'terminal/attach': () => {
        attachCalls += 1;
        if (attachCalls === 1) {
          resolveFirstAttachStarted();
          return new Promise((_resolve, reject) => {
            rejectFirstAttach = reject;
          });
        }
        return {
          id: 't1',
          replay: 'recovered\r\n',
          terminal: T(1),
          subscription: { mode: 'snapshot', epoch: 'e2', startSeq: 1 },
        };
      },
      'feed/unsubscribe': () => ({ ok: true }),
    },
  });

  const seen = [];
  rig.api.subscribeTermData((event) => seen.push(event));

  // Surviving consumer calls termEnsure (starts shared terminal/attach).
  const ensurePromise = rig.api.termEnsure('t1', '/tmp', null);
  await firstAttachStarted;

  // Second caller joins the same in-flight attach and aborts before link loss rejects it.
  const ac = new AbortController();
  const attachPromise = rig.api.termAttach('t1', ac.signal);
  ac.abort();
  rejectFirstAttach(new Error('link dropped'));

  await assert.rejects(attachPromise, /link dropped/);
  const session = await ensurePromise;
  assert.deepEqual(session, { id: 't1', replay: 'fallback\r\n', terminal: T(1) });

  assert.equal(
    rig.calls.filter((c) => c.method === 'feed/unsubscribe').length,
    0,
    'surviving termEnsure fallback must not unsubscribe the shared feed'
  );
  assert.equal(rig.api.isTerminalAttached('t1'), false);

  // Link replacement must still recover the surviving consumer's tab.
  rig.calls.length = 0;
  rig.replace();
  await wait(20);
  assert.equal(attachCalls, 2, 'link replacement must reattach surviving termEnsure tab');
  assert.equal(rig.api.isTerminalAttached('t1'), true);
  assert.deepEqual(
    seen,
    [{ id: 't1', data: 'recovered\r\n', reset: true }],
    'recovered relink must deliver snapshot redraw to the surviving pane'
  );

  // Subsequent live output streams cleanly on e2.
  rig.emit({
    type: 'notification',
    notification: {
      method: 'process/outputDelta',
      params: { processHandle: 't1', bytesB64: Buffer.from('live\r\n').toString('base64'), terminal: T(1) },
      feed: { id: 'process:t1', epoch: 'e2', seq: 1 },
    },
  });
  await wait(20);
  assert.deepEqual(seen, [
    { id: 't1', data: 'recovered\r\n', reset: true },
    { id: 't1', data: 'live\r\n' },
  ]);

  // Explicit detach from the surviving consumer still cleans up and stops reconnect recovery.
  rig.calls.length = 0;
  rig.api.termDetach('t1');
  await wait(10);
  assert.deepEqual(
    rig.calls.map((c) => [c.method, c.params]),
    [['feed/unsubscribe', { feedId: 'process:t1' }]]
  );
  rig.calls.length = 0;
  rig.replace();
  await wait(10);
  assert.equal(
    rig.calls.filter((c) => c.method === 'terminal/attach').length,
    0,
    'explicitly detached tab must not reattach on later reconnect'
  );
});

test('held exit of previous shell during failed replacement attach preserves reconnect recovery for replacement incarnation', async () => {
  let attachCalls = 0;
  let rejectSecondAttach;
  let resolveSecondAttachStarted;
  const secondAttachStarted = new Promise((resolve) => {
    resolveSecondAttachStarted = resolve;
  });
  const rig = setup({
    answers: {
      'terminal/ensure': () => ({
        id: 't1',
        replay: 'replacement-fallback\r\n',
        terminal: T(2),
      }),
      'terminal/attach': () => {
        attachCalls += 1;
        if (attachCalls === 1) {
          return {
            id: 't1',
            replay: 'old-shell\r\n',
            terminal: T(1),
            subscription: { mode: 'snapshot', epoch: 'e1', startSeq: 1 },
          };
        }
        if (attachCalls === 2) {
          resolveSecondAttachStarted();
          return new Promise((_resolve, reject) => {
            rejectSecondAttach = reject;
          });
        }
        return {
          id: 't1',
          replay: 'replacement-recovered\r\n',
          terminal: T(2),
          subscription: { mode: 'snapshot', epoch: 'e2', startSeq: 1 },
        };
      },
    },
  });
  const seen = [];
  rig.api.subscribeTermData((event) => seen.push(event));

  // 1. Attach incarnation 1 and advance its position.
  await rig.api.termAttach('t1');
  rig.emit(named(delta('t1', 'old-live\r\n', 1), T(1)));
  await wait(20);
  seen.length = 0;

  // 2. termEnsure spawns replacement incarnation 2 -> starts attach #2 for T(2).
  const ensurePromise = rig.api.termEnsure('t1', '/tmp', null);
  await secondAttachStarted;

  // 3. Old shell T(1)'s exit arrives while T(2)'s attach is in flight, then T(2)'s attach rejects on link loss.
  rig.emit({
    type: 'notification',
    notification: {
      method: 'process/exited',
      params: { processHandle: 't1', terminal: T(1) },
      feed: { id: 'process:t1', epoch: 'e1', seq: 2 },
    },
  });
  rejectSecondAttach(new Error('link lost'));

  const session = await ensurePromise;
  assert.deepEqual(session, { id: 't1', replay: 'replacement-fallback\r\n', terminal: T(2) });
  assert.equal(rig.api.isTerminalAttached('t1'), false);

  // 4. Next link replacement must still recover T(2) (without stale T(1) resumeFrom).
  rig.calls.length = 0;
  rig.replace();
  await wait(20);
  assert.deepEqual(
    rig.calls.map((c) => [c.method, c.params]),
    [['terminal/attach', { tabId: 't1' }]],
    'old shell exit must not clear wanted recovery for replacement incarnation'
  );
  assert.equal(rig.api.isTerminalAttached('t1'), true);
  assert.deepEqual(seen, [{ id: 't1', data: 'replacement-recovered\r\n', reset: true }]);
});
