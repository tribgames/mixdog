import assert from 'node:assert/strict';
import test from 'node:test';
import { waitUntil } from '../main/bounded-wait.mjs';
import v8 from 'node:v8';
import vm from 'node:vm';
import { createSessionLaneStore, laneUpdateIsUrgent } from './session-lane-store.ts';
import { sessionReducer, desktopSessionState } from '../../../../packages/protocol-client/src/session-state.ts';

const decorator = {
  decorate: (snapshot) => snapshot,
  clear() {},
};

test("only a creating operation's answer seeds a lane, and never over its stream or after the session is gone", () => {
  const store = createSessionLaneStore({ decorator });
  const rows = [
    { id: 'q1', role: 'user', text: 'hi' },
    { id: 'a1', role: 'assistant', text: 'hello' },
  ];
  const tail = { id: 'a2', kind: 'assistant', streaming: true, text: 'streaming\n' };
  // The stream already shows the newer value and the reply being streamed.
  store.apply({
    sessionId: 'reply',
    frameSource: 'live',
    snapshot: { sessionId: 'reply', items: rows, streamingTail: tail, orchestrationMode: 'swarm' },
  });
  const streamed = store.get('reply');
  // A late, transcript-less answer carrying an older value changes nothing.
  store.seedCreatedSession('reply', {
    sessionId: 'reply',
    items: [],
    streamingTail: null,
    orchestrationMode: 'balanced',
  });
  assert.equal(store.get('reply'), streamed);
  assert.equal(store.get('reply').streamingTail, tail);
  // A new task's or a fork's first state seeds its lane.
  store.seedCreatedSession('started', { sessionId: 'started', items: [], model: 'one' });
  assert.equal(store.get('started').model, 'one');
  // Another device deleted a session (the ordered `gone`): an answer that arrives afterwards cannot reinstall it.
  store.apply({ sessionId: 'deleted', frameSource: 'live', snapshot: { sessionId: 'deleted', items: rows } });
  store.apply({ sessionId: 'deleted', frameSource: 'live', snapshot: null, laneEnd: 'gone' });
  store.seedCreatedSession('deleted', { sessionId: 'deleted', items: [], model: 'stale' });
  assert.equal(store.get('deleted'), null);
  store.apply({ sessionId: 'never-shown', frameSource: 'live', snapshot: null, laneEnd: 'gone' });
  store.seedCreatedSession('never-shown', { sessionId: 'never-shown', items: [] });
  assert.equal(store.get('never-shown'), null, 'a session gone before its first frame is not seeded either');
});

test("a pane leaving before its state's notification does not strand that state's position", async () => {
  const store = createSessionLaneStore({ decorator });
  const rows = [{ id: 'q1', role: 'user', text: 'hi' }];
  const leave = store.subscribe('s', () => {});
  store.apply({
    sessionId: 's',
    frameSource: 'live',
    snapshot: { sessionId: 's', items: rows, title: 'A' },
    streamPosition: { epoch: 'e', seq: 39, order: 1 },
  });
  await waitUntil(() => store.streamReached('s', { epoch: 'e', seq: 39, order: 1 }), 'the first state told');
  // Accepted at 40 with its (non-urgent) notification scheduled; the last pane unsubscribes before it runs.
  const snapshot = { sessionId: 's', items: rows, title: 'B' };
  store.apply({ sessionId: 's', frameSource: 'live', snapshot, streamPosition: { epoch: 'e', seq: 40, order: 1 } });
  assert.equal(
    store.streamReached('s', { epoch: 'e', seq: 40, order: 1 }),
    false,
    'the position waits for its notification'
  );
  leave();
  // A trailing note that changes nothing hands the same state on at 41; the feed then goes quiet.
  store.apply({ sessionId: 's', frameSource: 'live', snapshot, streamPosition: { epoch: 'e', seq: 41, order: 1 } });
  await waitUntil(() => store.streamReached('s', { epoch: 'e', seq: 41, order: 1 }), 'the position reached');
  const back = store.subscribe('s', () => {});
  assert.ok(store.get('s'), 'the returning pane reads the cached state');
  assert.equal(store.streamReached('s', { epoch: 'e', seq: 41, order: 1 }), true);
  back();
});

test('a daemon eviction or transport loss keeps the cached lane', () => {
  const store = createSessionLaneStore({ decorator });
  const seen = [];
  store.subscribe('session', () => {
    seen.push(store.get('session'));
  });
  const snapshot = { sessionId: 'session', items: [{ id: 'a' }] };
  store.apply({ sessionId: 'session', snapshot, frameSource: 'live' });
  assert.equal(store.get('session'), snapshot);

  // The daemon reclaimed an idle session's memory; the transcript still exists.
  store.apply({
    sessionId: 'session',
    snapshot: null,
    frameSource: 'live',
    laneEnd: 'unloaded',
  });
  assert.equal(store.get('session'), snapshot);

  store.apply({
    sessionId: 'session',
    snapshot: null,
    frameSource: 'live',
    laneEnd: 'disconnected',
  });
  assert.equal(store.get('session'), snapshot);

  // A real teardown still empties the pane.
  store.apply({
    sessionId: 'session',
    snapshot: null,
    frameSource: 'live',
    laneEnd: 'gone',
  });
  assert.equal(store.get('session'), null);
  store.clear();
});

test('an older page that starts before the cached window replaces it as a prepend', () => {
  const rows = [
    { kind: 'turndone' },
    { kind: 'user', text: 'first question' },
    { kind: 'assistant', text: 'first answer' },
    { kind: 'turndone' },
    { kind: 'user', text: 'second question' },
    { kind: 'assistant', text: 'second answer' },
    { kind: 'turndone' },
  ];
  const cached = rows.slice(4);
  const paged = rows.slice(0);
  for (const withIds of [false, true]) {
    const withId = (items, from) =>
      withIds ? items.map((item, index) => ({ ...item, id: `h${from + index}` })) : items;
    const store = createSessionLaneStore({ decorator });
    store.apply({
      sessionId: 'session',
      snapshot: { sessionId: 'session', items: withId(cached, 4) },
      frameSource: 'live',
    });
    const page = withId(paged, 0);
    if (withIds) page[0] = { ...page[0], id: 'h6' };
    store.apply({ sessionId: 'session', snapshot: { sessionId: 'session', items: page }, frameSource: 'replay' });
    assert.deepEqual(
      store.get('session').items.map((item) => item.text ?? item.kind),
      paged.map((item) => item.text ?? item.kind),
      withIds ? 'a page row carrying the cached tail id' : 'rows matched by content'
    );
    // A genuine tail window still keeps the cached head.
    store.apply({
      sessionId: 'session',
      snapshot: {
        sessionId: 'session',
        items: [...withId(paged.slice(5), 5), ...withId([{ kind: 'user', text: 'third' }], 7)],
      },
      frameSource: 'live',
    });
    assert.deepEqual(
      store.get('session').items.map((item) => item.text ?? item.kind),
      [...paged, { text: 'third' }].map((item) => item.text ?? item.kind)
    );
    store.clear();
  }
});

test('a snapshot that replaces the fold mid-turn keeps every unchanged row and the streamed reply', () => {
  const sessionId = 'snapshot-mid-turn';
  const thread = { id: sessionId };
  const user = (id, text) => ({
    type: 'userMessage',
    id,
    content: [{ type: 'text', text }],
    meta: { status: 'completed', at: 1 },
  });
  const reply = (id, text, status = 'completed') => ({ type: 'agentMessage', id, text, meta: { status, at: 2 } });
  const call = (id, live) => ({
    type: 'toolCall',
    id,
    name: 'read',
    input: { path: `src/${id}.ts` },
    output: `body ${id}`,
    run: { callId: `call-${id}`, result: `body ${id}`, ...(live ? { live: true, startedAt: 3, completedAt: 4 } : {}) },
    meta: { status: 'completed', at: 3 },
  });
  const history = [user('u1', 'first'), reply('a1', 'one'), call('t1'), call('t2'), user('u2', 'second')];
  const turn = [reply('a2', 'Reading.'), call('t3', true), call('t4', true)];
  const streamed = 'Now the long reply.\nLine two ';
  const state = { runtime: { busy: true } };

  const store = createSessionLaneStore();
  let fold = sessionReducer.initial({ thread, items: history, state, hasOlder: true });
  const publish = () => store.apply({ sessionId, frameSource: 'live', snapshot: desktopSessionState(fold, []) });
  const apply = (method, params) => {
    fold = sessionReducer.apply(fold, { jsonrpc: '2.0', method, params: { threadId: sessionId, ...params } });
    publish();
  };
  publish();
  for (const item of turn) apply('item/completed', { item });
  apply('item/started', { item: reply('a3', '', 'inProgress') });
  apply('item/agentMessage/delta', { itemId: 'a3', delta: streamed });
  const before = store.get(sessionId);
  assert.equal(before.streamingTail.text, streamed);

  // The window grown by older rows: the core's snapshot of the same rows, the reply still in progress.
  const older = [user('u0', 'zero'), reply('a0', 'zero answer')];
  fold = sessionReducer.initial({
    thread,
    items: [...older, ...history, ...turn, reply('a3', streamed, 'inProgress')],
    state,
    hasOlder: true,
  });
  publish();
  const grown = store.get(sessionId);
  assert.deepEqual(
    grown.items.slice(0, 2).map((row) => row.id),
    ['u0', 'a0']
  );
  assert.deepEqual(grown.items.slice(2), before.items);
  grown.items.slice(2).forEach((row, index) => {
    assert.equal(row, before.items[index], `row ${row.id} kept its identity`);
  });
  // A fresh fold gives its live text a word of its own (textEpoch): the reveal tells growth from a rewrite by the text.
  const { textEpoch: grownEpoch, ...grownTail } = grown.streamingTail;
  const { textEpoch: beforeEpoch, ...beforeTail } = before.streamingTail;
  assert.deepEqual(grownTail, beforeTail, 'the streamed reply is the same live row');
  assert.equal(typeof grownEpoch, 'number');
  assert.equal(typeof beforeEpoch, 'number');

  apply('item/agentMessage/delta', { itemId: 'a3', delta: 'continues.\n' });
  const next = store.get(sessionId);
  assert.equal(next.items, grown.items, 'a delta leaves every row as it was');
  assert.equal(next.streamingTail.text, `${streamed}continues.\n`);

  // The connection closes (a slow consumer) and the thread is followed again on the next one: a fresh fold of the core's
  // tail window, the reply grown meanwhile.
  const resumed = `${streamed}continues.\nMore.\n`;
  fold = sessionReducer.initial({
    thread,
    items: [...turn, reply('a3', resumed, 'inProgress')],
    state,
    hasOlder: true,
  });
  publish();
  const reconnected = store.get(sessionId);
  assert.equal(reconnected.items, grown.items, 'the rows on screen are the rows held, the same objects');
  assert.equal(reconnected.streamingTail.text, resumed);
  store.clear();
});

test('the lane keeps the rows held when a reconnect brings a shorter window', () => {
  const sessionId = 'reader-in-tail';
  const row = (id) => ({ id, kind: 'user', text: `prompt ${id}` });
  const store = createSessionLaneStore();
  const apply = (items) => store.apply({ sessionId, frameSource: 'live', snapshot: { sessionId, items } });
  try {
    apply([row('a'), row('b'), row('c'), row('d')]);
    const held = store.get(sessionId).items;
    apply([row('c'), row('d'), row('e')]);
    assert.deepEqual(
      store.get(sessionId).items.map((item) => item.id),
      ['a', 'b', 'c', 'd', 'e']
    );
    store
      .get(sessionId)
      .items.slice(0, 4)
      .forEach((item, index) => {
        assert.equal(item, held[index]);
      });
  } finally {
    store.clear();
  }
});

test('a reply that arrives after a reconnect showed another under its id is added, not taken for the one shown', () => {
  const sessionId = 'renamed-then-real';
  const thread = { id: sessionId };
  const user = (id) => ({ type: 'userMessage', id, content: [{ type: 'text', text: id }], meta: { at: 1 } });
  const reply = (id) => ({ type: 'agentMessage', id, text: 'the same words', meta: { status: 'completed', at: 2 } });
  const store = createSessionLaneStore();
  const ids = () => store.get(sessionId).items.map((item) => item.id);
  let fold = sessionReducer.initial({ thread, items: [user('prompt'), reply('A')], state: {}, hasOlder: false });
  const publish = () => store.apply({ sessionId, frameSource: 'live', snapshot: desktopSessionState(fold, []) });
  try {
    publish();
    assert.deepEqual(ids(), ['prompt', 'A']);
    // A reconnect brings the reply as another row with the same words: it is shown under the id the pane holds.
    fold = sessionReducer.initial({ thread, items: [user('prompt'), reply('B')], state: {}, hasOlder: false });
    publish();
    assert.deepEqual(ids(), ['prompt', 'A']);
    // The next frame goes on from that list and brings the real `A` after it: two replies, each under one id.
    fold = sessionReducer.apply(fold, {
      jsonrpc: '2.0',
      method: 'item/completed',
      params: { threadId: sessionId, item: reply('A') },
    });
    publish();
    assert.deepEqual(ids(), ['prompt', 'B', 'A']);
    fold = sessionReducer.apply(fold, {
      jsonrpc: '2.0',
      method: 'item/completed',
      params: { threadId: sessionId, item: user('next') },
    });
    publish();
    assert.deepEqual(ids(), ['prompt', 'B', 'A', 'next']);
  } finally {
    store.clear();
  }
});

test('commandBusy and commandStatus transitions notify synchronously even when busy stays false', () => {
  const store = createSessionLaneStore({ decorator });
  let notifications = 0;
  const off = store.subscribe('cmd', () => {
    notifications += 1;
  });
  store.apply({
    sessionId: 'cmd',
    frameSource: 'live',
    snapshot: { sessionId: 'cmd', items: [], busy: false, commandBusy: false, commandStatus: null },
  });
  assert.equal(notifications, 1);

  store.apply({
    sessionId: 'cmd',
    frameSource: 'live',
    snapshot: {
      sessionId: 'cmd',
      items: [],
      busy: false,
      commandBusy: true,
      commandStatus: { active: true, mode: 'compacting', startedAt: 1 },
    },
  });
  assert.equal(notifications, 2, 'commandBusy start notifies synchronously');

  store.apply({
    sessionId: 'cmd',
    frameSource: 'live',
    snapshot: {
      sessionId: 'cmd',
      items: [],
      busy: false,
      commandBusy: true,
      commandStatus: { active: true, mode: 'compacting', detail: 'halfway', startedAt: 1 },
    },
  });
  assert.equal(notifications, 3, 'commandStatus change notifies synchronously');

  store.apply({
    sessionId: 'cmd',
    frameSource: 'live',
    snapshot: { sessionId: 'cmd', items: [], busy: false, commandBusy: false, commandStatus: null },
  });
  assert.equal(notifications, 4, 'commandBusy completion notifies synchronously');

  off();
  store.clear();
});

v8.setFlagsFromString('--expose-gc');
const collectGarbage = vm.runInNewContext('gc');
const settledHeap = async () => {
  for (let pass = 0; pass < 3; pass += 1) {
    await new Promise((resolve) => setImmediate(resolve));
    collectGarbage();
  }
  return process.memoryUsage().heapUsed;
};

test('live streamingTail/spinner transitions notify synchronously while tool arrivals/completions and text/token ticks batch', async () => {
  const store = createSessionLaneStore({ decorator });
  let notifications = 0;
  const off = store.subscribe('urgent-live', () => {
    notifications += 1;
  });
  const base = {
    sessionId: 'urgent-live',
    busy: true,
    items: [{ id: 'u1', kind: 'user', text: 'hi' }],
    streamingTail: null,
    spinner: { active: true, mode: 'thinking', outputTokens: 0 },
  };
  store.apply({ sessionId: 'urgent-live', frameSource: 'live', snapshot: base });
  assert.equal(notifications, 1, 'initial frame is urgent');

  // Pure spinner token tick is non-urgent (batched).
  const tickSnap = { ...base, spinner: { active: true, mode: 'thinking', outputTokens: 42 } };
  store.apply({ sessionId: 'urgent-live', frameSource: 'live', snapshot: tickSnap });
  assert.equal(notifications, 1, 'token tick batches');
  await waitUntil(() => notifications === 2, 'the batched notification');
  assert.equal(notifications, 2);

  // Spinner mode change is urgent.
  const toolModeSnap = { ...tickSnap, spinner: { active: true, mode: 'tool-use', outputTokens: 42 } };
  store.apply({ sessionId: 'urgent-live', frameSource: 'live', snapshot: toolModeSnap });
  assert.equal(notifications, 3, 'spinner mode transition notifies synchronously');

  // Calls that start and end within a frame show with it, once.
  const toolStart = { id: 'tc1', kind: 'tool', name: 'read', count: 1, completedCount: 0 };
  const toolArrivedSnap = { ...toolModeSnap, items: [...toolModeSnap.items, toolStart] };
  store.apply({ sessionId: 'urgent-live', frameSource: 'live', snapshot: toolArrivedSnap });
  const toolDone = { ...toolStart, completedCount: 1, result: 'ok' };
  const toolDoneSnap = { ...toolArrivedSnap, items: [toolArrivedSnap.items[0], toolDone] };
  store.apply({ sessionId: 'urgent-live', frameSource: 'live', snapshot: toolDoneSnap });
  assert.equal(notifications, 3, 'tool arrival and completion batch');
  await waitUntil(() => notifications === 4, 'the batched notification');
  assert.equal(notifications, 4);

  // Live streamingTail start is urgent.
  const tailStart = { ...toolDoneSnap, streamingTail: { id: 'a1', kind: 'assistant', streaming: true, text: 'He' } };
  store.apply({ sessionId: 'urgent-live', frameSource: 'live', snapshot: tailStart });
  assert.equal(notifications, 5, 'streamingTail start notifies synchronously');

  // Pure text growth on same streamingTail id stays non-urgent (batched).
  const tailGrow = { ...tailStart, streamingTail: { id: 'a1', kind: 'assistant', streaming: true, text: 'Hello' } };
  store.apply({ sessionId: 'urgent-live', frameSource: 'live', snapshot: tailGrow });
  assert.equal(notifications, 5, 'same-id streaming text delta batches');
  await waitUntil(() => notifications === 6, 'the batched notification');
  assert.equal(notifications, 6);

  off();
  store.clear();
});

test('a question answered more than 16 items back shows at once, whatever stands under it', () => {
  const text = (id) => ({ id, kind: 'assistant', text: id });
  const asked = (id) => ({ id, kind: 'tool', name: 'ask_user', args: { questions: [] } });
  const newer = Array.from({ length: 18 }, (_, index) => text(`m${index}`));
  const under = {
    replies: newer,
    'a newer question': [...newer, asked('q2')],
    "a turn's end": [...newer, { id: 'd1', kind: 'turndone', status: 'completed' }],
  };
  for (const [name, below] of Object.entries(under)) {
    for (const above of [[], [{ id: 'd0', kind: 'turndone', status: 'completed' }, text('a0')]]) {
      const store = createSessionLaneStore({ decorator });
      let notifications = 0;
      const off = store.subscribe('deep-question', () => {
        notifications += 1;
      });
      const question = asked('q1');
      const before = { sessionId: 'deep-question', busy: true, items: [...above, question, ...below] };
      store.apply({ sessionId: 'deep-question', frameSource: 'live', snapshot: before });
      assert.equal(notifications, 1);
      const after = { ...before, items: [...above, { ...question, result: 'Yes' }, ...below] };
      assert.equal(laneUpdateIsUrgent(before, after), true, `${name} under it`);
      store.apply({ sessionId: 'deep-question', frameSource: 'live', snapshot: after });
      assert.equal(notifications, 2, `${name} under it: the subscriber hears of it at once`);
      off();
      store.clear();
    }
  }
});

test("a question, an approval and a turn's end are shown at once, with the calls batched before them", () => {
  const store = createSessionLaneStore({ decorator });
  const shown = [];
  const off = store.subscribe('due', () => shown.push(store.get('due').items.map((item) => item.id)));
  const call = (id, extra) => ({ id, kind: 'tool', name: 'read', args: {}, ...extra });
  let snapshot = { sessionId: 'due', busy: true, items: [{ id: 'u1', kind: 'user', text: 'go' }] };
  const frame = (change) => {
    snapshot = { ...snapshot, ...change };
    shown.length = 0;
    store.apply({ sessionId: 'due', frameSource: 'live', snapshot });
  };
  frame({});
  for (const id of ['t1', 't2', 't3']) frame({ items: [...snapshot.items, call(id)] });
  assert.deepEqual(shown, [], 'calls wait for the frame');

  frame({ items: [...snapshot.items, call('q1', { name: 'ask_user', args: { questions: [] } })] });
  assert.deepEqual(shown, [['u1', 't1', 't2', 't3', 'q1']], 'a question brings them all');
  frame({ items: [...snapshot.items, call('t4')] });
  assert.deepEqual(shown, []);
  frame({ toolApproval: { id: 'approval-1', callId: 'q1' } });
  assert.deepEqual(shown, [['u1', 't1', 't2', 't3', 'q1', 't4']], 'an approval');
  const answered = snapshot.items.map((item) => (item.id === 'q1' ? { ...item, result: 'Yes' } : item));
  frame({ items: answered });
  assert.equal(shown.length, 1, 'an answer');
  frame({ items: [...snapshot.items, call('t5')] });
  assert.deepEqual(shown, []);
  frame({ items: [...snapshot.items, { id: 'd1', kind: 'turndone', status: 'completed' }] });
  assert.deepEqual(shown, [['u1', 't1', 't2', 't3', 'q1', 't4', 't5', 'd1']], "the turn's end");

  off();
  store.clear();
});

test('a stale in-flight prefetch replay after laneEnd gone is rejected and preserves the deletion tombstone', () => {
  const store = createSessionLaneStore({ decorator });
  store.setShownSessionIds(['gone-replay']);
  const off = store.subscribe('gone-replay', () => {});
  store.apply({
    sessionId: 'gone-replay',
    frameSource: 'live',
    snapshot: { sessionId: 'gone-replay', items: [{ id: 'u1', kind: 'user', text: 'hello' }] },
  });
  store.apply({ sessionId: 'gone-replay', frameSource: 'live', snapshot: null, laneEnd: 'gone' });
  store.setShownSessionIds([]);
  off();
  store.sweepHidden();

  // An in-flight prefetchSession replay finishes after deletion: must be rejected without clearing the tombstone.
  store.apply({
    sessionId: 'gone-replay',
    frameSource: 'replay',
    snapshot: { sessionId: 'gone-replay', items: [{ id: 'u1', kind: 'user', text: 'stale prefetch' }] },
  });
  assert.equal(store.get('gone-replay'), null, 'stale replay does not recreate deleted lane');

  // A subsequent preview must still see the session as deleted.
  store.seedPreview('gone-replay', {
    sessionId: 'gone-replay',
    items: [{ id: 'u1', kind: 'user', text: 'later preview' }],
  });
  assert.equal(
    store.get('gone-replay'),
    null,
    'deletion tombstone survives stale replay and blocks subsequent preview'
  );

  // Only a genuine live owner publication can reopen a tombstoned session id.
  store.apply({
    sessionId: 'gone-replay',
    frameSource: 'live',
    snapshot: { sessionId: 'gone-replay', items: [{ id: 'u2', kind: 'user', text: 'fresh live' }] },
  });
  assert.equal(store.get('gone-replay')?.items?.[0]?.id, 'u2', 'genuine live frame reopens lane');
  store.clear();
});

// A shown lane is outside the byte budget and the hidden sweep: its bound is the window its fold holds.
test('a shown lane holds the rows its positioned window holds: rows the window let go are released', async () => {
  const sessionId = 'shown-window';
  const store = createSessionLaneStore();
  store.setShownSessionIds([sessionId]);
  const off = store.subscribe(sessionId, () => {});
  const row = (n) => ({ id: `r${n}`, kind: 'assistant', text: `reply ${n}`.padEnd(4_096, '.') });
  const frame = (items) =>
    store.apply({ sessionId, frameSource: 'live', snapshot: { sessionId, items, transcriptPositioned: true } });
  try {
    const letGo = (() => {
      const read = Array.from({ length: 200 }, (_, n) => row(n));
      frame(read);
      // The tail read anew: the window holds its newest records and the one that arrived.
      frame(Array.from({ length: 51 }, (_, n) => row(150 + n)));
      return read.slice(0, 150).map((item) => new WeakRef(item));
    })();
    await settledHeap();
    assert.deepEqual(
      store.get(sessionId).items.map((item) => item.id),
      Array.from({ length: 51 }, (_, n) => `r${150 + n}`)
    );
    assert.equal(letGo.filter((ref) => ref.deref() !== undefined).length, 0, 'a row the window let go is still held');
  } finally {
    off();
    store.clear();
  }
});

// A shown session's kept window is not replaced by a read of its newest rows; that read still says the window is behind.
test('a kept window a newer read was seen over: no frame of its generation or older makes it current, the newer one does', () => {
  const sessionId = 'kept-window';
  const store = createSessionLaneStore({ decorator });
  const one = { id: 'r1', kind: 'assistant', text: 'one' };
  const two = { id: 'r2', kind: 'assistant', text: 'newest' };
  const held = {
    sessionId,
    frameSource: 'live',
    contentRevision: 5,
    snapshot: { sessionId, items: [one], transcriptPositioned: true },
  };
  store.apply(held);
  store.setShownSessionIds([sessionId]);
  const kept = store.get(sessionId);
  const read = (contentRevision) =>
    store.apply({ sessionId, frameSource: 'replay', contentRevision, snapshot: { sessionId, items: [two] } });
  const current = () => store.liveSessionIds().has(sessionId);
  try {
    read(6);
    assert.equal(current(), false, 'a newer generation is not the window held');
    assert.equal(store.get(sessionId), kept, 'and does not replace it');
    read(5);
    assert.equal(current(), false, 'a read of the kept generation answered late');
    store.apply({ ...held });
    assert.equal(current(), false, 'the kept frame delivered again');
    store.apply({
      sessionId,
      frameSource: 'live',
      contentRevision: 6,
      snapshot: { sessionId, items: [one, two], transcriptPositioned: true },
    });
    assert.ok(current(), 'the newer generation, in the window, is current');
    assert.deepEqual(
      store.get(sessionId).items.map((item) => item.id),
      ['r1', 'r2']
    );
  } finally {
    store.clear();
  }
});
