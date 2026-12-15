import assert from 'node:assert/strict';
import test from 'node:test';
import React, { act } from 'react';
import { installTestDom } from './test-support/test-dom.mjs';

const { restore } = installTestDom(null, {
  html: '<!doctype html><html><body><main></main></body></html>',
  expose: ['HTMLElement', 'Element', 'Node', 'Event', 'MouseEvent', 'PointerEvent', 'FocusEvent', 'KeyboardEvent'],
  actEnvironment: false,
});
test.after(restore);
const { createRoot } = await import('react-dom/client');
const { SessionSidebarRow } = await import('./session-sidebar-rows.tsx');
const { requestSessionRead } = await import('./session-read-request.ts');
const { prepareSessionOpen, confirmSessionOpen, SessionContextWarmupContext } = await import(
  './session-open-intent.ts'
);
const { defaultSessionLaneStore } = await import('./session-lane-store.ts');

globalThis.IS_REACT_ACT_ENVIRONMENT = true;

const session = { id: 'pd-1', title: 'Pointer session', updatedAt: 1, createdAt: 1 };

function rowProps(over) {
  const noop = () => {};
  return {
    session,
    active: false,
    attention: '',
    rowKey: 'recent:pd-1',
    editingRowKey: '',
    sessionTitleDraft: '',
    sessionTitleInvalid: false,
    confirmingSessionId: '',
    deletingSessionId: '',
    onTitleDraftChange: noop,
    onStartRename: noop,
    onCancelRename: noop,
    onCommitRename: noop,
    onPrefetchSession: noop,
    onResumeSession: noop,
    onCloseEditor: noop,
    onSetConfirming: noop,
    onSetDeleting: noop,
    onRequestDelete: noop,
    onArchiveSession: async () => {},
    onFavoriteSession: async () => {},
    onDeleteSession: async () => {},
    ...over,
  };
}

test('pressing a session row requests its lane read at once, with no timer, and the open joins it', async (t) => {
  let reads = 0;
  let finish;
  window.mixdogDesktop = {
    prefetchSession: () => {
      reads += 1;
      return new Promise((resolve) => {
        finish = () => {
          defaultSessionLaneStore.apply({
            sessionId: 'pd-1',
            snapshot: { sessionId: 'pd-1', items: [{ id: 'x', role: 'user' }] },
          });
          resolve(true);
        };
      });
    },
  };
  t.after(() => {
    delete window.mixdogDesktop;
  });
  const root = createRoot(document.querySelector('main'));
  t.after(async () => act(async () => root.unmount()));
  await act(async () =>
    root.render(React.createElement(SessionSidebarRow, rowProps({ onPrefetchSession: (id) => requestSessionRead(id) })))
  );
  const row = document.querySelector('.session-row');
  assert.equal(defaultSessionLaneStore.get('pd-1'), null);
  await act(async () => {
    row.dispatchEvent(new window.MouseEvent('pointerdown', { bubbles: true, button: 0 }));
  });
  assert.equal(reads, 1, 'the press itself started the read (no hover delay)');
  // The click's open joins the in-flight read instead of fetching again.
  const joined = requestSessionRead('pd-1');
  assert.equal(reads, 1);
  await act(async () => finish());
  assert.equal(await joined, true);
  assert.ok(defaultSessionLaneStore.get('pd-1'), 'the lane is held by the time the click commits');
  await requestSessionRead('pd-1');
  assert.equal(reads, 1, 'a held lane is never read again');
});

// The intent's lane wait follows the press: it ends when the press does not
// become an open.
async function pressScenario(t, id, over = {}) {
  defaultSessionLaneStore.clear();
  const open = [];
  const subscribe = defaultSessionLaneStore.subscribe;
  defaultSessionLaneStore.subscribe = (sessionId, listener) => {
    open.push(sessionId);
    const stop = subscribe.call(defaultSessionLaneStore, sessionId, listener);
    return () => {
      open.splice(open.indexOf(sessionId), 1);
      stop();
    };
  };
  window.mixdogDesktop = { prefetchSession: async () => true };
  t.after(() => {
    defaultSessionLaneStore.subscribe = subscribe;
    delete window.mixdogDesktop;
  });
  const root = createRoot(document.querySelector('main'));
  t.after(async () => act(async () => root.unmount()));
  await act(async () =>
    root.render(
      React.createElement(SessionSidebarRow, {
        ...rowProps({ onPrefetchSession: prepareSessionOpen, ...over.props }),
        session: { ...session, id, ...over.session },
        rowKey: `recent:${id}`,
      })
    )
  );
  const row = document.querySelector('.session-row');
  const fire = (type, init = {}) =>
    act(async () =>
      row.dispatchEvent(
        type.startsWith('pointer')
          ? new window.MouseEvent(type, { bubbles: true, button: 0, ...init })
          : new window.Event(type, { bubbles: true })
      )
    );
  return { open, fire, root };
}

test('a cancelled press, or a pointer leaving while pressed, ends the intent wait', async (t) => {
  const { open, fire } = await pressScenario(t, 'pd-cancel');
  await fire('pointerdown');
  assert.deepEqual(open, ['pd-cancel'], 'the press waits for the lane');
  await fire('pointercancel');
  assert.deepEqual(open, [], 'pointercancel ended it');
  await fire('pointerdown');
  assert.deepEqual(open, ['pd-cancel']);
  await fire('pointerout');
  assert.deepEqual(open, [], 'leaving while pressed ended it');
});

test('a pointer that left after its release (touch) or a hover keeps the wait; the click commits it', async (t) => {
  const { open, fire } = await pressScenario(t, 'pd-touch');
  await fire('pointerdown');
  await fire('pointerup');
  await fire('pointerout');
  assert.deepEqual(open, ['pd-touch'], 'touch releases before it leaves');
  await fire('click');
});

test('a row that goes away without opening ends the wait; a real open keeps it until delivery', async (t) => {
  const { open, root, fire } = await pressScenario(t, 'pd-gone');
  await fire('pointerdown');
  assert.deepEqual(open, ['pd-gone']);
  await act(async () => root.render(null));
  assert.deepEqual(open, [], 'unmounting without an open ended it');

  const next = await pressScenario(t, 'pd-opened', {
    props: { onResumeSession: () => confirmSessionOpen('pd-opened') },
  });
  await next.fire('pointerdown');
  await next.fire('pointerup');
  await next.fire('click');
  assert.deepEqual(next.open, ['pd-opened'], 'the click navigated, so the wait stays');
  await act(async () => next.root.render(null));
  assert.deepEqual(next.open, ['pd-opened'], 'and outlives the row');
  defaultSessionLaneStore.apply({ sessionId: 'pd-opened', snapshot: { sessionId: 'pd-opened', items: [] } });
  assert.deepEqual(next.open, [], 'the lane delivery ended it');
});

test('a click that did not navigate ends the wait at once, with no timer', async (t) => {
  const { open, fire } = await pressScenario(t, 'pd-nonav');
  await fire('pointerdown');
  await fire('pointerup');
  await fire('click');
  assert.deepEqual(open, [], 'the click handler finalized the unconfirmed intent');
});

test('focus then blur out of the row ends the wait; blur within the row, or while pressed, does not', async (t) => {
  const { open, fire } = await pressScenario(t, 'pd-blur');
  const row = document.querySelector('.session-row');
  await fire('focusin');
  assert.deepEqual(open, ['pd-blur'], 'focus started the intent');
  await act(async () => {
    row.dispatchEvent(new window.FocusEvent('focusout', { bubbles: true, relatedTarget: row.querySelector('button') }));
  });
  assert.deepEqual(open, ['pd-blur'], 'focus moving inside the row keeps it');
  await act(async () => {
    row.dispatchEvent(new window.FocusEvent('focusout', { bubbles: true, relatedTarget: null }));
  });
  assert.deepEqual(open, [], 'focus leaving the row ended it');
  await fire('pointerdown');
  await act(async () => {
    row.dispatchEvent(new window.FocusEvent('focusout', { bubbles: true, relatedTarget: null }));
  });
  assert.deepEqual(open, ['pd-blur'], 'the press moving focus does not end its own intent');
});

test('a click on a row control (delete) ends its intent; the row is not opened', async (t) => {
  let resumed = 0;
  const { open, fire } = await pressScenario(t, 'pd-ctl', {
    session: { archived: true },
    props: { onResumeSession: () => (resumed += 1), onStartDelete: () => {} },
  });
  const control = document.querySelector('.session-row-delete');
  await fire('pointerdown');
  assert.deepEqual(open, ['pd-ctl']);
  await act(async () => control.dispatchEvent(new window.MouseEvent('click', { bubbles: true })));
  assert.deepEqual(open, [], 'the control finalized its own click');
  assert.equal(resumed, 0);
});

for (const key of ['Enter', ' ']) {
  test(`the fork toggle's ${key === ' ' ? 'Space' : key} key ends its intent; the row is not opened`, async (t) => {
    let resumed = 0;
    let toggled = 0;
    const { open, fire } = await pressScenario(t, `pd-fork-${key.trim() || 'space'}`, {
      props: { forkKind: 'root', onResumeSession: () => (resumed += 1), onToggleFork: () => (toggled += 1) },
    });
    const toggle = document.querySelector('.session-row-fork-toggle');
    await fire('focusin');
    assert.equal(open.length, 1, 'focus started the intent');
    await act(async () => toggle.dispatchEvent(new window.KeyboardEvent('keydown', { bubbles: true, key })));
    assert.deepEqual(open, [], 'the key finalized the unconfirmed intent');
    assert.equal(toggled, 1);
    assert.equal(resumed, 0);
  });
}

test('a context menu, and a press with a non-primary button, end or never start the intent', async (t) => {
  const { open, fire } = await pressScenario(t, 'pd-menu');
  await fire('pointerdown', { button: 2 });
  assert.deepEqual(open, [], 'a right-button press starts nothing');
  await fire('pointerdown');
  assert.deepEqual(open, ['pd-menu']);
  const row = document.querySelector('.session-row');
  await act(async () => row.dispatchEvent(new window.MouseEvent('contextmenu', { bubbles: true, cancelable: true })));
  assert.deepEqual(open, [], 'the context menu ended it');
});

test('a drag that ends without navigating ends the intent', async (t) => {
  const { open, fire } = await pressScenario(t, 'pd-drag');
  await fire('pointerdown');
  assert.deepEqual(open, ['pd-drag']);
  await fire('dragend');
  assert.deepEqual(open, []);
});

test('pressing a sidebar row warms Context at once, click joins the same IPC, and a cancelled press drops its unowned warmup without leaking into another session', async (t) => {
  const { ContextSection, contextRouteKey, hasDrawableContextStatus, prefetchContextStatus, warmSessionContextStatus } =
    await import('./session-rail-info.tsx');
  const { publishSessionRailSlot } = await import('./session-rail-layout.ts');
  const { setSessionPanelShown } = await import('./side-panel-preferences.ts');

  const leafId = 'pd-context-leaf';
  const railHost = document.createElement('div');
  const asked = [];
  const resolvers = new Map();
  let dockCoveredFor = '';

  window.mixdogDesktop = {
    prefetchSession: async () => true,
    invokeCapability: (request) => {
      if (request?.capability !== 'contextStatus') return Promise.resolve({ value: null });
      asked.push(request.sessionId);
      return new Promise((resolve) => {
        const list = resolvers.get(request.sessionId) ?? [];
        list.push(resolve);
        resolvers.set(request.sessionId, list);
      });
    },
  };
  publishSessionRailSlot(leafId, { element: railHost, sessionId: 'current', draftId: '', covered: false });
  setSessionPanelShown(true);

  const host = document.createElement('div');
  document.querySelector('main').append(host);
  const root = createRoot(host);
  t.after(async () => {
    await act(async () => root.unmount());
    host.remove();
    publishSessionRailSlot(leafId, null);
    defaultSessionLaneStore.clear();
    setSessionPanelShown(true);
    delete window.mixdogDesktop;
  });

  const warm = (sessionId, targetLeafId) =>
    warmSessionContextStatus(sessionId, {
      leafId: targetLeafId || leafId,
      dockOpen: (leaf, sid) => leaf === leafId && sid === dockCoveredFor,
    });

  const open = (id) => {
    confirmSessionOpen(id);
    warm(id);
  };
  const row = (id, { archived, ...props } = {}) =>
    React.createElement(
      SessionSidebarRow,
      rowProps({
        session: { ...session, id, archived },
        rowKey: `recent:${id}`,
        onPrefetchSession: prepareSessionOpen,
        ...props,
      })
    );
  const renderRows = (...children) =>
    act(async () =>
      root.render(React.createElement(SessionContextWarmupContext.Provider, { value: warm }, ...children))
    );
  const mountRow = async (id, props) => {
    await renderRows(row(id, props));
    return host.querySelector('.session-row');
  };

  const coldRow = await mountRow('pd-ctx-cold', { onResumeSession: open });
  await act(async () => {
    coldRow.dispatchEvent(new window.MouseEvent('pointerdown', { bubbles: true, button: 0 }));
    coldRow.dispatchEvent(new window.Event('focusin', { bubbles: true }));
  });
  assert.deepEqual(
    asked,
    ['pd-ctx-cold'],
    'press warms Context immediately and focus on the same press does not duplicate'
  );
  await act(async () => {
    coldRow.dispatchEvent(new window.MouseEvent('pointerup', { bubbles: true, button: 0 }));
    coldRow.dispatchEvent(new window.MouseEvent('click', { bubbles: true, button: 0 }));
  });
  assert.deepEqual(asked, ['pd-ctx-cold'], 'click joins the press-started contextStatus IPC');

  const routeKey = contextRouteKey('openai', 'gpt-5');
  const ownerCold = {};
  const releaseCold = prefetchContextStatus('pd-ctx-cold', 42000, {
    source: 'last_api_request',
    updatedAt: 9001,
    routeKey,
    owner: ownerCold,
  });
  t.after(releaseCold);
  assert.deepEqual(
    asked,
    ['pd-ctx-cold'],
    'pane targeted prefetch promotes the press-started IPC without a duplicate call'
  );

  await act(async () => {
    resolvers.get('pd-ctx-cold').shift()({
      value: {
        sessionId: 'pd-ctx-cold',
        provider: 'openai',
        model: 'gpt-5',
        measurement: { tokens: 42000, source: 'last_api_request', updatedAt: 9001 },
        messages: { semantic: { system: { tokens: 2000 }, chat: { tokens: 10000 } } },
      },
    });
    await Promise.resolve();
  });
  assert.equal(
    hasDrawableContextStatus('pd-ctx-cold', 42000, {
      source: 'last_api_request',
      updatedAt: 9001,
      routeKey,
      owner: ownerCold,
    }),
    true,
    'settled press-started IPC becomes immediately drawable for the opened session'
  );

  defaultSessionLaneStore.apply({
    sessionId: 'pd-ctx-warm',
    snapshot: {
      sessionId: 'pd-ctx-warm',
      provider: 'openai',
      model: 'gpt-5',
      contextTokens: 200000,
      stats: { currentContextTokens: 31000, currentContextSource: 'last_api_request', currentContextUpdatedAt: 9002 },
      items: [],
    },
  });
  const warmRow = await mountRow('pd-ctx-warm', { onResumeSession: open });
  await act(async () => {
    warmRow.dispatchEvent(new window.MouseEvent('pointerdown', { bubbles: true, button: 0 }));
    warmRow.dispatchEvent(new window.MouseEvent('pointerup', { bubbles: true, button: 0 }));
    warmRow.dispatchEvent(new window.MouseEvent('click', { bubbles: true, button: 0 }));
  });
  assert.equal(asked.filter((id) => id === 'pd-ctx-warm').length, 1, 'warm lane click keeps its press-started IPC');
  await act(async () => {
    resolvers.get('pd-ctx-warm').shift()({
      value: {
        sessionId: 'pd-ctx-warm',
        provider: 'openai',
        model: 'gpt-5',
        measurement: { tokens: 31000, source: 'last_api_request', updatedAt: 9002 },
        messages: { semantic: { system: { tokens: 1500 }, chat: { tokens: 8000 } } },
      },
    });
    await Promise.resolve();
  });
  assert.equal(
    hasDrawableContextStatus('pd-ctx-warm', 31000, {
      source: 'last_api_request',
      updatedAt: 9002,
      routeKey,
    }),
    true,
    'warm lane confirmation did not cancel its press-started warmup on finalize'
  );

  const cancelRow = await mountRow('pd-ctx-cancel');
  await act(async () => {
    cancelRow.dispatchEvent(new window.MouseEvent('pointerdown', { bubbles: true, button: 0 }));
  });
  assert.equal(asked.filter((id) => id === 'pd-ctx-cancel').length, 1);
  await act(async () => {
    cancelRow.dispatchEvent(new window.MouseEvent('pointercancel', { bubbles: true, button: 0 }));
  });
  await act(async () => {
    resolvers.get('pd-ctx-cancel').shift()({
      value: {
        sessionId: 'pd-ctx-cancel',
        provider: 'openai',
        model: 'gpt-5',
        measurement: { tokens: 77000, source: 'last_api_request', updatedAt: 9003 },
        messages: { semantic: { system: { tokens: 9000 }, chat: { tokens: 50000 } } },
      },
    });
    await Promise.resolve();
  });
  assert.equal(
    hasDrawableContextStatus('pd-ctx-cancel', 77000, {
      source: 'last_api_request',
      updatedAt: 9003,
      routeKey,
    }),
    false,
    'cancelled press drops its unowned warmup instead of caching its late reply'
  );
  await act(async () =>
    root.render(
      React.createElement(ContextSection, {
        open: true,
        onToggle() {},
        snapshot: {
          sessionId: 'pd-ctx-other',
          provider: 'openai',
          model: 'gpt-5',
          contextTokens: 200000,
          stats: {
            currentContextTokens: 12000,
            currentContextSource: 'last_api_request',
            currentContextUpdatedAt: 9004,
          },
        },
        onViewDetails() {},
      })
    )
  );
  assert.equal(
    document.querySelectorAll('[data-category="context"] .session-rail-part').length,
    0,
    'another session never displays the cancelled session breakdown'
  );

  const askedBeforeGuards = asked.length;
  dockCoveredFor = 'pd-ctx-dock-covered';
  await renderRows(
    row('pd-ctx-active', { active: true }),
    row(dockCoveredFor),
    row('sess_room_12345678'),
    row('pd-ctx-action', { archived: true })
  );
  const rows = [...host.querySelectorAll('.session-row')];
  await act(async () => {
    rows[0].dispatchEvent(new window.MouseEvent('pointerdown', { bubbles: true, button: 0 }));
    rows[1].dispatchEvent(new window.MouseEvent('pointerdown', { bubbles: true, button: 0 }));
    rows[2].dispatchEvent(new window.MouseEvent('pointerdown', { bubbles: true, button: 0 }));
    rows[3]
      .querySelector('.session-row-delete')
      .dispatchEvent(new window.MouseEvent('pointerdown', { bubbles: true, button: 0 }));
  });
  assert.equal(
    asked.length,
    askedBeforeGuards,
    'active row, dock-covered session, room, and delete control skip warmup'
  );

  setSessionPanelShown(false);
  await act(async () => {
    rows[3].dispatchEvent(new window.MouseEvent('pointerdown', { bubbles: true, button: 0 }));
  });
  assert.equal(asked.length, askedBeforeGuards, 'hidden rail skips press warmup');

  setSessionPanelShown(true);
  const kbdRow = await mountRow('pd-ctx-kbd', { onResumeSession: open });
  await act(async () => {
    kbdRow.dispatchEvent(new window.Event('focusin', { bubbles: true }));
  });
  assert.equal(asked.filter((id) => id === 'pd-ctx-kbd').length, 1, 'keyboard focus warms Context');
  await act(async () => {
    kbdRow.dispatchEvent(new window.FocusEvent('focusout', { bubbles: true, relatedTarget: null }));
  });
  await act(async () => {
    resolvers.get('pd-ctx-kbd').shift()({
      value: {
        sessionId: 'pd-ctx-kbd',
        provider: 'openai',
        model: 'gpt-5',
        measurement: { tokens: 22000, source: 'last_api_request', updatedAt: 9005 },
        messages: { semantic: { system: { tokens: 1000 }, chat: { tokens: 5000 } } },
      },
    });
    await Promise.resolve();
  });
  assert.equal(
    hasDrawableContextStatus('pd-ctx-kbd', 22000, {
      source: 'last_api_request',
      updatedAt: 9005,
      routeKey,
    }),
    false,
    'blurring without opening cancels the focus-started warmup'
  );
  await act(async () => {
    kbdRow.dispatchEvent(new window.Event('focusin', { bubbles: true }));
    kbdRow.dispatchEvent(new window.MouseEvent('click', { bubbles: true, button: 0 }));
  });
  assert.equal(asked.filter((id) => id === 'pd-ctx-kbd').length, 2, 'refocus starts a fresh warmup and click joins it');
  await act(async () => {
    resolvers.get('pd-ctx-kbd').shift()({
      value: {
        sessionId: 'pd-ctx-kbd',
        provider: 'openai',
        model: 'gpt-5',
        measurement: { tokens: 22000, source: 'last_api_request', updatedAt: 9005 },
        messages: { semantic: { system: { tokens: 1000 }, chat: { tokens: 5000 } } },
      },
    });
    await Promise.resolve();
  });
  assert.equal(
    hasDrawableContextStatus('pd-ctx-kbd', 22000, {
      source: 'last_api_request',
      updatedAt: 9005,
      routeKey,
    }),
    true,
    'focus -> click confirms and keeps the focus-started warmup'
  );
});

test('pressing a workspace session tab warms Context for its own pane, joins click without duplicate IPC, and skips active or close-button presses', async (t) => {
  const { warmSessionContextStatus } = await import('./session-rail-info.tsx');
  const { publishSessionRailSlot } = await import('./session-rail-layout.ts');
  const { setSessionPanelShown } = await import('./side-panel-preferences.ts');
  const { WorkspaceTabCell } = await import('./workspace-tab-cell.tsx');

  const focusedLeaf = 'tab-leaf-covered';
  const targetLeaf = 'tab-leaf-open';
  const hostA = document.createElement('div');
  const hostB = document.createElement('div');
  const asked = [];
  window.mixdogDesktop = {
    prefetchSession: async () => true,
    invokeCapability: (request) => {
      if (request?.capability === 'contextStatus') asked.push(request.sessionId);
      return new Promise(() => {});
    },
  };
  publishSessionRailSlot(focusedLeaf, { element: hostA, sessionId: 'other-a', draftId: '', covered: true });
  publishSessionRailSlot(targetLeaf, { element: hostB, sessionId: 'other-b', draftId: '', covered: false });
  setSessionPanelShown(true);

  const host = document.createElement('div');
  document.querySelector('main').append(host);
  const root = createRoot(host);
  t.after(async () => {
    await act(async () => root.unmount());
    host.remove();
    publishSessionRailSlot(focusedLeaf, null);
    publishSessionRailSlot(targetLeaf, null);
    defaultSessionLaneStore.clear();
    setSessionPanelShown(true);
    delete window.mixdogDesktop;
  });

  const warm = (sessionId, leafId) => warmSessionContextStatus(sessionId, { leafId: leafId || focusedLeaf });
  const noop = () => {};
  const tab = {
    key: 'session:tab-ctx-1',
    title: 'Tab session',
    selection: { kind: 'session', id: 'tab-ctx-1' },
  };
  const activeTab = {
    key: 'session:tab-ctx-active',
    title: 'Active tab',
    selection: { kind: 'session', id: 'tab-ctx-active' },
  };
  const cellProps = (entry, active) => ({
    tab: entry,
    paneId: targetLeaf,
    active,
    working: false,
    attention: '',
    dragging: false,
    entering: false,
    closing: false,
    dropLeft: false,
    dropRight: false,
    pinnedTabWidth: undefined,
    suppressTabClick: { current: '' },
    setTabNode: noop,
    selectTab: (selected) => {
      confirmSessionOpen(selected.selection.id);
      warm(selected.selection.id, targetLeaf);
    },
    startNativeDrag: noop,
    setTabMenu: noop,
    onCloseTab: noop,
    rename: null,
  });

  await act(async () =>
    root.render(
      React.createElement(
        SessionContextWarmupContext.Provider,
        { value: warm },
        React.createElement(
          React.Fragment,
          null,
          React.createElement(WorkspaceTabCell, cellProps(tab, false)),
          React.createElement(WorkspaceTabCell, cellProps(activeTab, true))
        )
      )
    )
  );
  const [inactiveCell, activeCell] = [...document.querySelectorAll('.workspace-tab')];
  await act(async () => {
    activeCell.dispatchEvent(new window.MouseEvent('pointerdown', { bubbles: true, button: 0 }));
    inactiveCell
      .querySelector('.workspace-tab-close')
      .dispatchEvent(new window.MouseEvent('pointerdown', { bubbles: true, button: 0 }));
  });
  assert.deepEqual(asked, [], 'active tab and close button skip press warmup');

  await act(async () => {
    inactiveCell
      .querySelector('.workspace-tab-main')
      .dispatchEvent(new window.MouseEvent('pointerdown', { bubbles: true, button: 0 }));
  });
  assert.deepEqual(asked, ['tab-ctx-1'], 'inactive session tab warms Context against its own pane leafId');

  await act(async () => {
    inactiveCell
      .querySelector('.workspace-tab-main')
      .dispatchEvent(new window.MouseEvent('pointerup', { bubbles: true, button: 0 }));
    inactiveCell
      .querySelector('.workspace-tab-main')
      .dispatchEvent(new window.MouseEvent('click', { bubbles: true, button: 0 }));
  });
  assert.deepEqual(asked, ['tab-ctx-1'], 'clicking the tab joins the press-started contextStatus IPC');
});
