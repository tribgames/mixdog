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
const { panelGrip, panelMenuItem, rowGrip, tabGrip, tabMenuItem, toggleGrip } = await import('./part-menu.ts');
const { closeWindowsOf, focusPanelWindow, notePutAway, setOutPart, tabWindow } = await import('./out-parts.ts');
const { reopenDraft } = await import('./part-state.ts');
const { closeSessionTerminalTab, getSessionTerminalTabs, openSessionTerminalTab } = await import(
  '../session-terminal-tabs.ts'
);
const { navigationKey } = await import('../text-format.ts');
const { useSideViewColumn, useSideViewDrags } = await import('../side-view-drag.ts');
const { SESSION_PART } = await import('../side-view-groups.ts');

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

for (const [how, lose] of [
  ['its capture is lost', (hand) => hand.lose()],
  ['its release was missed', (hand) => hand.back(90, 20)],
  ['another window takes over', () => act(async () => window.dispatchEvent(new window.Event('blur')))],
])
  test(`a held part goes back when ${how}, inside its strip and out of it`, async (t) => {
    const seen = await open(t, split(leaf('1', session('a'), session('c')), leaf('2', session('b'))));
    const before = seen.workspace.layout;
    const root = window.document.documentElement;
    const heard = [];
    const listen = (event) => heard.push(event.type);
    for (const type of ['dragover', 'drop', 'dragend']) window.addEventListener(type, listen);
    t.after(() => {
      for (const type of ['dragover', 'drop', 'dragend']) window.removeEventListener(type, listen);
    });
    const hand = pointer(seen.tab('session:a'));
    await hand.down(50, 20);
    await hand.to(80, 20);
    assert.equal(root.dataset.partHeld, '');
    await lose(hand);
    assert.equal(root.dataset.partHeld, undefined);
    assert.equal(heard.at(-1), 'dragend');
    assert.ok(!heard.includes('drop'));
    const overs = heard.length;
    await new Promise((resolve) => setTimeout(resolve, 120));
    assert.equal(heard.length, overs, 'nothing goes on under the pointer');

    const other = pointer(seen.tab('session:a'));
    await other.down(50, 20);
    await other.to(50, 90);
    await other.to(960, 400);
    await lose(other);
    await settle();
    assert.deepEqual(seen.asked('cancel').length, 1);
    assert.deepEqual(seen.asked('drop'), []);
    assert.deepEqual(seen.workspace.layout, before);
    assert.equal(root.dataset.partHeld, undefined);
  });

test('a tab dragged while its part is on its way out is let go of', async (t) => {
  const seen = await open(t, leaf('1', session('a'), session('b')));
  const heard = [];
  const listen = () => heard.push('dragend');
  window.addEventListener('dragend', listen);
  t.after(() => window.removeEventListener('dragend', listen));
  const hand = pointer(seen.tab('session:a'));
  await hand.down(50, 20);
  await hand.to(80, 20);
  setOutPart('conversation:a', { part: { kind: 'conversation', sessionId: 'a' }, leaving: true });
  await hand.to(80, 300);
  assert.deepEqual(seen.asked('focus'), [['focus', 'conversation:a']]);
  assert.deepEqual(heard, ['dragend']);
  await act(async () => setOutPart('conversation:a', null));
});

const markOn = () => window.document.querySelector('.pane-drop-overlay');

test('all over the panes a held window stands free: only a title row and an edge take it, and no edge as it comes off', async (t) => {
  const seen = await open(t, split(leaf('1', session('a')), leaf('2', session('b'))));
  const hand = pointer(seen.tab('session:a'));
  await hand.down(20, 20);
  for (const y of [56, 60, 300]) {
    await hand.to(20, y);
    assert.equal(markOn(), null, `${y} px down beside the edge it was taken from`);
  }
  for (const [x, y] of [
    [300, 90],
    [500, 400],
    [900, 200],
    [960, 700],
  ]) {
    await hand.to(x, y);
    assert.equal(markOn(), null, `${x}, `);
  }
  assert.deepEqual(seen.asked('aimed'), []);
  await hand.to(600, 20);
  assert.equal(markOn().style.width, '1000px', 'its title takes it into the pane');
  await hand.to(985, 400);
  assert.equal(markOn().style.width, '500px');
  await hand.to(500, 400);
  assert.equal(markOn(), null);
  assert.deepEqual(seen.asked('aimed'), [
    ['aimed', 'conversation:a', true],
    ['aimed', 'conversation:a', false],
  ]);
  await hand.up();
  assert.deepEqual(seen.asked('drop'), [['drop', null]]);
  assert.deepEqual(seen.shape(), ['session:b']);
});

test('the only tab of the only pane comes off down along the edge without being taken by it', async (t) => {
  const seen = await open(t, leaf('1', session('b')));
  const begin = seen.windows.api.begin;
  let leaves;
  seen.windows.api.begin = async (...call) => {
    await new Promise((resolve) => (leaves = resolve));
    return begin(...call);
  };
  const hand = pointer(seen.tab('session:b'));
  await hand.down(20, 20);
  for (const y of [56, 60, 64]) await hand.to(20, y);
  assert.deepEqual(seen.shape(), ['session:b'], 'the part has not left its pane yet');
  await act(async () => leaves());
  await settle();
  assert.deepEqual(seen.shape(), ['session:c']);
  for (const y of [66, 200, 400]) {
    await hand.to(20, y);
    assert.equal(markOn(), null, `${y} px`);
  }
  await hand.up();
  assert.deepEqual(seen.asked('drop'), [['drop', null]]);
});
test('a window moved by its title bar over the panes stays a window', async (t) => {
  const seen = await open(t, leaf('1', session('a')));
  const part = { kind: 'conversation', sessionId: 'b' };
  await act(async () => seen.windows.api.open(part));
  await settle();
  const point = { x: 250, y: 110 };
  await act(async () => seen.windows.emit({ type: 'held', key: 'conversation:b', part, point }));
  assert.equal(markOn(), null);
  await act(async () => seen.windows.emit({ type: 'dropped', key: 'conversation:b', part, point }));
  await settle();
  assert.deepEqual(seen.shape(), ['session:a']);
  assert.equal(outParts().length, 1);
});

test('a panel held over the window of its conversation is dropped into it only where that takes it', async (t) => {
  const seen = await open(t, leaf('1', session('b')));
  await act(async () => seen.windows.api.open({ kind: 'conversation', sessionId: 'a' }));
  await settle();
  const part = { kind: 'browser', sessionId: 'a' };
  for (const [point, dropped] of [
    [null, null],
    [{ x: 380, y: 200 }, { window: 'conversation:a' }],
  ]) {
    const hand = pointer(seen.host.querySelector('.dock-header-row'));
    await hand.down(780, 120);
    await hand.to(780, 300);
    await act(async () => seen.windows.emit({ type: 'held', key: 'browser:a', part, point, window: 'conversation:a' }));
    await hand.to(985, 400);
    assert.equal(markOn(), null, 'nothing under that window is marked');
    await hand.up();
    assert.deepEqual(seen.asked('drop').at(-1), ['drop', dropped]);
    await act(async () => seen.windows.emit({ type: 'held', key: 'browser:a', part, point: null }));
    await act(async () => seen.windows.api.putBack('browser:a'));
    await settle();
  }
});

test('a terminal goes under the sections of the side panel at their lower end, and beside the conversation at the title and the edge', async (t) => {
  const seen = await open(t, leaf('1', session('a')));
  const placed = [];
  function Side() {
    const column = React.useRef(null);
    useSideViewDrags({ layout: { left: [], panel: [] }, canPlace: () => true, place: (...call) => placed.push(call) });
    useSideViewColumn(column, { host: 'panel', leafId: '1', open: true });
    return h(
      'aside',
      { ref: column, 'data-box': '700 0 300 800' },
      h('section', { 'data-side-part': SESSION_PART, 'data-box': '700 0 300 800' })
    );
  }
  const host = window.document.createElement('div');
  window.document.body.append(host);
  const root = createRoot(host);
  await act(async () => root.render(h(Side)));
  t.after(async () => {
    await act(async () => root.unmount());
    host.remove();
  });
  const part = { kind: 'terminal', sessionId: 'a' };
  await act(async () => seen.windows.api.open(part));
  await settle();
  const held = (x, y, type = 'held') =>
    act(async () => seen.windows.emit({ type, key: 'terminal:a', part, point: { x, y } }));
  const side = () => window.document.querySelector('.side-view-drop');
  await held(800, 400);
  assert.equal(markOn() ?? side(), null);
  for (const [x, y] of [
    [900, 20],
    [985, 400],
  ]) {
    await held(x, y);
    assert.ok(markOn(), `${x}, ${y}`);
    assert.equal(side(), null);
  }
  await held(800, 780);
  assert.ok(side());
  assert.equal(markOn(), null);
  await held(800, 780, 'dropped');
  await settle();
  assert.equal(placed.length, 1);
});

test('the mark beside a conversation is as wide as the held panel will be there, whatever is open there now', async (t) => {
  const seen = await open(t, leaf('1', session('a')));
  const markOf = async (kind) => {
    const part = { kind, sessionId: 'a' };
    await act(async () => seen.windows.emit({ type: 'held', key: `${kind}:a`, part, point: { x: 985, y: 400 } }));
    const { left, width } = markOn().style;
    await act(async () => seen.windows.emit({ type: 'held', key: `${kind}:a`, part, point: null }));
    return [left, width];
  };
  // With the dock's two borders.
  assert.deepEqual(await markOf('terminal'), ['498px', '502px']);
  assert.deepEqual(await markOf('visualize'), ['362px', '638px'], 'the conversation keeps its floor');
  window.localStorage.setItem('mixdog.desktop.pane-side-dock-width.browser.v3', '420');
  assert.deepEqual(await markOf('browser'), ['578px', '422px']);
  const tree = window.document.createElement('div');
  tree.className = 'pane-side-dock';
  Object.assign(tree.dataset, { paneId: '1', open: 'true', placement: 'right', box: '678 0 322 800' });
  window.document.body.append(tree);
  t.after(() => tree.remove());
  assert.deepEqual(await markOf('browser'), ['578px', '422px'], 'not as wide as the tree it takes the place of');
});
test('let go over another pane the part splits it there', async (t) => {
  const seen = await open(t, split(leaf('1', session('a')), leaf('2', session('b'))));
  const hand = pointer(seen.tab('session:a'));
  await hand.down(50, 20);
  await hand.to(50, 90);
  await hand.to(500, 400);
  await hand.to(985, 400);
  assert.ok(markOn(), 'the place is marked');
  await hand.up();
  assert.equal(markOn(), null);
  assert.deepEqual(seen.shape(), [['session:b'], ['session:a']]);
});

test('the only pane shows the next session, and the part takes its place again', async (t) => {
  const seen = await open(t, leaf('1', session('b')));
  const hand = pointer(seen.tab('session:b'));
  await hand.down(50, 20);
  await hand.to(50, 200);
  assert.deepEqual(seen.shape(), ['session:c']);
  assert.equal(seen.shown.at(-1), 'session:c');
  await hand.to(500, 20);
  await hand.up();
  assert.deepEqual(seen.shape(), ['session:b']);
});

test('a sub-agent is not what the only pane goes on with', async (t) => {
  const seen = await open(t, leaf('1', session('a')), { sessions: ['a', { id: 'sub', agentSession: true }, 'c'] });
  await act(async () => tabMenuItem(session('a')).onSelect());
  await settle();
  assert.deepEqual(seen.shape(), ['session:c']);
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
  assert.equal(tabMenuItem(session('b')), null, 'no way back by the menu');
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

/** A row or a button is pressed to open what it names. */
const rowOf = (seen, id) => seen.host.querySelector(`[data-row="${id}"]`);

test('a row of the list stands in a window as soon as it is out of the list, and opens in no pane', async (t) => {
  const seen = await open(t, leaf('1', session('a')));
  const hand = pointer(rowOf(seen, 'b'));
  await hand.down(1050, 40);
  assert.deepEqual(seen.asked('prepare'), [], 'a press makes no window ready');
  await hand.to(1050, 60);
  assert.deepEqual(seen.asked('prepare'), [['prepare', 'conversation:b']]);
  await hand.to(986, 60);
  assert.equal(seen.asked('begin').length, 0, 'still at the list');
  await hand.to(984, 60);
  assert.equal(seen.asked('begin')[0][1], 'conversation:b');
  assert.equal(markOn(), null, 'the edge beside the list does not take it straight back');
  await hand.to(500, 400);
  assert.equal(markOn(), null);
  await hand.up();
  assert.deepEqual(seen.asked('drop'), [['drop', null]]);
  assert.deepEqual(seen.shape(), ['session:a']);
  assert.deepEqual(
    outParts().map(({ part }) => part.sessionId),
    ['b']
  );
});

test('a row goes into a pane at its title and beside it at its edge', async (t) => {
  for (const [x, y, panes] of [
    [500, 20, ['session:b']],
    [5, 400, [['session:b'], ['session:a']]],
  ]) {
    const seen = await open(t, leaf('1', session('a')), { mode: 'single' });
    const hand = pointer(rowOf(seen, 'b'));
    await hand.down(1050, 40);
    await hand.to(500, 400);
    await hand.to(x, y);
    assert.ok(markOn(), `${x}, ${y}`);
    await hand.up();
    await settle();
    assert.deepEqual(seen.shape(), panes);
    assert.deepEqual(outParts(), []);
    await seen.close();
  }
});

for (const [how, back] of [
  ['let go over its list', (hand) => hand.to(1100, 300).then(() => hand.up())],
  ['given up with Escape', (hand) => hand.escape()],
])
  test(`a row ${how} leaves the panes as they were`, async (t) => {
    const seen = await open(t, leaf('1', session('a')));
    for (const id of ['a', 'b']) {
      const hand = pointer(rowOf(seen, id));
      await hand.down(1050, 10);
      await hand.to(500, 400);
      assert.equal(outParts().length, 1);
      await back(hand);
      await settle();
      assert.deepEqual(seen.shape(), ['session:a'], id);
      assert.deepEqual(outParts(), []);
    }
    assert.deepEqual(seen.asked('drop'), []);
  });

test('just off its list or its strip an item is still moved along it, over nothing beside', async (t) => {
  const seen = await open(t, leaf('1', session('a'), session('b')));
  const over = new Set();
  const listen = ({ target }) => over.add(target.dataset.row ?? target.className);
  window.addEventListener('dragover', listen);
  t.after(() => window.removeEventListener('dragover', listen));
  for (const [held, from, to, met] of [
    [rowOf(seen, 'b'), [1050, 40], [990, 70], 'c'],
    [seen.tab('session:a'), [50, 20], [90, 50], 'workspace-tabs-shell'],
  ]) {
    over.clear();
    const hand = pointer(held);
    await hand.down(...from);
    await hand.to(...to);
    await hand.up();
    assert.deepEqual([...over], [met]);
  }
  assert.equal(seen.asked('begin').length, 0);
});

test('the button of a panel takes it out, open or not, and a press only presses it', async (t) => {
  const seen = await open(t, leaf('1', session('a')));
  const button = seen.host.querySelector('[data-view="visualize"]');
  const press = pointer(button);
  await press.down(900, 20);
  await press.to(902, 21);
  await press.up();
  assert.deepEqual(seen.asked('prepare'), []);

  const kept = pointer(button);
  await kept.down(900, 20);
  await kept.to(900, 300);
  assert.equal(seen.asked('begin')[0][1], 'visualize:a');
  await kept.escape();
  await settle();
  assert.deepEqual([...seen.surfaces], [['a', 'terminal']], 'a panel that was not open stays closed');
  assert.deepEqual(outParts(), []);

  const hand = pointer(button);
  await hand.down(900, 20);
  await hand.to(900, 300);
  await hand.up();
  assert.deepEqual(seen.asked('drop'), [['drop', null]]);
  assert.equal(panelWindow('visualize', 'a'), 'visualize:a');
  const again = pointer(button);
  await again.down(900, 20);
  await again.to(900, 300);
  await again.up();
  assert.equal(seen.asked('begin').length, 2, 'one that is out is not taken out again');
});
test('an agent of the list over the composer comes out of that list', async (t) => {
  const seen = await open(t, leaf('1', session('a')));
  const agent = seen.host.querySelector('[data-agent="b"]');
  for (const [to, out] of [
    [[150, 520], 0],
    [[600, 300], 1],
  ]) {
    const hand = pointer(agent);
    await hand.down(150, 520);
    await hand.to(150, 580);
    assert.equal(outParts().length, 1);
    await hand.to(...to);
    await hand.up();
    await settle();
    assert.equal(outParts().length, out);
  }
  assert.deepEqual(seen.shape(), ['session:a']);
});

test('a panel closed with its window is closed again when its button is given up', async (t) => {
  const seen = await open(t, leaf('1', session('a')));
  const button = seen.host.querySelector('[data-view="visualize"]');
  const out = async () => {
    const hand = pointer(button);
    await hand.down(900, 20);
    await hand.to(900, 300);
    return hand;
  };
  await (await out()).up();
  seen.windows.handovers.set('visualize:a', { at: 'page 3' });
  await act(async () => seen.windows.shut('visualize:a'));
  await settle();
  assert.equal(panelShut('visualize', 'a'), true);
  await (await out()).escape();
  await settle();
  assert.equal(panelShut('visualize', 'a'), true);
  assert.deepEqual(seen.restored, []);

  await (await out()).up();
  assert.equal(panelShut('visualize', 'a'), false);
  assert.deepEqual(seen.windows.handovers.get('visualize:a'), { at: 'page 3' }, 'with what it had');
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

test('a reloaded page leaves out what its windows show, and what was closed meanwhile', async (t) => {
  const first = await open(t, split(leaf('1', session('a')), leaf('2', session('b'), session('c'))));
  await act(async () => first.windows.api.open({ kind: 'conversation', sessionId: 'a' }));
  await act(async () => first.windows.api.open({ kind: 'conversation', sessionId: 'c' }));
  await settle();
  await first.stored();
  await first.close();
  first.windows.windows.delete('conversation:c');
  const seen = await open(t, null, { reload: first.windows });
  await settle();
  assert.deepEqual(seen.shape(), ['session:b']);
  assert.deepEqual(
    outParts().map(({ part }) => part.sessionId),
    ['a']
  );
  await act(async () => first.windows.api.putBack('conversation:a'));
  await settle();
  assert.deepEqual(seen.shape(), [['session:a'], ['session:b']]);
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
  assert.equal(markOn().style.width, '500px');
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

test('a panel with its place in the side panel is not covered by what the dock showed before', async (t) => {
  const seen = await open(t, leaf('1', session('a'), session('b')));
  await act(async () => tabMenuItem(session('a')).onSelect());
  await settle();
  seen.inPanel = 'terminal';
  seen.windows.handovers.set('conversation:a', { panels: { open: 'terminal', dock: null, held: [] } });
  await act(async () => seen.windows.api.putBack('conversation:a'));
  await settle();
  assert.deepEqual(seen.inRail, ['terminal']);
  assert.equal(seen.surfaces.get('a'), undefined);
  assert.deepEqual(seen.views.at(-1), ['a', null]);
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

test('a panel whose every tab has a window of its own is away from its conversation too', async (t) => {
  const seen = await open(t, leaf('1', session('a'), session('b')));
  const tabs = [openSessionTerminalTab('a'), openSessionTerminalTab('a')];
  t.after(() => tabs.forEach(({ id }) => void closeSessionTerminalTab('a', id)));
  const { tabs: all } = getSessionTerminalTabs('a');
  for (const { id } of all.slice(1))
    await act(async () => seen.windows.api.open({ kind: 'terminal', sessionId: 'a', tabIds: [id] }));
  await settle();
  const away = () => JSON.parse(window.localStorage.getItem('mixdog.desktop.panels-away.v1'))?.a ?? [];
  assert.deepEqual(away(), [], 'one tab is here still');
  await act(async () => seen.windows.api.open({ kind: 'terminal', sessionId: 'a', tabIds: [all[0].id] }));
  await act(async () => seen.windows.api.open({ kind: 'conversation', sessionId: 'a' }));
  await settle();
  assert.deepEqual(away(), ['terminal']);
  await act(async () => seen.side.showPanelOfOut('terminal', 'a'));
  assert.deepEqual(seen.asked('focus').at(-1), ['focus', `terminal:a:${all[0].id}`]);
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

test('a window that goes on with another session keeps its place here, and the former waits closed with what it had', async (t) => {
  const seen = await open(t, leaf('1', session('a'), session('b'), session('c')));
  const [from, to] = ['a', 'next'].map((sessionId) => ({ kind: 'conversation', sessionId }));
  await act(async () => seen.windows.api.open(from));
  await settle();
  const left = { text: 'half a thought', panels: { open: 'terminal', dock: null, held: [] } };
  await act(async () => seen.windows.become('conversation:a', to, left));
  await settle();
  assert.deepEqual(
    outParts().map(({ part }) => part),
    [to]
  );
  assert.equal(tabWindow(session('a')), null);
  assert.deepEqual(seen.shape(), ['session:b', 'session:c'], 'nothing opens here');
  assert.deepEqual(seen.gave, []);
  await act(async () => seen.workspace.openInFocused(session('next'), '', { front: true }));
  assert.deepEqual(seen.asked('focus').at(-1), ['focus', 'conversation:next']);

  await act(async () => seen.windows.api.putBack('conversation:next'));
  await settle();
  assert.deepEqual(seen.shape(), ['session:next', 'session:b', 'session:c'], 'where the first one left');
  seen.gave.length = 0;
  await act(async () => seen.workspace.openInFocused(session('a'), '', { front: true }));
  await settle();
  assert.deepEqual(seen.gave, [['conversation', left]]);
  assert.equal(seen.surfaces.get('a'), 'terminal');
});

test('its X keeps what the window has now, under the session it went on with', async (t) => {
  const seen = await open(t, leaf('1', session('a'), session('b')));
  await act(async () => seen.windows.api.open({ kind: 'conversation', sessionId: 'a' }));
  await settle();
  await act(async () => seen.windows.become('conversation:a', { kind: 'conversation', sessionId: 'next' }, {}));
  const left = { text: 'written to the new one' };
  seen.windows.handovers.set('conversation:next', left);
  await act(async () => seen.windows.shut('conversation:next'));
  await settle();
  assert.deepEqual(outParts(), []);
  await act(async () => seen.workspace.openInFocused(session('next'), '', { front: true }));
  assert.deepEqual(seen.gave, [['conversation', left]]);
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

test('a new task in its window comes back as the task it is, and as the session it became', async (t) => {
  const seen = await open(t, leaf('1', session('a'), session('b')));
  const draft = { kind: 'conversation', sessionId: 'draft:d1' };
  const clear = async (id) => {
    await act(async () => seen.windows.api.open({ kind: 'conversation', sessionId: id }));
    await settle();
    await act(async () => seen.windows.become(`conversation:${id}`, draft, {}));
  };
  await clear('a');
  await act(async () => seen.windows.api.putBack('conversation:draft:d1'));
  await settle();
  assert.deepEqual(seen.shape(), ['new:d1', 'session:b']);
  await clear('b');
  await act(async () => seen.windows.become('conversation:draft:d1', { kind: 'conversation', sessionId: 'begun' }));
  assert.equal(reopenDraft(), null, 'it became the session');
  await act(async () => seen.windows.api.putBack('conversation:begun'));
  await settle();
  assert.deepEqual(seen.shape(), ['session:begun'], 'over the empty task, as any session opened there');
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

test('a closed conversation the only pane goes on with has what it had too', async (t) => {
  const seen = await open(t, leaf('1', session('b')));
  await act(async () => seen.windows.api.open({ kind: 'conversation', sessionId: 'c' }));
  await settle();
  await act(async () => seen.windows.shut('conversation:c'));
  await act(async () => tabMenuItem(session('b')).onSelect());
  await settle();
  assert.deepEqual(seen.shape(), ['session:c']);
  assert.deepEqual(seen.restored, ['conversation']);
});

test("the window's X folds a panel, and its button opens it with what it had", async (t) => {
  const seen = await open(t, leaf('1', session('a')));
  await act(async () => seen.windows.api.open({ kind: 'browser', sessionId: 'a' }));
  await settle();
  seen.windows.handovers.set('browser:a', { top: 7 });
  await act(async () => seen.windows.shut('browser:a'));
  await settle();
  assert.notEqual(seen.surfaces.get('a'), 'browser');
  assert.equal(panelWindow('browser', 'a'), null);
  assert.deepEqual(seen.gave, []);
  let elsewhere;
  await act(async () => {
    elsewhere = focusPanelWindow('browser', 'a');
  });
  assert.equal(elsewhere, false);
  assert.deepEqual(seen.gave, [['browser', { top: 7 }]]);
});

test('a closed panel goes to a new window with what it had, and to that of its conversation', async (t) => {
  const seen = await open(t, leaf('1', session('a'), session('b')));
  const part = { kind: 'visualize', sessionId: 'a' };
  await act(async () => seen.windows.api.open(part));
  await settle();
  seen.windows.handovers.set('visualize:a', { scroll: 7 });
  await act(async () => seen.windows.shut('visualize:a'));
  await act(async () => panelMenuItem(part).onSelect());
  await settle();
  assert.deepEqual(seen.windows.handovers.get('visualize:a'), { scroll: 7 });
  await act(async () => seen.windows.api.open({ kind: 'conversation', sessionId: 'a' }));
  await settle();
  await act(async () => seen.windows.shut('visualize:a'));
  await settle();
  const away = () => JSON.parse(window.localStorage.getItem('mixdog.desktop.panels-away.v1'));
  assert.deepEqual(away(), { a: ['visualize'] }, 'its window asks this one for the panel');
  await act(async () => seen.side.showPanelOfOut('visualize', 'a'));
  assert.deepEqual(seen.asked('open').at(-1), ['open', 'conversation:a', { joins: { part, handover: { scroll: 7 } } }]);
  assert.deepEqual(away(), {});
});

test('a browser the user closed stays closed for its agent, one the agent put away does not', async (t) => {
  const seen = await open(t, leaf('1', session('a')));
  const part = { kind: 'browser', sessionId: 'a' };
  await act(async () => seen.windows.api.open(part));
  await settle();
  await act(async () => notePutAway('browser', 'a'));
  await act(async () => seen.windows.shut('browser:a'));
  assert.deepEqual([...seen.suppressed], []);
  await act(async () => seen.windows.api.open(part));
  await settle();
  await act(async () => seen.windows.shut('browser:a'));
  assert.deepEqual([...seen.suppressed], ['a']);
});

test('tabs closed with their window end as by their own X, and do not stand in their open panel again', async (t) => {
  const seen = await open(t, leaf('1', session('a')));
  const [first, second] = [openSessionTerminalTab('a'), openSessionTerminalTab('a')];
  t.after(() => [first, second].forEach(({ id }) => void closeSessionTerminalTab('a', id)));
  for (const part of [
    { kind: 'terminal', sessionId: 'a', tabIds: [second.id] },
    { kind: 'browser', sessionId: 'a', tabIds: ['p1'] },
    { kind: 'visualize', sessionId: 'a', tabIds: ['v1'] },
  ]) {
    const key = `${part.kind}:a:${part.tabIds[0]}`;
    await act(async () => seen.windows.api.open(part));
    await settle();
    const left = { left: part.kind };
    seen.windows.handovers.set(key, left);
    await act(async () => seen.windows.shut(key));
    await settle();
    assert.deepEqual(seen.ended.splice(0), [[part, left]]);
  }
  assert.deepEqual([seen.restored, seen.kept, outParts()], [[], [], []]);
  assert.equal(seen.surfaces.get('a'), 'terminal', 'the rest of the panel stays as it is');
});

test('a tab whose window goes because the agent put the browser away is not closed', async (t) => {
  const seen = await open(t, leaf('1', session('a')));
  await act(async () => seen.windows.api.open({ kind: 'browser', sessionId: 'a', tabIds: ['p1'] }));
  await settle();
  await act(async () => notePutAway('browser', 'a'));
  await act(async () => seen.windows.shut('browser:a:p1'));
  await settle();
  assert.deepEqual(seen.ended, []);
  assert.deepEqual(seen.pages, ['p1', 'p2']);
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
  assert.equal(seen.left, null, 'its list goes with it');
  await act(async () => seen.windows.api.putBack('studio'));
  await settle();
  assert.deepEqual(seen.shape(), ['studio:x', 'session:a']);
  assert.equal(seen.left, 'studio');
  await act(async () => seen.windows.api.open({ kind: 'studio' }));
  await settle();
  await act(async () => seen.windows.shut('studio'));
  await settle();
  assert.equal(seen.left, null);
  await act(async () => seen.workspace.openInFocused(studio, '', { front: true }));
  await act(async () => seen.windows.api.open({ kind: 'studio' }));
  await settle();
  await act(async () => seen.windows.api.putBack('studio'));
  await settle();
  assert.equal(seen.left, null, 'nor does a later window bring the list it left without');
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
