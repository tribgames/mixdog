import assert from 'node:assert/strict';
import test from 'node:test';
import { adapter as browser } from './remote-protocol-browser.ts';
import { adapter as notifications } from './remote-protocol-notifications.ts';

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

test('frames, signals, watched tabs and import progress reach the page as Node pushed them', async () => {
  const { host, fanned, setSection, emit, setLive } = rig();
  const stop = browser.install(host);
  emit('browser/frame', { sessionId: 's1', seq: 1 });
  emit('browser/webrtcSignal', { signal: { type: 'answer' } });
  setSection('browserTabs', { tabs: [{ id: 'main-browser-a' }] });
  assert.deepEqual(
    fanned,
    [
      ['frame', { sessionId: 's1', seq: 1 }],
      ['webrtc', { type: 'answer' }],
    ],
    'tabs are not pushed before the phone watches'
  );
  assert.deepEqual(
    await browser.calls.browserRemoteTabs([true], host),
    [{ id: 'main-browser-a' }],
    'starting the watch answers the current list'
  );
  setSection('browserTabs', { tabs: [] });
  setSection('browserImport', { jobId: 'job-12345', state: 'running' });
  setLive(false);
  setSection('browserImport', { jobId: 'stale' });
  assert.deepEqual(
    fanned.slice(2),
    [
      ['tabs', []],
      ['import', { jobId: 'job-12345', state: 'running' }],
    ],
    'a replay of what stood is not a change'
  );
  await browser.calls.browserRemoteTabs([false], host);
  setLive(true);
  setSection('browserTabs', { tabs: [{ id: 'x' }] });
  assert.equal(fanned.length, 4, 'no tab push once the watch ended');
  stop();
});

const GONE = 'Browser tab is no longer available in this session.';
const PAGE = { purpose: 'login', tab: 'P4', url: 'https://a.test/login' };
const asked = (takeover) => [
  { id: 'req-0', params: { card: { takeover: { ...PAGE, tab: 'p1', url: 'https://other.test/' } } } },
  { id: 'req-1', params: { card: { takeover } } },
];
const SELECT = { type: 'select-tab', tabId: 'p4' };
const sent = (requests) => requests.map(([, { action, input }]) => [action, input]);
const refusing = (message) => (params) => {
  if (params.input.type === 'select-tab') throw new Error(message);
  return null;
};

test("a pending sign-in's closed tab is opened again at its address, once", async () => {
  const control = (host) => browser.calls.browserRemoteControl(['s1', SELECT], host);
  const select = ['input', { ...SELECT, session_id: 's1' }];
  const navigate = ['input', { type: 'navigate', url: PAGE.url, session_id: 's1' }];

  const open = rig({ pending: asked(PAGE) });
  await control(open.host);
  assert.deepEqual(sent(open.requests), [select], 'a tab that is still open is only selected');

  const pending = asked(PAGE);
  let offline = true;
  const refuse = refusing(`host: ${GONE}`);
  const gone = rig({
    pending,
    answer: (params) => {
      if (params.input.type === 'navigate' && offline) throw new Error('offline');
      return refuse(params);
    },
  });
  await assert.rejects(control(gone.host), /offline/);
  offline = false;
  await control(gone.host);
  await control(gone.host);
  const newTab = ['input', { type: 'new-tab', session_id: 's1' }];
  assert.deepEqual(
    sent(gone.requests),
    [select, newTab, navigate, select, navigate, select],
    'a failed load is retried in the same tab; a loaded page is left as the user has it'
  );
  pending[1] = { ...pending[1], id: 'req-2' };
  await control(gone.host);
  assert.deepEqual(sent(gone.requests).slice(-3), [select, newTab, navigate], 'a later sign-in gets its own');
});

/** The storage of the phone's app, which outlives a reload. */
function appStorage(t) {
  const kept = new Map();
  const windowBefore = Object.getOwnPropertyDescriptor(globalThis, 'window');
  globalThis.window = {
    localStorage: {
      getItem: (key) => kept.get(key) ?? null,
      setItem: (key, value) => kept.set(key, value),
      removeItem: (key) => kept.delete(key),
    },
  };
  t.after(() => {
    if (windowBefore) Object.defineProperty(globalThis, 'window', windowBefore);
    else delete globalThis.window;
  });
  return kept;
}

test('a reload of the phone app shows the tab it opened for the sign-in again, and opens no second one', async (t) => {
  const kept = appStorage(t);
  const open = new Set(['p1']);
  let resetPairing;
  /** The app as it starts: its own connection, the PC and the stored state as they were. */
  const start = () => {
    const app = rig({
      pending: asked(PAGE),
      answer: ({ input }) => {
        if (input.type === 'select-tab' && !open.has(input.tabId)) throw new Error(GONE);
        return null;
      },
    });
    app.host.onPairingReset = (listener) => {
      resetPairing = listener;
    };
    browser.install(app.host);
    return {
      ...app,
      openAgain: async () => {
        const from = app.requests.length;
        await browser.calls.browserRemoteControl(['s1', SELECT], app.host);
        return sent(app.requests.slice(from)).map(([, input]) => [input.type, input.tabId ?? input.url ?? '']);
      },
    };
  };
  const frame = (id) => ({
    sessionId: 's1',
    documentId: `${id}:1`,
    tabs: [...open].map((tab) => ({ id: tab })),
  });
  const first = start();
  first.emit('browser/frame', frame('p1'));
  const opened = [
    ['select-tab', 'p4'],
    ['new-tab', ''],
    ['navigate', PAGE.url],
  ];
  assert.deepEqual(await first.openAgain(), opened);
  first.emit('browser/frame', frame('p1'));
  open.add('p5');
  first.emit('browser/frame', frame('p5'));

  const reloaded = start();
  assert.deepEqual(await reloaded.openAgain(), [
    ['select-tab', 'p4'],
    ['select-tab', 'p5'],
  ]);
  assert.equal([...kept.values()].join().includes(PAGE.url), false, 'the address is not stored');

  open.delete('p5');
  assert.deepEqual(await start().openAgain(), [['select-tab', 'p4'], ['select-tab', 'p5'], ...opened.slice(1)]);

  resetPairing();
  assert.equal(kept.size, 0, 'an unpaired phone keeps nothing of it');
});

test('the tab opened for one sign-in is not lost to that of another, and only the newest are remembered', async (t) => {
  const kept = appStorage(t);
  const open = new Map();
  /** Sign-in `n` of session `s<n>`, whose own tab `p<n>` was closed. */
  const pending = (count) =>
    Array.from({ length: count }, (_, n) => ({
      id: `req-${n}`,
      params: { card: { takeover: { ...PAGE, tab: `p${n}` } } },
    }));
  const start = (count) => {
    const app = rig({
      pending: pending(count),
      answer: ({ input }) => {
        if (input.type === 'select-tab' && !open.get(input.session_id)?.has(input.tabId)) throw new Error(GONE);
        return null;
      },
    });
    browser.install(app.host);
    const select = async (n) => {
      const from = app.requests.length;
      await browser.calls.browserRemoteControl([`s${n}`, { type: 'select-tab', tabId: `p${n}` }], app.host);
      return sent(app.requests.slice(from)).map(([, input]) => input.tabId ?? input.type);
    };
    /** The PC shows the tab it opened for sign-in `n`. */
    const shown = (n) => {
      open.set(`s${n}`, new Set([`p${100 + n}`]));
      app.emit('browser/frame', { sessionId: `s${n}`, documentId: `p${100 + n}:1`, tabs: [{ id: `p${100 + n}` }] });
    };
    return { select, shown };
  };
  const app = start(2);
  assert.deepEqual(await app.select(0), ['p0', 'new-tab', 'navigate']);
  assert.deepEqual(await app.select(1), ['p1', 'new-tab', 'navigate']);
  app.shown(0);
  app.shown(1);
  for (const running of [app, start(2)]) {
    assert.deepEqual(await running.select(0), ['p0', 'p100']);
    assert.deepEqual(await running.select(1), ['p1', 'p101']);
  }

  const many = start(30);
  for (let n = 2; n < 30; n += 1) {
    await many.select(n);
    many.shown(n);
  }
  const [stored] = kept.values();
  assert.equal(JSON.parse(stored).length, 20);
  assert.deepEqual(await many.select(29), ['p29', 'p129']);
  assert.deepEqual(await many.select(0), ['p0', 'new-tab', 'navigate'], 'the oldest gave way');
});

test('any other refused tab select fails as it did', async () => {
  for (const [message, takeover] of [
    ['desktop app is unavailable', PAGE],
    [GONE, { ...PAGE, purpose: undefined }],
    [GONE, { ...PAGE, tab: 'p9' }],
    [GONE, { ...PAGE, url: undefined }],
  ]) {
    const { host, requests } = rig({ pending: asked(takeover), answer: refusing(message) });
    await assert.rejects(browser.calls.browserRemoteControl(['s1', SELECT], host), new RegExp(message));
    assert.equal(requests.length, 1);
  }
});

test("the Web Push fallback calls reach the core's remoteAccess methods", async () => {
  const { host, requests } = rig();
  const c = notifications.calls;
  await c.pushPublicKey([], host);
  await c.registerPushSubscription(
    [{ endpoint: 'https://push.example/x', p256dh: 'k', auth: 'a', clientId: 'b1', label: 'Chrome' }],
    host
  );
  await c.removePushSubscription(['https://push.example/x'], host);
  assert.throws(() => c.removePushSubscription([5], host), { message: 'endpoint must be a string.' });
  assert.deepEqual(requests, [
    ['remoteAccess/pushPublicKey', {}],
    [
      'remoteAccess/registerPushSubscription',
      { input: { endpoint: 'https://push.example/x', p256dh: 'k', auth: 'a', clientId: 'b1', label: 'Chrome' } },
    ],
    ['remoteAccess/removePushSubscription', { endpoint: 'https://push.example/x' }],
  ]);
});

test('only live PC surface requests reach the phone, without a tab watch', () => {
  const { host, fanned, emit, setLive } = rig();
  const stop = browser.install(host);
  emit('ui/openRequested', { kind: 'terminal', sessionId: 's1' });
  setLive(false);
  emit('ui/openRequested', { kind: 'browser', sessionId: 's1', reveal: true });
  emit('ui/openRequested', { kind: 'browser', sessionId: 's1', hide: true });
  setLive(true);
  emit('ui/openRequested', {
    kind: 'browser',
    sessionId: 's1',
    reveal: true,
    handoff: true,
    tabId: 'p1',
    title: 'Page',
  });
  emit('ui/openRequested', { kind: 'browser', sessionId: 's1', hide: true });
  assert.deepEqual(fanned, [
    ['open', { sessionId: 's1', reveal: true, handoff: true, tabId: 'p1', title: 'Page' }],
    ['open', { sessionId: 's1', hide: true }],
  ]);
  stop();
});
