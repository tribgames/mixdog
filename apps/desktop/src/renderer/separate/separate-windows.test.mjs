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
const { standInSurface } = await import('./surfaces.ts');
const { outParts, panelWindow, resetOutParts, useTabsHere } = await import('./out-parts.ts');
const { panelGrip, panelMenuItem, tabGrip, tabMenuItem } = await import('./part-menu.ts');
const { closeWindowsOf } = await import('./out-parts.ts');
const { closeSessionTerminalTab, openSessionTerminalTab } = await import('../session-terminal-tabs.ts');
const { navigationKey } = await import('../text-format.ts');

const KINDS = ['conversation', 'studio', 'browser', 'terminal', 'visualize'];
const LAYOUT = 'mixdog.desktop.pane-layout.v1';
const h = React.createElement;
const session = (id) => ({ kind: 'session', id });
const studio = { kind: 'studio', id: 'x' };
const leaf = (id, ...tabs) => ({ type: 'leaf', id, tabs, activeKey: navigationKey(tabs[0]) });
const split = (first, second, ratio = 0.4) => ({ type: 'split', direction: 'row', ratio, first, second });
const shape = (node) =>
  node.type === 'leaf' ? node.tabs.map((tab) => navigationKey(tab)) : [shape(node.first), shape(node.second)];
const settle = () => act(async () => new Promise((resolve) => setTimeout(resolve, 5)));

/** The strip, the panes and one panel of the main window, without what they show. */
function Page({ seen, sessions }) {
  const workspace = usePaneWorkspace(null);
  const [surfaces, setSurfaces] = React.useState(new Map([['a', 'terminal']]));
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
        workbenchSideLayout: { sideOf: () => 'right' },
      },
    },
    sessions,
    activatePaneSurface: (selection) => seen.shown.push(navigationKey(selection)),
    selectSideView: (id) => setSurface('a', id),
  });
  Object.assign(seen, { workspace, surfaces });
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
          )
        )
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

async function open(t, layout, { mode = 'multiple', kinds = KINDS, sessions = ['a', 'b', 'c'], reload = false } = {}) {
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
    given: [],
    parts: [],
    closed: [],
    clean: [],
    windows,
  };
  const drop = KINDS.map((kind) =>
    standInSurface(
      kind,
      kinds.includes(kind)
        ? async () => ({
            kind,
            collect: () => ({}),
            restore: (_part, handover, how) => {
              seen.restored.push(kind);
              seen.given.push([kind, how, handover]);
            },
          })
        : null
    )
  );
  const host = window.document.createElement('div');
  window.document.body.append(host);
  const root = createRoot(host);
  await act(async () => root.render(h(Page, { seen, sessions: sessions.map((id) => ({ id })) })));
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
    await act(async () => new Promise((resolve) => setTimeout(resolve, 150)));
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

test('Escape puts the part back as it was', async (t) => {
  const seen = await open(t, split(leaf('1', session('a')), leaf('2', session('b'))));
  const before = seen.workspace.layout;
  const hand = pointer(seen.tab('session:a'));
  await hand.down(50, 20);
  await hand.to(50, 90);
  assert.deepEqual(seen.shape(), ['session:b']);
  await hand.escape();
  assert.deepEqual(seen.workspace.layout, before);
  assert.deepEqual(outParts(), []);
});

test('let go over another pane the part splits it there', async (t) => {
  const seen = await open(t, split(leaf('1', session('a')), leaf('2', session('b'))));
  const hand = pointer(seen.tab('session:a'));
  await hand.down(50, 20);
  await hand.to(50, 90);
  await hand.to(960, 400);
  assert.ok(window.document.querySelector('.pane-drop-overlay'), 'the place is marked');
  await hand.up();
  assert.equal(window.document.querySelector('.pane-drop-overlay'), null);
  assert.deepEqual(seen.shape(), [['session:b'], ['session:a']]);
});

test('the only pane shows the next session, and the part takes its place again', async (t) => {
  const seen = await open(t, leaf('1', session('b')));
  const hand = pointer(seen.tab('session:b'));
  await hand.down(50, 20);
  await hand.to(50, 200);
  assert.deepEqual(seen.shape(), ['session:c']);
  assert.equal(seen.shown.at(-1), 'session:c');
  await hand.to(500, 400);
  await hand.up();
  assert.deepEqual(seen.shape(), ['session:b']);
});

test('with no other session the only pane shows a new task', async (t) => {
  const seen = await open(t, leaf('1', session('a')), { sessions: ['a'] });
  await act(async () => seen.windows.api.open({ kind: 'conversation', sessionId: 'a' }));
  await settle();
  assert.deepEqual(seen.shape(), ['new:default']);
  await act(async () => seen.windows.api.putBack('conversation:a'));
  await settle();
  assert.deepEqual(seen.shape(), ['session:a']);
});

test('of several tabs only the held one goes, and it returns between the same two', async (t) => {
  const seen = await open(t, leaf('1', session('a'), session('b'), session('c')));
  const hand = pointer(seen.tab('session:b'));
  await hand.down(150, 20);
  await hand.to(150, 200);
  await hand.to(150, 900);
  await hand.up();
  assert.deepEqual(seen.shape(), ['session:a', 'session:c']);
  await act(async () => seen.windows.api.putBack('conversation:b'));
  await settle();
  assert.deepEqual(seen.shape(), ['session:a', 'session:b', 'session:c']);
});

test('along the strip a tab is dragged as before', async (t) => {
  const seen = await open(t, leaf('1', session('a'), session('b')));
  const heard = [];
  for (const type of ['dragstart', 'dragover', 'drop', 'dragend']) {
    const listen = (event) => {
      heard.push(type);
      if (type === 'dragover') event.preventDefault();
    };
    window.addEventListener(type, listen);
    t.after(() => window.removeEventListener(type, listen));
  }
  const hand = pointer(seen.tab('session:a'));
  await hand.down(50, 20);
  await hand.to(80, 20);
  await hand.up();
  assert.deepEqual([...new Set(heard)], ['dragstart', 'dragover', 'drop', 'dragend']);
  assert.equal(seen.asked('begin').length, 0);
});

test('a part that is out opens nowhere else', async (t) => {
  const seen = await open(t, leaf('1', session('a'), session('b')));
  await act(async () => seen.windows.api.open({ kind: 'conversation', sessionId: 'a' }));
  await settle();
  await act(async () => seen.workspace.openInFocused(session('a')));
  await act(async () => seen.workspace.splitLeafAt('1', 'right', session('a')));
  assert.deepEqual(seen.shape(), ['session:b']);
  assert.deepEqual(seen.asked('focus'), [
    ['focus', 'conversation:a'],
    ['focus', 'conversation:a'],
  ]);
});

test('a reloaded page leaves out what its windows show, and takes in what they no longer do', async (t) => {
  const first = await open(t, split(leaf('1', session('a')), leaf('2', session('b'), session('c'))));
  await act(async () => first.windows.api.open({ kind: 'conversation', sessionId: 'a' }));
  await act(async () => first.windows.api.open({ kind: 'conversation', sessionId: 'c' }));
  await settle();
  await first.stored();
  await first.close();
  first.windows.windows.delete('conversation:c');
  const seen = await open(t, null, { reload: first.windows });
  await settle();
  assert.deepEqual(seen.shape(), ['session:b', 'session:c']);
  await act(async () => first.windows.api.putBack('conversation:a'));
  await settle();
  assert.deepEqual(seen.shape(), [['session:a'], ['session:b', 'session:c']]);
});

test('a session deleted while it is out ends with its window', async (t) => {
  const seen = await open(t, split(leaf('1', session('a')), leaf('2', session('b'))));
  await act(async () => seen.windows.api.open({ kind: 'conversation', sessionId: 'a' }));
  await settle();
  await act(async () => closeWindowsOf(new Set(['a'])));
  await settle();
  assert.deepEqual(outParts(), []);
  assert.deepEqual(await seen.stored(), ['session:b']);
});

test('a window carried back by its title bar goes where its mark is', async (t) => {
  const seen = await open(t, leaf('1', session('a')));
  const part = { kind: 'conversation', sessionId: 'b' };
  await act(async () => seen.windows.api.open(part));
  await settle();
  await act(async () => seen.windows.emit({ type: 'held', key: 'conversation:b', part, point: { x: 20, y: 400 } }));
  assert.equal(window.document.querySelector('.pane-drop-overlay').style.width, '500px');
  await act(async () => seen.windows.emit({ type: 'held', key: 'conversation:b', part, point: null }));
  assert.equal(window.document.querySelector('.pane-drop-overlay'), null);
  await act(async () => seen.windows.emit({ type: 'dropped', key: 'conversation:b', part, point: { x: 20, y: 400 } }));
  await settle();
  assert.deepEqual(seen.shape(), [['session:b'], ['session:a']]);
});

test('the terminal panel folds as it goes and opens again as it returns', async (t) => {
  const seen = await open(t, leaf('1', session('a')));
  await act(async () => seen.windows.api.open({ kind: 'terminal', sessionId: 'a' }));
  await settle();
  assert.equal(seen.surfaces.get('a'), undefined);
  assert.equal(panelWindow('terminal', 'a'), 'terminal:a');
  assert.deepEqual(seen.docks, [['1', false]]);
  await act(async () => seen.windows.api.putBack('terminal:a'));
  await settle();
  assert.equal(seen.surfaces.get('a'), 'terminal');
});

test('a panel whose conversation is out too returns beside the one shown', async (t) => {
  const seen = await open(t, leaf('1', session('a'), session('b')));
  await act(async () => seen.windows.api.open({ kind: 'terminal', sessionId: 'a' }));
  await act(async () => seen.windows.api.open({ kind: 'conversation', sessionId: 'a' }));
  await settle();
  await act(async () => seen.windows.api.putBack('terminal:a'));
  await settle();
  assert.deepEqual(seen.guests, [['b', 'a', 'terminal']]);
});

test('Visualize whose conversation is out too goes into the window of that', async (t) => {
  const seen = await open(t, leaf('1', session('a'), session('b')));
  await act(async () => seen.windows.api.open({ kind: 'visualize', sessionId: 'a' }));
  await act(async () => seen.windows.api.open({ kind: 'conversation', sessionId: 'a' }));
  await settle();
  seen.windows.handovers.set('visualize:a', { scroll: 7 });
  await act(async () => seen.windows.api.putBack('visualize:a'));
  await settle();
  assert.deepEqual(seen.shape(), ['session:b']);
  assert.deepEqual(seen.asked('open').at(-1), [
    'open',
    'conversation:a',
    { joins: { part: { kind: 'visualize', sessionId: 'a' }, handover: { scroll: 7 } } },
  ]);
  assert.equal(panelWindow('visualize', 'a'), 'conversation:a');
});

test('a conversation takes its open panels along, and they stand beside it again as its window left them', async (t) => {
  const seen = await open(t, leaf('1', session('a'), session('b')));
  seen.dock = {
    surface: 'terminal',
    dock: { open: false, surface: '', diff: null, files: [{ project: 'p', rel: 'x.ts' }] },
  };
  const terminal = openSessionTerminalTab('a');
  t.after(() => closeSessionTerminalTab('a', terminal.id));
  await act(async () => tabMenuItem(session('a')).onSelect());
  await settle();
  const { panels } = seen.windows.handovers.get('conversation:a');
  assert.equal(panels.open, 'terminal');
  assert.deepEqual(panels.dock.files, [{ project: 'p', rel: 'x.ts' }]);
  assert.deepEqual(
    panels.held.map(({ part }) => part.kind),
    ['terminal', 'browser']
  );
  assert.equal(panelWindow('terminal', 'a'), 'conversation:a', 'asked for here, it is shown there');
  assert.deepEqual(seen.clean, [['side-file:file:p:x.ts', false]]);
  seen.restored.length = 0;
  seen.windows.handovers.set('conversation:a', { panels: { open: null, dock: null, held: [panels.held[0]] } });
  await act(async () => seen.windows.api.putBack('conversation:a'));
  await settle();
  assert.deepEqual(seen.restored.sort(), ['browser', 'conversation', 'terminal']);
  assert.deepEqual(seen.parts, [['1', 'a', null]]);
  assert.deepEqual(seen.closed, ['1']);
});

test('a closed window opens nothing here, and what stood in it is there when the part is opened next', async (t) => {
  const seen = await open(t, leaf('1', session('a'), session('b')));
  await act(async () => seen.windows.api.open({ kind: 'conversation', sessionId: 'a' }));
  await settle();
  const terminal = { part: { kind: 'terminal', sessionId: 'a' }, handover: { held: 1 } };
  const dock = { open: true, surface: '', diff: null, files: [{ project: 'p', rel: 'x.ts' }] };
  const handover = { id: 'h', panels: { open: 'browser', dock, held: [terminal] } };
  seen.windows.handovers.set('conversation:a', handover);
  await act(async () => seen.windows.shut('conversation:a'));
  await settle();
  assert.deepEqual(seen.given, [
    ['conversation', 'closed', handover],
    ['terminal', 'along', { held: 1 }],
  ]);
  assert.deepEqual(outParts(), []);
  assert.deepEqual(seen.shape(), ['session:b']);
  assert.deepEqual([seen.parts, seen.guests, seen.surfaces.get('a')], [[], [], 'terminal']);
  assert.deepEqual(await seen.stored(), ['session:b']);

  await seen.close();
  const later = await open(t, null, { reload: seen.windows });
  assert.deepEqual(later.parts, []);
  await act(async () => later.workspace.openInFocused(session('a'), '', { front: true }));
  await settle();
  assert.deepEqual(later.parts, [['1', 'a', dock]]);
  assert.equal(later.surfaces.get('a'), 'browser');
  await act(async () => later.workspace.openInFocused(session('b'), '', { front: true }));
  await act(async () => later.workspace.openInFocused(session('a'), '', { front: true }));
  await settle();
  assert.equal(later.parts.length, 1, 'given once');
});

test('a panel whose window is closed stays closed here', async (t) => {
  const seen = await open(t, leaf('1', session('a')));
  await act(async () => seen.windows.api.open({ kind: 'terminal', sessionId: 'a' }));
  await settle();
  await act(async () => seen.windows.shut('terminal:a'));
  await settle();
  assert.equal(seen.surfaces.get('a'), undefined);
  assert.equal(panelWindow('terminal', 'a'), null);
  assert.deepEqual(seen.given.at(-1).slice(0, 2), ['terminal', 'closed']);
});

test('the menu offers no way back', async (t) => {
  const seen = await open(t, leaf('1', session('a'), session('b')));
  await act(async () => seen.windows.api.open({ kind: 'conversation', sessionId: 'a' }));
  await settle();
  const item = tabMenuItem(session('a'));
  assert.equal(item.id, 'window-open');
  item.onSelect();
  assert.deepEqual(seen.asked('focus').at(-1), ['focus', 'conversation:a']);
  window.mixdogDesktop.separate.self = { part: { kind: 'conversation', sessionId: 'a' } };
  t.after(() => delete seen.windows.api.self);
  assert.equal(tabMenuItem(session('a')), null);
});

test('a panel that has its own window stays in it as its conversation leaves', async (t) => {
  const seen = await open(t, leaf('1', session('a'), session('b')));
  const terminal = openSessionTerminalTab('a');
  t.after(() => closeSessionTerminalTab('a', terminal.id));
  await act(async () => seen.windows.api.open({ kind: 'terminal', sessionId: 'a' }));
  await settle();
  await act(async () => tabMenuItem(session('a')).onSelect());
  await settle();
  assert.deepEqual(
    seen.windows.handovers.get('conversation:a').panels.held.filter(({ part }) => part.kind === 'terminal'),
    []
  );
  assert.equal(panelWindow('terminal', 'a'), 'terminal:a');
  assert.deepEqual(JSON.parse(window.localStorage.getItem('mixdog.desktop.panels-away.v1')), { a: ['terminal'] });
  await act(async () =>
    seen.windows.emit({
      type: 'moved',
      key: 'terminal:a',
      part: { kind: 'terminal', sessionId: 'a' },
      to: 'conversation:a',
    })
  );
  await settle();
  assert.equal(panelWindow('terminal', 'a'), 'conversation:a');
});

test('a panel asked for in the window of its conversation comes to the front where it stands', async (t) => {
  const seen = await open(t, leaf('1', session('a'), session('b')));
  await act(async () => seen.windows.api.open({ kind: 'terminal', sessionId: 'a' }));
  await act(async () => seen.windows.api.open({ kind: 'conversation', sessionId: 'a' }));
  await settle();
  await act(async () => seen.side.showPanelOfOut('terminal', 'a'));
  assert.deepEqual(seen.asked('focus').at(-1), ['focus', 'terminal:a']);
  await act(async () => seen.windows.api.putBack('terminal:a'));
  await settle();
  assert.equal(seen.guests.length, 1, 'beside the conversation shown here');
  await act(async () => seen.side.showPanelOfOut('terminal', 'a'));
  assert.equal(seen.guests.length, 2);
  assert.equal(panelWindow('terminal', 'a'), null);
});

test('what needs the conversation here waits until it is back, and is dropped with its window', async (t) => {
  const seen = await open(t, leaf('1', session('a'), session('b')));
  const conversation = { kind: 'conversation', sessionId: 'a' };
  const ran = [];
  await act(async () => seen.windows.api.open(conversation));
  await settle();
  await act(async () => seen.side.bringHome('a', (leafId) => ran.push(leafId)));
  await settle();
  assert.deepEqual(ran, ['1']);
  await act(async () => seen.windows.api.open(conversation));
  await settle();
  seen.windows.api.putBack = () => {};
  await act(async () => seen.side.bringHome('a', (leafId) => ran.push(leafId)));
  await act(async () => seen.windows.api.close('conversation:a'));
  await settle();
  await act(async () => seen.workspace.openInFocused(session('a'), '', { front: true }));
  assert.deepEqual(seen.shape(), ['session:b', 'session:a']);
  assert.deepEqual(ran, ['1']);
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
  await act(async () => seen.windows.api.close('conversation:a'));
  await settle();
  assert.equal(back(), 2, 'closed');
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
  assert.deepEqual(seen.shape(), ['session:b']);
});

test('a tab of a panel takes itself, the free header the whole panel, a control nothing', async (t) => {
  const seen = await open(t, leaf('1', session('a')));
  const row = seen.host.querySelector('.dock-header-row');
  const pull = async (target) => {
    const hand = pointer(target);
    await hand.down(600, 120);
    await hand.to(600, 300);
    await hand.to(1200, 900);
    await hand.up();
    return seen.asked('begin').at(-1)?.[1];
  };
  assert.equal(await pull(row.querySelector('.dock-header-close')), undefined);
  assert.equal(await pull(row.querySelector('[data-page-id="p1"]')), 'browser:a:p1');
  assert.deepEqual(seen.pages, ['p2']);
  await act(async () => seen.windows.api.putBack('browser:a:p1'));
  await settle();
  assert.deepEqual(seen.pages, ['p1', 'p2']);
  assert.equal(await pull(row), 'browser:a');
});

test('along its strip a tab of a panel changes places with the others', async (t) => {
  const seen = await open(t, leaf('1', session('a')));
  const hand = pointer(seen.host.querySelector('[data-page-id="p1"]'));
  await hand.down(520, 120);
  await hand.to(590, 120);
  await hand.up();
  assert.deepEqual(seen.pages, ['p2', 'p1']);
  assert.equal(seen.asked('begin').length, 0);
});

test('the Studio leaves the conversation behind it', async (t) => {
  const seen = await open(t, leaf('1', studio, session('a')), { mode: 'single' });
  await act(async () => seen.windows.api.open({ kind: 'studio' }));
  await settle();
  assert.deepEqual(seen.shape(), ['session:a']);
  await act(async () => seen.windows.api.putBack('studio'));
  await settle();
  assert.deepEqual(seen.shape(), ['studio:x', 'session:a']);
});

test('without a surface or a bridge there is no grip and no entry', async (t) => {
  const seen = await open(t, leaf('1', session('a')), { kinds: [] });
  assert.equal(tabMenuItem(session('a')), null);
  const hand = pointer(seen.tab('session:a'));
  await hand.down(50, 20);
  await hand.to(50, 300);
  assert.deepEqual(seen.windows.calls, []);
  await seen.close();
  const forget = standInSurface('conversation', async () => ({}));
  t.after(forget);
  assert.equal(tabMenuItem(session('a')).id, 'window-open');
  window.mixdogDesktop = {};
  assert.equal(tabMenuItem(session('a')), null);
  assert.equal(panelMenuItem({ kind: 'terminal', sessionId: 'a' }), null);
});
