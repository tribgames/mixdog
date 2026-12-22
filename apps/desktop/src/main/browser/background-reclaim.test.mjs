import assert from 'node:assert/strict';
import test from 'node:test';

import { createBrowserCommandRunner } from './agent-bridge.ts';
import { createBackgroundReclaimer } from './background-reclaim.ts';
import { beginEdit, BrowserGuestStateStore } from './host-state.ts';
import { BrowserSessionRegistry } from './session-registry.ts';
import { BACKGROUND_PAGE_IDLE_MS, FINISHED_TURN_PAGE_IDLE_MS } from './tab-policy.ts';

function harness() {
  const sessions = new BrowserSessionRegistry();
  const clock = { now: 1_000 };
  const closed = [];
  const busy = new Set();
  const unfinished = new Set();
  const reclaimer = createBackgroundReclaimer({
    sessions,
    now: () => clock.now,
    isBackgroundBusy: (sessionId, name) => busy.has(`${sessionId}/${name}`),
    holdsUnfinishedWork: (_sessionId, guest) => unfinished.has(guest),
    close: (sessionId, name, entry) => {
      closed.push(`${sessionId}/${name}`);
      sessions.deleteBackgroundPage(sessionId, name, entry);
    },
  });
  let nextId = 0;
  const add = (sessionId, name, extra = {}) => {
    const guest = { id: ++nextId, isDestroyed: () => false };
    const entry = { window: { isDestroyed: () => false }, guest, lastUsedAt: 100, kind: 'agent', ...extra };
    sessions.setBackgroundPage(sessionId, name, entry);
    return entry;
  };
  const finish = (sessionId, at = clock.now) => {
    clock.now = at;
    sessions.beginTurn(sessionId, 1);
    sessions.finishTurn(sessionId, 1, at);
  };
  return { sessions, clock, closed, busy, unfinished, reclaimer, add, finish };
}

/** 23 pages of kept sessions, leaving one slot below the 24-page ceiling. */
function fillKept(h) {
  for (const [session, count] of [
    ['k0', 6],
    ['k1', 6],
    ['k2', 6],
    ['k3', 5],
  ]) {
    for (let index = 0; index < count; index++) h.add(session, `p${index}`, { keepAlive: true });
  }
}

test('a session may hold six background pages; the error names its count', () => {
  const h = harness();
  for (let index = 0; index < 5; index++) h.add('mine', `p${index}`);
  assert.doesNotThrow(() => h.reclaimer.admit('mine'));
  h.add('mine', 'p5');
  assert.throws(
    () => h.reclaimer.admit('mine'),
    /this session already has 6 background tabs open \(at most 6 per session\)/
  );
  assert.doesNotThrow(() => h.reclaimer.admit('someone-else'));
});

test('at the ceiling the least recently used idle page of a finished session is evicted', () => {
  const h = harness();
  fillKept(h);
  h.add('newer', 'p', { lastUsedAt: 60 });
  h.add('old', 'p', { lastUsedAt: 50 });
  h.add('live', 'p', { lastUsedAt: 10 });
  h.finish('newer');
  h.finish('old');
  h.sessions.beginTurn('live', 1);
  h.sessions.deleteBackgroundPage('k3', 'p4');
  h.sessions.deleteBackgroundPage('k3', 'p3');
  assert.equal(h.sessions.backgroundCount(), 24);
  h.reclaimer.admit('req');
  assert.deepEqual(h.closed, ['old/p']);
  assert.equal(h.sessions.backgroundCount(), 23);
});

const exclusions = {
  'a user page': (_h, entry) => Object.assign(entry, { kind: 'user' }),
  'a popup': (_h, entry) => Object.assign(entry, { kind: 'popup' }),
  'a retained page': (_h, entry) => Object.assign(entry, { keepAlive: true }),
  'a revealed foreground page': (h, entry) => h.sessions.selectGuest('other', entry.guest),
  'a page mid-command': (h) => h.busy.add('other/p'),
  'a page holding unfinished work': (h, entry) => h.unfinished.add(entry.guest),
};

for (const [label, apply] of Object.entries(exclusions)) {
  test(`${label} is never reclaimed or evicted, and the error names its owner`, () => {
    const h = harness();
    fillKept(h);
    const entry = h.add('other', 'p', { lastUsedAt: 50 });
    apply(h, entry);
    h.finish('other', 10_000);
    h.reclaimer.sweep(10_000 + FINISHED_TURN_PAGE_IDLE_MS);
    h.reclaimer.sweep(10_000 + BACKGROUND_PAGE_IDLE_MS + 1);
    assert.deepEqual(h.closed, []);
    assert.throws(
      () => h.reclaimer.admit('req', 1, 10_000 + 10 * 60_000),
      /at most 24 background tabs.*session other "p" \(.+, idle 10m\)/
    );
    assert.deepEqual(h.closed, []);
  });
}

test('an agent page handed to the user is neither reclaimed nor evicted until the hand-over ends', () => {
  const state = new BrowserGuestStateStore();
  const h = harness();
  fillKept(h);
  const { guest } = h.add('other', 'p', { lastUsedAt: 50 });
  const judge = (now) => {
    if (state.holdsUnfinishedWork(guest, h.sessions.turnLive('other'))) h.unfinished.add(guest);
    else h.unfinished.delete(guest);
    h.reclaimer.sweep(now);
  };
  state.for(guest).handedOver = true;
  h.finish('other', 10_000);
  const later = 10_000 + 15 * 60_000;
  judge(later);
  assert.deepEqual(h.closed, []);
  assert.throws(() => h.reclaimer.admit('req', 1, later), /at most 24 background tabs/);
  assert.deepEqual(h.closed, []);
  state.for(guest).handedOver = false;
  judge(later);
  assert.deepEqual(h.closed, ['other/p']);
});

test('a new turn that only reasons keeps the previous turn pages out of reclaim and eviction', () => {
  const h = harness();
  fillKept(h);
  h.add('other', 'p', { lastUsedAt: 10_000 });
  h.finish('other', 10_000);
  // The runtime's turn-start message: no browser command follows.
  h.sessions.beginTurn('other', 2);
  h.reclaimer.sweep(10_000 + FINISHED_TURN_PAGE_IDLE_MS + 1);
  assert.deepEqual(h.closed, []);
  assert.throws(() => h.reclaimer.admit('req', 1, 10_000 + 4 * 60_000), /session other "p" \(turn in progress/);
  // The turn ending starts the wait again.
  h.sessions.finishTurn('other', 2, 300_000);
  h.reclaimer.sweep(300_000 + FINISHED_TURN_PAGE_IDLE_MS - 1);
  assert.deepEqual(h.closed, []);
});

test('a turn-less command after a finished turn does not reopen it or keep its pages from reclaim', () => {
  const h = harness();
  h.add('s', 'a');
  h.finish('s', 10_000);
  h.sessions.beginTurn('s', 0);
  h.reclaimer.sweep(10_000 + FINISHED_TURN_PAGE_IDLE_MS);
  assert.deepEqual(h.closed, ['s/a']);
});

test('a status/list command after a finished turn does not pin agent-edited pages, an unknown turn end keeps a running turn live, and a running turn keeps its edited page', async () => {
  const sessions = new BrowserSessionRegistry();
  const state = new BrowserGuestStateStore();
  const closed = [];
  let now = 1_000;
  const reclaimer = createBackgroundReclaimer({
    sessions,
    now: () => now,
    isBackgroundBusy: () => false,
    holdsUnfinishedWork: (sessionId, guest) => state.holdsUnfinishedWork(guest, sessions.turnLive(sessionId)),
    close: (sessionId, name, entry) => {
      closed.push(`${sessionId}/${name}`);
      sessions.deleteBackgroundPage(sessionId, name, entry);
    },
  });
  const runner = createBrowserCommandRunner({
    chains: new Map(),
    pendingReads: new Map(),
    execute: async () => ({ text: 'ok' }),
    beginTurn: (sessionId, turnId) => sessions.beginTurn(sessionId, turnId),
    finishTurn: (sessionId, turnId) => {
      sessions.finishTurn(sessionId, turnId, now);
      return 0;
    },
    visibleGuests: () => [],
    lifecycle: { attachDebuggerEagerly() {}, destroyAllBackgroundPages() {} },
  });
  const signal = new AbortController().signal;
  let nextId = 0;
  const addEdited = (sessionId, name) => {
    const guest = { id: ++nextId, isDestroyed: () => false };
    const entry = { window: { isDestroyed: () => false }, guest, lastUsedAt: now, kind: 'agent' };
    sessions.setBackgroundPage(sessionId, name, entry);
    beginEdit(state.for(guest), 'agentEdits')();
    return entry;
  };

  // Genuinely running turn keeps its edited page well past the idle fallback.
  await runner.execute({ action: 'begin_turn', session_id: 'live', turn_id: 1 }, signal);
  addEdited('live', 'form');
  now += BACKGROUND_PAGE_IDLE_MS * 3;
  reclaimer.sweep(now);
  assert.deepEqual(closed, [], 'an agent-edited page of a genuinely running turn stays held');

  // Once the turn finishes, turn-less status and list_tabs commands do not make its page unreclaimable.
  const finishedAt = now;
  await runner.execute({ action: 'finish_turn', session_id: 'live', turn_id: 1 }, signal);
  await runner.execute({ action: 'status', session_id: 'live' }, signal);
  await runner.execute({ action: 'list_tabs', session_id: 'live' }, signal);
  assert.equal(sessions.turnLive('live'), false);
  now = finishedAt + FINISHED_TURN_PAGE_IDLE_MS;
  reclaimer.sweep(now);
  assert.deepEqual(closed, ['live/form']);

  // An end for an unknown turn never recorded as started leaves the newer running turn live and its edited page held.
  await runner.execute({ action: 'begin_turn', session_id: 'ooo', turn_id: 5 }, signal);
  addEdited('ooo', 'draft');
  const unknownEndAt = now;
  await runner.execute({ action: 'finish_turn', session_id: 'ooo', turn_id: 3 }, signal);
  assert.equal(sessions.turnLive('ooo'), true);
  now = unknownEndAt + FINISHED_TURN_PAGE_IDLE_MS;
  reclaimer.sweep(now);
  assert.deepEqual(closed, ['live/form']);

  // Once the running turn itself finishes, its edited page becomes eligible for reclaim.
  const oooFinishedAt = now;
  await runner.execute({ action: 'finish_turn', session_id: 'ooo', turn_id: 5 }, signal);
  assert.equal(sessions.turnLive('ooo'), false);
  now = oooFinishedAt + FINISHED_TURN_PAGE_IDLE_MS;
  reclaimer.sweep(now);
  assert.deepEqual(closed, ['live/form', 'ooo/draft']);
});

test('a forgotten session is not blocked from eviction as a turn in progress', () => {
  const h = harness();
  fillKept(h);
  h.add('gone', 'p', { lastUsedAt: 50 });
  h.sessions.beginTurn('gone', 1);
  h.sessions.forgetTurn('gone');
  h.reclaimer.admit('req');
  assert.deepEqual(h.closed, ['gone/p']);
});

test('a live turn is never evicted for another session', () => {
  const h = harness();
  fillKept(h);
  h.add('other', 'p', { lastUsedAt: 50 });
  h.sessions.beginTurn('other', 1);
  assert.throws(() => h.reclaimer.admit('req'), /session other "p" \(turn in progress/);
});
