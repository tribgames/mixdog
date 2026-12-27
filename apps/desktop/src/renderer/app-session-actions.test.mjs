import assert from 'node:assert/strict';
import test, { after } from 'node:test';
import React, { act, useRef, useState } from 'react';
import { createRoot } from 'react-dom/client';
import { installTestDom } from './test-support/test-dom.mjs';

const { dom } = installTestDom(null, {
  html: '<!doctype html><html><body></body></html>',
  jsdom: {
    url: 'https://mixdog.test/',
  },
  expose: ['navigator'],
});
after(() => dom.window.close());

const { usePaneWorkspace } = await import('./pane-workspace-state.ts');
const { closeSessionPaneTabs } = await import('./session-tab-cleanup.ts');
const { navigationKey } = await import('./text-format.ts');
const { addReplyQuote, replyQuotesFor, resetReplyQuotes } = await import('./reply-quotes.ts');
const { useAppSessionActions } = await import('./use-app-session-actions.ts');

async function fixture(t, api) {
  window.mixdogDesktop = api;
  const host = document.createElement('main');
  document.body.append(host);
  const root = createRoot(host);
  const deleted = [];
  const snapshots = [];
  const closedPaneKeys = [];
  const opened = [];
  const removalListeners = new Set();
  let current;
  function Harness() {
    const [sessions, setSessions] = useState([
      { id: 'session-a', title: 'Original', archived: false, working: false, messageCount: 2 },
      { id: 'session-b', title: 'Another session', archived: false },
    ]);
    const [tabs, setTabs] = useState(
      sessions.map(({ id, title }) => ({
        key: `session:${id}`,
        title,
        selection: { kind: 'session', id },
      }))
    );
    // The app's selection: its ref is read at once, its state renders.
    const [selection, setSelectionState] = useState({ kind: 'session', id: 'session-a' });
    const selectionRef = useRef(selection);
    const viewedSessionRef = useRef('session-a');
    const unreadViewedSessionRef = useRef('session-a');
    const setSelection = (next) => {
      selectionRef.current = next;
      setSelectionState(next);
    };
    // The app's own pane workspace: it keeps its active tab apart from the
    // global selection (a focused file tab leaves the selection on a session).
    const workspace = usePaneWorkspace(null);
    const focus = workspace.openInFocused;
    const closePaneTab = (key) => {
      closedPaneKeys.push(key);
      workspace.closeTabByKey(key);
    };
    const [error, setError] = useState('');
    const [requestedSessionId, setRequestedSessionId] = useState('');
    const navigationEpoch = useRef(0);
    const pendingRenames = useRef(new Map());
    const pendingArchives = useRef(new Map());
    const pendingDeletes = useRef(new Set());
    const actions = useAppSessionActions({
      sessions,
      setSessions,
      tabs,
      setTabs,
      setError,
      pendingRenames,
      pendingArchives,
      pendingDeletes,
      navigationEpoch,
      setRequestedSessionId,
      refreshSessions: async () => sessions,
      invalidateSessionListings() {},
      applySnapshot: (value) => snapshots.push(value),
      activateSelection: setSelection,
      onSessionDeleted: (id) => deleted.push(id),
      closeSessionTabs: (id) => {
        const { leaves, focusedLeafId } = workspace.now();
        return closeSessionPaneTabs(id, leaves, focusedLeafId, tabs, setTabs, closePaneTab);
      },
      // The app's openSession: the session's tab opens in the focused pane and is selected.
      openSession: (id) => {
        opened.push(id);
        focus({ kind: 'session', id });
        setSelection({ kind: 'session', id });
      },
      subscribeSessionsRemoved: (listener) => {
        removalListeners.add(listener);
        return () => removalListeners.delete(listener);
      },
      selectionRef,
      viewedSessionRef,
      unreadViewedSessionRef,
      setSelection,
      lastSessionStorageKey: 'test:last-session',
    });
    current = {
      ...actions,
      viewedSessionRef,
      unreadViewedSessionRef,
      leaves: workspace.leaves,
      focus,
      sessions,
      setSessions,
      tabs,
      selection,
      setSelection,
      error,
      navigationEpoch,
      requestedSessionId,
      setRequestedSessionId,
    };
    return null;
  }
  window.localStorage.clear();
  await act(async () => root.render(React.createElement(Harness)));
  // One group holding both sessions, A shown.
  await act(async () => {
    for (const id of ['session-a', 'session-b', 'session-a']) current.focus({ kind: 'session', id });
  });
  t.after(async () => {
    await act(async () => root.unmount());
    host.remove();
  });
  return {
    state: () => current,
    deleted,
    snapshots,
    closedPaneKeys,
    opened,
    /** A host catalog that no longer lists these sessions (deleted elsewhere). */
    removed: (ids) =>
      act(async () => {
        for (const listener of [...removalListeners]) listener(ids);
      }),
  };
}

for (const action of ['rename', 'archive']) {
  test(`failed ${action} restores only its own field, preserving newer session activity`, async (t) => {
    const gate = Promise.withResolvers();
    const f = await fixture(t, {
      renameSession: () => gate.promise,
      setSessionArchived: () => gate.promise,
    });
    let pending;
    await act(async () => {
      pending = (
        action === 'rename'
          ? f.state().renameSession('session-a', 'Requested title')
          : f.state().archiveSession('session-a', true)
      ).catch((error) => error);
    });
    await act(async () => {
      f.state().setSessions((rows) =>
        rows.map((row) =>
          row.id === 'session-a' ? { ...row, working: true, messageCount: 7, custom: 'new metadata' } : row
        )
      );
    });
    await act(async () => {
      gate.reject(new Error(`${action} failed`));
      await pending;
    });
    const row = f.state().sessions.find((entry) => entry.id === 'session-a');
    assert.equal(action === 'rename' ? row.title : row.archived, action === 'rename' ? 'Original' : false);
    assert.equal(row.working, true);
    assert.equal(row.messageCount, 7);
    assert.equal(row.custom, 'new metadata');
    assert.equal(f.state().error, `${action} failed`);
  });
}

for (const navigate of [false, true]) {
  test(`session deletion ${navigate ? 'preserves a newer navigation' : 'opens the neighbour when its session is still selected'}`, async (t) => {
    const gate = Promise.withResolvers();
    const f = await fixture(t, { deleteSession: () => gate.promise });
    let pending;
    await act(async () => {
      pending = f.state().deleteSession('session-a');
    });
    if (navigate) {
      await act(async () => {
        f.state().navigationEpoch.current += 1;
        f.state().setSelection({ kind: 'session', id: 'session-b' });
        f.state().focus({ kind: 'session', id: 'session-b' });
        f.state().setRequestedSessionId('session-b');
      });
    }
    await act(async () => {
      gate.resolve({ sessionId: 'session-b' });
      await pending;
    });
    // Without a newer navigation the neighbour tab opens (not a draft); the
    // deleted session's pane tab closes either way.
    assert.deepEqual(f.state().selection, { kind: 'session', id: 'session-b' });
    assert.deepEqual(f.opened, navigate ? [] : ['session-b']);
    assert.deepEqual(f.closedPaneKeys, ['session:session-a']);
    assert.equal(f.state().requestedSessionId, navigate ? 'session-b' : '');
    assert.deepEqual(
      f.state().sessions.map(({ id }) => id),
      ['session-b']
    );
    assert.deepEqual(
      f.state().tabs.map(({ key }) => key),
      ['session:session-b']
    );
    assert.deepEqual(f.deleted, ['session-a']);
    assert.deepEqual(f.snapshots, [{ sessionId: 'session-b' }]);
  });
}

test('a session deleted elsewhere gets the local teardown, and the selection leaves it with a file tab in front', async (t) => {
  const f = await fixture(t, {});
  t.after(resetReplyQuotes);
  addReplyQuote('session-a', 'discard');
  addReplyQuote('session-b', 'keep');
  const file = { kind: 'file', project: 'p', rel: 'notes.md' };
  // The global selection stays on session A while the pane shows the file.
  await act(async () => f.state().focus(file));
  window.localStorage.setItem('test:last-session', 'session-a');

  await f.removed(['session-a']);

  assert.deepEqual(replyQuotesFor('session-a'), []);
  assert.deepEqual(replyQuotesFor('session-b'), ['keep']);
  assert.deepEqual(f.deleted, ['session-a'], 'its surfaces are released');
  assert.deepEqual(f.closedPaneKeys, ['session:session-a']);
  assert.deepEqual(
    f.state().tabs.map(({ key }) => key),
    ['session:session-b']
  );
  assert.equal(f.state().leaves[0].activeKey, navigationKey(file), 'the file stays in front');
  assert.deepEqual(f.opened, []);
  assert.deepEqual(f.state().selection, { kind: 'new' });
  assert.equal(f.state().viewedSessionRef.current, '');
  assert.equal(f.state().unreadViewedSessionRef.current, '');
  assert.equal(window.localStorage.getItem('test:last-session'), null);
});
