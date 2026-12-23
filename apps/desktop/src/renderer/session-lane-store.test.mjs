import assert from 'node:assert/strict';
import test from 'node:test';
import v8 from 'node:v8';
import vm from 'node:vm';
import React, { act } from 'react';

import {
  createSessionLaneStore,
  laneUpdateIsUrgent,
  useSessionLane,
  useSessionLaneSelector,
} from './session-lane-store.ts';
import { installTestDom } from './test-support/test-dom.mjs';
import { createTranscriptIdentityReconciler } from './transcript-identity.ts';
import { mergeToolRows, rowsOf } from '../../../../packages/protocol-client/src/rows.ts';
import { prependHistoryPage, appendHistoryPage } from './transcript-history.ts';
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

const nextFrame = () => new Promise((resolve) => setTimeout(resolve, 30));

test('a received position is reached by a shown one at or past it, epochs ordered as they were received', async () => {
  const store = createSessionLaneStore({ decorator });
  const off = store.subscribe('s', () => {});
  const position = (order, seq) => ({ epoch: `e${order}`, seq, order });
  const frame = async (order, seq) => {
    store.apply({
      sessionId: 's',
      frameSource: 'live',
      snapshot: { sessionId: 's', items: [{ id: `${order}:${seq}`, role: 'user', text: 'x' }] },
      streamPosition: position(order, seq),
    });
    await nextFrame();
  };
  await frame(1, 3);
  const mark = position(1, 5);
  assert.equal(store.streamReached('s', mark), false);
  await frame(1, 4);
  assert.equal(store.streamReached('s', mark), false);
  store.apply({
    sessionId: 's',
    frameSource: 'live',
    snapshot: { sessionId: 's', items: [{ id: 'late', role: 'user', text: 'x' }] },
    streamPosition: position(1, 5),
  });
  assert.equal(store.streamReached('s', mark), false, 'a state is shown at its position only with its notification');
  await nextFrame();
  assert.equal(store.streamReached('s', mark), true);
  await frame(2, 1);
  assert.equal(
    store.streamReached('s', position(1, 9)),
    true,
    'a later epoch was received after the mark: its state includes it'
  );
  assert.equal(store.streamReached('s', position(3, 2)), false, 'an epoch received but not yet shown is not reached');
  // The review's race: epoch B is shown while the call's position is still being read; the read then names B. Nothing of the
  // store's own history enters the comparison, so B's later frames reach it.
  await frame(4, 1);
  const readAfterB = position(4, 3);
  assert.equal(store.streamReached('s', readAfterB), false);
  await frame(4, 3);
  assert.equal(store.streamReached('s', readAfterB), true);
  off();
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
  await nextFrame();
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
  await nextFrame();
  const back = store.subscribe('s', () => {});
  assert.ok(store.get('s'), 'the returning pane reads the cached state');
  assert.equal(store.streamReached('s', { epoch: 'e', seq: 41, order: 1 }), true);
  back();
});

test('a state handed on unchanged moves only its position: nothing is decided again and the pane is not told', async () => {
  const store = createSessionLaneStore({ decorator });
  const snapshot = { sessionId: 's', items: [{ id: 'q1', role: 'user', text: 'hi' }] };
  let paneHeard = 0;
  let positionHeard = 0;
  const offPane = store.subscribe('s', () => (paneHeard += 1));
  const offPosition = store.subscribeStreamPosition('s', () => (positionHeard += 1));
  store.apply({ sessionId: 's', frameSource: 'live', snapshot, streamPosition: { epoch: 'e', seq: 4, order: 1 } });
  const shown = store.get('s');
  await new Promise((resolve) => setTimeout(resolve, 30));
  paneHeard = 0;
  store.apply({ sessionId: 's', frameSource: 'live', snapshot, streamPosition: { epoch: 'e', seq: 5, order: 1 } });
  await new Promise((resolve) => setTimeout(resolve, 30));
  assert.equal(store.get('s'), shown);
  assert.equal(paneHeard, 0);
  assert.equal(positionHeard, 2);
  assert.deepEqual(store.streamPosition('s'), { epoch: 'e', seq: 5, order: 1 });
  offPane();
  offPosition();
});

function compactionFixture() {
  const tool = (id) => ({
    type: 'toolCall',
    id,
    name: 'read',
    input: { path: 'src' },
    run: { callId: id, result: 'ok' },
    meta: { status: 'completed', ext: { archived: true } },
  });
  const divider = { type: 'contextCompaction', id: 'divider:c1', meta: {} };
  const summary = {
    type: 'agentMessage',
    id: 'summary',
    text: 'Investigation summary',
    meta: { ext: { archived: true, dividersAfter: [divider] } },
  };
  const prompt = { type: 'userMessage', id: 'prompt', content: [{ type: 'text', text: 'Continue' }], meta: {} };
  const history = [tool('read-1'), tool('read-2'), summary];
  const page = mergeToolRows(history.flatMap(rowsOf));
  const tail = mergeToolRows([divider, prompt].flatMap(rowsOf));
  const expected = ['read-1', 'summary', 'divider:c1', 'prompt'];
  return { divider, prompt, history, page, tail, expected };
}

test('compaction history pages carry the same boundary as the live tail in either direction', () => {
  const { page, tail, expected } = compactionFixture();
  const older = prependHistoryPage({ items: tail, hasOlder: true, hasNewer: false }, page, false);
  assert.deepEqual(
    older.items.map((row) => row.id),
    expected,
    'the page carries the same boundary as the live tail'
  );
  const newer = appendHistoryPage({ items: page, hasOlder: false, hasNewer: true }, tail, false);
  assert.deepEqual(
    newer.items.map((row) => row.id),
    expected,
    'paging forward crosses that same boundary'
  );
});

test('compaction initial and live projections expand the boundary alike', () => {
  const { divider, prompt, history, expected } = compactionFixture();
  const snapshot = (items) => ({ thread: { id: 'compaction-merge' }, items, state: {} });
  const initial = sessionReducer.initial(snapshot([...history, prompt]));
  assert.deepEqual(
    desktopSessionState(initial, []).items.map((row) => row.id),
    expected,
    'initial and history projection share the boundary expansion'
  );
  let live = sessionReducer.initial(snapshot([divider, prompt]));
  for (const item of history) live = sessionReducer.apply(live, { method: 'item/completed', params: { item } });
  assert.deepEqual(
    desktopSessionState(live, []).items.map((row) => row.id),
    ['divider:c1', 'prompt'],
    'unheld archived rows do not enter below the divider'
  );
});

function compactionLane() {
  const store = createSessionLaneStore({ decorator });
  const apply = (items) =>
    store.apply({
      sessionId: 'compaction-merge',
      frameSource: 'live',
      snapshot: { sessionId: 'compaction-merge', items },
    });
  return { store, apply };
}

test('a wider history source is matched to the shown window by its full overlap', () => {
  const { page, tail, expected } = compactionFixture();
  const older = prependHistoryPage({ items: tail, hasOlder: true, hasNewer: false }, page, false);
  const { store, apply } = compactionLane();
  apply(older.items);
  apply(tail);
  assert.deepEqual(
    store.get('compaction-merge').items.map((row) => row.id),
    expected
  );
  // A wider history source can start at an id already on screen while carrying
  // earlier rows under its restored ids. The full overlap, not the first id,
  // identifies which window owns the head.
  apply([{ ...page[0], id: 'restored-activity' }, { ...page[1], id: 'restored-summary' }, ...tail]);
  assert.deepEqual(
    store.get('compaction-merge').items.map((row) => row.id),
    ['restored-activity', 'restored-summary', 'divider:c1', 'prompt']
  );
  store.clear();
});

test('distinct source ids preserve genuinely repeated compaction activity and summary rows', () => {
  const { page, tail } = compactionFixture();
  const { store, apply } = compactionLane();
  const activity = page[0];
  const answer = page[1];
  apply([activity, answer, { ...activity, id: 'second-activity' }, { ...answer, id: 'second-summary' }]);
  const restored = [
    { ...activity, id: 'second-activity' },
    { ...answer, id: 'second-summary' },
    { ...activity, id: 'restored-second-activity' },
    { ...answer, id: 'restored-second-summary' },
    ...tail,
  ];
  apply(restored);
  assert.deepEqual(
    store.get('compaction-merge').items,
    [activity, answer, ...restored],
    'distinct source ids preserve genuinely repeated activity and summary rows'
  );
  store.clear();
});

test('source ids retain repeated turns after the production identity cache evicts their baseline', () => {
  const store = createSessionLaneStore();
  const turn = (n) => [
    { id: `u${n}`, kind: 'user', text: 'Continue' },
    { id: `a${n}`, kind: 'assistant', text: 'Done' },
  ];
  const apply = (sessionId, items) =>
    store.apply({
      sessionId,
      frameSource: 'live',
      snapshot: { sessionId, items },
    });
  const off = store.subscribe('identity-evicted', () => {});
  try {
    apply('identity-evicted', [...turn(1), ...turn(2)]);
    for (let n = 0; n < 12; n += 1) apply(`visited-${n}`, turn(n));
    assert.deepEqual(
      store.get('identity-evicted').items.map((row) => row.id),
      ['u1', 'a1', 'u2', 'a2']
    );
    apply('identity-evicted', [...turn(2), ...turn(3)]);
    assert.deepEqual(
      store.get('identity-evicted').items.map((row) => row.id),
      ['u1', 'a1', 'u2', 'a2', 'u3', 'a3'],
      'shared source ids preserve the cached head despite identical turn text'
    );
  } finally {
    off();
    store.clear();
  }
});

test('inactive lane updates do not retain notification keys', () => {
  const store = createSessionLaneStore({ maxEntries: 8, decorator });
  for (let index = 0; index < 40; index += 1) {
    store.apply({
      sessionId: `session-${index}`,
      snapshot: { sessionId: `session-${index}`, items: [] },
      frameSource: 'session.read',
    });
  }
  assert.equal(store.stats().entries, 8);
  assert.equal(store.stats().subscribedSessions, 0);
  assert.equal(store.stats().notificationKeys, 0);
});

const approvalFrame = (sessionId, extra = {}) => ({
  sessionId,
  snapshot: { sessionId, items: [], toolApproval: { id: `ap-${sessionId}`, tool: 'shell' }, ...extra },
  frameSource: 'live',
});

function watchApprovals(store) {
  const seen = { count: 0 };
  const stop = store.subscribeApprovals(() => {
    seen.count += 1;
  });
  return { seen, stop };
}

test('evictInactive drops approval membership of evicted lanes only', () => {
  const store = createSessionLaneStore({ decorator });
  store.apply(approvalFrame('idle'));
  store.apply(approvalFrame('mounted'));
  const release = store.subscribe('mounted', () => {});
  const { seen, stop } = watchApprovals(store);
  store.evictInactive();
  assert.deepEqual([...store.approvalSessionIds()], ['mounted']);
  assert.equal(seen.count, 1);
  store.evictInactive();
  assert.equal(seen.count, 1, 'no change, no notification');
  stop();
  release();
  store.clear();
});

test('pruning a cached lane drops its approval membership', () => {
  const store = createSessionLaneStore({ maxEntries: 1, decorator });
  store.apply(approvalFrame('first'));
  const { seen, stop } = watchApprovals(store);
  store.apply({ sessionId: 'second', snapshot: { sessionId: 'second', items: [] }, frameSource: 'live' });
  assert.equal(store.get('first'), null);
  assert.equal(store.approvalSessionIds().size, 0);
  assert.equal(seen.count, 1);
  stop();
  store.clear();
});

test('releasing the last subscriber of an oversized lane drops its approval membership', () => {
  const store = createSessionLaneStore({ maxBytes: 1_024, decorator });
  const bulk = 'x'.repeat(20_000);
  const release = store.subscribe('big', () => {});
  store.apply(approvalFrame('big', { items: [{ id: 'row', kind: 'assistant', text: bulk }] }));
  assert.deepEqual([...store.approvalSessionIds()], ['big']);
  const { seen, stop } = watchApprovals(store);
  release();
  assert.equal(store.get('big'), null);
  assert.equal(store.approvalSessionIds().size, 0);
  assert.equal(seen.count, 1);
  stop();
  store.clear();
});

test('a frame that omits shell jobs keeps the last host bucket', () => {
  const store = createSessionLaneStore({ decorator });
  const running = { count: 1, jobs: [{ taskId: 'task-1', command: 'run.ps1', startedAt: 1 }] };
  store.apply({
    sessionId: 'session',
    snapshot: { sessionId: 'session', shellJobs: running },
    frameSource: 'live',
  });
  store.apply({
    sessionId: 'session',
    snapshot: { sessionId: 'session', model: 'gpt-5.6-sol' },
    frameSource: 'live',
  });
  assert.deepEqual(store.get('session').shellJobs, running);
  // A host frame ALWAYS names the bucket, so a finished shell still clears.
  store.apply({
    sessionId: 'session',
    snapshot: { sessionId: 'session', shellJobs: { count: 0, jobs: [] } },
    frameSource: 'live',
  });
  assert.equal(store.get('session').shellJobs.count, 0);
  store.clear();
});

test('a frame that zeroes the context window keeps the last known limit', () => {
  const store = createSessionLaneStore({ decorator });
  store.apply({
    sessionId: 'session',
    snapshot: {
      sessionId: 'session',
      provider: 'anthropic',
      model: 'claude-opus-5',
      stats: { currentEstimatedContextTokens: 258_500 },
      contextWindow: 272_000,
      displayContextWindow: 272_000,
      autoCompactTokenLimit: 272_000,
    },
    frameSource: 'live',
  });
  store.apply({
    sessionId: 'session',
    snapshot: {
      sessionId: 'session',
      provider: 'anthropic',
      model: 'claude-opus-5',
      stats: { currentEstimatedContextTokens: 25_000 },
      contextWindow: 0,
      displayContextWindow: 0,
      autoCompactTokenLimit: 0,
    },
    frameSource: 'live',
  });
  const compacted = store.get('session');
  assert.equal(compacted.autoCompactTokenLimit, 272_000);
  assert.equal(compacted.displayContextWindow, 272_000);
  assert.equal(compacted.stats.currentEstimatedContextTokens, 25_000);

  // A real route change drops the previous window instead of dividing the new
  // model's usage by the old model's limit.
  store.apply({
    sessionId: 'session',
    snapshot: {
      sessionId: 'session',
      provider: 'openai',
      model: 'gpt-5.6-sol',
      stats: { currentEstimatedContextTokens: 25_000 },
      autoCompactTokenLimit: 0,
    },
    frameSource: 'live',
  });
  assert.equal(Number(store.get('session').autoCompactTokenLimit) || 0, 0);
  store.clear();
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

test('a transport baseline release keeps a mounted pane painted', () => {
  const store = createSessionLaneStore({ decorator });
  store.subscribe('session', () => {});
  const snapshot = { sessionId: 'session', items: [{ id: 'a' }] };
  store.apply({ sessionId: 'session', snapshot, frameSource: 'live' });
  assert.equal(store.get('session'), snapshot);

  store.apply({ sessionId: 'session', snapshot: null });
  assert.equal(store.get('session'), snapshot);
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

test('a frame merged on from the one before is applied to the rows it changed, the rest untouched', () => {
  const sessionId = 'applied-by-row';
  const thread = { id: sessionId };
  const user = (id) => ({ type: 'userMessage', id, content: [{ type: 'text', text: id }], meta: { at: 1 } });
  const reply = (id, text) => ({ type: 'agentMessage', id, text, meta: { status: 'completed', at: 2 } });
  const history = Array.from({ length: 40 }, (_, index) => (index % 2 ? reply(`a${index}`, 'ok') : user(`u${index}`)));
  // The rows a frame hands over are compared only where the client says they may differ: every row read is counted.
  let compared = 0;
  const counting = (item) =>
    new Proxy(item, {
      ownKeys(target) {
        compared += 1;
        return Reflect.ownKeys(target);
      },
    });
  const store = createSessionLaneStore();
  let fold = sessionReducer.initial({ thread, items: history, state: {}, hasOlder: false });
  const publish = () => store.apply({ sessionId, frameSource: 'live', snapshot: desktopSessionState(fold, []) });
  publish();
  // A reconnect's snapshot: the same rows as new objects, which the lane compares once and keeps as the rows it holds.
  fold = sessionReducer.initial({ thread, items: history, state: {}, hasOlder: false });
  publish();
  const shown = store.get(sessionId).items;
  // The list the lane was handed, its rows now watched: the next frame is merged on from it.
  const handed = desktopSessionState(fold, []).items;
  for (let index = 0; index < handed.length; index += 1) handed[index] = counting(handed[index]);
  compared = 0;
  fold = sessionReducer.apply(fold, {
    jsonrpc: '2.0',
    method: 'item/completed',
    params: { threadId: sessionId, item: user('u-new') },
  });
  publish();
  const next = store.get(sessionId).items;
  assert.equal(next.length, shown.length + 1);
  next.slice(0, shown.length).forEach((item, index) => {
    assert.equal(item, shown[index], 'a row that did not change is the row held');
  });
  assert.equal(next.at(-1).id, 'u-new');
  assert.equal(compared, 0, 'no row before the one that landed was read');
  store.clear();
});

test('a frame merged on under rows kept above a shorter window reads none of the rows before the one that landed', () => {
  const sessionId = 'applied-under-kept-rows';
  const thread = { id: sessionId };
  const user = (id) => ({ type: 'userMessage', id, content: [{ type: 'text', text: id }], meta: { at: 1 } });
  const history = Array.from({ length: 40 }, (_, index) => user(`u${index}`));
  let compared = 0;
  const counting = (item) =>
    new Proxy(item, {
      ownKeys(target) {
        compared += 1;
        return Reflect.ownKeys(target);
      },
    });
  const store = createSessionLaneStore();
  let fold = sessionReducer.initial({ thread, items: history, state: {}, hasOlder: false });
  const publish = () => store.apply({ sessionId, frameSource: 'live', snapshot: desktopSessionState(fold, []) });
  publish();
  // The thread is followed again from its last ten rows: the lane keeps the thirty above them.
  fold = sessionReducer.initial({ thread, items: history.slice(-10), state: {}, hasOlder: true });
  publish();
  const shown = store.get(sessionId).items;
  assert.equal(shown.length, 40);
  const handed = desktopSessionState(fold, []).items;
  for (let index = 0; index < handed.length; index += 1) handed[index] = counting(handed[index]);
  for (const id of ['u-new', 'u-newer']) {
    compared = 0;
    const before = store.get(sessionId).items;
    fold = sessionReducer.apply(fold, {
      jsonrpc: '2.0',
      method: 'item/completed',
      params: { threadId: sessionId, item: user(id) },
    });
    publish();
    const next = store.get(sessionId).items;
    assert.equal(next.length, before.length + 1);
    for (const [index, item] of before.entries()) {
      assert.equal(next[index], item, 'a row that did not change is the row held');
    }
    assert.equal(next.at(-1).id, id);
    assert.equal(compared, 0, 'no row before the one that landed was read');
  }
  assert.deepEqual(
    store.get(sessionId).items.map((item) => item.id),
    [...history.map((item) => item.id), 'u-new', 'u-newer']
  );
  store.clear();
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

test('a streaming update after a reconnect to a shorter window keeps the rows, the project and the stats it retained', () => {
  const sessionId = 'tail-under-retained';
  const row = (id) => ({ id, kind: 'user', text: `prompt ${id}` });
  const stats = { turns: 4 };
  const store = createSessionLaneStore();
  const apply = (snapshot) => store.apply({ sessionId, frameSource: 'live', snapshot: { sessionId, ...snapshot } });
  const shown = () => {
    const state = store.get(sessionId);
    return { ids: state.items.map((item) => item.id), cwd: state.cwd, stats: state.stats };
  };
  try {
    apply({ items: [row('a'), row('b'), row('c'), row('d')], cwd: '/work/project', stats });
    // A reconnect to the last two rows, without revision, project or stats: the lane keeps what it held.
    const narrow = [row('c'), row('d')];
    apply({ items: narrow });
    const retained = { ids: ['a', 'b', 'c', 'd'], cwd: '/work/project', stats };
    assert.deepEqual(shown(), retained);
    // The reply streams: each update hands over the same list of rows.
    for (const text of ['Wor', 'Working', 'Working on it']) {
      apply({ items: narrow, streamingTail: { id: 'live', kind: 'assistant', text, streaming: true } });
      assert.deepEqual(shown(), retained, `after "${text}"`);
      assert.equal(store.get(sessionId).streamingTail.text, text);
    }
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

test('unsubscribing releases a lane notification key', () => {
  const store = createSessionLaneStore({ decorator });
  const unsubscribe = store.subscribe('session', () => {});
  store.apply({
    sessionId: 'session',
    snapshot: { sessionId: 'session', items: [] },
    frameSource: 'session.read',
  });
  assert.equal(store.stats().notificationKeys, 1);
  unsubscribe();
  assert.equal(store.stats().notificationKeys, 0);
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

// Strings cannot be WeakRef targets, so the row text's release is read from the heap.
test('an identity record of a long row does not keep the row text alive', async () => {
  const identity = createTranscriptIdentityReconciler();
  const before = await settledHeap();
  identity.reconcile({
    sessionId: 'long',
    items: [{ id: 'row', kind: 'assistant', text: 'x'.padEnd(4_000_000, '\u4e00') }],
  });
  const held = (await settledHeap()) - before;
  assert.ok(held < 1_000_000, `the record keeps the whole row text: ${held} bytes`);
  identity.forget('long');
});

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
  await nextFrame();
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
  await nextFrame();
  assert.equal(notifications, 4);

  // Live streamingTail start is urgent.
  const tailStart = { ...toolDoneSnap, streamingTail: { id: 'a1', kind: 'assistant', streaming: true, text: 'He' } };
  store.apply({ sessionId: 'urgent-live', frameSource: 'live', snapshot: tailStart });
  assert.equal(notifications, 5, 'streamingTail start notifies synchronously');

  // Pure text growth on same streamingTail id stays non-urgent (batched).
  const tailGrow = { ...tailStart, streamingTail: { id: 'a1', kind: 'assistant', streaming: true, text: 'Hello' } };
  store.apply({ sessionId: 'urgent-live', frameSource: 'live', snapshot: tailGrow });
  assert.equal(notifications, 5, 'same-id streaming text delta batches');
  await nextFrame();
  assert.equal(notifications, 6);

  off();
  store.clear();
});

test('completing a long-running shell tool more than 16 items back shows with the next frame', async () => {
  const store = createSessionLaneStore({ decorator });
  let notifications = 0;
  const off = store.subscribe('deep-shell', () => {
    notifications += 1;
  });
  const runningShell = { id: 'sh1', kind: 'tool', name: 'shell', count: 1, completedCount: 0, status: 'running' };
  const newerItems = Array.from({ length: 18 }, (_, index) => ({
    id: `m${index}`,
    kind: 'assistant',
    text: `step ${index}`,
  }));
  const before = {
    sessionId: 'deep-shell',
    busy: true,
    activeTools: { shell: { count: 1 } },
    items: [{ id: 'u1', kind: 'user', text: 'run' }, runningShell, ...newerItems],
  };
  store.apply({ sessionId: 'deep-shell', frameSource: 'live', snapshot: before });
  assert.equal(notifications, 1);

  const finishedShell = { ...runningShell, completedCount: 1, status: 'done', result: 'ok' };
  const after = {
    ...before,
    activeTools: {},
    items: [before.items[0], finishedShell, ...newerItems],
  };
  assert.equal(laneUpdateIsUrgent(before, after), false, 'a call that ends shows with the next frame');
  store.apply({ sessionId: 'deep-shell', frameSource: 'live', snapshot: after });
  assert.equal(notifications, 1);
  await nextFrame();
  assert.equal(notifications, 2, 'the subscriber hears of it in that frame');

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

test('older history read in above the window waits for the frame; a turn end landing under it does not', () => {
  const end = (id) => ({ id, kind: 'turndone', status: 'completed' });
  const text = (id) => ({ id, kind: 'assistant', text: id });
  const window = { sessionId: 'older', busy: false, items: [text('a1'), text('a2')] };
  const older = { ...window, items: [text('a0'), end('d0'), ...window.items] };
  assert.equal(laneUpdateIsUrgent(window, older), false, 'a page above shifts the items, changing none');
  const landed = { ...older, items: [...older.items, end('d1')] };
  assert.equal(laneUpdateIsUrgent(older, landed), true, 'an end under the window is urgent');
  assert.equal(laneUpdateIsUrgent(window, landed), true, 'and so with the page in one frame');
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

test('closing and unsubscribing a deleted lane still rejects late previews', () => {
  const store = createSessionLaneStore({ decorator });
  store.setShownSessionIds(['gone-1']);
  const off = store.subscribe('gone-1', () => {});
  store.apply({
    sessionId: 'gone-1',
    frameSource: 'live',
    snapshot: { sessionId: 'gone-1', items: [{ id: 'u1', kind: 'user', text: 'hello' }] },
  });
  store.apply({ sessionId: 'gone-1', snapshot: null, laneEnd: 'gone' });
  assert.equal(store.get('gone-1'), null);

  // Close the pane and sweep idle metadata: the deleted-lane tombstone still blocks late previews.
  store.setShownSessionIds([]);
  off();
  store.sweepHidden();

  store.seedPreview('gone-1', {
    sessionId: 'gone-1',
    items: [{ id: 'u1', kind: 'user', text: 'late preview' }],
  });
  assert.equal(store.get('gone-1'), null, 'late preview cannot recreate a deleted lane after pane close');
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

test('useSessionLane with a scoped comparator skips re-renders and releases obsolete equal snapshots', async (t) => {
  const { root, document } = installTestDom(t, { rootId: 'root', globals: { React } });
  const store = createSessionLaneStore({ decorator });
  t.after(() => store.clear());
  const sameClears = (left, right) => left.transcriptClears === right.transcriptClears;
  let renders = 0;
  function Reader({ sessionId }) {
    renders += 1;
    const lane = useSessionLane(sessionId, store, sameClears);
    return React.createElement('span', null, String(lane?.transcriptClears ?? 0));
  }
  const publish = (sessionId, transcriptClears, tag) => {
    store.apply({
      sessionId,
      frameSource: 'live',
      snapshot: {
        sessionId,
        transcriptClears,
        transcriptPositioned: true,
        items: [{ id: `row-${tag}`, kind: 'assistant', text: tag.padEnd(4_096, 'x') }],
      },
    });
    return new WeakRef(store.get(sessionId));
  };
  const firstRef = publish('s1', 0, 'first');
  await act(async () => root.render(React.createElement(Reader, { sessionId: 's1' })));
  assert.equal(document.querySelector('span').textContent, '0');
  assert.equal(renders, 1);

  // Equal newer frame replaces the obsolete snapshot in the store without re-rendering the reader.
  const secondRef = await (async () => {
    let ref;
    await act(async () => {
      ref = publish('s1', 0, 'second');
      await nextFrame();
    });
    return ref;
  })();
  assert.equal(renders, 1, 'equal frame skips React re-render');
  await settledHeap();
  assert.equal(firstRef.deref(), undefined, 'obsolete equal snapshot is not pinned by useSessionLane');
  assert.notEqual(secondRef.deref(), undefined, 'current store snapshot remains live');

  // An unequal frame updates the reader and releases the previous snapshot even across alternate fibers.
  await act(async () => {
    publish('s1', 1, 'third');
    await nextFrame();
  });
  assert.equal(document.querySelector('span').textContent, '1');
  assert.equal(renders, 2);
  await settledHeap();
  assert.equal(secondRef.deref(), undefined, 'superseded snapshot is not pinned on the alternate fiber');
});

test('useSessionLane preserves disabled reader freeze semantics across GC and releases on re-enable or session switch', async (t) => {
  const { root, document } = installTestDom(t, { rootId: 'root', globals: { React } });
  const store = createSessionLaneStore({ decorator });
  t.after(() => store.clear());
  let renders = 0;
  function Reader({ sessionId, enabled, tick = 0 }) {
    renders += 1;
    const lane = useSessionLane(sessionId, store, Object.is, enabled);
    return React.createElement('span', { 'data-tick': String(tick) }, lane?.model ?? 'none');
  }
  const publish = (sessionId, model, tag) => {
    store.apply({
      sessionId,
      frameSource: 'live',
      snapshot: {
        sessionId,
        model,
        transcriptPositioned: true,
        items: [{ id: `row-${tag}`, kind: 'assistant', text: tag.padEnd(4_096, 'z') }],
      },
    });
    return new WeakRef(store.get(sessionId));
  };

  // Initially disabled reader never reads or subscribes.
  const firstRef = publish('s1', 'm1', 'one');
  await act(async () => root.render(React.createElement(Reader, { sessionId: 's1', enabled: false })));
  assert.equal(document.querySelector('span').textContent, 'none');
  assert.deepEqual(store.subscribedSessionIds(), []);

  // Enabling subscribes and reads the live snapshot.
  await act(async () => root.render(React.createElement(Reader, { sessionId: 's1', enabled: true })));
  assert.equal(document.querySelector('span').textContent, 'm1');
  assert.deepEqual(store.subscribedSessionIds(), ['s1']);

  // Disabling unsubscribes while keeping the frozen snapshot readable across store updates, GC, and unrelated renders.
  await act(async () => root.render(React.createElement(Reader, { sessionId: 's1', enabled: false })));
  assert.deepEqual(store.subscribedSessionIds(), []);
  assert.equal(document.querySelector('span').textContent, 'm1');
  const rendersWhileDisabled = renders;
  await act(async () => {
    publish('s1', 'm2', 'two');
    await nextFrame();
  });
  assert.equal(renders, rendersWhileDisabled, 'disabled reader ignores store updates');
  await settledHeap();
  await act(async () => root.render(React.createElement(Reader, { sessionId: 's1', enabled: false, tick: 1 })));
  assert.equal(document.querySelector('span').textContent, 'm1', 'standby reader keeps its frozen snapshot after GC');

  // Re-enabling picks up the new snapshot and releases the previously frozen snapshot.
  await act(async () => root.render(React.createElement(Reader, { sessionId: 's1', enabled: true })));
  assert.equal(document.querySelector('span').textContent, 'm2');
  await settledHeap();
  assert.equal(firstRef.deref(), undefined, 're-enabling releases the superseded frozen snapshot');

  // Clearing while disabled then re-enabling updates to null.
  await act(async () => root.render(React.createElement(Reader, { sessionId: 's1', enabled: false })));
  await act(async () => {
    store.apply({ sessionId: 's1', frameSource: 'live', snapshot: null, laneEnd: 'gone' });
  });
  await act(async () => root.render(React.createElement(Reader, { sessionId: 's1', enabled: true })));
  assert.equal(document.querySelector('span').textContent, 'none');

  // Switching sessionId while disabled resets the cached entry and releases the prior session snapshot.
  const thirdRef = publish('s2', 'm3', 'three');
  await act(async () => root.render(React.createElement(Reader, { sessionId: 's2', enabled: true })));
  assert.equal(document.querySelector('span').textContent, 'm3');
  await act(async () => root.render(React.createElement(Reader, { sessionId: 's3', enabled: false })));
  assert.equal(document.querySelector('span').textContent, 'none');
  store.evictInactive();
  await settledHeap();
  assert.equal(thirdRef.deref(), undefined, 'switching sessionId while disabled releases the prior snapshot');
});

test('useSessionLaneSelector retains only the selected value, respects equality, and preserves disabled readers', async (t) => {
  const { root, document } = installTestDom(t, { rootId: 'root', globals: { React } });
  const store = createSessionLaneStore({ decorator });
  t.after(() => store.clear());
  const selectModel = (snapshot) => ({ model: snapshot?.model ?? 'none' });
  const sameModel = (left, right) => left.model === right.model;
  let renders = 0;
  let lastSelection = null;
  function Reader({ sessionId, enabled = true, tick = 0 }) {
    renders += 1;
    const selected = useSessionLaneSelector(sessionId, selectModel, store, sameModel, enabled);
    lastSelection = selected;
    return React.createElement('span', { 'data-tick': String(tick) }, selected.model);
  }
  const publish = (sessionId, model, tag) => {
    store.apply({
      sessionId,
      frameSource: 'live',
      snapshot: {
        sessionId,
        model,
        transcriptPositioned: true,
        items: [{ id: `sel-${tag}`, kind: 'assistant', text: tag.padEnd(4_096, 'q') }],
      },
    });
    return new WeakRef(store.get(sessionId));
  };

  // Initially disabled returns stable selector(null) without subscribing or reading the store.
  const firstRef = publish('s1', 'm1', 'one');
  await act(async () => root.render(React.createElement(Reader, { sessionId: 's1', enabled: false })));
  assert.equal(document.querySelector('span').textContent, 'none');
  assert.deepEqual(store.subscribedSessionIds(), []);
  const disabledSelection = lastSelection;
  await act(async () => root.render(React.createElement(Reader, { sessionId: 's1', enabled: false, tick: 1 })));
  assert.equal(lastSelection, disabledSelection, 'disabled fallback is referentially stable');

  // Enabling selects m1.
  await act(async () => root.render(React.createElement(Reader, { sessionId: 's1', enabled: true })));
  assert.equal(document.querySelector('span').textContent, 'm1');
  const firstSelection = lastSelection;
  const rendersAtM1 = renders;

  // Equal selection across a new full Snapshot skips re-render, preserves identity, and releases the old Snapshot.
  await act(async () => {
    publish('s1', 'm1', 'two');
    await nextFrame();
  });
  assert.equal(renders, rendersAtM1, 'equal derived value skips re-render');
  await act(async () => root.render(React.createElement(Reader, { sessionId: 's1', enabled: true, tick: 2 })));
  assert.equal(lastSelection, firstSelection, 'equal derived object keeps its identity across unrelated renders');
  await settledHeap();
  assert.equal(firstRef.deref(), undefined, 'selector hook never pins an obsolete full Snapshot');

  // Disabling freezes at the last selected value; switching sessionId resets to selector(null).
  await act(async () => root.render(React.createElement(Reader, { sessionId: 's1', enabled: false })));
  await act(async () => {
    publish('s1', 'm2', 'three');
    await nextFrame();
  });
  assert.equal(document.querySelector('span').textContent, 'm1');
  await act(async () => root.render(React.createElement(Reader, { sessionId: 's1', enabled: false, tick: 3 })));
  assert.equal(document.querySelector('span').textContent, 'm1');
  assert.equal(lastSelection, firstSelection);
  await act(async () => root.render(React.createElement(Reader, { sessionId: 's2', enabled: false })));
  assert.equal(document.querySelector('span').textContent, 'none');
});
