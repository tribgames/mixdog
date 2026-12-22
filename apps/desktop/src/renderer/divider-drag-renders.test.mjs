import assert from 'node:assert/strict';
import test from 'node:test';
import React, { act, Profiler } from 'react';
import { installTestDom } from './test-support/test-dom.mjs';

// A dragged divider resizes what stands beside it on every frame: that is written to the elements, and React renders
// once the divider is let go. Given up any other way, or left without its divider, what stands beside it is as it was.

/** A page whose resizes and frames the test delivers, with boxes read from `sizes` (by class) or the inline style. */
function stage(t, sizes = {}) {
  const observers = new Set();
  const frames = [];
  const requestAnimationFrame = (callback) => frames.push(callback);
  const cancelAnimationFrame = (handle) => {
    frames[handle - 1] = () => {};
  };
  const page = installTestDom(t, {
    rootId: 'root',
    expose: ['navigator', 'Element', 'HTMLElement', 'Node', 'Event', 'CustomEvent', 'MutationObserver'],
    globals: {
      requestAnimationFrame,
      cancelAnimationFrame,
      ResizeObserver: class {
        targets = new Set();
        constructor(callback) {
          this.callback = callback;
        }
        observe(target) {
          this.targets.add(target);
          observers.add(this);
        }
        unobserve(target) {
          this.targets.delete(target);
        }
        disconnect() {
          observers.delete(this);
        }
      },
    },
  });
  const { window, document } = page;
  Object.assign(window, { requestAnimationFrame, cancelAnimationFrame });
  const proto = window.HTMLElement.prototype;
  const captured = new Set();
  proto.setPointerCapture = (id) => captured.add(id);
  proto.hasPointerCapture = (id) => captured.has(id);
  proto.releasePointerCapture = (id) => captured.delete(id);
  const read = (axis) =>
    function size() {
      const named = Object.keys(sizes).find((name) => this.classList.contains(name));
      return sizes[named]?.[axis] ?? (Number.parseFloat(this.style?.[axis]) || 0);
    };
  for (const [property, axis] of [
    ['clientWidth', 'width'],
    ['offsetWidth', 'width'],
    ['clientHeight', 'height'],
    ['offsetHeight', 'height'],
  ])
    Object.defineProperty(proto, property, { configurable: true, get: read(axis) });
  let commits = 0;
  const pointer = (type, { x = 0, y = 0, id = 1 } = {}) => {
    const event = new window.MouseEvent(type, { bubbles: true, cancelable: true, button: 0, clientX: x, clientY: y });
    Object.defineProperty(event, 'pointerId', { value: id });
    return event;
  };
  const send = (type) => (target, at) => act(async () => target.dispatchEvent(pointer(type, at)));
  return {
    ...page,
    render: (element) =>
      act(async () => page.root.render(React.createElement(Profiler, { id: 'page', onRender: () => commits++ }, element))),
    /** The commits `work` takes. */
    async commitsOf(work) {
      commits = 0;
      await work();
      return commits;
    },
    resized: (target) =>
      act(async () => {
        const contentRect = { width: target.clientWidth, height: target.clientHeight };
        for (const observer of [...observers])
          if (observer.targets.has(target)) observer.callback([{ target, contentRect }]);
      }),
    frame: () =>
      act(async () => {
        for (const callback of frames.splice(0)) callback(16);
      }),
    press: send('pointerdown'),
    move: send('pointermove'),
    release: send('pointerup'),
    /** Every way a drag of `handle` ends but a release. */
    givenUp: {
      Escape: () => act(async () => window.dispatchEvent(new window.KeyboardEvent('keydown', { key: 'Escape' }))),
      blur: () => act(async () => window.dispatchEvent(new window.Event('blur'))),
      pointercancel: send('pointercancel'),
      lostpointercapture: send('lostpointercapture'),
    },
    query: (selector) => document.querySelector(selector),
  };
}

const noop = () => {};
const Icon = () => React.createElement('span');

function dockProps() {
  return {
    leafId: 'pane-1',
    entry: { open: true, view: 'source-control', surface: '', diff: null },
    groups: [['source-control']],
    descriptors: new Map([['source-control', { id: 'source-control', label: 'Source Control', icon: Icon }]]),
    focused: true,
    onSelect: noop,
    onClose: noop,
    onCloseDiff: noop,
    onMoveGroup: noop,
    onMoveView: noop,
    onFocusPane: noop,
    openFileTab: noop,
    renderView: () => React.createElement('div', null, 'panel'),
  };
}

test('the tabs follow a dragged divider without a render, and stand where it is let go', async (t) => {
  const sizes = { 'workspace-tabs-shell': { width: 1200 } };
  const page = stage(t, sizes);
  const { WorkspaceTabStrip } = await import('./WorkspaceTabStrip.tsx');
  const { beginActiveResize, endActiveResize } = await import('./resize-gesture.ts');
  const tabs = Array.from({ length: 8 }, (_, index) => {
    const id = `tab-${index}`;
    return { key: `session:${id}`, title: id, selection: { kind: 'session', id } };
  });
  await page.render(
    React.createElement(WorkspaceTabStrip, {
      tabs,
      activeKey: tabs[0].key,
      onSelectTab: noop,
      onCloseTab: noop,
      onReorderTab: noop,
      onNewTask: noop,
    })
  );
  const shell = page.query('.workspace-tabs-shell');
  const widths = () => [
    ...new Set(
      [...document.querySelectorAll('.workspace-tab')].map((tab) =>
        tab.style.getPropertyValue('--workspace-tab-current-width')
      )
    ),
  ];
  const stripAt = (width) => {
    sizes['workspace-tabs-shell'].width = width;
    return page.resized(shell);
  };
  assert.deepEqual(widths(), ['150px']);

  beginActiveResize();
  const dragged = await page.commitsOf(async () => {
    for (const width of [1120, 1040, 960]) {
      await stripAt(width);
      assert.deepEqual(widths(), [`${width / 8}px`], `at ${width}px`);
    }
  });
  assert.equal(dragged, 0);
  endActiveResize();
  assert.ok((await page.commitsOf(page.frame)) > 0, 'the width it ends at is taken in');
  assert.deepEqual(widths(), ['120px']);

  // A drag given up: the strip is back at a width React never left.
  beginActiveResize();
  await stripAt(1040);
  assert.deepEqual(widths(), ['130px']);
  endActiveResize();
  await stripAt(960);
  await page.frame();
  assert.deepEqual(widths(), ['120px']);

  // Narrower than its least widths the run is panned to the selected tab: that is a render's work.
  beginActiveResize();
  assert.ok((await page.commitsOf(() => stripAt(120))) > 0);
  endActiveResize();
  await page.frame();
});

test('a pane resized by a divider renders its dock only as the dock lays out another way', async (t) => {
  const sizes = { 'pane-cell': { width: 1300, height: 900 } };
  const page = stage(t, sizes);
  const { PaneSideDock } = await import('./pane-side-dock.tsx');
  const { beginActiveResize, endActiveResize } = await import('./resize-gesture.ts');
  await page.render(
    React.createElement('div', { className: 'pane-cell' }, React.createElement(PaneSideDock, dockProps()))
  );
  const cell = page.query('.pane-cell');
  const cellAt = async (width) => {
    sizes['pane-cell'].width = width;
    await page.resized(cell);
    await page.frame();
  };
  const overlay = () => page.query('.pane-side-dock').dataset.overlay;
  assert.equal(overlay(), 'false');
  beginActiveResize();
  assert.equal(
    await page.commitsOf(async () => {
      for (const width of [1260, 1220, 1180]) await cellAt(width);
    }),
    0
  );
  assert.ok((await page.commitsOf(() => cellAt(500))) > 0, 'no room beside the conversation any more');
  assert.equal(overlay(), 'true');
  await cellAt(1180);
  assert.equal(overlay(), 'false');
  await cellAt(1140);
  endActiveResize();
  assert.ok((await page.commitsOf(page.frame)) > 0, 'the width it ends at is taken in');
  assert.equal(overlay(), 'false');
});

test('the edge of a dock below the chat drags its height without a render', async (t) => {
  const page = stage(t, { 'pane-cell': { width: 1300, height: 900 } });
  window.localStorage.setItem('mixdog.desktop.side-panel-position.v1', 'bottom');
  window.localStorage.setItem('mixdog.desktop.pane-side-dock-height.v1', '300');
  const { PaneSideDock } = await import('./pane-side-dock.tsx');
  await page.render(
    React.createElement('div', { className: 'pane-cell' }, React.createElement(PaneSideDock, dockProps()))
  );
  const dock = page.query('.pane-side-dock');
  const edge = page.query('.pane-side-dock-height-resize');
  assert.equal(dock.style.height, '300px');
  await page.press(edge, { y: 600 });
  assert.equal(
    await page.commitsOf(async () => {
      for (const y of [580, 560, 540]) {
        await page.move(edge, { y });
        await page.frame();
        assert.equal(dock.style.height, `${900 - y}px`);
      }
    }),
    0
  );
  await page.release(edge, { y: 540 });
  await page.frame();
  assert.equal(dock.style.height, '360px');
  assert.equal(window.localStorage.getItem('mixdog.desktop.pane-side-dock-height.v1'), '360');

  // Given up: the height it had.
  await page.press(edge, { y: 540 });
  await page.move(edge, { y: 500 });
  await page.frame();
  assert.equal(dock.style.height, '400px');
  await act(async () => window.dispatchEvent(new window.KeyboardEvent('keydown', { key: 'Escape' })));
  await page.frame();
  assert.equal(dock.style.height, '360px');
});

for (const [how, change] of Object.entries({
  closed: (page, dockWith) => page.render(dockWith({ entry: { ...dockProps().entry, open: false } })),
  expanded: (page) => act(async () => page.query('.pane-side-dock [aria-label="Expand"]').click()),
  'moved to the right': async () => {
    const { setSidePanelPosition } = await import('./side-panel-preferences.ts');
    await act(async () => setSidePanelPosition('right'));
  },
}))
  test(`a dock below the chat ${how} while its edge is dragged ends the drag and keeps nothing of it`, async (t) => {
    const page = stage(t, { 'pane-cell': { width: 1300, height: 900 } });
    window.localStorage.setItem('mixdog.desktop.side-panel-position.v1', 'bottom');
    window.localStorage.setItem('mixdog.desktop.pane-side-dock-height.v1', '300');
    const { PaneSideDock } = await import('./pane-side-dock.tsx');
    const { DockHeaderRow } = await import('./pane-dock-chrome.tsx');
    const renderView = () => React.createElement(DockHeaderRow, { left: 'panel' });
    const { isActiveResize } = await import('./resize-gesture.ts');
    const dockWith = (props) =>
      React.createElement(
        'div',
        { className: 'main-panel' },
        React.createElement(
          'div',
          { className: 'pane-cell' },
          React.createElement(PaneSideDock, { ...dockProps(), renderView, ...props })
        )
      );
    await page.render(dockWith());
    const dock = page.query('.pane-side-dock');
    const edge = page.query('.pane-side-dock-height-resize');
    await page.press(edge, { y: 600 });
    await page.move(edge, { y: 500 });
    await page.frame();
    assert.equal(dock.style.height, '400px');
    await page.move(edge, { y: 480 });
    await change(page, dockWith);
    assert.equal(edge.isConnected, false);
    assert.equal(isActiveResize(), false);
    assert.equal(document.documentElement.dataset.resizing, undefined);
    const left = dock.style.cssText;
    assert.doesNotMatch(left, /height: (300|400|420)px/);
    await page.release(window, { y: 480 });
    await page.frame();
    assert.equal(dock.style.cssText, left);
    assert.equal(window.localStorage.getItem('mixdog.desktop.pane-side-dock-height.v1'), '300');
  });

async function combinedViews(t) {
  const page = stage(t, { 'workbench-side-panel-body': { height: 400 } });
  const { WorkbenchSidePanel } = await import('./workbench-side-view-layout.tsx');
  const { isActiveResize } = await import('./resize-gesture.ts');
  const descriptors = new Map(['projects', 'extensions', 'search'].map((id) => [id, { id, label: id, icon: Icon }]));
  const show = (props) =>
    page.render(
      React.createElement(WorkbenchSidePanel, {
        side: 'left',
        open: true,
        groups: [['projects', 'extensions'], ['search']],
        activeRoot: 'projects',
        descriptors,
        onSelect: noop,
        onMoveGroup: noop,
        onMoveView: noop,
        renderView: (id) => React.createElement('div', null, id),
        ...props,
      })
    );
  await show();
  return {
    page,
    show,
    isActiveResize,
    sash: page.query('.workbench-side-sash'),
    shares: () =>
      [...document.querySelectorAll('.workbench-side-panel-body:not([hidden]) .workbench-side-section')].map(
        (section) => section.style.flexBasis || section.style.getPropertyValue('--workbench-side-section-basis')
      ),
    stored: () => Object.keys(window.localStorage).filter((key) => key.includes('side-view-split')),
  };
}

test('the edge between two combined views moves them without a render', async (t) => {
  const { page, sash, shares, stored, isActiveResize } = await combinedViews(t);
  assert.deepEqual(shares(), ['50%', '50%']);
  await page.press(sash, { y: 200 });
  assert.equal(isActiveResize(), true);
  assert.equal(
    await page.commitsOf(async () => {
      for (const [y, share] of [
        [225, 56.25],
        [250, 62.5],
      ]) {
        await page.move(sash, { y });
        await page.frame();
        assert.deepEqual(shares(), [`${share}%`, `${100 - share}%`]);
      }
    }),
    0
  );
  // Another pointer neither moves the edge nor lets it go.
  await page.move(sash, { y: 100, id: 2 });
  await page.release(sash, { y: 100, id: 2 });
  await page.frame();
  assert.equal(isActiveResize(), true);
  assert.deepEqual(shares(), ['62.5%', '37.5%']);
  await page.release(sash, { y: 250 });
  assert.equal(isActiveResize(), false);
  assert.deepEqual(shares(), ['62.5%', '37.5%']);
  assert.equal(stored().length, 1);
});

test('a drag between two combined views given up leaves them as they were, on screen and in state', async (t) => {
  const { page, show, sash, shares, stored, isActiveResize } = await combinedViews(t);
  for (const [how, giveUp] of Object.entries(page.givenUp)) {
    await page.press(sash, { y: 200 });
    await page.move(sash, { y: 250 });
    await page.frame();
    assert.deepEqual(shares(), ['62.5%', '37.5%']);
    await giveUp(sash);
    assert.equal(isActiveResize(), false, how);
    assert.deepEqual(shares(), ['50%', '50%'], how);
    await show();
    assert.deepEqual(shares(), ['50%', '50%'], how);
    assert.deepEqual(stored(), [], how);
  }
});

test('combined views closed or changed while their edge is dragged end the drag', async (t) => {
  const { page, show, shares, stored, isActiveResize } = await combinedViews(t);
  for (const [change, after] of [
    [{ open: false }, ['50%', '50%']],
    [{ activeRoot: 'search' }, ['100%']],
    [{ groups: [['projects', 'search', 'extensions']] }, Array(3).fill(`${100 / 3}%`)],
  ]) {
    await show();
    const sash = page.query('.workbench-side-sash');
    await page.press(sash, { y: 200 });
    await page.move(sash, { y: 250 });
    await page.frame();
    await show(change);
    assert.equal(isActiveResize(), false);
    assert.deepEqual(shares(), after);
    await page.release(sash, { y: 250 });
    await page.release(window, { y: 250 });
    await show();
    assert.deepEqual(shares(), ['50%', '50%']);
    assert.deepEqual(stored(), []);
  }
});

/** A 500px pane, a 40px strip and the Problems panel at 300px; `reads` counts the layout reads. */
async function problemsPane(t) {
  const page = stage(t, { 'pane-cell': { width: 800, height: 500 } });
  const { BottomPanel } = await import('./BottomPanel.tsx');
  const { isActiveResize } = await import('./resize-gesture.ts');
  const STRIP = 40;
  let reads = 0;
  const proto = window.HTMLElement.prototype;
  for (const property of ['clientHeight', 'offsetHeight']) {
    const { get } = Object.getOwnPropertyDescriptor(proto, property);
    Object.defineProperty(proto, property, {
      configurable: true,
      get() {
        reads += 1;
        return get.call(this);
      },
    });
  }
  Object.defineProperty(proto, 'scrollHeight', {
    configurable: true,
    get() {
      reads += 1;
      const { height, marginTop } = this.querySelector('.bottom-panel').style;
      return Math.max(500, STRIP + Number.parseFloat(height) + (Number.parseFloat(marginTop) || 0));
    },
  });
  proto.getBoundingClientRect = () => ({ left: 0, top: 200, right: 800, bottom: 500, width: 800, height: 300 });
  const heights = [];
  function Pane() {
    const [height, setHeight] = React.useState(300);
    return React.createElement(
      'div',
      { className: 'pane-cell' },
      React.createElement(BottomPanel, {
        open: true,
        height,
        onHeightChange: (next) => {
          heights.push(next);
          setHeight(next);
        },
        tabs: [{ id: 'problems', label: 'Problems' }],
        activeTab: 'problems',
        onSelectTab: noop,
        onClose: noop,
      })
    );
  }
  await page.render(React.createElement(Pane));
  const panel = page.query('.bottom-panel');
  return {
    page,
    heights,
    isActiveResize,
    edge: page.query('.bottom-panel-resize'),
    placed: () => [panel.style.height, panel.style.marginTop, panel.dataset.overlaying],
    readsOf: async (work) => {
      reads = 0;
      await work();
      return reads;
    },
  };
}

test('the bottom panel is dragged without reading the layout its height changes', async (t) => {
  const { page, edge, heights, placed, readsOf, isActiveResize } = await problemsPane(t);
  await page.press(edge, { y: 200 });
  assert.equal(isActiveResize(), true);
  assert.deepEqual(placed(), ['300px', '', 'false'], 'the press moves nothing');
  assert.equal(
    await readsOf(async () => {
      for (const [y, ...at] of [
        [100, '400px', '', 'false'],
        [40, '460px', '', 'false'],
        [20, '480px', '-20px', 'true'],
      ]) {
        await page.move(edge, { y });
        await page.frame();
        assert.deepEqual(placed(), at);
      }
    }),
    0
  );
  await page.release(edge, { y: 20 });
  assert.equal(isActiveResize(), false);
  assert.deepEqual(placed(), ['480px', '-20px', 'true'], 'as measured after it');
  assert.deepEqual(heights, [480]);
});

test('a drag of the bottom panel given up puts its height and overlay back', async (t) => {
  const { page, edge, heights, placed, isActiveResize } = await problemsPane(t);
  for (const [how, giveUp] of Object.entries(page.givenUp)) {
    await page.press(edge, { y: 200 });
    await page.move(edge, { y: 20 });
    await page.frame();
    assert.deepEqual(placed(), ['480px', '-20px', 'true']);
    await giveUp(edge);
    assert.equal(isActiveResize(), false, how);
    assert.deepEqual(placed(), ['300px', '', 'false'], how);
  }
  assert.deepEqual(heights, []);
});

test('a second press on the bottom panel’s edge starts from the height it stands at', async (t) => {
  const { page, edge, heights, placed, isActiveResize } = await problemsPane(t);
  await page.press(edge, { y: 200 });
  await page.move(edge, { y: 20 });
  await page.frame();
  await page.press(edge, { y: 200, id: 2 });
  assert.deepEqual(placed(), ['300px', '', 'false']);
  // The first pointer's end is not the second's.
  await page.release(edge, { y: 20 });
  assert.equal(isActiveResize(), true);
  await page.move(edge, { y: 20, id: 2 });
  await page.frame();
  assert.deepEqual(placed(), ['480px', '-20px', 'true']);
  await page.release(edge, { y: 20, id: 2 });
  assert.equal(isActiveResize(), false);
  assert.deepEqual(heights, [480]);
});

test('the edge of the session panel sizes what stands beside it, and nothing its whole pane inherits', async (t) => {
  const page = stage(t, { 'pane-cell': { width: 1400, height: 900 } });
  const { SessionRailCard } = await import('./SessionRailCard.tsx');
  const { resetSessionRailWidth, useSessionRailWidth } = await import('./session-rail-layout.ts');
  resetSessionRailWidth();
  const div = (className, ...children) => React.createElement('div', { className }, ...children);
  function Pane() {
    const width = useSessionRailWidth();
    return div(
      'pane-cell',
      div('workspace-tabs-shell'),
      div('pane-surface-stack', div('pane-conversation-slot', div('conversation-persistent-surface', div('workspace')))),
      React.createElement(SessionRailCard, { leafId: 'pane-1', sessionId: 's', width, reserve: width + 8 })
    );
  }
  await page.render(React.createElement(Pane));
  const [cell, strip, conversation, rail, edge] = [
    '.pane-cell',
    '.workspace-tabs-shell',
    '.workspace',
    '.session-rail',
    '.session-rail-resize',
  ].map(page.query);
  const room = () => [rail.style.width, strip.style.marginRight, conversation.style.paddingRight];
  const inherited = cell.style.cssText;
  assert.match(inherited, /--session-rail-reserve: 308px/);
  await page.press(edge, { x: 1000 });
  for (const x of [980, 960]) {
    await page.move(edge, { x });
    await page.frame();
    const width = 1300 - x;
    assert.deepEqual(room(), [`${width}px`, `${width + 8}px`, `${width + 8}px`]);
  }
  assert.equal(cell.style.cssText, inherited);
  await page.release(edge, { x: 960 });
  assert.deepEqual(room(), ['340px', '', '']);
  assert.equal(cell.style.getPropertyValue('--session-rail-reserve'), '348px');
  assert.equal(cell.style.getPropertyValue('--session-rail-band'), '348px');
});

test('the workspace renders for a resized window or sidebar only as its panes stop or start to fit', async (t) => {
  const sizes = { 'main-panel': { width: 1400, height: 900 } };
  const page = stage(t, sizes);
  const { useSinglePaneMode } = await import('./use-pane-workspace-interactions.ts');
  const leaf = (id) => ({ type: 'leaf', id, tabs: [], activeKey: '' });
  const layout = { type: 'split', direction: 'row', ratio: 0.5, first: leaf('a'), second: leaf('b') };
  const answers = [];
  function Workspace() {
    answers.push(useSinglePaneMode(layout));
    return null;
  }
  await page.render(React.createElement('div', { className: 'main-panel' }, React.createElement(Workspace)));
  const panel = page.query('.main-panel');
  const at = async (width) => {
    answers.length = 0;
    sizes['main-panel'].width = width;
    await page.resized(panel);
    return answers;
  };
  await at(1400);
  assert.deepEqual(await at(1300), []);
  assert.deepEqual(await at(1200), []);
  assert.equal((await at(400)).at(-1), true);
  assert.deepEqual(await at(390), []);
  assert.equal((await at(1200)).at(-1), false);
});
