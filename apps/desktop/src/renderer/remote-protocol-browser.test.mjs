import assert from 'node:assert/strict';
import test from 'node:test';
import { adapter as browser } from './remote-protocol-browser.ts';

function rig({ answer, pending = [] } = {}) {
  const requests = [];
  const notes = [];
  const sections = new Map();
  const storeListeners = new Set();
  const eventListeners = new Set();
  let live = true;
  const client = {
    call: async (method, params) => {
      requests.push([method, params]);
      return answer ? answer(params) : { ok: method };
    },
    notify: (method, params) => notes.push([method, params]),
    on: (listener) => {
      eventListeners.add(listener);
      return () => eventListeners.delete(listener);
    },
    pendingServerRequests: () => pending,
    respond: () => {},
    store: {
      appFeed: () => ({ id: 'app', epoch: 'e1', seq: 1 }),
      section: (section, key) =>
        sections.has(`${section}:${key}`) ? { value: sections.get(`${section}:${key}`) } : undefined,
      subscribe: (listener) => {
        storeListeners.add(listener);
        return () => storeListeners.delete(listener);
      },
      appLive: () => live,
    },
  };
  const fanned = [];
  const listeners = (name) => ({ name });
  const ctx = {
    remoteBrowserFrameListeners: listeners('frame'),
    remoteBrowserWebrtcListeners: listeners('webrtc'),
    remoteBrowserTabListeners: listeners('tabs'),
    browserImportProgressListeners: listeners('import'),
    browserOpenListeners: listeners('open'),
    browserApprovalListeners: listeners('approval'),
    browserApprovals: new Map(),
    browserApprovalSessionIds: [],
    desktopNoticeListeners: listeners('notice'),
    fanOut: (set, value) => fanned.push([set.name, value]),
    phone: { start: () => Promise.resolve() },
  };
  const host = {
    ctx,
    client: () => client,
    declareLane() {},
    onClient: (listener) => {
      listener(client);
      return () => undefined;
    },
  };
  const setSection = (key, value) => {
    sections.set(`hostState:${key}`, value);
    for (const listener of storeListeners) listener({ type: 'section', section: 'hostState', key });
  };
  const emit = (method, params) => {
    for (const listener of eventListeners) listener({ type: 'notification', notification: { method, params } });
  };
  return { host, requests, notes, fanned, setSection, emit, setLive: (value) => (live = value) };
}

test('the page input and the parity actions are browser/command requests with the fields the core checks', async () => {
  const { host, requests } = rig();
  const c = browser.calls;
  const order = { v: 1, stream: 'q', run: 1, seq: 4 };
  await c.browserRemoteControl(['s1', { type: 'reload' }], host);
  await c.browserRemoteControl(['s1', { type: 'reload' }, order], host);
  await c.browserRemoteTabOpen(['https://example.com'], host);
  await c.browserRemoteTabClose(['main-browser-a'], host);
  await c.browserHistorySearch(['docs'], host);
  await c.browserCredentialSuggestions(['s1'], host);
  await c.browserCredentialFill(['s1', 'a'.repeat(24)], host);
  await c.browserProfileImportSources([], host);
  await c.browserProfileImportStart([{ jobId: 'job-12345', sourceId: 'x', profileId: 'p', items: ['history'] }], host);
  assert.equal(await c.browserReleasePage(['main-browser-a'], host), undefined, 'Node answered nothing');
  assert.deepEqual(requests, [
    ['browser/command', { action: 'input', input: { type: 'reload', session_id: 's1' } }],
    ['browser/command', { action: 'input', input: { type: 'reload', session_id: 's1' }, order }],
    ['browser/command', { action: 'tabOpen', input: { url: 'https://example.com' } }],
    ['browser/command', { action: 'release', input: { id: 'main-browser-a' } }],
    ['browser/command', { action: 'history', input: { query: 'docs' } }],
    ['browser/command', { action: 'credentialSuggestions', input: { session_id: 's1' } }],
    ['browser/command', { action: 'credentialFill', input: { session_id: 's1', credentialId: 'a'.repeat(24) } }],
    ['browser/command', { action: 'importSources' }],
    [
      'browser/command',
      { action: 'importStart', input: { jobId: 'job-12345', sourceId: 'x', profileId: 'p', items: ['history'] } },
    ],
    ['browser/command', { action: 'release', input: { id: 'main-browser-a' } }],
  ]);
});

test("the live view subscribes, acknowledges frames, and signals over the core's three methods", async () => {
  const { host, requests, notes } = rig();
  const c = browser.calls;
  assert.equal(await c.browserRemoteStream(['s1', { maxWidth: 800, maxHeight: 600 }], host), null);
  assert.equal(await c.browserRemoteStream(['s1', null], host), null, 'null options end the subscription');
  assert.equal(await c.browserRemoteWebrtcSignal([{ type: 'ready' }], host), null);
  await c.browserRemoteScreenDisplays([], host);
  browser.fires.browserRemoteStreamAck(['s1', 7], host);
  assert.deepEqual(requests, [
    ['browser/stream', { sessionId: 's1', on: true, request: { maxWidth: 800, maxHeight: 600 } }],
    ['browser/stream', { sessionId: 's1', on: false }],
    ['browser/webrtcSignal', { signal: { type: 'ready' } }],
    ['browser/screenDisplays', {}],
  ]);
  assert.deepEqual(notes, [['browser/streamAck', { sessionId: 's1', seq: 7 }]]);
});
