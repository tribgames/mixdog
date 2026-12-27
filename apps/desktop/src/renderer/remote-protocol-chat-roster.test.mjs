// The phone's thread list feed (its catalog clock) and the chat adapter: a wired chat call's requests carry that call's claim.
import assert from 'node:assert/strict';
import test from 'node:test';
import { createChatAdapter } from './remote-protocol-chat.ts';
import { createCapabilityLane } from '../main/protocol/capability-route.ts';
import { routeService } from '../main/protocol/service-route.ts';
import { coreErrorForWindow } from '../main/protocol/core-error.ts';
import { createThreadRowSummaries } from '../main/protocol/thread-rows.ts';
import { normalizedProviderModels } from '../shared/core-lanes/transcript-support.ts';
import { remoteToolOutput } from '../main/remote-transcript.ts';
import { createProtocolRouter } from './remote-shim-protocol.ts';
import { DIRECT_KEYS } from '../shared/desktop-api-split.ts';

// The router's call deadline reads the page's timers (remote-shim-call-watch.ts); a Node test has no window.
globalThis.window ??= globalThis;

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
/** Every request of four chat calls through the real router. */
async function writtenThrough() {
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
    roster: { summaries: createThreadRowSummaries() },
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
