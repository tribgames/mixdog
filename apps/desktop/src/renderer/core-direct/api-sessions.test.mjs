// The sessions group over a fake client: every key sends the requests main's IPC handler sent for the same call (the
// shared lanes are the same ones the DesktopServiceClient ran), shapes its answer as the handler did, and the state
// lanes deliver what ipc-state-bridge.ts delivered, minus the wire.
import assert from 'node:assert/strict';
import test from 'node:test';

import { ClientFailure, sessionReducer } from '../../../../../packages/protocol-client/src/index.ts';
import { createDirectContext } from './context.ts';
import { createRendererConnection } from './renderer-connection.ts';
import { createSessionsApi } from './api-sessions.ts';

const tick = () => new Promise((resolve) => setTimeout(resolve, 0));
const S1 = 'session_1';
const S2 = 'session_2';
const DIGEST = 'a'.repeat(64);

function fakeClient(answer) {
  const calls = [];
  const listeners = new Set();
  const storeListeners = new Set();
  const sections = new Map();
  const folds = new Map();
  const followed = new Set();
  const restoring = new Set();
  const snapshotPending = new Set();
  const replayPending = new Set();
  const requests = [];
  return {
    calls,
    sections,
    folds,
    restoring,
    snapshotPending,
    replayPending,
    requests,
    status: { state: 'ready' },
    server: { connection: { device: 'Desk PC' } },
    store: {
      sections: (name) => [...sections.values()].filter((e) => e.section === name),
      section: (name, key) =>
        sections.get(`${name}:${key ?? ''}`) ?? [...sections.values()].find((e) => e.section === name),
      thread: (id) => folds.get(id),
      appFeed: () => ({ epoch: 'e1' }),
      subscribe: (l) => {
        storeListeners.add(l);
        return () => storeListeners.delete(l);
      },
    },
    async call(method, params) {
      calls.push({ method, params });
      return answer(method, params);
    },
    notify: () => undefined,
    subscribeApp: async () => undefined,
    resumeThread: async (threadId, window) => {
      calls.push({ method: 'thread/resume', params: { threadId, window } });
      followed.add(threadId);
      folds.set(threadId, {
        feed: { id: threadId, epoch: 'e1', seq: 1 },
        order: 1,
        state: sessionReducer.initial({ thread: { id: threadId }, items: [] }),
      });
      queueMicrotask(() =>
        storeListeners.forEach((l) => {
          l({ type: 'thread', threadId });
        })
      );
      return {};
    },
    threadSubscription: (threadId) => ({
      followed: followed.has(threadId),
      held: false,
      restoring: restoring.has(threadId),
      snapshotPending: snapshotPending.has(threadId),
      replayPending: replayPending.has(threadId),
      restoresStarted: 0,
      connection: 1,
    }),
    feedPosition: (threadId) => {
      const fold = folds.get(threadId);
      return fold && { epoch: fold.feed.epoch, seq: fold.feed.seq, order: fold.order };
    },
    unsubscribeThread: async (threadId) => {
      followed.delete(threadId);
      folds.delete(threadId);
      calls.push({ method: 'thread/unsubscribe', params: { threadId } });
    },
    respond: () => undefined,
    pendingServerRequests: () => requests,
    on: (l) => {
      listeners.add(l);
      return () => listeners.delete(l);
    },
    close: async () => undefined,
    emitStore: (change) =>
      storeListeners.forEach((l) => {
        l(change);
      }),
    emit: (event) =>
      listeners.forEach((l) => {
        l(event);
      }),
  };
}

const defaults = (method, params) => {
  if (method === 'config/value/write') return { values: [params.value] };
  if (method === 'project/taskWorkspace') return { path: 'C:/task' };
  if (method === 'thread/delete') return {};
  if (method === 'model/list') return [];
  if (method === 'thread/fork') return { thread: { id: S2 }, messages: 1, provider: 'p', model: 'm' };
  if (method === 'desktop/attachment/resolve')
    return {
      attachment: { id: DIGEST, mimeType: 'image/png' },
      bytes: 3,
      viewName: 'a.png',
      dataUrl: 'data:image/png;base64,AAAA',
    };
  return true;
};

async function opened(answer = defaults) {
  const client = fakeClient(answer);
  const connection = createRendererConnection({ open: async () => client });
  await connection.start();
  const ctx = createDirectContext(connection);
  return { client, ctx, api: createSessionsApi(ctx) };
}
const sent = (client) => client.calls.map((c) => [c.method, c.params]);

test("the window's prompt the core fenced unrun is sent again through the connection", async () => {
  let fences = 1;
  const { client, api } = await opened(async (method, params) => {
    if (method === 'turn/start' && fences-- > 0) throw new ClientFailure({ kind: 'opNotApplied', opId: 'op-1' });
    return defaults(method, params);
  });
  assert.equal(await api.submitToSession(S1, 'hi', { id: 'sub1' }), true);
  assert.equal(client.calls.filter((c) => c.method === 'turn/start').length, 2);
});

test("subscribeSessionDeleted tells each of the core's thread/deleted as it arrives, and nothing else", async () => {
  const { client, api } = await opened();
  const deleted = [];
  const off = api.subscribeSessionDeleted((id) => deleted.push(id));
  const note = (method, params) => client.emit({ type: 'notification', notification: { method, params } });
  note('thread/archived', { threadId: S2 });
  note('thread/deleted', { threadId: S1 });
  assert.deepEqual(deleted, [S1], 'on the first event');
  off();
  note('thread/deleted', { threadId: S2 });
  assert.deepEqual(deleted, [S1]);
});

test('requests equal what the IPC handlers sent', async () => {
  const cases = [
    [
      'markSessionRead',
      [S1, 4, undefined],
      [['thread/readState/update', { threadId: S1, messageCount: 4, consumedUnread: false }]],
    ],
    [
      'markSessionRead',
      [S1, 4, true],
      [['thread/readState/update', { threadId: S1, messageCount: 4, consumedUnread: true }]],
    ],
    ['searchSessionContent', [' needle '], [['thread/search', { query: 'needle' }]]],
    ['listAgentPool', [], [['agent/pool/list', {}]]],
    ['renameSession', [S1, 'Title'], [['thread/name/set', { threadId: S1, title: 'Title' }]]],
    ['setSessionArchived', [S1, true], [['thread/archive', { threadId: S1 }]]],
    ['setSessionArchived', [S1, false], [['thread/unarchive', { threadId: S1 }]]],
    ['setSessionFavorite', [S1, true], [['thread/metadata/update', { threadId: S1, favorite: true }]]],
    ['setSessionProject', [S1, 'C:/p'], [['thread/metadata/update', { threadId: S1, projectPath: 'C:/p' }]]],
    ['deleteSession', [S1], [['thread/delete', { threadId: S1 }]]],
    [
      'continueSessionInModel',
      [S1, { provider: 'p', model: 'm' }],
      [['thread/continueInModel', { threadId: S1, route: { provider: 'p', model: 'm' } }]],
    ],
    ['scheduleQuotaResume', [S1], [['thread/quotaResume/schedule', { threadId: S1 }]]],
    ['cancelQuotaResume', [S1], [['thread/quotaResume/cancel', { threadId: S1 }]]],
    ['setQuotaAutoResume', [false], [['config/value/write', { path: 'quotaAutoResume', value: false }]]],
    ['getTaskWorkspace', [], [['project/taskWorkspace', {}]]],
    ['openAgentHome', [' bot '], [['agent/home/open', { agentId: 'bot' }]]],
    ['resetAgentHome', ['bot'], [['agent/home/reset', { agentId: 'bot' }]]],
    ['listAgentMemory', ['bot'], [['agent/memory/list', { agentId: 'bot' }]]],
    [
      'deleteAgentMemory',
      ['bot', { id: 'm1', indexRevision: 7 }],
      [['agent/memory/delete', { agentId: 'bot', entryId: 'm1', indexRevision: 7 }]],
    ],
    ['agentRoomAction', ['continue', ['r1']], [['room/continue', { input: { roomId: 'r1' } }]]],
    ['agentRoomAction', ['leave', undefined], [['room/leave', { input: { roomId: undefined } }]]],
    ['listProviderModels', [], [['model/list', {}]]],
    ['listProviderModels', [{ force: true }], [['model/list', { force: true }]]],
    [
      'submitToSession',
      [S1, 'hi', { id: 'sub1', priority: 'now', device: 'x' }],
      [
        [
          'turn/start',
          { threadId: S1, input: { prompt: 'hi', options: { priority: 'now', clientSubmissionId: 'sub1' } } },
        ],
      ],
    ],
    ['submitToSession', [S1, 'hi'], [['turn/start', { threadId: S1, input: { prompt: 'hi', options: {} } }]]],
    [
      'abortSession',
      [S1, { restorePrompt: true, submissionId: 'x' }],
      [['turn/interrupt', { threadId: S1, restorePrompt: true, submissionId: 'x' }]],
    ],
    ['abortSession', [S1], [['turn/interrupt', { threadId: S1 }]]],
    [
      'inheritSession',
      [S1, null, { compact: true }],
      [
        ['thread/fork', { threadId: S1, compact: true }],
        ['thread/resume', { threadId: S2, window: { lastItems: 32 } }],
      ],
    ],
    [
      'inheritSession',
      [S1],
      [
        ['thread/fork', { threadId: S1, compact: false }],
        ['thread/resume', { threadId: S2, window: { lastItems: 32 } }],
      ],
    ],
  ];
  for (const [key, args, expected] of cases) {
    const { client, api } = await opened();
    await api[key](...args);
    assert.deepEqual(sent(client), expected, `${key}(${JSON.stringify(args)})`);
  }
});

test('a standing grant is announced after the approval is accepted, a one-time answer is not', async () => {
  const answer = (method) => (method === 'thread/approval/answer' ? { accepted: true } : defaults(method));
  const ask = [{ id: 'r1', method: 'item/tool/requestApproval', params: { threadId: S1 } }];
  const always = await opened(answer);
  always.client.pendingServerRequests = () => ask;
  assert.equal(
    await always.api.resolveToolApprovalForSession(S1, ' r1 ', {
      approved: true,
      remember: 'always',
      reply: ' ok ',
      device: 'x',
    }),
    true
  );
  await tick();
  assert.deepEqual(sent(always.client), [
    [
      'thread/approval/answer',
      { threadId: S1, approvalId: 'r1', result: { approved: true, remember: 'always', reply: 'ok' } },
    ],
    ['ui/settings/announce', { scope: 'permissions' }],
  ]);
  const once = await opened(answer);
  once.client.pendingServerRequests = () => ask;
  assert.equal(await once.api.resolveToolApprovalForSession(S1, 'r1', { approved: true, remember: 'once' }), true);
  await tick();
  assert.equal(
    once.client.calls.some((c) => c.method === 'ui/settings/announce'),
    false
  );
});

test('a followed session publishes only while it is visible and is released with a null frame when it leaves', async () => {
  const { client, api } = await opened();
  const seen = [];
  api.subscribeSessionState((u) => seen.push([u.sessionId, u.snapshot === null ? null : 'state']));
  await api.setVisibleSessions([S1]);
  await tick();
  assert.deepEqual(seen, [[S1, 'state']]);
  // A thread this window does not show publishes nothing, though its fold changed.
  client.emitStore({ type: 'thread', threadId: S2 });
  assert.deepEqual(seen, [[S1, 'state']]);
  await api.setVisibleSessions([S2]);
  await tick();
  assert.deepEqual(seen, [
    [S1, 'state'],
    [S1, null],
    [S2, 'state'],
  ]);
});

test('a session whose registration went empty and back is delivered again: a new baseline, then live frames', async () => {
  const { client, api } = await opened();
  const seen = [];
  api.subscribeSessionState((u) => seen.push([u.sessionId, u.snapshot === null ? null : 'state']));
  await api.setVisibleSessions([S1]);
  await tick();
  assert.deepEqual(seen, [[S1, 'state']]);
  // The empty set releases the window's baseline at once and the lane lets S1 go; showing it again resumes it.
  await Promise.all([api.setVisibleSessions([]), api.setVisibleSessions([S1])]);
  await tick();
  assert.deepEqual(seen.slice(0, 2), [
    [S1, 'state'],
    [S1, null],
  ]);
  assert.deepEqual(seen.at(-1), [S1, 'state'], 'the shown session has a state again');
  // Live frames reach it.
  const delivered = seen.length;
  folding(client, S1, [row('m1', 'live')]);
  client.emitStore({ type: 'thread', threadId: S1 });
  assert.equal(seen.length, delivered + 1);
});

test('showing an already followed session delivers its hidden fold without another resume', async () => {
  const { client, api } = await opened();
  await client.resumeThread(S2, { lastItems: 32 });
  client.calls.length = 0;
  const seen = [];
  api.subscribeSessionState((update) => seen.push(update));
  folding(client, S2, [row('held', 'already followed')]);
  client.emitStore({ type: 'thread', threadId: S2 });
  assert.deepEqual(seen, []);
  await api.setVisibleSessions([S2]);
  await api.setVisibleSessions([S2]);
  assert.deepEqual(
    seen.map(({ frameSource, snapshot }) => [frameSource, snapshot.items[0].id]),
    [['live', 'held']]
  );
  assert.deepEqual(sent(client), []);
});

test('an approval during snapshot restore is delivered with the replacement transcript, not the old fold', async () => {
  const { client, api } = await opened();
  await client.resumeThread(S2, { lastItems: 32 });
  folding(client, S2, [row('old', 'before reconnect')]);
  client.calls.length = 0;
  client.restoring.add(S2);
  const seen = [];
  api.subscribeSessionState(({ snapshot }) => seen.push([snapshot.items[0].id, snapshot.toolApproval]));
  await api.setVisibleSessions([S2]);
  client.restoring.delete(S2);
  client.snapshotPending.add(S2);
  client.emitStore({ type: 'subscription', feedId: S2, state: 'restored' });
  const approval = { kind: 'shell', command: 'ls' };
  client.requests.push({
    id: 7,
    method: 'item/tool/requestApproval',
    params: { threadId: S2, order: 1, card: approval },
  });
  client.emitStore({ type: 'thread', threadId: S2 });
  assert.deepEqual(seen, []);
  folding(client, S2, [row('fresh', 'after reconnect')]);
  client.snapshotPending.delete(S2);
  client.emitStore({ type: 'thread', threadId: S2 });
  assert.deepEqual(seen, [['fresh', approval]]);
  assert.deepEqual(sent(client), []);
});

// The patch chain of the removed preload decoder (session-state.test.mjs) is gone: the lane publishes whole states, so a
// window that missed frames, or whose feed was resumed after a gap, is rebuilt from the whole fold, never from a delta.
const folding = (client, id, items) =>
  client.folds.set(id, {
    feed: { id, epoch: 'e1', seq: 1 },
    order: 1,
    state: sessionReducer.initial({ thread: { id }, items }),
  });
const row = (id, text) => ({ type: 'agentMessage', id, text, meta: {} });

test('a feed resumed after a gap replaces the window state with the whole new fold', async () => {
  const { client, api } = await opened();
  const seen = [];
  api.subscribeSessionState((u) => seen.push(u));
  await api.setVisibleSessions([S1]);
  await tick();
  assert.equal(seen.length, 1);
  const before = seen[0].snapshot.items.length;
  // The library lost frames and folded a fresh snapshot: none of the earlier rows is carried over by a patch.
  folding(client, S1, [row('x1', 'one'), row('x2', 'two')]);
  client.emitStore({ type: 'thread', threadId: S1 });
  assert.equal(seen.length, 2);
  assert.equal(seen[1].frameSource, 'live');
  assert.equal(seen[1].snapshot.items.length, 2);
  assert.notEqual(seen[1].snapshot.items.length, before);
});
