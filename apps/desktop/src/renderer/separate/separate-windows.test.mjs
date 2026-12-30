import assert from 'node:assert/strict';
import test from 'node:test';

import React, { act } from 'react';
import { createRoot } from 'react-dom/client';
import { fakeSeparateWindows, installPointerPage } from '../test-support/separate-windows.mjs';
import { installTestDom } from '../test-support/test-dom.mjs';

const { window } = installTestDom(null, { expose: ['navigator', 'sessionStorage', 'localStorage'] });
const pointer = installPointerPage(window);

const { usePaneWorkspace } = await import('../pane-workspace-state.ts');
const { useSeparateWindows } = await import('./use-separate-windows.ts');
const { loadSeparateSurface, standInSurface } = await import('./surfaces.ts');
const { outParts, panelShut, panelWindow, partsLoaded, resetOutParts, useTabsHere } = await import('./out-parts.ts');
const { panelGrip, rowGrip, tabGrip, tabMenuItem, toggleGrip } = await import('./part-menu.ts');
const { focusPanelWindow } = await import('./out-parts.ts');
const { reopenDraft } = await import('./part-state.ts');
const { closeSessionTabsEverywhere } = await import('../session-tab-cleanup.ts');
const { useAppSessionActions } = await import('../use-app-session-actions.ts');
const { navigationKey } = await import('../text-format.ts');

const KINDS = ['conversation', 'studio', 'browser', 'terminal', 'visualize'];
const LAYOUT = 'mixdog.desktop.pane-layout.v1';
const h = React.createElement;
const session = (id) => ({ kind: 'session', id });
const leaf = (id, ...tabs) => ({ type: 'leaf', id, tabs, activeKey: navigationKey(tabs[0]) });
const split = (first, second, ratio = 0.4) => ({ type: 'split', direction: 'row', ratio, first, second });
const shape = (node) =>
  node.type === 'leaf' ? node.tabs.map((tab) => navigationKey(tab)) : [shape(node.first), shape(node.second)];
const settle = () => act(async () => new Promise((resolve) => setTimeout(resolve, 5)));

/** The strip, the panes and one panel of the main window, without what they show. */
function Page({ seen, sessions }) {
  const workspace = usePaneWorkspace(null);
  const [surfaces, setSurfaces] = React.useState(new Map([['a', 'terminal']]));
  const [left, setLeft] = React.useState('studio');
  const setSurface = (id, surface) =>
    setSurfaces((now) => {
      const next = new Map(now);
      if (surface) next.set(id, surface);
      else next.delete(id);
      return next;
    });
  seen.side = useSeparateWindows({
    shell: {
      paneWorkspace: workspace,
      editorState: { handleFileDirty: (...call) => seen.clean.push(call) },
      sessionPaneSurfaces: {
        sessionSideSurfaces: surfaces,
        sessionPanelViews: new Map(),
        sessionSurfaceSources: new Map(),
        setSessionSideSurface: setSurface,
        setSessionPanelView: (id, view) => seen.views.push([id, view]),
        browserAutoRevealSuppressed: { current: seen.suppressed },
        queueDockReveal: (id, view) => seen.waiting.push([id, view]),
        showSessionSurface: (host, id, surface) => seen.guests.push([host, id, surface]),
      },
      sideDocks: {
        paneSideDocks: {
          setOpen: (...call) => seen.docks.push(call),
          select() {},
          partOf: () => seen.dock?.dock ?? null,
          setPart: (...call) => seen.parts.push(call),
        },
        displayedDockEntry: () => ({
          entry: { open: Boolean(seen.dock), surface: seen.dock?.surface ?? '', view: null },
        }),
        closePaneRightRegion: (leafId) => seen.closed.push(leafId),
        sideViewPlaces: { takeOut() {}, showTerminalInSidePanel: () => false },
        workbenchSideLayout: { sideOf: (id) => (seen.inPanel === id ? 'panel' : 'right') },
        activeSideViews: { left },
        setActiveSideViews: (change) => setLeft((now) => change({ left: now }).left),
      },
    },
    sessions,
    activatePaneSurface: (selection) => seen.shown.push(navigationKey(selection)),
    selectSideView: (id) => (seen.inPanel === id ? seen.inRail.push(id) : setSurface('a', id)),
  });
  Object.assign(seen, { workspace, surfaces, left });
  const tabs = useTabsHere('browser', 'a', [{ id: 'p1' }, { id: 'p2' }]);
  seen.pages = tabs.map(({ id }) => id);
  const { leaves } = workspace;
  const width = 1000 / leaves.length;
  return h(
    'main',
    { className: 'main-panel', 'data-box': '0 0 1000 800' },
    leaves.map((pane, at) =>
      h(
        'div',
        {
          key: pane.id,
          className: 'pane-leaf',
          'data-pane-id': pane.id,
          'data-box': `${at * width} 0 ${width} 800`,
        },
        h(
          'div',
          { className: 'workspace-tabs-shell', 'data-box': `${at * width} 0 ${width} 40` },
          pane.tabs.map((tab) =>
            h('div', { key: navigationKey(tab), 'data-key': navigationKey(tab), ...tabGrip(tab, true) })
          ),
          h('button', { 'data-view': 'visualize', ...toggleGrip('visualize', pane.tabs[0].id) })
        )
      )
    ),
    h(
      'section',
      { className: 'composer-island-panel', 'data-box': '100 500 200 60' },
      h('button', { 'data-agent': 'b', ...rowGrip('b', true) })
    ),
    h(
      'aside',
      { className: 'session-sidebar', 'data-box': '1000 0 300 800' },
      sessions.map(({ id }, at) =>
        h('div', { key: id, 'data-row': id, 'data-box': `1000 ${at * 30} 300 30`, ...rowGrip(id, true) })
      )
    ),
    h(
      'div',
      { className: 'dock-header-row', 'data-box': '500 100 300 40', ...panelGrip({ kind: 'browser', sessionId: 'a' }) },
      h(
        'div',
        { 'data-box': '500 100 200 40' },
        tabs.map(({ id }, at) =>
          h(
            'div',
            { key: id, className: 'browser-tab', 'data-box': `${500 + at * 100} 100 100 40` },
            h('button', { role: 'tab', 'data-page-id': id })
          )
        )
      ),
      h('button', { className: 'dock-header-close' })
    )
  );
}

async function open(
  t,
  layout,
  { mode = 'multiple', kinds = KINDS, sessions = ['a', 'b', 'c'], reload = false, loadMs = 0 } = {}
) {
  const windows = reload || fakeSeparateWindows();
  if (!reload) {
    window.localStorage.clear();
    window.sessionStorage.clear();
    window.localStorage.setItem('mixdog.desktop.session-tab-mode.v1', mode);
    window.localStorage.setItem(LAYOUT, JSON.stringify({ layout, focusedLeafId: '1' }));
  }
  resetOutParts();
  window.mixdogDesktop = { separate: windows.api };
  const seen = {
    shown: [],
    docks: [],
    guests: [],
    views: [],
    waiting: [],
    restored: [],
    gave: [],
    kept: [],
    suppressed: new Set(),
    parts: [],
    closed: [],
    inRail: [],
    ended: [],
    clean: [],
    windows,
  };
  const drop = KINDS.map((kind) =>
    standInSurface(
      kind,
      kinds.includes(kind)
        ? async () => {
            if (loadMs) await new Promise((resolve) => setTimeout(resolve, loadMs));
            return {
              kind,
              collect: () => ({}),
              restore: (_part, handover) => {
                seen.restored.push(kind);
                seen.gave.push([kind, handover]);
              },
              store: (_part, handover) => seen.kept.push([kind, handover]),
              end: (part, handover) => void seen.ended.push([part, handover]),
            };
          }
        : null
    )
  );
  const host = window.document.createElement('div');
  window.document.body.append(host);
  const root = createRoot(host);
  await partsLoaded();
  await act(async () =>
    root.render(h(Page, { seen, sessions: sessions.map((row) => (typeof row === 'string' ? { id: row } : row)) }))
  );
  await settle();
  seen.close = async () => {
    await act(async () => root.unmount());
    host.remove();
    for (const forget of drop) forget();
  };
  t.after(() => host.isConnected && seen.close());
  seen.shape = () => shape(seen.workspace.layout);
  seen.tab = (key) => host.querySelector(`[data-key="${key}"]`);
  seen.host = host;
  seen.stored = async () => {
    // The layout's write is held back a moment; a page that is hidden writes it at once.
    await act(async () => window.dispatchEvent(new window.Event('pagehide')));
    return shape(JSON.parse(window.localStorage.getItem(LAYOUT)).layout);
  };
  seen.asked = (name) => windows.calls.filter(([call]) => call === name);
  return seen;
}

test('a tab comes off 15 px clear of its strip while it is held, and its pane closes', async (t) => {
  const seen = await open(t, split(leaf('1', session('a')), leaf('2', session('b'))));
  const hand = pointer(seen.tab('session:a'));
  await hand.down(50, 20);
  await hand.to(50, 54);
  assert.equal(seen.asked('begin').length, 0, 'still at its strip');
  await hand.to(50, 56);
  assert.equal(seen.asked('begin')[0][1], 'conversation:a');
  assert.deepEqual(seen.shape(), ['session:b']);
  await hand.to(-300, 400);
  await hand.up();
  assert.deepEqual(seen.asked('drop'), [['drop', null]]);
  assert.deepEqual(await seen.stored(), [['session:a'], ['session:b']], 'an app restart has it in the main window');
  assert.equal(JSON.parse(window.localStorage.getItem(LAYOUT)).layout.ratio, 0.4);
});

test('a new task closed with its window is the next new task here if it was begun, and none if not', async (t) => {
  const seen = await open(t, leaf('1', session('a'), session('b')));
  const draft = { kind: 'conversation', sessionId: 'draft:d1' };
  const message = (text) => ({ message: { text, attachments: [], loads: { files: [], paths: [] } } });
  const clear = async () => {
    await act(async () => seen.windows.api.open({ kind: 'conversation', sessionId: 'a' }));
    await settle();
    await act(async () => seen.windows.become('conversation:a', draft, {}));
  };
  await clear();
  seen.windows.handovers.set('conversation:draft:d1', message(''));
  await act(async () => seen.windows.shut('conversation:draft:d1'));
  assert.equal(reopenDraft(), null);

  await clear();
  seen.windows.handovers.set('conversation:draft:d1', message('begin again'));
  await act(async () => seen.windows.shut('conversation:draft:d1'));
  let next;
  await act(async () => {
    next = reopenDraft();
    seen.workspace.openInFocused(next, '', { front: true });
  });
  assert.deepEqual(next, { kind: 'new', draftId: 'd1' });
  assert.deepEqual(seen.gave.at(-1), ['conversation', message('begin again')]);
  assert.equal(reopenDraft(), null, 'once');
});

test('a part gives back what it left with wherever it does not get or keep a window', async (t) => {
  const seen = await open(t, split(leaf('1', session('a')), leaf('2', session('b'))));
  const back = () => seen.restored.filter((kind) => kind === 'conversation').length;
  const hand = pointer(seen.tab('session:a'));
  await hand.down(50, 20);
  await hand.to(50, 90);
  await hand.escape();
  assert.equal(back(), 1, 'canceled');
  await act(async () => seen.windows.api.open({ kind: 'conversation', sessionId: 'a' }));
  await settle();
  await act(async () => seen.windows.api.putBack('conversation:a'));
  await settle();
  assert.equal(back(), 2, 'put back');
  seen.windows.api.begin = async () => {
    throw new Error('no window');
  };
  const other = pointer(seen.tab('session:b'));
  await other.down(50, 20);
  await other.to(50, 90);
  await settle();
  assert.equal(back(), 3, 'a window that was not made');
  seen.windows.api.open = async () => {
    throw new Error('no window');
  };
  await act(async () => tabMenuItem(session('b')).onSelect());
  await settle();
  assert.equal(back(), 4, 'nor by the menu');
  seen.windows.api.begin = async () => 'on-release';
  const third = pointer(seen.tab('session:b'));
  await third.down(50, 20);
  await third.to(50, 90);
  await third.escape();
  await settle();
  assert.equal(back(), 5, 'canceled before the system let it go');
  assert.deepEqual(seen.shape(), [['session:a'], ['session:b']]);
});

test("the window's X closes a conversation, and opened again it has all it had there", async (t) => {
  const seen = await open(t, leaf('1', session('a'), session('b')));
  // As the window it was taken out of has it.
  await loadSeparateSurface('conversation');
  await act(async () => seen.windows.api.open({ kind: 'conversation', sessionId: 'a' }));
  await settle();
  const held = [{ part: { kind: 'terminal', sessionId: 'a' }, handover: { top: 3 } }];
  const left = { text: 'half a thought', panels: { open: 'browser', dock: null, held } };
  seen.windows.handovers.set('conversation:a', left);
  await act(async () => {
    seen.windows.shut('conversation:a');
    assert.deepEqual(seen.kept, [['conversation', left]], 'for an app that ends now');
  });
  await settle();
  assert.deepEqual(seen.shape(), ['session:b'], 'nothing opens by itself');
  assert.deepEqual(outParts(), []);
  assert.deepEqual(seen.gave, []);
  assert.deepEqual(await seen.stored(), ['session:b']);
  await seen.close();

  const later = await open(t, null, { reload: seen.windows });
  await act(async () => later.workspace.openInFocused(session('a'), '', { front: true }));
  await settle();
  assert.deepEqual(later.shape(), ['session:b', 'session:a']);
  assert.deepEqual(later.gave, [
    ['conversation', left],
    ['terminal', { top: 3 }],
  ]);
  assert.equal(later.surfaces.get('a'), 'browser');
  assert.deepEqual(later.asked('focus'), []);
  await act(async () => later.workspace.openInFocused(session('b'), '', { front: true }));
  await act(async () => later.workspace.openInFocused(session('a'), '', { front: true }));
  assert.equal(later.gave.length, 2, 'given once');
});

test('an archived conversation keeps what was typed in its window', async (t) => {
  const seen = await open(t, leaf('1', session('a'), session('b')));
  await act(async () => seen.windows.api.open({ kind: 'conversation', sessionId: 'a' }));
  await settle();
  const left = { message: { text: 'half a thought', attachments: [{ name: 'a.png' }] } };
  seen.windows.handovers.set('conversation:a', left);
  await act(async () => closeSessionTabsEverywhere(['a'], () => {}, seen.workspace.closeTabByKey));
  await settle();
  assert.deepEqual(outParts(), []);
  assert.deepEqual(seen.gave, []);
  await act(async () => seen.workspace.openInFocused(session('a'), '', { front: true }));
  assert.deepEqual(seen.gave, [['conversation', left]]);
});

test('a new task begun in a window is a tab where that window was taken from after an app restart', async (t) => {
  const seen = await open(t, leaf('1', session('a'), session('b')));
  for (const sessionId of ['a', 'b']) {
    await act(async () => seen.windows.api.open({ kind: 'conversation', sessionId }));
    await settle();
  }
  await act(async () => seen.windows.become('conversation:a', { kind: 'conversation', sessionId: 'draft:d1' }, {}));
  await seen.stored();
  await seen.close();
  seen.windows.windows.clear();
  window.sessionStorage.clear();
  const later = await open(t, null, { reload: seen.windows });
  assert.deepEqual([...later.shape()].sort(), ['new:d1', 'session:b']);
});

test('a deleted conversation leaves nothing in the closed parts, not even what its window gives late', async (t) => {
  const seen = await open(t, leaf('1', session('a'), session('b')));
  const kept = () => window.sessionStorage.getItem('mixdog.desktop.closed-parts.v1') ?? '';
  for (const sessionId of ['a', 'b']) {
    for (const kind of ['conversation', 'browser']) {
      await act(async () => seen.windows.api.open({ kind, sessionId }));
      await settle();
      seen.windows.handovers.set(`${kind}:${sessionId}`, { text: `${kind} of ${sessionId}` });
      await act(async () => seen.windows.shut(`${kind}:${sessionId}`));
    }
  }
  assert.match(kept(), /conversation of a.*browser of a/);
  await act(async () => seen.windows.api.open({ kind: 'terminal', sessionId: 'a' }));
  await settle();
  seen.windows.api.close = () => {};

  let removed;
  const refs = new Proxy({}, { get: () => ({ current: new Map() }) });
  function Actions() {
    const { pendingRenames, selectionRef } = refs;
    useAppSessionActions({
      sessions: [],
      tabs: [],
      pendingRenames,
      selectionRef,
      onSessionDeleted() {},
      closeSessionTabs: () => ({ shown: false, fallback: null }),
      subscribeSessionsRemoved: (listener) => {
        removed = listener;
        return () => {};
      },
    });
    return null;
  }
  const root = createRoot(window.document.createElement('div'));
  t.after(() => act(async () => root.unmount()));
  await act(async () => root.render(h(Actions)));
  await act(async () => removed(['a']));
  await act(async () => seen.windows.shut('terminal:a'));
  await settle();
  assert.doesNotMatch(kept(), /"a"/);
  assert.match(kept(), /conversation of b.*browser of b/);
});

test('after a reload a closed conversation is given what it had before it is drawn', async (t) => {
  const seen = await open(t, leaf('1', session('a')), { sessions: ['a'] });
  await act(async () => seen.windows.api.open({ kind: 'conversation', sessionId: 'a' }));
  await settle();
  const left = { text: 'half a thought' };
  seen.windows.handovers.set('conversation:a', left);
  await act(async () => seen.windows.shut('conversation:a'));
  await seen.stored();
  await seen.close();
  const later = await open(t, null, { reload: seen.windows, sessions: ['a'], loadMs: 200 });
  assert.deepEqual(later.shape(), ['new:default']);
  let atOnce;
  await act(async () => {
    later.workspace.openInFocused(session('a'), '', { front: true });
    atOnce = later.gave.length;
  });
  assert.equal(atOnce, 1);
  assert.deepEqual(later.gave, [['conversation', left]]);
});

test('what a closed part had waits on while the part cannot be restored', async (t) => {
  const seen = await open(t, leaf('1', session('b')));
  await act(async () => seen.windows.api.open({ kind: 'conversation', sessionId: 'a' }));
  await settle();
  seen.windows.handovers.set('conversation:a', { text: 'half a thought' });
  await act(async () => seen.windows.shut('conversation:a'));
  const broken = standInSurface('conversation', async () => {
    throw new Error('not there');
  });
  await act(async () => seen.workspace.openInFocused(session('a'), '', { front: true }));
  await settle();
  assert.match(window.sessionStorage.getItem('mixdog.desktop.closed-parts.v1'), /half a thought/);
  broken();
});

for (const place of ['dock', 'panel'])
  test(`a whole terminal with its place in the ${place} ends with its window, and is not there again before it is asked for`, async (t) => {
    const seen = await open(t, leaf('1', session('a')));
    if (place === 'panel') seen.inPanel = 'terminal';
    const part = { kind: 'terminal', sessionId: 'a' };
    await act(async () => seen.windows.api.open(part));
    await settle();
    const left = { top: 7 };
    seen.windows.handovers.set('terminal:a', left);
    await act(async () => seen.windows.shut('terminal:a'));
    await settle();
    assert.deepEqual(seen.ended, [[part, left]]);
    assert.equal(seen.surfaces.get('a'), undefined);
    assert.equal(panelWindow('terminal', 'a'), null);
    assert.equal(panelShut('terminal', 'a'), true);
    assert.equal(panelShut('terminal', 'b'), false);
    assert.deepEqual(seen.inRail, []);
    await seen.close();

    const later = await open(t, null, { reload: seen.windows });
    assert.equal(panelShut('terminal', 'a'), true, 'nor by a reload');
    await act(async () => assert.equal(focusPanelWindow('terminal', 'a'), false));
    assert.equal(panelShut('terminal', 'a'), false);
    assert.deepEqual(later.gave, [['terminal', {}]], 'a new one');
  });
