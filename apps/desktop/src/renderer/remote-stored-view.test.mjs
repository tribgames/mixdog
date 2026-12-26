// The phone's last view, kept on the phone (remote-stored-view.ts): what is stored of it, how it is sealed, when it goes, and
// what a cold start makes of it.
import assert from 'node:assert/strict';
import test from 'node:test';

import { installRemotePairing } from './remote-shim-pairing.ts';
import { createRemoteShimContext } from './remote-shim-state.ts';
import { remotePairingKeys } from './remote-pairing-recovery.ts';
import { isStoredViewShown, setRemoteConnectionState } from './remote-connection-state.ts';
import { createRemoteApi } from './remote-shim-api.ts';
import { installStoredView, refusedOverStoredView } from './remote-stored-view.ts';
import { readStoredView, storedRows, storedSnapshot } from './remote-stored-view-content.ts';
import { isPartialCatalog } from '../shared/session-catalog.ts';
import { fakeIndexedDB } from './test-support/fake-indexeddb.mjs';
import { installTestDom } from './test-support/test-dom.mjs';

const ORIGIN = 'https://relay.example';
const HOME = '0a1b2c3d4e5f60718293a4b5c6d7e8f9';
const OFFICE = 'f9e8d7c6b5a4938271605f4e3d2c1b0a';
const TOKEN = 'a'.repeat(64);
const MATERIAL = { version: 1, serverPublicKey: 'A'.repeat(87), pairingSecret: 'B'.repeat(43) };

const row = (id, more = {}) => ({
  id,
  title: `Title ${id}`,
  preview: `Preview ${id}`,
  updatedAt: 1,
  messageCount: 2,
  cwd: 'C:/work',
  classification: 'task',
  projectPath: null,
  ...more,
});
const question = { id: 'u1', kind: 'user', text: 'A secret question' };
const answer = { id: 'a1', kind: 'assistant', text: 'A secret answer' };
const live = (sessionId, more = {}) => ({
  sessionId,
  snapshot: { sessionId, model: 'm', items: [question, answer], transcriptHistory: 'held', ...more },
  frameSource: 'live',
});

/** The phone: its storage and the system key store of its app, which outlive each start. */
function phone({ keyStore = true } = {}) {
  const keys = new Map();
  const indexedDB = fakeIndexedDB();
  const device = {
    keys,
    indexedDB,
    native: {
      platform: 'android',
      call: async (method, args) => {
        if (method === 'getStoredViewKey') {
          if (!keyStore) return null;
          if (!keys.has(args.hostId)) {
            keys.set(args.hostId, Buffer.from(crypto.getRandomValues(new Uint8Array(32))).toString('base64'));
          }
          return keys.get(args.hostId);
        }
        if (method === 'dropStoredViewKey') return keys.delete(args.hostId);
        return null;
      },
    },
    records: () => indexedDB.databases.get('mixdog-remote-stored-view')?.get('views') ?? new Map(),
    /** The one record of a phone paired with one PC. */
    record: () => [...device.records().values()][0],
  };
  return device;
}

/** One start of the relay's page in the phone's app (or in its browser), paired with one PC. */
function startPage(t, device, { deviceId = HOME, material = MATERIAL, app = true, lastSession = 's1' } = {}) {
  installTestDom(t, {
    jsdom: { url: `${ORIGIN}/d/${deviceId}/`, pretendToBeVisual: true },
    expose: ['localStorage', 'location', 'navigator', 'Event', 'CustomEvent'],
    globals: { indexedDB: device.indexedDB },
  });
  if (app) window.mixdogNative = device.native;
  const names = remotePairingKeys(ORIGIN, deviceId);
  localStorage.setItem(names.token, TOKEN);
  localStorage.setItem(names.e2eePublicKey, material.serverPublicKey);
  localStorage.setItem(names.e2eeSecret, material.pairingSecret);
  if (lastSession) localStorage.setItem('mixdog.desktop-last-session.v1', lastSession);
  const ctx = createRemoteShimContext();
  ctx.storedView = installStoredView(ctx);
  const lists = [];
  const states = [];
  ctx.sessionsCatalog.subscribe((rows) => lists.push(rows));
  ctx.sessionInbox.subscribe((update) => states.push(update));
  return {
    ctx,
    lists,
    states,
    connect() {
      ctx.everConnected = true;
      setRemoteConnectionState('connected');
    },
    leave: () => window.dispatchEvent(new window.Event('pagehide')),
  };
}

/** A start that has read what the phone stored. */
async function restorePage(t, device, options) {
  const page = startPage(t, device, options);
  await page.ctx.storedView.restore();
  return page;
}

const until = async (check) => {
  const end = Date.now() + 5_000;
  while (!check()) {
    if (Date.now() > end) throw new Error('timed out');
    await new Promise((resolve) => setTimeout(resolve, 5));
  }
};
const idle = () => new Promise((resolve) => setTimeout(resolve, 60));

/** A visit that ended with `s1` open, stored as the app left. */
async function visit(t, device, { rows = [row('s1'), row('s2')], state = live('s1'), ...page } = {}) {
  const visited = startPage(t, device, page);
  visited.connect();
  visited.ctx.sessionsCatalog.publish(rows);
  visited.ctx.sessionInbox.publish(state);
  visited.leave();
  await until(() => device.records().size > 0);
  return visited;
}

test('a start shows the conversation left open and the list before the PC answers', async (t) => {
  const device = phone();
  await visit(t, device);
  const page = await restorePage(t, device);
  assert.equal(isStoredViewShown(), true);
  assert.deepEqual(
    page.lists.map((rows) => [rows.map(({ id }) => id), isPartialCatalog(rows)]),
    [[['s1', 's2'], true]],
    'the list, which is not the PC’s word on it'
  );
  await until(() => page.states.length > 0);
  const [{ sessionId, snapshot }] = page.states;
  assert.equal(sessionId, 's1');
  assert.deepEqual([snapshot.transcriptPreview, snapshot.transcriptStored], [true, true]);
  assert.deepEqual(
    snapshot.items.map(({ text }) => text),
    ['A secret question', 'A secret answer']
  );
  assert.equal(await page.ctx.storedView.orStored(new Promise(() => {})), null, 'the app starts without the PC');
  page.connect();
  assert.equal(isStoredViewShown(), false, 'the PC’s state takes over');
});

test('what lies on the phone tells nothing without the key of the system store', async (t) => {
  const device = phone();
  await visit(t, device);
  const [[, record]] = [...device.records()];
  const text = Buffer.concat([Buffer.from(record.sealed), Buffer.from(JSON.stringify(Object.keys(record)))]).toString(
    'latin1'
  );
  for (const word of ['secret', 'Title', 'Preview', 's1"']) assert.equal(text.includes(word), false, word);
  for (const [key, value] of Object.entries(localStorage))
    assert.doesNotMatch(`${key} ${value}`, /secret question|Title/u);

  device.keys.clear();
  const page = await restorePage(t, device);
  assert.deepEqual([isStoredViewShown(), page.lists], [false, []]);
});

for (const [what, spoil] of [
  ['damaged', (record) => new Uint8Array(record.sealed).fill(7)],
  ['of an older format', (record) => Object.assign(record, { format: 0 })],
  ['not a record', (_record, records) => records.set([...records.keys()][0], 'x')],
]) {
  test(`a stored view ${what} is dropped silently`, async (t) => {
    const device = phone();
    await visit(t, device);
    spoil(device.record(), device.records());
    const page = await restorePage(t, device);
    assert.deepEqual([isStoredViewShown(), page.lists, page.states], [false, [], []]);
  });
}

test('another PC, or another pairing with the same PC, never shows it', async (t) => {
  const device = phone();
  await visit(t, device);
  for (const other of [
    { deviceId: OFFICE },
    { material: { ...MATERIAL, pairingSecret: 'C'.repeat(43) } },
    { material: { ...MATERIAL, serverPublicKey: 'D'.repeat(87) } },
  ]) {
    const page = await restorePage(t, device, other);
    assert.deepEqual([isStoredViewShown(), page.lists], [false, []], JSON.stringify(Object.keys(other)));
  }
});

test('a browser page and an app without a key store nothing', async (t) => {
  for (const [device, app] of [
    [phone(), false],
    [phone({ keyStore: false }), true],
  ]) {
    const page = startPage(t, device, { app });
    page.connect();
    page.ctx.sessionsCatalog.publish([row('s1')]);
    page.ctx.sessionInbox.publish(live('s1'));
    page.leave();
    await idle();
    assert.equal(device.records().size, 0);
  }
});

test('it goes when the pairing ends, also when a write is under way', async (t) => {
  const endings = {
    'the PC removed this phone': (ctx) => ctx.resetApprovalAndAsk('gone'),
    'the phone is paired anew': (ctx) =>
      ctx.adoptApproval('c'.repeat(64), { ...MATERIAL, pairingSecret: 'C'.repeat(43) }),
  };
  for (const [name, end] of Object.entries(endings)) {
    const device = phone();
    const page = await visit(t, device);
    page.ctx.phone = { recycle() {}, start: () => new Promise(() => {}) };
    page.ctx.connect = () => new Promise(() => {});
    page.ctx.resetDeltaState = () => {};
    installRemotePairing(page.ctx);
    page.ctx.sessionInbox.publish(live('s1', { items: [question, answer, { id: 'u2', kind: 'user', text: 'More' }] }));
    page.leave();
    await end(page.ctx);
    await until(() => device.records().size === 0 && device.keys.size === 0);
    await idle();
    assert.deepEqual([device.records().size, device.keys.size], [0, 0], name);
    document.getElementById('mixdog-remote-pairing')?.remove();
  }
});

test('a stored view on the screen goes with its pairing', async (t) => {
  const device = phone();
  await visit(t, device);
  const page = await restorePage(t, device);
  page.ctx.storedView.forget();
  assert.deepEqual(page.lists.at(-1), []);
  await until(() => page.states.at(-1)?.laneEnd === 'gone');
});

test('a conversation archived, deleted or left for another does not come back', async (t) => {
  const device = phone();
  const rows = [row('s1'), row('s2')];
  const page = await visit(t, device, { rows });
  const stored = async () => {
    const next = await restorePage(t, device);
    await idle();
    const ids = (archived) =>
      next.lists
        .at(-1)
        ?.filter((one) => Boolean(one.archived) === archived)
        .map(({ id }) => id);
    return { ids: ids(false), archived: ids(true), sessions: next.states.map(({ sessionId }) => sessionId) };
  };
  assert.deepEqual(await stored(), { ids: ['s1', 's2'], archived: [], sessions: ['s1'] });

  const before = device.record().iv;
  page.ctx.sessionsCatalog.publish([row('s1', { archived: true }), row('s2')]);
  await until(() => device.record().iv.join() !== before.join());
  assert.deepEqual(
    await stored(),
    { ids: ['s2'], archived: ['s1'], sessions: [] },
    'at once, not at the next leaving, and listed among the archived ones alone'
  );
});

/** The sidebar of an app over `sections` (its section store's source) and `ask` (what a capability answers): what it draws. */
async function openSidebar(t, rows, { sections, ask, restore }) {
  const [
    { default: React, act },
    { createRoot },
    { useSidebarAgents },
    { resetMixyStatus },
    { resetBotOrder },
    cache,
    store,
  ] = await Promise.all([
    import('react'),
    import('react-dom/client'),
    import('./session-sidebar-agents.ts'),
    import('./mixy-identity.ts'),
    import('./bot-order-store.ts'),
    import('./sidebar-reference-cache.ts'),
    import('./section-store.ts'),
  ]);
  globalThis.IS_REACT_ACT_ENVIRONMENT = true;
  t.after(() => delete globalThis.IS_REACT_ACT_ENVIRONMENT);
  resetMixyStatus();
  resetBotOrder();
  cache.resetSidebarReferenceCache();
  store.installSectionStore(sections);
  window.mixdogDesktop = { invokeCapability: ({ capability }) => ask(capability) };
  await restore?.();
  const drawn = {};
  const Sidebar = () => {
    const { contacts, contactHomeIds } = useSidebarAgents(rows, undefined, true, undefined);
    Object.assign(drawn, { bots: contacts.map(({ name }) => name), homes: contactHomeIds?.size });
    return null;
  };
  const root = createRoot(document.body.appendChild(document.createElement('div')));
  await act(async () => root.render(React.createElement(Sidebar)));
  await act(idle);
  return {
    drawn,
    after: async (change) => {
      await act(change);
      await act(idle);
      return { ...drawn };
    },
    close: () => act(async () => root.unmount()),
  };
}
/** What a PC answers of its bots, `ids` in their order, and Mixy. */
const pcBots = (name, ids) => ({
  getLeadStatus: { created: true, name },
  getBotOrder: { order: ids },
  agents: {
    section: 'agents',
    key: null,
    revision: 1,
    value: [...ids].sort().map((id) => ({ id, name: id, custom: true, kind: 'bot' })),
  },
});

test('the stored list has the bots, in their order, and the archived conversations of the live one', async (t) => {
  const pc = pcBots('PcBot', ['beta', 'alpha']);
  const never = new Promise(() => {});
  const asked = new Set();
  const rows = [row('s1'), row('s2', { archived: true })];
  /** A start of the app, with the PC there or not. */
  const open = (page, answers) =>
    openSidebar(t, rows, {
      sections: {
        snapshot: () => (answers ? Promise.resolve({ status: 'ready', entries: [pc.agents] }) : never),
        subscribe: () => () => {},
      },
      ask: (capability) => {
        asked.add(capability);
        return answers ? Promise.resolve({ value: pc[capability] }) : never;
      },
      restore: answers ? undefined : page.ctx.storedView.restore,
    });

  const device = phone();
  const page = startPage(t, device);
  const live = await open(page, true);
  assert.deepEqual(live.drawn, { bots: ['PcBot', 'beta', 'alpha'], homes: 3 });
  page.connect();
  page.ctx.sessionsCatalog.publish(rows);
  page.leave();
  await until(() => device.records().size > 0);
  await live.close();

  asked.clear();
  const next = startPage(t, device);
  const stored = await open(next, false);
  assert.deepEqual(stored.drawn, live.drawn, 'before the PC answered anything');
  assert.deepEqual([...asked].sort(), ['getBotOrder', 'getLeadStatus'], 'and is asked all the same');
  assert.deepEqual(
    next.lists.at(-1).map(({ id, archived }) => [id, Boolean(archived)]),
    [
      ['s1', false],
      ['s2', true],
    ]
  );
  await stored.close();
});

test('the bots of a PC go with its pairing, stored or live, and those of the next one come', async (t) => {
  const { createPhoneSections } = await import('../../../mobile/src/phone-sections.ts');
  const { sectionsSourceFromFoldStore } = await import('./section-store.ts');
  const { readSidebarParts } = await import('./stored-sidebar.ts');
  const former = pcBots('PcBot', ['beta', 'alpha']);
  const following = pcBots('NextBot', ['gamma']);
  /** The connection of one start: a call made without a PC waits for one, a call cut by the end of the pairing fails. */
  const connection = () => {
    const clients = new Set();
    const resets = new Set();
    let waiting = Promise.withResolvers();
    let pc = null;
    let client;
    const follow = (listeners) => (listener) => {
      listeners.add(listener);
      return () => listeners.delete(listener);
    };
    const boot = {
      start: () => waiting.promise.then(() => ({ client })),
      client: () => client,
      onPairingReset: follow(resets),
      onClient: (listener) => {
        if (client) listener(client);
        return follow(clients)(listener);
      },
    };
    return {
      sections: createPhoneSections(boot, sectionsSourceFromFoldStore),
      ask: async (capability) => {
        const asked = pc;
        await null;
        if (asked !== pc) throw new Error('interrupted');
        if (!pc) await waiting.promise;
        return { value: pc[capability] };
      },
      connect(next) {
        pc = next;
        client = {
          status: { state: 'ready' },
          on: () => () => {},
          store: {
            sections: (name) => (name === 'agents' ? [next.agents] : []),
            section: () => undefined,
            appFeed: () => ({ epoch: next.getLeadStatus.name }),
            subscribe: () => () => {},
          },
        };
        waiting.resolve();
        for (const listener of clients) listener(client);
        window.dispatchEvent(new window.Event('mixdog:remote-connection-ready'));
      },
      reset() {
        pc = null;
        client = undefined;
        waiting.promise.catch(() => {});
        waiting.reject(new Error('interrupted'));
        waiting = Promise.withResolvers();
        for (const listener of resets) listener();
      },
    };
  };
  const shown = { bots: ['PcBot', 'beta', 'alpha'], homes: 3 };
  const nothing = { bots: [], homes: 1 };

  for (const live of [true, false]) {
    const device = phone();
    let page = startPage(t, device);
    let link = connection();
    link.connect(former);
    let sidebar = await openSidebar(t, [row('s1')], link);
    page.connect();
    page.ctx.sessionsCatalog.publish([row('s1')]);
    page.leave();
    await until(() => device.records().size > 0);
    if (!live) {
      await sidebar.close();
      page = startPage(t, device);
      link = connection();
      sidebar = await openSidebar(t, [row('s1')], { ...link, restore: page.ctx.storedView.restore });
    }
    assert.deepEqual(sidebar.drawn, shown);

    Object.assign(page.ctx, {
      phone: { recycle() {} },
      connect: () => new Promise(() => {}),
      resetDeltaState: link.reset,
    });
    installRemotePairing(page.ctx);
    const taken = await sidebar.after(async () => page.ctx.resetApprovalAndAsk('gone'));
    assert.deepEqual([taken, readSidebarParts()], [nothing, {}], live ? 'what it answered' : 'what was stored');

    await sidebar.after(() => page.ctx.adoptApproval('c'.repeat(64), { ...MATERIAL, pairingSecret: 'C'.repeat(43) }));
    const next = await sidebar.after(async () => link.connect(following));
    assert.deepEqual(next, { bots: ['NextBot', 'gamma'], homes: 2 });
    await sidebar.close();
    document.getElementById('mixdog-remote-pairing')?.remove();
  }
});

test('a conversation the PC’s first list lacks is not told deleted: its draft stays until the PC says so', async (t) => {
  const device = phone();
  await visit(t, device);
  const page = startPage(t, device);
  const deleted = [];
  page.ctx.sessionDeletedListeners.add((id) => deleted.push(id));
  await page.ctx.storedView.restore();
  await until(() => page.states.length > 0);
  page.connect();
  page.ctx.sessionsCatalog.publish([row('s2')]);
  await idle();
  assert.deepEqual([deleted, page.states.filter(({ laneEnd }) => laneEnd)], [[], []]);

  page.ctx.sessionInbox.publish(live('s1'));
  await until(() => page.states.at(-1).frameSource === 'live');
  assert.equal(page.states.at(-1).sessionId, 's1', 'its state takes its place when it comes');
});

test('a conversation the PC answers it does not have is told deleted, also to an app that mounts later, and leaves the phone', async (t) => {
  const device = phone();
  await visit(t, device);
  const page = startPage(t, device);
  const { subscribeSessionDeleted } = createRemoteApi(page.ctx);
  await page.ctx.storedView.restore();
  await until(() => page.states.length > 0);
  page.connect();

  const before = device.record().iv;
  page.ctx.sessionGone('s1');
  await until(() => page.states.at(-1).laneEnd === 'gone');
  assert.equal(page.states.at(-1).sessionId, 's1');
  const told = [];
  subscribeSessionDeleted((id) => told.push(id));
  await until(() => told.length > 0);
  page.ctx.sessionGone('s2');
  const late = [];
  subscribeSessionDeleted((id) => late.push(id));
  await idle();
  assert.deepEqual([told, late], [['s1', 's2'], []], 'each once');

  await until(() => ![...device.records().values()].some(({ iv }) => iv.join() === before.join()));
  const next = await restorePage(t, device);
  await idle();
  assert.deepEqual([next.lists, next.states], [[], []], 'without the PC’s list');
});

test('a view read back after the PC answered is not shown', async (t) => {
  const device = phone();
  await visit(t, device);
  const page = startPage(t, device);
  const restoring = page.ctx.storedView.restore();
  page.connect();
  await restoring;
  assert.deepEqual([isStoredViewShown(), page.lists, page.states], [false, [], []]);
});

test('nothing shown from the phone can be acted on; reads and drafts can', async (t) => {
  const device = phone();
  await visit(t, device);
  // What a tap calls: remote-stored-view-actions.test.mjs.
  const acts = [
    ['stopShellJob', ['s1', 'j']],
    ['setSessionArchived', ['s1', true]],
    ['gitPush', ['C:/work']],
    ['termWrite', ['t1', 'rm']],
    ['a method not known here', []],
    ['invokeCapability', [{ capability: 'resolveToolApproval', args: [] }]],
    ['invokeCapability', [{ capability: 'compact', args: [] }]],
    ['invokeCapability', [{ capability: 'testNetworkProxy', args: [] }]],
    // What the app does by itself is done once the PC is there, never kept for it.
    ['termEnsure', ['t1', null, null]],
    ['termResize', ['t1', 80, 24]],
    ['termFocus', ['t1', true]],
    ['markSessionRead', ['s1', 2]],
    ['registerNativePush', [{}]],
    ['registerPushSubscription', [{}]],
    ['getTaskWorkspace', []],
    ['captureFileSnapshot', ['C:/work', 'a.html']],
    ['localPageUrl', ['C:/work', 'a.html']],
    ['lspDocument', [{}]],
    ['browserRemoteStream', ['s1', {}]],
    ['browserRemoteWebrtcSignal', [{}]],
    ['visualizeCommand', [{ action: 'thumbnail' }]],
  ];
  const page = startPage(t, device);
  const refused = () => acts.map(([method, params]) => refusedOverStoredView(method, params));
  assert.deepEqual(new Set(refused()), new Set([false]));
  await page.ctx.storedView.restore();
  assert.deepEqual(new Set(refused()), new Set([true]));
  for (const [method, params] of [
    ['getSnapshot', []],
    ['termAttach', ['t1']],
    ['answerApprovalNotification', ['s1', 'a1', 'allow']],
    ['githubRequest', ['C:/work', { action: 'issue.list' }]],
    ['invokeCapability', [{ capability: 'getLeadStatus' }]],
  ]) {
    assert.equal(refusedOverStoredView(method, params), false, method);
  }
  page.connect();
  assert.deepEqual(new Set(refused()), new Set([false]));
});

test('only settled state is stored: no running turn, approval, question or queue', () => {
  const running = { id: 't2', kind: 'tool', name: 'shell', args: { command: 'x' } };
  const stored = storedSnapshot({
    sessionId: 's1',
    model: 'm',
    busy: true,
    streamingTail: { id: 'a2', kind: 'assistant', text: 'Wor', streaming: true },
    toolApproval: { id: 'ap1' },
    queued: [{ id: 'q1' }],
    goal: { text: 'g' },
    items: [question, { id: 't1', kind: 'tool', name: 'shell', result: 'ok' }, answer, running],
  });
  assert.deepEqual(
    stored.items.map(({ id }) => id),
    ['u1', 't1', 'a1']
  );
  assert.deepEqual(Object.keys(stored).sort(), ['items', 'model', 'sessionId', 'transcriptHistory']);
  assert.equal(storedSnapshot({ sessionId: 's1', items: [] }), null);

  const [listed] = storedRows([row('s1', { working: true, leadWorking: true, awaitingApproval: true })]);
  for (const field of ['working', 'leadWorking', 'agentWorking', 'awaitingApproval', 'awaitingQuestion']) {
    assert.ok(!listed[field], field);
  }
  assert.deepEqual(
    storedRows([row('put-away', { archived: true }), row('worker', { agentSession: true }), row('s1')]).map(
      ({ id }) => id
    ),
    ['s1', 'put-away']
  );
});

test('the end of a long transcript is stored, without files or whole outputs', () => {
  const items = Array.from({ length: 500 }, (_, index) => ({
    id: `m${index}`,
    kind: 'assistant',
    text: 'word '.repeat(10),
  }));
  const many = storedSnapshot({ sessionId: 's1', items });
  assert.equal(many.items.length, 80);
  assert.equal(many.items.at(-1).id, 'm499');
  assert.deepEqual([many.transcriptHistory, many.transcriptHasOlder], ['older', true]);

  const long = storedSnapshot({
    sessionId: 's1',
    items: items.map((item) => ({ ...item, text: 'x'.repeat(30_000) })),
  });
  assert.ok(JSON.stringify(long).length < 410_000);
  assert.ok(long.items.length > 10);

  const heavy = storedSnapshot({
    sessionId: 's1',
    items: [
      { ...question, attachments: [{ name: 'a.png', url: `data:image/png;base64,${'A'.repeat(900_000)}` }] },
      { id: 't1', kind: 'tool', name: 'shell', result: 'r'.repeat(900_000) },
      { id: 'r1', kind: 'thought', text: 't'.repeat(900_000) },
    ],
  });
  assert.equal(heavy.items.length, 3);
  assert.equal(heavy.items[0].attachments[0].url, '');
  assert.equal(heavy.items[1].result.length, 16_384);
  assert.equal(heavy.items[2].text.length, 16_384);

  assert.equal(storedRows(Array.from({ length: 900 }, (_, index) => row(`r${index}`))).length, 200);
});

test('what is read back is checked again', () => {
  assert.equal(readStoredView(null), null);
  assert.equal(readStoredView({ rows: 'x' }), null);
  assert.equal(readStoredView({ rows: [] }), null);
  assert.deepEqual(
    readStoredView({ rows: [row('s1')], sidebar: 'x' }).sidebar,
    {},
    'also one of before the sidebar was kept'
  );
  const held = { rows: [row('s1')], sessionId: 's1', snapshot: { sessionId: 's1', items: [question] } };
  assert.equal(readStoredView(held).sessionId, 's1');
  assert.equal(readStoredView({ ...held, sessionId: 's9' }).snapshot, null);
  assert.equal(readStoredView({ ...held, snapshot: { sessionId: 's2', items: [question] } }).snapshot, null);
});
