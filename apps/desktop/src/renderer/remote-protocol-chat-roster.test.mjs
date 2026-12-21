// The phone's thread list feed (its catalog clock) and the chat adapter: a wired chat call's requests carry that call's claim.
import assert from 'node:assert/strict';
import test from 'node:test';
import { createChatAdapter, createRosterFeed } from './remote-protocol-chat.ts';
import { rowsEqual } from './remote-roster-feed.ts';
import { createCapabilityLane } from '../main/protocol/capability-route.ts';
import { routeService } from '../main/protocol/service-route.ts';
import { coreErrorForWindow } from '../main/protocol/core-error.ts';
import { createThreadRowSummaries, summariesOfThreadRows } from '../main/protocol/thread-rows.ts';
import { normalizedProviderModels } from '../main/desktop-support.ts';
import { remoteToolOutput } from '../main/remote-transcript.ts';
import { createProtocolRouter } from './remote-shim-protocol.ts';
import { DIRECT_KEYS } from '../shared/desktop-api-split.ts';

// The router's call deadline reads the page's timers (remote-shim-call-watch.ts); a Node test has no window.
globalThis.window ??= globalThis;

test('edges reach the phone on the catalog clock: 400 ms after the first, no sooner than 2 s after the last refresh', async () => {
  let now = 10_000;
  const timers = [];
  const published = [];
  const feed = createRosterFeed({
    summaries: (rows) => rows.map((row) => `${row.id}:${row.name}`),
    publish: (rows) => published.push({ at: now, rows }),
    timers: { now: () => now, setTimeout: (run, ms) => timers.push({ due: now + ms, run }) },
  });
  let listener;
  feed.attach({
    call: async () => ({ data: [] }),
    on: (l) => {
      listener = l;
      return () => undefined;
    },
    store: { subscribe: () => () => undefined },
  });
  await feed.list({ call: async () => ({ data: [] }) });
  const edge = (name) =>
    listener({
      type: 'notification',
      notification: { method: 'thread/summary/updated', params: { thread: { id: 's', name } } },
    });
  const moveTo = (at) => {
    const earliest = () => timers.filter((x) => x.due <= at).sort((a, b) => a.due - b.due)[0];
    for (let t = earliest(); t; t = earliest()) {
      timers.splice(timers.indexOf(t), 1);
      now = t.due;
      t.run();
    }
    now = at;
  };
  published.length = 0;
  edge('a');
  moveTo(10_100);
  edge('b');
  moveTo(11_000);
  edge('c');
  moveTo(20_000);
  assert.deepEqual(published, [
    { at: 10_400, rows: ['s:b'] },
    { at: 12_400, rows: ['s:c'] },
  ]);
});

test('each published list is in catalog order and carries over the rows that did not change, a list read again included', async () => {
  const timers = [];
  const published = [];
  const feed = createRosterFeed({
    summaries: createThreadRowSummaries(),
    publish: (rows) => published.push(rows),
    timers: { now: () => 0, setTimeout: (run) => timers.push(run) },
  });
  const at = (id, activityAt, extra) => ({ id, title: id, messageCount: 2, updatedAt: 1, activityAt, ...extra });
  const page = () => ({ data: [at('s_a', 30), at('s_b', 20), at('s_c', 10)] });
  let listener;
  const client = {
    call: async () => page(),
    on: (l) => {
      listener = l;
      return () => undefined;
    },
    store: { subscribe: () => () => undefined },
  };
  feed.attach(client);
  const listed = await feed.list(client);
  const edge = (method, params) => {
    listener({ type: 'notification', notification: { method, params } });
    while (timers.length) timers.shift()();
    return published.at(-1);
  };
  const ids = (rows) => rows.map(({ id }) => id);

  const renamed = edge('thread/summary/updated', { thread: at('s_b', 20, { title: 'Renamed' }) });
  assert.deepEqual(ids(renamed), ['s_a', 's_b', 's_c']);
  assert.equal(renamed[1].title, 'Renamed');
  assert.deepEqual([renamed[0] === listed[0], renamed[2] === listed[2]], [true, true]);

  const moved = edge('thread/summary/updated', { thread: at('s_c', 40) });
  assert.deepEqual(ids(moved), ['s_c', 's_a', 's_b']);
  assert.equal(moved[2], renamed[1]);

  const grown = edge('thread/started', { thread: at('s_d', 25) });
  assert.deepEqual(ids(grown), ['s_c', 's_a', 's_d', 's_b']);
  const shrunk = edge('thread/deleted', { threadId: 's_c' });
  assert.deepEqual(ids(shrunk), ['s_a', 's_d', 's_b']);

  const again = await feed.list(client);
  assert.deepEqual(ids(again), ['s_a', 's_b', 's_c']);
  assert.equal(again[0], listed[0], 'equal to the row held');
  assert.equal(again[1].title, 's_b', 'the listing outranks the row held');
});

test('structural roster diffing skips unchanged edges with differing key order or undefined fields and publishes real changes', async () => {
  let now = 10_000;
  const timers = [];
  const published = [];
  const feed = createRosterFeed({
    summaries: (rows) => rows.map((row) => ({ id: row.id, name: row.name, meta: row.meta })),
    publish: (rows) => published.push(rows),
    timers: { now: () => now, setTimeout: (run, ms) => timers.push({ due: now + ms, run }) },
  });
  let listener;
  feed.attach({
    call: async () => ({ data: [{ id: 's', name: 'init', meta: { tags: ['a'], count: 1 } }] }),
    on: (l) => {
      listener = l;
      return () => undefined;
    },
    store: { subscribe: () => () => undefined },
  });
  await feed.list({
    call: async () => ({ data: [{ id: 's', name: 'init', meta: { tags: ['a'], count: 1 } }] }),
  });
  published.length = 0;

  const flushTimers = () => {
    while (timers.length > 0) {
      const next = timers.shift();
      now = next.due;
      next.run();
    }
  };

  // Same content with reversed key order and explicit undefined: no refresh scheduled or published.
  listener({
    type: 'notification',
    notification: {
      method: 'thread/summary/updated',
      params: { thread: { meta: { count: 1, tags: ['a'] }, name: 'init', id: 's', extra: undefined } },
    },
  });
  assert.equal(timers.length, 0, 'structurally identical edge schedules no refresh');

  // Change inside a nested array triggers a refresh and publish.
  listener({
    type: 'notification',
    notification: {
      method: 'thread/summary/updated',
      params: { thread: { id: 's', name: 'init', meta: { tags: ['a', 'b'], count: 1 } } },
    },
  });
  assert.equal(timers.length, 1, 'nested field change schedules refresh');
  flushTimers();
  assert.deepEqual(published, [[{ id: 's', name: 'init', meta: { tags: ['a', 'b'], count: 1 } }]]);
});

test('rowsEqual checks own properties and does not match inherited prototype keys', () => {
  assert.equal(rowsEqual(JSON.parse('{"__proto__":{}}'), {}), false);
  assert.equal(rowsEqual(JSON.parse('{"__proto__":{}}'), { other: 1 }), false);
  assert.equal(rowsEqual({ toString: Object.prototype.toString }, { other: 1 }), false);
  assert.equal(rowsEqual({ constructor: Object }, {}), false);
  assert.equal(rowsEqual(JSON.parse('{"__proto__":{"a":1}}'), JSON.parse('{"__proto__":{"a":1}}')), true);
});

/** What the chat adapter is handed for a call's scoped client: the desktop's own lane over it, with nothing folded. */
const sharedOf = (handed) => ({
  routeService,
  lane: createCapabilityLane({
    protocol: {
      call: (method, params) => handed.call(method, params),
      snapshot: () => ({ entries: [] }),
      noteUserInput() {},
      respond() {},
      pendingServerRequests: () => [],
    },
  }),
  coreErrorForWindow,
  normalizedProviderModels,
  sessionStateOf: () => undefined,
  foldRows: () => [],
});

// ── PH-1: a wired chat call's requests carry that call's transmission claim ─────────────────────────────────────────────────────────
/** Every request of four chat calls through the real router; `wire` may replace what the adapter is handed. */
async function writtenThrough(wire = (adapter) => adapter) {
  const written = [];
  const client = {
    call: async (method, params, options) => {
      written.push({ method, params, sent: options?.sent });
      return method === 'thread/list' ? { data: [] } : {};
    },
    resumeThread: async (_threadId, _window, options) => {
      written.push({ method: 'thread/resume', sent: options?.sent });
      return {};
    },
    unsubscribeThread: async (_threadId, options) => {
      written.push({ method: 'thread/unsubscribe', sent: options?.sent });
    },
    server: { connection: { device: 'Phone' } },
  };
  const made = [];
  const adapter = createChatAdapter({
    sharedFor: (handed) => {
      made.push(handed);
      return { ...sharedOf(handed), remoteToolOutput };
    },
    remoteSession: () => undefined,
    roster: { summaries: (rows) => summariesOfThreadRows(rows) },
  });
  const host = { ctx: { sessionsCatalog: { publish() {} } }, client: () => client, declareLane() {} };
  const router = createProtocolRouter([wire(adapter, client)], {
    host,
    started: async () => undefined,
    synced: async () => undefined,
    appSynced: async () => undefined,
    probe() {},
    silentSince: () => false,
  });
  await router.call('markSessionRead', ['sess_a', 3, true]);
  await router.call('renameSession', ['sess_a', 'New name']);
  await router.call('listSessions', []);
  await router.call('deleteSession', ['sess_a']).catch(() => undefined);
  return { written, made, client };
}

test('a chat call wired through the router writes every request with its own claim', async () => {
  const { written, made, client } = await writtenThrough();
  for (const request of written)
    assert.equal(typeof request.sent, 'function', `${request.method} carries its call's claim`);
  // Four router calls (markSessionRead, renameSession, listSessions, deleteSession): each has a claim of its own and builds its own adapter.
  assert.equal(new Set(written.map((w) => w.sent)).size, 4, 'each call has a claim of its own');
  assert.equal(made.length, 3, 'the adapter is built per call from the scoped client, not once');
  assert.ok(
    made.every((c) => c !== client),
    "what the adapter was built from is the call's scoped client"
  );
});

// Negative control: the same adapter built once from a captured client (what `install` hands over) loses every claim, so the test above
// would fail for it.
test('negative control: an adapter built once with a captured client writes unclaimed requests', async () => {
  const captured = (adapter, client) => {
    const calls = Object.fromEntries(
      Object.entries(adapter.calls).map(([name, call]) => [
        name,
        (params, host) => call(params, { ...host, client: () => client }),
      ])
    );
    return { ...adapter, calls };
  };
  const { written } = await writtenThrough(captured);
  assert.notEqual(written.length, 0);
  assert.ok(
    written.every((request) => request.sent === undefined),
    'no request carries a claim'
  );
});

// `getSnapshot` answers the host's shell snapshot: null until a start call published one, then that start's blank snapshot with the remote channel as it stands.
test("getSnapshot is null until a start, then the start's blank snapshot with the remote channel as it stands now", async () => {
  let remote;
  const client = {
    call: async (method) => (method === 'project/taskWorkspace' ? { path: 'C:\\ws\\task' } : {}),
    resumeThread: async () => ({}),
    unsubscribeThread: async () => undefined,
    server: { connection: { device: 'Phone' } },
  };
  const adapter = createChatAdapter({
    sharedFor: sharedOf,
    remoteSession: () => remote,
    roster: { summaries: (rows) => summariesOfThreadRows(rows) },
  });
  const host = { ctx: { sessionsCatalog: { publish() {} } }, client: () => client, declareLane() {} };
  assert.equal(await adapter.calls.getSnapshot([], host), null, 'no shell before a start');
  const started = await adapter.calls.startTask([], host);
  assert.equal(started.cwd, 'C:\\ws\\task');
  assert.deepEqual(await adapter.calls.getSnapshot([], host), started);
  remote = { enabled: true, sessionId: 'sess_remote' };
  assert.deepEqual(await adapter.calls.getSnapshot([], host), {
    ...started,
    remoteEnabled: true,
    remoteSessionId: 'sess_remote',
  });
  const other = { ...host, ctx: { sessionsCatalog: { publish() {} } } };
  assert.equal(await adapter.calls.getSnapshot([], other), null, 'another page holds its own shell');
});

test("a pool the core publishes as a stub is read through the router: listAgentPool answers agent/pool/list's rows", async () => {
  const rows = [{ sessionId: 'w1', state: 'running' }];
  const written = [];
  const client = {
    call: async (method, params) => {
      written.push({ method, params });
      return method === 'agent/pool/list' ? rows : {};
    },
    resumeThread: async () => ({}),
    unsubscribeThread: async () => undefined,
    server: { connection: { device: 'Phone' } },
  };
  const adapter = createChatAdapter({
    sharedFor: sharedOf,
    remoteSession: () => undefined,
    roster: { summaries: (list) => summariesOfThreadRows(list) },
  });
  const host = { ctx: { sessionsCatalog: { publish() {} } }, client: () => client, declareLane() {} };
  const router = createProtocolRouter([adapter], {
    host,
    started: async () => undefined,
    synced: async () => undefined,
    appSynced: async () => undefined,
    probe() {},
    silentSince: () => false,
  });
  assert.deepEqual(await router.call('listAgentPool', []), rows);
  assert.deepEqual(written, [{ method: 'agent/pool/list', params: {} }]);
});

// The session calls of the desktop API (DIRECT_KEYS.sessions) the remote page answers itself (remote-shim-api.ts), from
// its own catalogs and state inbox, not over the chat adapter.
const SESSION_CALLS_ON_PAGE = [
  'resyncSessionState',
  'setVisibleSessions',
  'subscribeAgentPool',
  'subscribeSessionDeleted',
  'subscribeSessionState',
  'subscribeSessions',
  'subscribeState',
];
// Optional session calls only the desktop window has: the remote page offers none of them.
const DESKTOP_ONLY_SESSION_CALLS = [
  'deleteAgentMemory',
  'listAgentMemory',
  'previewSession',
  'readSessionAttachment',
  'readSessionRecord',
  'subscribeRelayPayloadRefused',
];
const SESSION_CALLS_ELSEWHERE = [...SESSION_CALLS_ON_PAGE, ...DESKTOP_ONLY_SESSION_CALLS];
// What the chat adapter answers beside the session calls: the secret reply, the capability read, the three start calls, and two calls of
// its own (a transcript item read, a fresh recovery of a thread's state).
const CHAT_CALLS_BESIDES = [
  'provideSecretInput',
  'readCapabilities',
  'startProject',
  'startProjectTask',
  'startTask',
  'readTranscriptItem',
  'refreshSessionState',
];

test('the adapter the switch point loads claims exactly the chat calls the desktop API names, each as a function', async () => {
  const { adapter } = await import('./remote-protocol-chat.ts');
  assert.equal(adapter.group, 'chat');
  const expected = [
    ...DIRECT_KEYS.sessions.filter((name) => !SESSION_CALLS_ELSEWHERE.includes(name)),
    ...CHAT_CALLS_BESIDES,
  ];
  for (const name of expected) assert.equal(typeof adapter.calls[name], 'function', name);
  assert.deepEqual(Object.keys(adapter.calls).sort(), [...expected].sort());
});

test('each session call the chat adapter leaves out is answered on the remote page, or one the page does not offer', async (t) => {
  const { adapter } = await import('./remote-protocol-chat.ts');
  const { createRemoteApi } = await import('./remote-shim-api.ts');
  // The page listens on its window as it is made.
  const events = new EventTarget();
  const previous = { add: window.addEventListener, remove: window.removeEventListener };
  window.addEventListener = events.addEventListener.bind(events);
  window.removeEventListener = events.removeEventListener.bind(events);
  t.after(() => {
    window.addEventListener = previous.add;
    window.removeEventListener = previous.remove;
  });
  // What the page routes to the phone's adapters, by method.
  const routed = [];
  const held = { subscribe: () => () => {} };
  const page = createRemoteApi({
    peerRouteEffortAuto: true,
    stateListeners: new Set(),
    sessionsCatalog: held,
    agentsCatalog: held,
    sessionInbox: held,
    viewSettledListeners: new Set(),
    sessionDeletedListeners: new Set(),
    phone: { follows: () => true, setVisibleSessions: async () => true },
    call: async (method) => {
      routed.push(method);
    },
  });
  const args = { resyncSessionState: ['s1', { fresh: true }], setVisibleSessions: [['s1']] };
  for (const name of SESSION_CALLS_ELSEWHERE)
    assert.ok(DIRECT_KEYS.sessions.includes(name), `${name} is a session call`);
  for (const name of SESSION_CALLS_ON_PAGE) {
    routed.length = 0;
    await page[name](...(args[name] ?? [() => {}]));
    assert.equal(routed.includes(name), false, `the page answers ${name} itself`);
    for (const method of routed) {
      assert.equal(typeof adapter.calls[method], 'function', `${name} routes ${method} to an adapter that serves it`);
    }
  }
  for (const name of DESKTOP_ONLY_SESSION_CALLS) assert.equal(page[name], undefined, `the page offers no ${name}`);
});
