import assert from 'node:assert/strict';
import test, { after } from 'node:test';
import React, { act, useEffect, useRef, useState } from 'react';
import { createRoot } from 'react-dom/client';
import { installTestDom } from '../test-support/test-dom.mjs';
import { retitleSessionTabs, useAppSessionActivity } from './use-app-session-activity.ts';
import { setOpenSessionViews, useSessionCatalog } from '../app-session-catalog.ts';
import { useUnreadSessions } from '../app-unread-sessions.ts';
import { stashComposerDraft, stashedComposerDraft } from '../composer-draft.ts';
import { onSessionPreviewsDeleted } from '../image-preview-store.ts';
import { closeSessionPaneTabs } from '../session-tab-cleanup.ts';
import { useAppSessionActions } from '../use-app-session-actions.ts';
import { useAppSessionOpen } from '../app-shell-session-open.ts';
import { markPartialCatalog } from '../../shared/session-catalog.ts';
import { writeCachedSessionCatalog } from '../session-catalog-cache.ts';
import { restorableSessionIds } from '../use-pane-workspace-restore.ts';
import { createRosterFeed } from '../remote-roster-feed.ts';
import { useAgentRoom } from '../agent-room-store.ts';
import { isAgentChatSession, useAgentChatSession, useDeletedBotSession } from '../agent-chat-mode.ts';
import { useSessionTitle } from '../session-glance-store.ts';

const { dom } = installTestDom(null, {
  html: '<!doctype html><html><body></body></html>',
  jsdom: { url: 'https://mixdog.test/' },
});
after(() => dom.window.close());

const session = (id) => ({ id, title: id, preview: id, archived: false });
const seenMarks = () => JSON.parse(window.localStorage.getItem('mixdog.desktop.session-seen-counts') || '{}');
const purgedPreviews = [];
onSessionPreviewsDeleted((id) => purgedPreviews.push(id));
const tab = (selection) => ({
  key: selection.kind === 'session' ? `session:${selection.id}` : `${selection.kind}:${selection.id}`,
  title: selection.id,
  selection,
});

/** The real catalog and unread hooks feed the real activity hook, and the
 *  core's deletion events reach the real session actions. `cached` seeds the
 *  startup cache; `listed` is what the host's first listSessions() returns
 *  (a function may reject); `push` delivers a host store push and `deleted`
 *  the core's `thread/deleted`. `leaves` and `focusedLeafId` are the panes a
 *  closing tab is read from (none focused by default); every session the
 *  actions open is recorded in `opened`, and the tab keys of every render in
 *  `renders`. */
async function fixture(t, { cached = [], listed, tabs, leaves = [], focusedLeafId = '' }) {
  window.localStorage.clear();
  purgedPreviews.length = 0;
  writeCachedSessionCatalog(cached.map(session));
  let listSessions = typeof listed === 'function' ? listed : async () => listed.map(session);
  let pushListener = null;
  let deletedListener = null;
  const diagnostics = [];
  window.mixdogDesktop = {
    listSessions: () => listSessions(),
    subscribeSessions: (listener) => {
      pushListener = listener;
      return () => {
        pushListener = null;
      };
    },
    subscribeSessionDeleted: (listener) => {
      deletedListener = listener;
      return () => {
        deletedListener = null;
      };
    },
    rendererDiagnostic: (line) => diagnostics.push(line),
  };
  const host = document.createElement('main');
  document.body.append(host);
  const root = createRoot(host);
  const closedPaneKeys = [];
  const opened = [];
  const renders = [];
  const readyCalls = [];
  const setSessionCatalogReady = (ready) => readyCalls.push(ready);
  let current;
  function Harness() {
    const unread = useUnreadSessions({ viewedSessionRef: useRef('') });
    const catalog = useSessionCatalog(
      unread.reconcileUnreadSessions,
      unread.promoteUnreadSessions,
      unread.forgetUnreadSession
    );
    const [workspaceTabs, setTabs] = useState(tabs);
    renders.push(workspaceTabs.map(({ key }) => key));
    // The panes' open session tabs, as usePaneWorkspaceState tells the catalog.
    useEffect(() => {
      setOpenSessionViews(
        workspaceTabs.flatMap(({ selection }) => (selection.kind === 'session' ? [selection.id] : []))
      );
    }, [workspaceTabs]);
    const closePaneTab = (key) => closedPaneKeys.push(key);
    useAppSessionActivity({
      sessions: catalog.sessions,
      setTabs,
      refreshSessions: catalog.refreshSessions,
      setSessionCatalogReady,
      closePaneTab,
    });
    useAppSessionActions({
      sessions: catalog.sessions,
      setSessions: catalog.setSessions,
      tabs: workspaceTabs,
      setTabs,
      setError() {},
      refreshSessions: catalog.refreshSessions,
      pendingRenames: catalog.pendingRenames,
      pendingArchives: catalog.pendingArchives,
      pendingDeletes: catalog.pendingDeletes,
      invalidateSessionListings: catalog.invalidateInFlight,
      applySnapshot() {},
      activateSelection() {},
      onSessionDeleted() {},
      closeSessionTabs: (id) => closeSessionPaneTabs(id, leaves, focusedLeafId, workspaceTabs, setTabs, closePaneTab),
      openSession: (id) => {
        opened.push(id);
      },
      navigationEpoch: useRef(0),
      setRequestedSessionId() {},
      subscribeSessionsRemoved: catalog.subscribeRemoved,
      selectionRef: useRef({ kind: 'new' }),
      viewedSessionRef: useRef(''),
      unreadViewedSessionRef: useRef(''),
      setSelection() {},
      lastSessionStorageKey: 'test:last-session',
    });
    current = { catalog, tabs: workspaceTabs, setTabs };
    return null;
  }
  await act(async () => root.render(React.createElement(Harness)));
  t.after(async () => {
    await act(async () => root.unmount());
    host.remove();
    delete window.mixdogDesktop;
  });
  return {
    state: () => current,
    closedPaneKeys,
    opened,
    renders,
    diagnostics,
    readyCalls,
    push: (ids) => act(async () => pushListener(ids.map(session))),
    deleted: (id) => act(async () => deletedListener(id)),
    /** What a roster feed hands the host's listeners, as it hands them. */
    host: { publish: (rows) => pushListener(rows), deleted: (id) => deletedListener(id) },
    refresh: () => act(async () => current.catalog.refreshSessions().catch(() => undefined)),
    setListing: (next) => {
      listSessions = next;
    },
  };
}

const keys = (f) => f.state().tabs.map(({ key }) => key);
const twoTabs = [tab({ kind: 'session', id: 'a' }), tab({ kind: 'session', id: 'b' })];

test('the core deleting a session closes its tab on that first event', async (t) => {
  const f = await fixture(t, { listed: ['a', 'b'], tabs: twoTabs });
  await f.deleted('a');
  assert.deepEqual(keys(f), ['session:b']);
  assert.deepEqual(f.closedPaneKeys, ['session:a']);
});

test('the core deleting a session still listed takes its row out with the event, and it cannot be opened', async (t) => {
  const f = await fixture(t, { listed: ['a', 'b'], tabs: twoTabs });
  // The debounced roster has not caught up: no push follows the event.
  await f.deleted('a');
  assert.deepEqual(
    f.state().catalog.sessions.map(({ id }) => id),
    ['b']
  );
  window.mixdogDesktop.previewSession = async () => null;
  const activated = [];
  const { openSession } = useAppSessionOpen({
    navigationEpoch: { current: 0 },
    closeSidebarForNavigation() {},
    setRequestedSessionId() {},
    sessions: [session('a'), session('b')],
    tabs: [],
    finishPendingConversationHandoff() {},
    activateSelection: (selection) => activated.push(selection.id),
  });
  await openSession('a');
  await openSession('b');
  assert.deepEqual(activated, ['b'], 'a click on the deleted row opens nothing');
  // A whole catalog listing the id again lists a thread made since.
  await f.push(['a', 'b']);
  await openSession('a');
  assert.deepEqual(activated, ['b', 'a']);
});

test('a room on screen that one push leaves out and the next lists again closes and purges nothing, and every render shows the same tabs', async (t) => {
  const room = { kind: 'session', id: 'room-planning' };
  const lead = { kind: 'session', id: 'lead-dev' };
  const f = await fixture(t, {
    listed: ['lead-dev', 'room-planning'],
    tabs: [tab(room), tab(lead)],
    leaves: [{ id: 'leaf-1', tabs: [room, lead], activeKey: 'session:room-planning' }],
    focusedLeafId: 'leaf-1',
  });
  stashComposerDraft('room-planning', 'half a reply');
  assert.ok('room-planning' in seenMarks(), 'the room was read');
  const shownSince = f.renders.length - 1;
  // The room's row leaves the core's list for a moment (a bot delivery rewrites it), then is listed again.
  await f.push(['lead-dev']);
  await f.push(['lead-dev', 'room-planning']);
  for (const rendered of f.renders.slice(shownSince)) {
    assert.deepEqual(rendered, ['session:room-planning', 'session:lead-dev'], 'no render without the room');
  }
  assert.deepEqual(f.opened, [], 'no other session is opened');
  assert.deepEqual(f.closedPaneKeys, [], 'the room’s tab stays');
  assert.equal(stashedComposerDraft('room-planning'), 'half a reply', 'its draft stays');
  assert.deepEqual(purgedPreviews, [], 'its image previews stay');
  assert.ok('room-planning' in seenMarks(), 'its read mark stays');
  assert.deepEqual(f.diagnostics, [], 'the view did not change');
});

test('an unlisted room leaves the sidebar with its event; its tab, draft, previews and read mark stay, nothing is logged, and it is listed again', async (t) => {
  const room = { kind: 'session', id: 'room-planning' };
  const lead = { kind: 'session', id: 'lead-dev' };
  const f = await fixture(t, {
    listed: ['lead-dev', 'room-planning'],
    tabs: [tab(room), tab(lead)],
    leaves: [{ id: 'leaf-1', tabs: [room, lead], activeKey: 'session:room-planning' }],
    focusedLeafId: 'leaf-1',
  });
  const listeners = new Set();
  const stores = new Set();
  const due = [];
  const row = (id, at) => ({ id, activityAt: at });
  const feed = createRosterFeed({
    summaries: (rows) => rows.map(({ id }) => session(id)),
    publish: f.host.publish,
    deleted: f.host.deleted,
    timers: { now: () => 0, setTimeout: (run) => due.push(run) },
  });
  feed.attach({
    call: async () => ({ data: [row('lead-dev', 2), row('room-planning', 1)] }),
    on: (l) => {
      listeners.add(l);
      return () => listeners.delete(l);
    },
    store: {
      subscribe: (l) => {
        stores.add(l);
        return () => stores.delete(l);
      },
    },
  });
  await act(async () => {
    for (const l of stores) l({ type: 'appSnapshot' });
    await new Promise((resolve) => setImmediate(resolve));
  });
  const edge = (method, params) =>
    act(async () => {
      for (const l of listeners) l({ type: 'notification', notification: { method, params } });
    });
  stashComposerDraft('room-planning', 'half a reply');
  assert.ok('room-planning' in seenMarks(), 'the room was read');
  const shownSince = f.renders.length - 1;
  await edge('thread/unlisted', { threadId: 'room-planning' });
  assert.deepEqual(
    f.state().catalog.sessions.map(({ id }) => id),
    ['lead-dev'],
    'the row leaves with the event'
  );
  const usable = [];
  window.mixdogDesktop.previewSession = async () => null;
  await useAppSessionOpen({
    navigationEpoch: { current: 0 },
    closeSidebarForNavigation() {},
    setRequestedSessionId() {},
    sessions: f.state().catalog.sessions,
    tabs: f.state().tabs,
    finishPendingConversationHandoff() {},
    activateSelection: (selection) => usable.push(selection.id),
  }).openSession('room-planning');
  assert.deepEqual(usable, ['room-planning'], 'the session still opens');
  await edge('thread/started', { thread: row('room-planning', 3) });
  await act(async () => {
    for (const run of due.splice(0)) run();
  });
  assert.deepEqual(
    f.state().catalog.sessions.map(({ id }) => id),
    ['room-planning', 'lead-dev'],
    'listed again'
  );
  for (const rendered of f.renders.slice(shownSince)) {
    assert.deepEqual(rendered, ['session:room-planning', 'session:lead-dev'], 'no render without the room');
  }
  assert.deepEqual(f.opened, [], 'nothing is reopened');
  assert.deepEqual(f.closedPaneKeys, [], 'the room’s tab stays');
  assert.equal(stashedComposerDraft('room-planning'), 'half a reply', 'its draft stays');
  assert.deepEqual(purgedPreviews, [], 'its image previews stay');
  assert.ok('room-planning' in seenMarks(), 'its read mark stays');
  assert.deepEqual(f.diagnostics, [], 'no view change is logged');
});

test('an unlisted room keeps its members for its open view; the core deleting it takes them', async (t) => {
  const roomRow = { ...session('room-planning'), agentRoom: { id: 'room-1', name: 'Planning', members: ['bot'] } };
  const f = await fixture(t, {
    listed: async () => [session('lead-dev'), roomRow],
    tabs: [tab({ kind: 'session', id: 'room-planning' })],
  });
  let room;
  function Probe() {
    room = useAgentRoom('room-planning');
    return null;
  }
  const probeHost = document.createElement('div');
  document.body.append(probeHost);
  const probe = createRoot(probeHost);
  await act(async () => probe.render(React.createElement(Probe)));
  t.after(async () => {
    await act(async () => probe.unmount());
    probeHost.remove();
  });
  assert.deepEqual(room?.members, ['bot']);
  // The roster's list once the core unlists the room.
  await act(async () => f.host.publish([session('lead-dev')]));
  assert.deepEqual(
    f.state().catalog.sessions.map(({ id }) => id),
    ['lead-dev']
  );
  assert.deepEqual(room?.members, ['bot'], 'a message from its composer still addresses its members');
  await f.deleted('room-planning');
  assert.equal(room, null);
});

test('an unlisted agent-mode chat keeps its mode, a deleted bot’s home its mark, each its title; the core deleting them takes them', async (t) => {
  const chat = { ...session('sess_chat'), title: 'Plans with Ada', sessionMode: 'agent' };
  const home = { ...session('sess_home_ada'), agentDeleted: true };
  const f = await fixture(t, {
    listed: async () => [session('lead-dev'), chat, home],
    tabs: [tab({ kind: 'session', id: 'sess_chat' }), tab({ kind: 'session', id: 'sess_home_ada' })],
  });
  let seen;
  function Probe() {
    seen = {
      mode: useAgentChatSession('sess_chat'),
      botDeleted: useDeletedBotSession('sess_home_ada'),
      title: useSessionTitle('sess_chat', 'Session'),
    };
    return null;
  }
  const probeHost = document.createElement('div');
  document.body.append(probeHost);
  const probe = createRoot(probeHost);
  await act(async () => probe.render(React.createElement(Probe)));
  t.after(async () => {
    await act(async () => probe.unmount());
    probeHost.remove();
  });
  const listedAll = { mode: true, botDeleted: true, title: 'Plans with Ada' };
  assert.deepEqual(seen, listedAll);
  // The roster's list once the core unlists both.
  await act(async () => f.host.publish([session('lead-dev')]));
  assert.deepEqual(
    f.state().catalog.sessions.map(({ id }) => id),
    ['lead-dev']
  );
  assert.deepEqual(seen, listedAll, 'the open views keep their styling, intro, send refusal and title');
  // A local change of the list (another session's rename) keeps them too.
  await act(async () => f.state().catalog.setSessions((rows) => rows.map((row) => ({ ...row, title: 'Lead' }))));
  assert.deepEqual(seen, listedAll);
  await f.deleted('sess_chat');
  await f.deleted('sess_home_ada');
  assert.deepEqual(seen, { mode: false, botDeleted: false, title: 'Session' });
});

test('only a session a view shows holds its data once unlisted, and closing its last view releases it', async (t) => {
  const agent = (id) => ({ ...session(id), sessionMode: 'agent' });
  const f = await fixture(t, {
    listed: async () => [session('lead-dev'), agent('chat-open'), agent('chat-closed')],
    tabs: [tab({ kind: 'session', id: 'chat-open' })],
  });
  assert.deepEqual([isAgentChatSession('chat-open'), isAgentChatSession('chat-closed')], [true, true]);
  await act(async () => f.host.publish([session('lead-dev')]));
  assert.equal(isAgentChatSession('chat-open'), true, 'the open view keeps its mode');
  assert.equal(isAgentChatSession('chat-closed'), false, 'a session no view shows holds nothing');
  await act(async () => f.state().setTabs([]));
  assert.equal(isAgentChatSession('chat-open'), false, 'its last view closed: released');
});

test('the core deleting the shown session moves the view on and logs it, whatever the page’s user activation says', async (t) => {
  const room = { kind: 'session', id: 'room-planning' };
  const lead = { kind: 'session', id: 'lead-dev' };
  const f = await fixture(t, {
    listed: ['lead-dev', 'room-planning'],
    tabs: [tab(room), tab(lead)],
    leaves: [{ id: 'leaf-1', tabs: [room, lead], activeKey: 'session:room-planning' }],
    focusedLeafId: 'leaf-1',
  });
  Object.defineProperty(window.navigator, 'userActivation', {
    configurable: true,
    value: { isActive: true, hasBeenActive: true },
  });
  t.after(() => delete window.navigator.userActivation);
  stashComposerDraft('room-planning', 'half a reply');
  await f.deleted('room-planning');
  assert.deepEqual(f.closedPaneKeys, ['session:room-planning']);
  assert.deepEqual(f.opened, ['lead-dev']);
  assert.equal(stashedComposerDraft('room-planning'), '', 'its draft goes');
  assert.deepEqual(purgedPreviews, ['room-planning'], 'its image previews go');
  assert.ok(!('room-planning' in seenMarks()), 'its read mark goes');
  assert.deepEqual(f.diagnostics, [
    { kind: 'view-change', from: 'session:room-planning', to: 'session:lead-dev', cause: 'session-deleted' },
  ]);
});

test('an empty list during reconnect closes nothing', async (t) => {
  const f = await fixture(t, { listed: ['a', 'b'], tabs: twoTabs });
  await f.push([]);
  assert.deepEqual(keys(f), ['session:a', 'session:b']);
  assert.deepEqual(f.closedPaneKeys, []);
});

test('a failed host listing closes nothing', async (t) => {
  const f = await fixture(t, { listed: ['a', 'b'], tabs: twoTabs });
  f.setListing(async () => {
    throw new Error('transport down');
  });
  await f.refresh();
  assert.deepEqual(keys(f), ['session:a', 'session:b']);
  assert.deepEqual(f.closedPaneKeys, []);
});

test('host catalogs that drop a cached id close nothing; its deletion event does', async (t) => {
  const f = await fixture(t, { cached: ['a', 'b'], listed: () => new Promise(() => {}), tabs: twoTabs });
  f.setListing(async () => [session('b')]);
  await f.refresh();
  await f.refresh();
  assert.deepEqual(keys(f), ['session:a', 'session:b']);
  assert.deepEqual(f.closedPaneKeys, []);
  await f.deleted('a');
  assert.deepEqual(keys(f), ['session:b']);
  assert.deepEqual(f.closedPaneKeys, ['session:a']);
});

test('a deletion event closes only its own session: a worker tab and a draft stay open', async (t) => {
  const f = await fixture(t, {
    listed: ['a'],
    tabs: [
      tab({ kind: 'session', id: 'a' }),
      tab({ kind: 'session', id: 'worker' }),
      tab({ kind: 'new', id: 'draft' }),
    ],
  });
  await f.push(['a', 'c']);
  await f.push(['a']);
  assert.deepEqual(f.closedPaneKeys, [], 'a session a push leaves out is not deleted');
  await f.deleted('c');
  assert.deepEqual(keys(f), ['session:a', 'session:worker', 'new:draft']);
  assert.deepEqual(f.closedPaneKeys, ['session:c']);
});

test('an in-flight local delete keeps owning its tab cleanup', async (t) => {
  const f = await fixture(t, { listed: ['a', 'b'], tabs: twoTabs });
  f.state().catalog.pendingDeletes.current.add('a');
  await f.deleted('a');
  assert.deepEqual(keys(f), ['session:a', 'session:b']);
  assert.deepEqual(f.closedPaneKeys, []);
});

// A catalog update on a phone with hundreds of sessions: only the sessions a
// tab shows are titled, not the whole catalog on every update.
test('a catalog update titles only the sessions a tab shows', () => {
  const read = [];
  const counted = (id, title) =>
    new Proxy(
      { id, title, preview: id },
      {
        get(target, key) {
          if (key !== 'id') read.push(id);
          return target[key];
        },
      }
    );
  const sessions = Array.from({ length: 300 }, (_, index) => counted(`s${index}`, `Session ${index}`));
  sessions[7] = counted('s7', 'Renamed seven');
  const tabs = [
    tab({ kind: 'session', id: 's7' }),
    tab({ kind: 'session', id: 's9', title: 'Pinned' }),
    tab({ kind: 'settings', id: 'general' }),
  ];
  const next = retitleSessionTabs(tabs, sessions);
  assert.equal(next[0].title, 'Renamed seven');
  assert.equal(next[1], tabs[1], 'a selection-pinned title stays');
  assert.equal(next[2], tabs[2]);
  assert.deepEqual([...new Set(read)], ['s7'], 'no other session is read');
  // Nothing changed: the same array comes back (no tab state update).
  assert.equal(retitleSessionTabs(next, sessions), next);
});

test('restore: a stale pool row does not resurrect a deleted Lead tab', () => {
  const ids = restorableSessionIds(
    [{ id: 'live' }],
    [
      { sessionId: 'deleted', ownerSessionId: 'deleted' },
      { sessionId: 'orphan-worker', ownerSessionId: 'deleted' },
    ]
  );
  assert.deepEqual([...ids], ['live']);
});

test('restore: a worker session of a listed Lead keeps its tab', () => {
  const ids = restorableSessionIds(
    [{ id: 'lead' }],
    [
      { sessionId: 'lead', ownerSessionId: 'lead' },
      { sessionId: 'worker', ownerSessionId: 'lead' },
    ]
  );
  assert.deepEqual([...ids].sort(), ['lead', 'worker']);
});

test('the catalog first renders as ready with the host list, also when a push already holds that list', async (t) => {
  // React's own scheduling: act() would flush the push's transition before the ready render could overtake it.
  const actEnvironment = globalThis.IS_REACT_ACT_ENVIRONMENT;
  globalThis.IS_REACT_ACT_ENVIRONMENT = false;
  const mounted = [];
  t.after(() => {
    for (const { root, host } of mounted) {
      root.unmount();
      host.remove();
    }
    delete window.mixdogDesktop;
    globalThis.IS_REACT_ACT_ENVIRONMENT = actEnvironment;
  });
  for (const order of ['replayed to the late subscriber', 'pushed while the read is out']) {
    window.localStorage.clear();
    const listed = [session('a')];
    let push = null;
    window.mixdogDesktop = {
      listSessions: async () => {
        if (order === 'pushed while the read is out') push(listed);
        return listed;
      },
      // The phone's catalog hands what it already holds to a subscriber that arrives after the first sync.
      subscribeSessions: (listener) => {
        push = listener;
        if (order === 'replayed to the late subscriber') listener(listed);
        return () => {};
      },
    };
    const host = document.createElement('main');
    document.body.append(host);
    const root = createRoot(host);
    mounted.push({ root, host });
    const firstReady = new Promise((resolve) => {
      function Harness() {
        const catalog = useSessionCatalog(() => {});
        const [ready, setReady] = useState(false);
        useAppSessionActivity({
          sessions: catalog.sessions,
          setTabs() {},
          refreshSessions: catalog.refreshSessions,
          setSessionCatalogReady: setReady,
          closePaneTab() {},
        });
        if (ready) resolve(catalog.sessions.map(({ id }) => id));
        return null;
      }
      root.render(React.createElement(Harness));
    });
    assert.deepEqual(await firstReady, ['a'], order);
  }
});

test('a first page closes no tab and does not ready the catalog; a walk that failed behind it is read again and readies it once whole', async (t) => {
  t.mock.timers.enable({ apis: ['setTimeout'] });
  let reads = 0;
  const f = await fixture(t, {
    cached: ['a', 'b'],
    tabs: twoTabs,
    listed: async () => {
      reads += 1;
      if (reads === 1) return markPartialCatalog(['a'].map(session));
      if (reads === 2) throw new Error('connection lost');
      return ['a', 'b'].map(session);
    },
  });
  await act(async () => new Promise((resolve) => setImmediate(resolve)));
  assert.deepEqual(keys(f), ['session:a', 'session:b'], 'the session on a later page keeps its tab');
  assert.deepEqual(f.closedPaneKeys, []);
  assert.deepEqual(f.readyCalls, [], 'a first page is not the catalog');
  await act(async () => {
    t.mock.timers.tick(1_200);
    await new Promise((resolve) => setImmediate(resolve));
  });
  assert.deepEqual(f.readyCalls, [true], 'ready once the whole list arrived');
  assert.deepEqual(keys(f), ['session:a', 'session:b']);
});
