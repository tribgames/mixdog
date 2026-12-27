import assert from 'node:assert/strict';
import test from 'node:test';

import { DesktopServiceClient } from './desktop-service-client.ts';
import { createCapabilityLane } from './protocol/capability-route.ts';

// The session methods a window calls on a core connection. The lane is the whole path, so each method is one core
// request and no local service is reached. The window's rename is the renderer's core-direct `renameSession` (renderer/core-direct/api-sessions.ts: this capability, errors mapped by withDirectErrors); the title's own checks are the lane's and the core's.
const SESSION = `sess_desktop_${'a'.repeat(64)}`;
const notAvailable = Object.assign(new Error('rpc'), {
  detail: { kind: 'rpc', data: { reason: 'domainError', domain: 'thread', message: 'Session is not available.' } },
});

function coreClient({ refuse = false, config = undefined, answer = async () => ({ ok: true }) } = {}) {
  const calls = [];
  const protocol = {
    // The core publishes each subtree of `config` as an entry of its own, keyed by the subtree's name.
    snapshot: () => ({
      status: 'ready',
      entries: Object.entries(config ?? {}).map(([key, value]) => ({ section: 'config', key, value })),
    }),
    noteUserInput() {},
    onEvent: () => () => undefined,
    call: async (method, params) => {
      calls.push({ method, params });
      if (method === 'thread/read') return { thread: { id: params.threadId }, state: {}, items: [], hasOlder: false };
      if (method === 'thread/name/set' && refuse) throw notAvailable;
      return answer(method, params);
    },
  };
  const client = new DesktopServiceClient({
    connect() {
      throw new Error('a local service must not be reached');
    },
    sessionOptions: () => ({}),
    capabilityLane: createCapabilityLane({ protocol }),
  });
  return { calls, client };
}

test('favorite, project and archive are thread metadata and archive requests of the core; the core cascades the archive', async () => {
  const { calls, client } = coreClient();
  await client.setSessionFavorite(SESSION, true);
  await client.setSessionProject(SESSION, '/work/project');
  await client.setSessionProject(SESSION, '');
  await client.setSessionArchived(SESSION, true);
  await client.setSessionArchived(SESSION, false);
  assert.deepEqual(calls, [
    { method: 'thread/metadata/update', params: { threadId: SESSION, favorite: true } },
    { method: 'thread/metadata/update', params: { threadId: SESSION, projectPath: '/work/project' } },
    { method: 'thread/metadata/update', params: { threadId: SESSION, projectPath: '' } },
    { method: 'thread/archive', params: { threadId: SESSION } },
    { method: 'thread/unarchive', params: { threadId: SESSION } },
  ]);
});

test('stopShellJob and releaseShellJob answer as the host did, a failure included', async () => {
  const replies = {
    'thread/backgroundTerminals/terminate': { stopped: false, finished: true, error: 'done already' },
    'thread/backgroundTerminals/release': { released: true },
  };
  const { calls, client } = coreClient({ answer: async (method) => replies[method] });
  assert.deepEqual(await client.stopShellJob(SESSION, 't1'), { stopped: false, finished: true, error: 'done already' });
  assert.deepEqual(await client.releaseShellJob(SESSION, 't1'), { released: true });
  assert.deepEqual(calls, [
    { method: 'thread/backgroundTerminals/terminate', params: { threadId: SESSION, taskId: 't1' } },
    { method: 'thread/backgroundTerminals/release', params: { threadId: SESSION, taskId: 't1' } },
  ]);
  const empty = coreClient({ answer: async () => ({ stopped: false }) });
  assert.deepEqual(await empty.client.stopShellJob(SESSION, 't1'), {
    stopped: false,
    error: 'The job was not stopped.',
  });
  assert.deepEqual(await coreClient({ answer: async () => ({}) }).client.releaseShellJob(SESSION, 't1'), {
    released: false,
    error: 'The job was not released.',
  });
  const failing = coreClient({
    answer: async () => {
      throw new Error('core busy');
    },
  });
  assert.deepEqual(await failing.client.stopShellJob(SESSION, 't1'), { stopped: false, error: 'core busy' });
  assert.deepEqual(await failing.client.releaseShellJob(SESSION, 't1'), { released: false, error: 'core busy' });
});

test('deleteSession is thread/delete, and a session the core does not have is a no-op as in Node', async () => {
  const { calls, client } = coreClient();
  await client.deleteSession(SESSION);
  assert.deepEqual(calls, [{ method: 'thread/delete', params: { threadId: SESSION } }]);
  const missing = Object.assign(new Error('rpc'), { detail: { kind: 'rpc', data: { reason: 'threadNotFound' } } });
  const gone = coreClient({
    answer: async () => {
      throw missing;
    },
  });
  await gone.client.deleteSession(SESSION);
  const busy = coreClient({
    answer: async () => {
      throw Object.assign(new Error('rpc'), { detail: { kind: 'rpc', data: { reason: 'overloaded' } } });
    },
  });
  await assert.rejects(busy.client.deleteSession(SESSION), { message: 'rpc' });
});
