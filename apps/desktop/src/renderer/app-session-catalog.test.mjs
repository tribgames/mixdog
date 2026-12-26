import assert from 'node:assert/strict';
import test, { after } from 'node:test';
import React, { act } from 'react';
import { createRoot } from 'react-dom/client';
import { installTestDom } from './test-support/test-dom.mjs';
import { isDeletedSession, setOpenSessionViews, useSessionCatalog } from './app-session-catalog.ts';
import { useUnreadSessions } from './app-unread-sessions.ts';
import {
  catalogApprovalSessionIds,
  publishCatalogApprovalSessions,
  subscribeCatalogApprovalSessions,
} from './session-catalog-approvals.ts';
import { publishSessionGlances, useSessionGlance, useSessionTitle } from './session-glance-store.ts';
import {
  flushCachedSessionCatalogWrite,
  readCachedSessionCatalog,
  writeCachedSessionCatalog,
} from './session-catalog-cache.ts';
import { useSidebarSessionFilter } from './session-sidebar-state.ts';
import { markPartialCatalog } from '../shared/session-catalog.ts';

const { dom } = installTestDom(null, {
  html: '<!doctype html><html><body></body></html>',
  jsdom: { url: 'https://mixdog.test/' },
});
after(() => dom.window.close());

test('rename, its identical server ack, and a rollback each publish the session glance', async (t) => {
  window.localStorage.clear();
  const base = { id: 's1', title: 'Old', preview: 'p', archived: false };
  writeCachedSessionCatalog([base]);
  window.mixdogDesktop = {};
  const host = document.createElement('main');
  document.body.append(host);
  const root = createRoot(host);
  let catalog;
  let glance;
  function Harness() {
    catalog = useSessionCatalog(() => {});
    glance = useSessionGlance('s1');
    return null;
  }
  await act(async () => root.render(React.createElement(Harness)));
  t.after(async () => {
    await act(async () => root.unmount());
    host.remove();
    delete window.mixdogDesktop;
  });
  const retitle = (title) => (rows) => rows.map((row) => (row.id === 's1' ? { ...row, title } : row));
  assert.equal(glance.title, 'Old');
  await act(async () => catalog.setSessions(retitle('New')));
  assert.equal(glance.title, 'New');
  await act(async () => catalog.setSessions(retitle('New')));
  assert.equal(glance.title, 'New');
  await act(async () => catalog.setSessions(retitle('Old')));
  assert.equal(glance.title, 'Old');
});

test('a remounted catalog owner leaves mounted readers on the live catalog, never updating them mid-render', async (t) => {
  window.localStorage.clear();
  const row = (title) => ({ id: 's1', title, preview: 'p', archived: false });
  writeCachedSessionCatalog([row('Cached')]);
  const listing = Promise.withResolvers();
  let push;
  window.mixdogDesktop = {
    listSessions: () => listing.promise,
    subscribeSessions(listener) {
      push = listener;
      return () => {};
    },
  };
  const renderErrors = [];
  const consoleError = console.error;
  console.error = (...args) => {
    const text = args.map(String).join(' ');
    if (text.includes('while rendering a different component')) renderErrors.push(text);
    else consoleError(...args);
  };
  const host = document.createElement('main');
  document.body.append(host);
  const root = createRoot(host);
  t.after(async () => {
    await act(async () => root.unmount());
    host.remove();
    delete window.mixdogDesktop;
    console.error = consoleError;
  });
  let glance;
  let owner;
  function Owner() {
    owner = useSessionCatalog(() => {});
    return null;
  }
  function Reader() {
    glance = useSessionGlance('s1');
    return null;
  }
  const mount = (generation) =>
    act(async () =>
      root.render(
        React.createElement(
          React.Fragment,
          null,
          React.createElement(Owner, { key: generation }),
          React.createElement(Reader)
        )
      )
    );
  await mount(1);
  await act(async () => push([row('Live')]));
  assert.equal(glance.title, 'Live');
  const previous = owner.refreshSessions();
  // The durable cache lags the live catalog; the owner remounts (Fast Refresh,
  // a recovered render error) while the reader stays mounted.
  writeCachedSessionCatalog([row('Cached')]);
  await mount(2);
  assert.equal(glance.title, 'Live');
  assert.deepEqual(renderErrors, []);
  // The host confirms the catalog the remounted owner holds: the reader follows it.
  await act(async () => push([row('Cached')]));
  assert.equal(glance.title, 'Cached');
  await act(async () => {
    listing.resolve([row('Obsolete')]);
    await previous;
  });
  assert.equal(glance.title, 'Cached', 'the former owner cannot republish its late listing');
  assert.deepEqual(renderErrors, []);
});

test('a first page adds and updates rows but never removes the cached ones; the refresh ends with the whole list or an error, never on page one', async (t) => {
  window.localStorage.clear();
  const row = (id, title = id) => ({ id, title, preview: 'p', archived: false });
  writeCachedSessionCatalog([row('a'), row('z', 'cached later page')]);
  const answers = [
    markPartialCatalog([row('a', 'fresh'), row('b')]),
    new Error('connection lost'),
    [row('a', 'fresh'), row('b'), row('z')],
  ];
  window.mixdogDesktop = {
    listSessions: async () => {
      const next = answers.shift();
      if (next instanceof Error) throw next;
      return next;
    },
  };
  const host = document.createElement('main');
  document.body.append(host);
  const root = createRoot(host);
  let catalog;
  const removed = [];
  function Harness() {
    catalog = useSessionCatalog(() => {});
    return null;
  }
  await act(async () => root.render(React.createElement(Harness)));
  t.after(async () => {
    await act(async () => root.unmount());
    host.remove();
    delete window.mixdogDesktop;
  });
  catalog.subscribeRemoved((ids) => removed.push(...ids));
  // The first page then a failed walk: the refresh fails as incomplete, the page keeps its rows and nothing was reported deleted.
  let failure;
  await act(async () => void (await catalog.refreshSessions().catch((error) => (failure = error))));
  assert.match(String(failure?.message), /incomplete/);
  assert.deepEqual(catalog.sessions.map((s) => `${s.id}:${s.title}`).sort(), ['a:fresh', 'b:b', 'z:cached later page']);
  assert.deepEqual(removed, []);
  answers.unshift(markPartialCatalog([row('a', 'fresh'), row('b')]));
  await act(async () => void (await catalog.refreshSessions()));
  assert.deepEqual(catalog.sessions.map((s) => s.id).sort(), ['a', 'b', 'z']);
  assert.deepEqual(removed, []);
});

test('the list a phone stored is painted when pushed; the whole list after it is the host’s word', async (t) => {
  window.localStorage.clear();
  flushCachedSessionCatalogWrite();
  writeCachedSessionCatalog([]);
  let push;
  const listing = Promise.withResolvers();
  window.mixdogDesktop = {
    listSessions: () => listing.promise,
    subscribeSessions(listener) {
      push = listener;
      return () => {};
    },
  };
  const host = document.createElement('main');
  document.body.append(host);
  const root = createRoot(host);
  let catalog;
  function Harness() {
    catalog = useSessionCatalog(() => {});
    return null;
  }
  await act(async () => root.render(React.createElement(Harness)));
  t.after(async () => {
    await act(async () => root.unmount());
    host.remove();
    delete window.mixdogDesktop;
  });
  const row = (id, title = id) => ({ id, title, preview: 'p', archived: false });
  const reading = catalog.refreshSessions();
  await act(async () => push(markPartialCatalog([row('a', 'stored'), row('b')])));
  assert.deepEqual(
    catalog.sessions.map(({ title }) => title),
    ['stored', 'b']
  );
  await act(async () => {
    listing.resolve([row('a', 'fresh'), row('c')]);
    await reading;
  });
  assert.deepEqual(
    catalog.sessions.map(({ title }) => title).sort(),
    ['c', 'fresh'],
    'a read under way is not dropped for it'
  );
});

/** A host that tells deletions, and answers a listing with `answer()`; `publishFirst` sends the whole list to subscribers
 *  before the listing returns, as the desktop roster does (remote-roster-feed.ts `list`). */
async function deletionHarness(t, { publishFirst }) {
  window.localStorage.clear();
  const listeners = new Set();
  const deletedListeners = new Set();
  let answer = () => [];
  window.mixdogDesktop = {
    subscribeSessions(listener) {
      listeners.add(listener);
      return () => listeners.delete(listener);
    },
    subscribeSessionDeleted(listener) {
      deletedListeners.add(listener);
      return () => deletedListeners.delete(listener);
    },
    async listSessions() {
      const rows = answer();
      if (publishFirst) for (const listener of [...listeners]) listener(rows);
      return rows;
    },
  };
  const host = document.createElement('main');
  document.body.append(host);
  const root = createRoot(host);
  let catalog;
  function Harness() {
    catalog = useSessionCatalog(() => {});
    return null;
  }
  await act(async () => root.render(React.createElement(Harness)));
  t.after(async () => {
    await act(async () => root.unmount());
    host.remove();
    delete window.mixdogDesktop;
  });
  return {
    refresh: (rows) => {
      answer = () => rows;
      return act(async () => void (await catalog.refreshSessions()));
    },
    remove: (id) =>
      act(async () => {
        for (const listener of [...deletedListeners]) listener(id);
      }),
  };
}

const plainRow = (id) => ({ id, title: id, preview: 'p', archived: false });

test('a deletion leaves the next startup cache at once: a write still pending and one already made both lose the row', async (t) => {
  const host = await deletionHarness(t, { publishFirst: false });
  await host.refresh([plainRow('cache-a'), plainRow('cache-x'), plainRow('cache-y')]);
  await host.remove('cache-x');
  // The window closes before the pending write's debounce.
  flushCachedSessionCatalogWrite();
  assert.deepEqual(
    readCachedSessionCatalog().map((s) => s.id),
    ['cache-a', 'cache-y']
  );
  await host.remove('cache-y');
  flushCachedSessionCatalogWrite();
  assert.deepEqual(
    readCachedSessionCatalog().map((s) => s.id),
    ['cache-a']
  );
});

test('the startup cache keeps an agent row only while a tab shows it or the sidebar lists agents', async (t) => {
  const host = await deletionHarness(t, { publishFirst: false });
  let filter;
  function Sidebar() {
    filter = useSidebarSessionFilter();
    return null;
  }
  const sidebar = createRoot(document.createElement('aside'));
  await act(async () => sidebar.render(React.createElement(Sidebar)));
  t.after(async () => {
    setOpenSessionViews([]);
    await act(async () => sidebar.unmount());
    window.localStorage.clear();
  });
  const agentRow = (id) => ({ ...plainRow(id), agentSession: true });
  const cached = () => {
    flushCachedSessionCatalogWrite();
    return readCachedSessionCatalog().map((s) => s.id);
  };
  setOpenSessionViews(['tab-agent']);
  await host.refresh([agentRow('tab-agent'), agentRow('worker'), plainRow('lead')]);
  assert.deepEqual(cached(), ['tab-agent', 'lead']);
  // No catalog follows: the tab opened last is still named at the next start.
  setOpenSessionViews(['tab-agent', 'worker']);
  assert.deepEqual(cached(), ['tab-agent', 'worker', 'lead']);
  setOpenSessionViews([]);
  assert.deepEqual(cached(), ['lead']);
  await act(async () => filter.updateShowAgents(true));
  assert.deepEqual(cached(), ['tab-agent', 'worker', 'lead']);
  await act(async () => filter.updateShowAgents(false));
  assert.deepEqual(cached(), ['lead']);
});

test('hidden agent rows never crowd a listed session out of the startup cache', async (t) => {
  const host = await deletionHarness(t, { publishFirst: false });
  const workers = Array.from({ length: 500 }, (_, index) => ({ ...plainRow(`worker-${index}`), agentSession: true }));
  await host.refresh([...workers, plainRow('older-lead')]);
  flushCachedSessionCatalogWrite();
  assert.deepEqual(
    readCachedSessionCatalog().map((s) => s.id),
    ['older-lead']
  );
});

test('the desktop sequence (list, publish, subscription, resume): a whole list naming a deleted id again retires its mark; one omitting it keeps it', async (t) => {
  const host = await deletionHarness(t, { publishFirst: true });
  await host.remove('desk-gone');
  await host.remove('desk-reborn');
  await host.refresh([plainRow('desk-a'), plainRow('desk-reborn')]);
  assert.equal(isDeletedSession('desk-reborn'), false, 'listed again: a thread of the same id made since');
  assert.equal(isDeletedSession('desk-gone'), true, 'still not openable after a refresh that omits it');
});

test('a whole listing returned without a publication never clears the marks: a deleted id stays unopenable', async (t) => {
  const host = await deletionHarness(t, { publishFirst: false });
  await host.remove('remote-gone');
  await host.refresh([plainRow('remote-a')]);
  assert.equal(isDeletedSession('remote-gone'), true);
});

test('a catalog push switching approval to running or running to unread commits all signals in one render', async (t) => {
  window.localStorage.clear();
  publishCatalogApprovalSessions([]);
  let push;
  window.mixdogDesktop = {
    subscribeSessions(listener) {
      push = listener;
      return () => {};
    },
  };
  const host = document.createElement('main');
  document.body.append(host);
  const root = createRoot(host);
  const observed = [];
  let catalog;
  function Harness() {
    const viewedRef = React.useRef('');
    const { unreadSessionIds, reconcileUnreadSessions, promoteUnreadSessions } = useUnreadSessions({
      viewedSessionRef: viewedRef,
    });
    catalog = useSessionCatalog(reconcileUnreadSessions, promoteUnreadSessions);
    const approvalIds = React.useSyncExternalStore(
      subscribeCatalogApprovalSessions,
      catalogApprovalSessionIds,
      catalogApprovalSessionIds
    );
    const s1 = catalog.sessions.find((row) => row.id === 's1');
    const frame = {
      working: s1?.leadWorking === true,
      approval: approvalIds.has('s1'),
      unread: unreadSessionIds.has('s1'),
    };
    React.useLayoutEffect(() => {
      observed.push(frame);
    });
    return null;
  }
  await act(async () => root.render(React.createElement(Harness)));
  t.after(async () => {
    publishCatalogApprovalSessions([]);
    await act(async () => root.unmount());
    host.remove();
    delete window.mixdogDesktop;
  });

  // Initial push: s1 is awaiting approval in 확인 필요 (existing messages already seen).
  await act(async () =>
    push([
      {
        id: 's1',
        title: 's1',
        preview: '',
        archived: false,
        messageCount: 2,
        readMessageCount: 2,
        awaitingApproval: true,
      },
    ])
  );
  observed.length = 0;

  // Approval answered elsewhere -> switches directly to running (작업 중):
  // must NEVER render an intermediate quiet frame where approval=false and working=false.
  await act(async () =>
    push([
      {
        id: 's1',
        title: 's1',
        preview: '',
        archived: false,
        messageCount: 2,
        readMessageCount: 2,
        awaitingApproval: false,
        working: true,
        leadWorking: true,
      },
    ])
  );
  assert.equal(
    observed.some((frame) => !frame.approval && !frame.working && !frame.unread),
    false,
    `unexpected quiet bounce frame: ${JSON.stringify(observed)}`
  );
  assert.deepEqual(observed.at(-1), { working: true, approval: false, unread: false });

  observed.length = 0;
  // Turn finishes -> switches directly from running (작업 중) to unread (확인 필요):
  // sessions and unread must land in the same commit with no quiet bounce frame.
  await act(async () =>
    push([
      {
        id: 's1',
        title: 's1',
        preview: '',
        archived: false,
        messageCount: 3,
        awaitingApproval: false,
        working: false,
        leadWorking: false,
      },
    ])
  );
  assert.equal(
    observed.some((frame) => !frame.approval && !frame.working && !frame.unread),
    false,
    `unexpected quiet bounce frame: ${JSON.stringify(observed)}`
  );
  assert.deepEqual(observed.at(-1), { working: false, approval: false, unread: true });
});

test('an urgent refresh superseded by a running-to-unread push commits sessions and unread together', async (t) => {
  window.localStorage.clear();
  publishCatalogApprovalSessions([]);
  let push;
  let resolveRefresh;
  window.mixdogDesktop = {
    subscribeSessions(listener) {
      push = listener;
      return () => {};
    },
    listSessions() {
      return new Promise((resolve) => {
        resolveRefresh = resolve;
      });
    },
  };
  const host = document.createElement('main');
  document.body.append(host);
  const root = createRoot(host);
  const commits = [];
  let catalog;
  function Harness() {
    const viewedRef = React.useRef('');
    const { unreadSessionIds, reconcileUnreadSessions, promoteUnreadSessions } = useUnreadSessions({
      viewedSessionRef: viewedRef,
    });
    catalog = useSessionCatalog(reconcileUnreadSessions, promoteUnreadSessions);
    const s1 = catalog.sessions.find((row) => row.id === 's1');
    const frame = {
      working: s1?.leadWorking === true,
      unread: unreadSessionIds.has('s1'),
    };
    React.useLayoutEffect(() => {
      commits.push(frame);
    });
    return null;
  }
  await act(async () => root.render(React.createElement(Harness)));
  t.after(async () => {
    publishCatalogApprovalSessions([]);
    await act(async () => root.unmount());
    host.remove();
    delete window.mixdogDesktop;
  });

  // Baseline: s1 is running in 작업 중.
  await act(async () =>
    push([
      {
        id: 's1',
        title: 's1',
        preview: '',
        archived: false,
        messageCount: 2,
        readMessageCount: 2,
        working: true,
        leadWorking: true,
      },
    ])
  );
  commits.length = 0;

  // Start an urgent refresh, supersede it with a low-priority running -> unread push,
  // then resolve the superseded refresh in the same turn so urgent promotion runs.
  await act(async () => {
    const inFlight = catalog.refreshSessions();
    push([
      {
        id: 's1',
        title: 's1',
        preview: '',
        archived: false,
        messageCount: 3,
        readMessageCount: 2,
        working: false,
        leadWorking: false,
      },
    ]);
    resolveRefresh([
      {
        id: 's1',
        title: 's1',
        preview: '',
        archived: false,
        messageCount: 2,
        readMessageCount: 2,
        working: true,
        leadWorking: true,
      },
    ]);
    await inFlight;
  });

  assert.equal(
    commits.some((frame) => !frame.working && !frame.unread),
    false,
    `unexpected quiet bounce commit: ${JSON.stringify(commits)}`
  );
  assert.deepEqual(commits.at(-1), { working: false, unread: true });
});

test('a session’s title is drawn again when it changes, not when its last message or its work does', async (t) => {
  const row = (title, preview, working) => ({ id: 'titled', title, preview, working });
  publishSessionGlances([row('Build', 'one', false)]);
  const root = createRoot(document.createElement('main'));
  t.after(async () => {
    await act(async () => root.unmount());
    publishSessionGlances([]);
  });
  const drawn = [];
  function Title() {
    drawn.push(useSessionTitle('titled', 'Session'));
    return null;
  }
  await act(async () => root.render(React.createElement(Title)));
  await act(async () => publishSessionGlances([row('Build', 'two', true)]));
  await act(async () => publishSessionGlances([row('Ship', 'two', true)]));
  assert.deepEqual(drawn, ['Build', 'Ship']);
});
