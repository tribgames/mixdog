import assert from 'node:assert/strict';
import test from 'node:test';

import { waitUntil } from './bounded-wait.mjs';
import { loginTakeoverOf } from './browser/login-takeover-snapshot.ts';
import { beginComputerOperation } from './human-only-approval.ts';
import { createTakeoverFeed } from './takeover-feed.ts';
import { createTakeoverGate } from './takeover-gate.ts';
import { createTakeoverState } from './takeover-state.ts';

const screenHeld = () => {
  try {
    beginComputerOperation()();
    return false;
  } catch {
    return true;
  }
};

/** The window process's takeover wiring over the real gate, fed the way the core feeds it: server requests. */
function rig(options = {}) {
  const gate = createTakeoverGate();
  const calls = [];
  const published = [];
  const told = [];
  const browser = {
    openTakeoverPage: async (sessionId, page) => {
      calls.push(['open', sessionId, page.id]);
      return options.opened ?? { status: 'shown', tabId: page.tab };
    },
    endTakeoverPage: (sessionId, id, done) => calls.push(['end', sessionId, id, done]),
  };
  const takeovers = createTakeoverState({
    gate,
    loginOf: loginTakeoverOf,
    ready: (sessionId, id) => gate.ready(sessionId, id),
    browser: () => browser,
    ensureBrowser: async () => browser,
    capture: (sessionId, page) => {
      calls.push(['capture', sessionId, page]);
      return options.capture?.() ?? true;
    },
    publish: (state) => published.push(structuredClone(state)),
    tell: (state) => told.push(state),
    onOpenFailed: (...args) => calls.push(['open-failed', ...args]),
  });
  const feed = createTakeoverFeed(takeovers.onState);
  const request = (id, params) =>
    feed.onEvent({ type: 'serverRequest', request: { id, method: 'item/tool/requestApproval', params } });
  const resolved = (id, threadId, resolution = { kind: 'timedOut', at: 1 }) =>
    feed.onEvent({ type: 'serverRequestResolved', params: { requestId: id, threadId, resolution } });
  const held = (sessionId) => {
    try {
      gate.assertFree(sessionId);
      return false;
    } catch {
      return true;
    }
  };
  return { gate, takeovers, feed, calls, published, told, request, resolved, held, dispose: () => gate.dispose() };
}

const takeover = (extra = {}, params = {}) => ({
  kind: 'takeover',
  threadId: 'T',
  turnId: 'r1',
  takeover: { surface: 'browser', instructions: 'sign in', tab: 'p1', ...extra },
  expiresAt: Date.now() + 900_000,
  ...params,
});
const LOGIN = 'https://login.example.com/';
const signIn = (params = {}, extra = {}) => takeover({ purpose: 'login', url: LOGIN, ...extra }, params);
const DONE = { kind: 'decided', decision: { approved: true } };
const CANCELLED = { kind: 'decided', decision: { approved: false } };

test('a takeover card the core times out ends the page it handed over and frees the session', async () => {
  const { calls, published, request, resolved, held, dispose } = rig();
  request('a1', takeover());
  assert.equal(held('T'), true);
  assert.equal(held('U'), false, 'another session keeps working');
  await waitUntil(() => calls.some((call) => call[0] === 'open'), 'the page to open by itself');
  assert.deepEqual(calls, [
    ['capture', 'T', { id: 'a1', tab: 'p1', url: '', login: false }],
    ['open', 'T', 'a1'],
  ]);
  calls.length = 0;
  // The core's 15-minute deadline passed: `serverRequest/resolved` with the timedOut resolution.
  resolved('a1', 'T');
  assert.deepEqual(calls, [['end', 'T', 'a1', false]], 'the handed-over page is ended, not finished');
  assert.equal(held('T'), false);
  assert.deepEqual(published, [], 'only a sign-in has a state for its card');
  dispose();
});

test('a screen takeover that expires gives the screen back', async () => {
  const { request, resolved, dispose } = rig();
  request('s1', takeover({ surface: 'computer' }));
  await waitUntil(screenHeld, 'the screen to be held');
  assert.throws(() => beginComputerOperation()(), /human-only approval is pending/);
  resolved('s1', 'T');
  await waitUntil(() => !screenHeld(), 'the screen to be given back');
  assert.doesNotThrow(() => beginComputerOperation()());
  dispose();
});

test("a sign-in waits for its card and opens by the card's id; its state is there from the start and goes with it", async () => {
  const { takeovers, calls, published, told, request, resolved, dispose } = rig();
  request(7, signIn({ threadId: 'sess_task', order: 7, card: { id: 'itm_card7', kind: 'takeover' } }));
  assert.deepEqual(calls, [['capture', 'sess_task', { id: 'itm_card7', tab: 'p1', url: LOGIN, login: true }]]);
  assert.deepEqual(published, [{ sess_task: { id: 'itm_card7', opened: false } }]);
  assert.deepEqual(told, [{ sessionId: 'sess_task', id: 'itm_card7', opened: false }]);
  assert.deepEqual(await takeovers.open('sess_task', 'itm_card7'), { status: 'shown', tabId: 'p1' });
  assert.equal((await takeovers.open('sess_task', '7')).status, 'shown', 'or by the request');
  assert.equal((await takeovers.open('sess_task', 'itm_old')).status, 'failed');
  assert.equal((await takeovers.open('sess_other', 'itm_card7')).status, 'failed');
  assert.deepEqual(
    calls.filter(([name]) => name === 'open'),
    [
      ['open', 'sess_task', 'itm_card7'],
      ['open', 'sess_task', 'itm_card7'],
    ]
  );
  // What the browser reports of the page reaches every client and this PC's own window.
  takeovers.pageChanged('sess_task', { id: 'itm_card7', opened: true, refusedProvider: 'Google' });
  takeovers.pageChanged('sess_task', { id: 'itm_old', opened: true, tabGone: true });
  assert.deepEqual(published.at(-1), { sess_task: { id: 'itm_card7', opened: true, refusedProvider: 'Google' } });
  resolved(7, 'sess_task', DONE);
  assert.deepEqual(calls.at(-1), ['end', 'sess_task', 'itm_card7', true]);
  assert.deepEqual(published.at(-1), {});
  assert.deepEqual(told.at(-1), { sessionId: 'sess_task', id: 'itm_card7', opened: false });
  assert.equal((await takeovers.open('sess_task', 'itm_card7')).status, 'failed', 'nothing left to open');
  dispose();
});

test('done, cancelled and timed out are told apart by the resolution of the request itself', () => {
  const { calls, request, resolved, dispose } = rig();
  const ends = [
    [DONE, true],
    [CANCELLED, false],
    [{ kind: 'cancelled' }, false],
    [{ kind: 'withdrawn' }, false],
    [{ kind: 'timedOut', at: 1 }, false],
  ];
  for (const [index, [resolution, done]] of ends.entries()) {
    request(index, signIn());
    resolved(index, 'T', resolution);
    assert.deepEqual(calls.at(-1), ['end', 'T', String(index), done], resolution.kind);
  }
  dispose();
});

test("two sessions' hand-overs end apart, whichever is settled first", () => {
  const { calls, published, request, resolved, held, dispose } = rig();
  request('a1', signIn({ threadId: 'A' }));
  request('b1', signIn({ threadId: 'B' }));
  assert.deepEqual(Object.keys(published.at(-1)), ['A', 'B']);
  calls.length = 0;
  // A resolution names its request; the session it is told with decides nothing.
  resolved('b1', 'A', DONE);
  assert.deepEqual(calls, [['end', 'B', 'b1', true]]);
  assert.deepEqual([held('A'), held('B')], [true, false]);
  assert.deepEqual(published.at(-1), { A: { id: 'a1', opened: false } });
  dispose();
});

test("a session's later takeover waits for the one it has, however the later one is settled", () => {
  const { calls, published, request, resolved, held, dispose } = rig();
  request('l1', signIn({ order: 1 }));
  request('l2', signIn({ order: 2 }, { tab: 'p2' }));
  request('l3', signIn({ order: 3 }, { tab: 'p3' }));
  assert.deepEqual(
    calls.map(([name, , page]) => [name, page.id]),
    [['capture', 'l1']],
    'the page the user is on is not taken away'
  );
  resolved('l2', 'T', CANCELLED);
  assert.equal(calls.length, 1, 'a card further down is dismissed: the open one stays');
  assert.equal(published.at(-1).T.id, 'l1');
  resolved('l1', 'T', DONE);
  assert.deepEqual(calls.slice(1), [
    ['end', 'T', 'l1', true],
    ['capture', 'T', { id: 'l3', tab: 'p3', url: LOGIN, login: true }],
  ]);
  assert.equal(published.at(-1).T.id, 'l3');
  assert.equal(held('T'), true);
  resolved('l3', 'T', DONE);
  assert.equal(held('T'), false);
  dispose();
});

test('a request offered again after a reconnect starts nothing twice; one settled meanwhile ends', () => {
  const { feed, calls, request, held, dispose } = rig();
  const card = (id) => ({ card: { id: `itm_${id}`, kind: 'takeover' } });
  request('a1', signIn({ threadId: 'A' }));
  request('b1', signIn({ threadId: 'B', ...card('b1') }));
  request('c1', signIn({ threadId: 'C', ...card('c1') }));
  const followed = feed.following();
  request('a1', signIn({ threadId: 'A' }));
  // Asked after the connection came back: not among those compared.
  request('d1', signIn({ threadId: 'D' }));
  calls.length = 0;
  // The core names a takeover it holds by its card.
  feed.reconcile(followed, ['a1'], [{ sessionId: 'B', takeoverId: 'itm_b1', step: 'sign in', surface: 'browser' }]);
  assert.deepEqual(calls, [['end', 'C', 'itm_c1', false]]);
  assert.deepEqual(['A', 'B', 'C', 'D'].map(held), [true, true, false, true]);
  dispose();
});

test('a window that starts over is told of every sign-in still open', () => {
  const { takeovers, told, request, resolved, dispose } = rig();
  request('a1', signIn({ threadId: 'A' }));
  request('b1', signIn({ threadId: 'B' }));
  takeovers.pageChanged('B', { id: 'b1', opened: true, tabGone: true });
  resolved('a1', 'A', DONE);
  told.length = 0;
  takeovers.retell();
  assert.deepEqual(told, [{ sessionId: 'B', id: 'b1', opened: true, tabGone: true }]);
  dispose();
});

test('a tab that cannot be handed over leaves nothing open; a page that does not open is reported', async () => {
  const declined = rig({ capture: () => false });
  declined.request('l1', signIn());
  assert.deepEqual(declined.published.at(-1), {});
  assert.equal((await declined.takeovers.open('T', 'l1')).status, 'failed');
  declined.dispose();
  const failing = rig({ opened: { status: 'failed', message: 'no page' } });
  failing.request('a1', takeover());
  await waitUntil(() => failing.calls.some(([name]) => name === 'open-failed'), 'the failure to be reported');
  assert.deepEqual(failing.calls.at(-1), ['open-failed', 'T', 'a1', 'no page']);
  failing.dispose();
});

test('the page binding of a card goes with the card, except where its value is still to be filled', () => {
  const closed = [];
  const feed = createTakeoverFeed(
    () => {},
    (bindingId) => closed.push(bindingId)
  );
  const ask = (id, params) => feed.onEvent({ type: 'serverRequest', request: { id, params } });
  const settle = (requestId, resolution) =>
    feed.onEvent({ type: 'serverRequestResolved', params: { requestId, resolution } });
  ask('s1', { kind: 'secret', threadId: 'T', secret: { requestId: 'secret_1' } });
  settle('s1', CANCELLED);
  ask('s2', { kind: 'secret', threadId: 'T', secret: { requestId: 'secret_2' } });
  settle('s2', DONE);
  ask('l1', signIn({}, { fillId: 'secret_3' }));
  settle('l1', DONE);
  assert.deepEqual(closed, ['secret_1', 'secret_3']);
  const value = { fillId: 'secret_5', value: { requestId: 'secret_step-1', name: 'token' } };
  ask('l2', signIn({}, value));
  settle('l2', DONE);
  assert.deepEqual(closed.splice(2), ['secret_5'], 'the value a finished takeover ended in is still to be filled');
  const instead = { kind: 'decided', decision: { approved: false, response: 'instead', reply: 'no' } };
  for (const answer of [CANCELLED, instead]) {
    ask('l3', signIn({}, value));
    settle('l3', answer);
    assert.deepEqual(closed.splice(2), ['secret_5', 'secret_step-1']);
  }
  ask('s4', { kind: 'secret', threadId: 'T', secret: { requestId: 'secret_4' } });
  feed.reconcile(feed.following(), [], []);
  assert.deepEqual(closed.at(-1), 'secret_4', 'settled while the core was away');
});

test('requests that are no takeover, name no session or were never seen are ignored', () => {
  const { calls, request, resolved, held, dispose } = rig();
  request('c1', { kind: 'secret', threadId: 'T', secret: {} });
  request('c2', { command: 'ls', threadId: 'T' });
  request('c3', { kind: 'takeover', takeover: { surface: 'browser' } });
  resolved('c1', 'T');
  resolved('unknown', 'T');
  assert.deepEqual(calls, []);
  assert.equal(held('T'), false);
  dispose();
});
