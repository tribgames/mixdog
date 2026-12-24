import assert from 'node:assert/strict';
import test from 'node:test';
import React, { act } from 'react';
import { createRoot } from 'react-dom/client';
import { installTestDom } from './test-support/test-dom.mjs';
import {
  WorkbenchSideIconBar,
  WorkbenchSidePanel,
  discardLayoutForPaneBoundRight,
  initialActiveWorkbenchSideViews,
  moveWorkbenchSideGroup,
  moveWorkbenchSideView,
  nextRetainedWorkbenchSideRoots,
  normalizeWorkbenchSideViewLayout,
  pinnedRailViews,
  normalizeSideSplitSizes,
  resizeSideSplitSizes,
  workbenchSideBarDropPlacement,
  workbenchSidePaneDropIsNoop,
  workbenchSidePaneDropSlot,
} from './workbench-side-view-layout.tsx';

test('switching side groups preserves mounted controls, drafts and scroll positions', async (t) => {
  const { root, document } = installTestDom(t, { rootId: 'root', expose: ['HTMLElement'] });
  const mounts = new Map();
  const activity = new Map();
  function View({ id, active }) {
    const [count, setCount] = React.useState(0);
    // biome-ignore lint/correctness/useExhaustiveDependencies: counts mounts only, so it must run once
    React.useEffect(() => {
      mounts.set(id, (mounts.get(id) ?? 0) + 1);
    }, []);
    React.useLayoutEffect(() => {
      activity.set(id, active);
    }, [active, id]);
    return React.createElement(
      'div',
      { 'data-view': id },
      React.createElement('input', { defaultValue: '' }),
      React.createElement('button', { type: 'button', onClick: () => setCount((value) => value + 1) }, String(count))
    );
  }
  const groups = [['sessions', 'projects'], ['agents']];
  const descriptors = new Map(groups.flat().map((id) => [id, { id, label: id, icon: () => null }]));
  const render = (activeRoot, open = true, currentGroups = groups) =>
    root.render(
      React.createElement(WorkbenchSidePanel, {
        side: 'left',
        open,
        embedded: true,
        groups: currentGroups,
        activeRoot,
        descriptors,
        onSelect() {},
        onMoveGroup() {},
        onMoveView() {},
        renderView: (id, active) => React.createElement(View, { id, active }),
      })
    );
  await act(async () => render('sessions'));
  const session = document.querySelector('[data-view="sessions"]');
  const project = document.querySelector('[data-view="projects"]');
  const input = session.querySelector('input');
  input.value = 'unfinished draft';
  session.scrollTop = 47;
  await act(async () => session.querySelector('button').click());
  assert.equal(session.querySelector('button').textContent, '1');

  await act(async () => render('agents'));
  const agent = document.querySelector('[data-view="agents"]');
  assert.equal(document.querySelector('[data-view="sessions"]'), session);
  assert.equal(document.querySelector('[data-view="projects"]'), project);
  assert.equal(activity.get('sessions'), false);
  assert.equal(activity.get('agents'), true);
  assert.equal(session.closest('.workbench-side-panel-body').hidden, true);
  assert.equal(session.closest('.workbench-side-panel-body').getAttribute('aria-hidden'), 'true');

  await act(async () => render('sessions'));
  assert.equal(document.querySelector('[data-view="sessions"]'), session);
  assert.equal(document.querySelector('[data-view="agents"]'), agent);
  assert.equal(session.querySelector('input'), input);
  assert.equal(input.value, 'unfinished draft');
  assert.equal(session.scrollTop, 47);
  assert.equal(session.querySelector('button').textContent, '1');
  assert.equal(session.closest('.workbench-side-panel-body').hidden, false);
  assert.equal(activity.get('sessions'), true);
  assert.equal(activity.get('agents'), false);
  assert.deepEqual(Object.fromEntries(mounts), { sessions: 1, projects: 1, agents: 1 });
  const sashes = session.closest('.workbench-side-panel-body').querySelectorAll('[role="separator"]');
  assert.equal(sashes.length, 1);

  await act(async () => render('sessions', false));
  assert.equal(activity.get('sessions'), false);
  assert.equal(document.querySelector('[data-view="sessions"]'), session);
  await act(async () => render('sessions', true, [['sessions', 'projects']]));
  assert.equal(document.querySelector('[data-view="agents"]'), null);
  assert.equal(document.querySelector('[data-view="sessions"]'), session);
});

test('a per-view hidden key renders only the hidden view it changed for', async (t) => {
  const { root, document } = installTestDom(t, { rootId: 'root', expose: ['HTMLElement'] });
  const groups = [['sessions'], ['schedules'], ['skills']];
  const descriptors = new Map(groups.flat().map((id) => [id, { id, label: id, icon: () => null }]));
  const renders = new Map();
  const render = (mounted) =>
    act(async () =>
      root.render(
        React.createElement(WorkbenchSidePanel, {
          side: 'left',
          open: true,
          embedded: true,
          groups,
          activeRoot: 'sessions',
          descriptors,
          onSelect() {},
          onMoveGroup() {},
          onMoveView() {},
          renderView: (id) => {
            renders.set(id, (renders.get(id) ?? 0) + 1);
            return React.createElement('div', { 'data-view': id }, mounted.has(id) ? 'rows' : '');
          },
          hiddenKey: (id) => (mounted.has(id) ? 'mounted' : ''),
        })
      )
    );
  // Visiting each view retains it hidden.
  await render(new Set());
  for (const id of ['schedules', 'skills']) {
    await act(async () =>
      root.render(
        React.createElement(WorkbenchSidePanel, {
          side: 'left',
          open: true,
          embedded: true,
          groups,
          activeRoot: id,
          descriptors,
          onSelect() {},
          onMoveGroup() {},
          onMoveView() {},
          renderView: (view) => React.createElement('div', { 'data-view': view }),
        })
      )
    );
  }
  await render(new Set());
  const skills = renders.get('skills') ?? 0;
  await render(new Set(['schedules']));
  assert.equal(
    document.querySelector('[data-view="schedules"]').textContent,
    'rows',
    'the pre-mount reaches the hidden view'
  );
  assert.equal(renders.get('skills') ?? 0, skills, 'other hidden views keep their last render');
});

test('unchanged side views skip rendering while their drag handles stay current', async (t) => {
  const { root, document, window } = installTestDom(t, { rootId: 'root' });
  let renders = 0;
  const View = React.memo(({ titleDragProps }) => {
    renders++;
    return React.createElement('span', { ...titleDragProps, 'data-drag-test': true }, 'Title');
  });
  const props = {
    open: true,
    embedded: true,
    groups: [['sessions']],
    activeRoot: 'sessions',
    descriptors: new Map([['sessions', { id: 'sessions', label: 'Sessions', icon: () => null }]]),
    onSelect() {},
    onMoveGroup() {},
    onMoveView() {},
    renderView: (_id, _active, titleDragProps) => React.createElement(View, { titleDragProps }),
  };
  const render = (side = 'left') =>
    act(async () => root.render(React.createElement(WorkbenchSidePanel, { ...props, side })));
  await render();
  const before = renders;
  for (let index = 0; index < 5; index++) await render();
  assert.equal(renders, before);
  const transfers = [];
  const drag = async () =>
    act(async () => {
      const event = new window.Event('dragstart', { bubbles: true });
      Object.defineProperty(event, 'dataTransfer', {
        value: { setData: (type, value) => transfers.push([type, value]), setDragImage() {} },
      });
      document.querySelector('[data-drag-test]').dispatchEvent(event);
    });
  await drag();
  assert.ok(transfers.some(([type, value]) => type === 'text/plain' && value === 'sessions'));
  await render('right');
  assert.equal(document.querySelector('[data-drag-test]').draggable, false);
  transfers.length = 0;
  await drag();
  assert.equal(transfers.length, 0, 'a pane-bound right view must not keep the old draggable closure');
});

test('a persisted layout restores its sides and re-seats newly available views', () => {
  // Exactly what the hook does on boot: read the stored JSON, then normalize
  // it against the views this build actually offers.
  const persisted = JSON.stringify({
    left: [['projects']],
    right: [['sessions', 'agents']],
  });
  assert.deepEqual(
    normalizeWorkbenchSideViewLayout(JSON.parse(persisted), ['sessions', 'projects', 'agents', 'search']),
    {
      // The right side is pane-bound: Sessions and Agents stored there before
      // the rails were split re-seat on the left in default order, as does
      // Search, instead of trailing whichever side happened to be stored.
      left: [['sessions'], ['agents'], ['projects'], ['search']],
      right: [],
    }
  );
});

test('a stored right side keeps only the views the pane ships there', () => {
  // Source Control lingered on the right of an install whose layout was
  // stored before it moved rails; it comes back to the left without touching
  // the rest of the hand-arranged left rail.
  assert.deepEqual(
    normalizeWorkbenchSideViewLayout(
      {
        left: [['sessions'], ['agents'], ['projects']],
        right: [['source-control'], ['session-diff'], ['browser'], ['terminal']],
      },
      ['sessions', 'agents', 'projects', 'source-control', 'session-diff', 'browser', 'terminal']
    ),
    {
      left: [['sessions'], ['agents'], ['projects'], ['source-control']],
      right: [['session-diff'], ['browser'], ['terminal']],
    }
  );
});

test('restoration drops views this build no longer offers', () => {
  assert.deepEqual(
    normalizeWorkbenchSideViewLayout({ left: [['sessions', 'webhooks']], right: [['agents']] }, ['sessions', 'agents']),
    { left: [['sessions'], ['agents']], right: [] }
  );
});

test('a corrupt or missing persisted layout falls back to the defaults', () => {
  assert.deepEqual(normalizeWorkbenchSideViewLayout(null).left, [
    ['sessions'],
    ['agents'],
    ['schedules'],
    ['projects'],
    ['workflows'],
    ['extensions'],
    ['skills'],
    ['studio'],
    ['source-control'],
    ['search'],
    ['webhooks'],
    ['ports'],
  ]);
  assert.deepEqual(normalizeWorkbenchSideViewLayout(null, ['sessions', 'terminal', 'agents']), {
    left: [['sessions'], ['agents']],
    right: [['terminal']],
  });
  // Session surfaces sit beside the pane's project-scoped tools.
  assert.deepEqual(
    normalizeWorkbenchSideViewLayout(null, ['sessions', 'source-control', 'session-diff', 'browser', 'terminal']),
    {
      left: [['sessions'], ['source-control']],
      right: [['session-diff'], ['browser'], ['terminal']],
    }
  );
});

test('the stored arrangement is dropped once so the new defaults apply', () => {
  const layoutKey = 'mixdog.desktop.workbench-side-view-layout.v1';
  const store = new Map([[layoutKey, '{}']]);
  const storage = {
    getItem: (key) => (store.has(key) ? store.get(key) : null),
    setItem: (key, value) => {
      store.set(key, String(value));
    },
    removeItem: (key) => {
      store.delete(key);
    },
  };
  const stored = { left: [['sessions'], ['projects']], right: [['agents']] };
  assert.equal(discardLayoutForPaneBoundRight(storage, stored), null);
  assert.equal(store.has(layoutKey), false);
  // Once only: a rail arranged after the reset survives every later boot.
  const rearranged = { left: [['projects'], ['sessions']], right: [] };
  assert.equal(discardLayoutForPaneBoundRight(storage, rearranged), rearranged);
});

test('views missing from a stored side are restored in default order', () => {
  // A side stored before these views existed rebuilds in DEFAULT order instead
  // of collecting every newcomer behind whatever it happened to keep.
  assert.deepEqual(
    normalizeWorkbenchSideViewLayout({ left: [['sessions']], right: [] }, [
      'sessions',
      'agents',
      'schedules',
      'source-control',
      'session-diff',
      'browser',
      'terminal',
    ]),
    {
      left: [['sessions'], ['agents'], ['schedules'], ['source-control']],
      right: [['session-diff'], ['browser'], ['terminal']],
    }
  );
});

test('each side opens on its leading view, never a last-visited view', () => {
  // Sessions sits on the right here, and neither side restores anything: the
  // left starts on the rail's first button, the right on the group that leads it.
  assert.deepEqual(
    initialActiveWorkbenchSideViews(
      {
        left: [['projects'], ['search']],
        right: [['sessions', 'agents']],
      },
      ['projects', 'search']
    ),
    { left: 'projects', right: 'sessions' }
  );
  // A combined group draws each member as its own rail button.
  assert.deepEqual(initialActiveWorkbenchSideViews({ left: [['projects', 'sessions']], right: [] }, ['sessions']), {
    left: 'sessions',
    right: null,
  });
});

test('the left rail opens on the first pinned view, whatever the layout order says', () => {
  const layout = { left: [['sessions'], ['schedules'], ['agents'], ['projects']], right: [] };
  assert.equal(initialActiveWorkbenchSideViews(layout, ['sessions', 'agents']).left, 'sessions');
  assert.equal(initialActiveWorkbenchSideViews(layout, ['agents', 'sessions']).left, 'agents');
  assert.equal(initialActiveWorkbenchSideViews(layout, ['projects', 'sessions', 'agents']).left, 'projects');
});

test('the start view skips pins the rail does not show and falls back to the first menu entry', () => {
  const layout = { left: [['sessions'], ['agents']], right: [] };
  // 'search' is pinned first but not available (feature-gated / absent), so the rail draws Agents first.
  assert.equal(initialActiveWorkbenchSideViews(layout, ['search', 'agents', 'sessions']).left, 'agents');
  // An unpinned view never leads, even when the layout puts it first.
  assert.equal(initialActiveWorkbenchSideViews(layout, ['agents']).left, 'agents');
  // Nothing pinned and shown: the rail holds only More, whose menu leads with the layout's first view.
  assert.equal(initialActiveWorkbenchSideViews(layout, []).left, 'sessions');
  assert.equal(initialActiveWorkbenchSideViews(layout, ['search']).left, 'sessions');
});

test('the start view is always the rail first button, for any pins and layout', () => {
  const views = ['sessions', 'agents', 'schedules', 'projects', 'workflows', 'search'];
  const layouts = [
    { left: views.map((id) => [id]), right: [] },
    { left: [...views].reverse().map((id) => [id]), right: [] },
    { left: [['workflows', 'projects'], ['sessions'], ['agents']], right: [] },
  ];
  const pinLists = [
    [],
    ['projects'],
    ['projects', 'sessions'],
    ['search', 'workflows', 'agents'],
    [...views].reverse(),
  ];
  for (const layout of layouts) {
    for (const pins of pinLists) {
      const rail = pinnedRailViews(pins, layout.left.flat());
      assert.equal(
        initialActiveWorkbenchSideViews(layout, pins).left,
        rail[0] ?? layout.left.flat()[0],
        JSON.stringify({ layout: layout.left, pins })
      );
    }
  }
});

test('an empty side has no active view', () => {
  assert.deepEqual(initialActiveWorkbenchSideViews({ left: [], right: [['agents']] }, ['agents']), {
    left: null,
    right: 'agents',
  });
});

test('side view layout keeps every available category exactly once', () => {
  assert.deepEqual(
    normalizeWorkbenchSideViewLayout(
      {
        left: [['projects', 'search', 'projects']],
        right: [['agents', 'source-control']],
      },
      ['projects', 'search', 'agents', 'source-control']
    ),
    {
      left: [['agents'], ['source-control'], ['projects', 'search']],
      right: [],
    }
  );
});

test('the pane-scoped right side neither gives up nor accepts a view', () => {
  const layout = {
    left: [['sessions'], ['projects']],
    right: [['source-control', 'browser']],
  };
  // Dragging out of the right side does nothing…
  assert.equal(moveWorkbenchSideGroup(layout, 'source-control', 'left', 'projects', 'inside'), layout);
  assert.equal(moveWorkbenchSideView(layout, 'browser', 'left', 'projects', 'after'), layout);
  // …and neither does dropping a left view onto it.
  assert.equal(moveWorkbenchSideView(layout, 'projects', 'right', 'source-control', 'after'), layout);
  assert.equal(moveWorkbenchSideGroup(layout, 'sessions', 'right', null, 'after'), layout);
});

test('a category label extracts one view into its own icon', () => {
  const layout = {
    left: [['projects', 'agents', 'search']],
    right: [['source-control']],
  };
  assert.deepEqual(moveWorkbenchSideView(layout, 'search', 'left', 'projects', 'before'), {
    left: [['search'], ['projects', 'agents']],
    right: [['source-control']],
  });
});

test('activity icons reorder groups without combining them', () => {
  const layout = {
    left: [['sessions'], ['projects'], ['extensions']],
    right: [['agents']],
  };
  assert.deepEqual(moveWorkbenchSideGroup(layout, 'extensions', 'left', 'projects', 'before'), {
    left: [['sessions'], ['extensions'], ['projects']],
    right: [['agents']],
  });
});

test('dropping a category on an activity icon adds an independent icon', () => {
  const layout = {
    left: [['projects', 'search'], ['extensions']],
    right: [['agents']],
  };
  assert.deepEqual(moveWorkbenchSideView(layout, 'search', 'left', 'extensions', 'after'), {
    left: [['projects'], ['extensions'], ['search']],
    right: [['agents']],
  });
});

test('pane top and bottom drops combine views at the requested label position', () => {
  const layout = {
    left: [['projects', 'search'], ['extensions'], ['agents']],
    right: [['source-control']],
  };
  assert.deepEqual(moveWorkbenchSideView(layout, 'search', 'left', 'agents', 'inside-after'), {
    left: [['projects'], ['extensions'], ['agents', 'search']],
    right: [['source-control']],
  });
  assert.deepEqual(moveWorkbenchSideGroup(layout, 'extensions', 'left', 'projects', 'inside-before'), {
    left: [['extensions', 'projects', 'search'], ['agents']],
    right: [['source-control']],
  });
});

test('Studio is a rail panel that keeps a stored position and leads when pinned first', () => {
  const layout = normalizeWorkbenchSideViewLayout(
    {
      left: [['sessions'], ['studio'], ['extensions']],
      right: [['session-diff'], ['browser']],
    },
    ['sessions', 'studio', 'extensions', 'session-diff', 'browser']
  );
  assert.deepEqual(layout.left, [['sessions'], ['studio'], ['extensions']]);
  assert.equal(initialActiveWorkbenchSideViews(layout, ['studio', 'sessions']).left, 'studio');
  assert.equal(initialActiveWorkbenchSideViews(layout, ['sessions', 'studio']).left, 'sessions');
});

test('a stored order that lacks Studio places it right above Source Control', () => {
  const stored = normalizeWorkbenchSideViewLayout({ left: [['sessions'], ['skills'], ['source-control']], right: [] }, [
    'sessions',
    'skills',
    'studio',
    'source-control',
  ]);
  assert.deepEqual(stored.left, [['sessions'], ['skills'], ['studio'], ['source-control']]);
});

test('a stored rail order drops the removed background-jobs view id on load', () => {
  const layout = normalizeWorkbenchSideViewLayout(
    {
      left: [['sessions'], ['background-jobs']],
      right: [['session-diff'], ['background-jobs'], ['browser']],
    },
    ['sessions', 'session-diff', 'browser']
  );
  assert.deepEqual(layout, {
    left: [['sessions']],
    right: [['session-diff'], ['browser']],
  });
});

test('dragging a combined pane label reorders it within the group', () => {
  const layout = {
    left: [['projects', 'search', 'extensions']],
    right: [['agents']],
  };
  assert.deepEqual(moveWorkbenchSideView(layout, 'extensions', 'left', 'projects', 'inside-after'), {
    left: [['projects', 'extensions', 'search']],
    right: [['agents']],
  });
});

test('pane drop targets expose N plus one slots and hide no-op positions', () => {
  assert.equal(workbenchSidePaneDropSlot([100, 300], 50), 0);
  assert.equal(workbenchSidePaneDropSlot([100, 300], 200), 1);
  assert.equal(workbenchSidePaneDropSlot([100, 300], 350), 2);
  assert.equal(workbenchSidePaneDropIsNoop(['projects', 'search'], 'view', 'projects', 1), true);
  assert.equal(workbenchSidePaneDropIsNoop(['projects', 'search'], 'view', 'projects', 2), false);
  assert.equal(workbenchSidePaneDropIsNoop(['projects', 'search'], 'group', 'projects', 2), true);
});

test('activity bar drop zones use the 40/60 hysteresis', () => {
  assert.equal(workbenchSideBarDropPlacement(0.4, 'after'), 'before');
  assert.equal(workbenchSideBarDropPlacement(0.6, 'before'), 'before');
  assert.equal(workbenchSideBarDropPlacement(0.61, 'before'), 'after');
  assert.equal(workbenchSideBarDropPlacement(0.49, null), 'before');
  assert.equal(workbenchSideBarDropPlacement(0.51, null), 'after');
});

test('combined views start evenly split for two and three panes', () => {
  assert.deepEqual(normalizeSideSplitSizes(null, 2), [50, 50]);
  assert.deepEqual(
    normalizeSideSplitSizes(null, 3).map((value) => Math.round(value * 1000) / 1000),
    [33.333, 33.333, 33.333]
  );
});

test('a sash resizes only its adjacent panes and preserves the total', () => {
  const resized = resizeSideSplitSizes([50, 50], 0, 80, 400);
  assert.deepEqual(resized, [70, 30]);
  assert.equal(
    resized.reduce((sum, value) => sum + value, 0),
    100
  );
  assert.deepEqual(resizeSideSplitSizes([50, 50], 0, 500, 400), [76, 24]);
});

test('visited side groups stay retained while removed groups are pruned', () => {
  const groups = [['agents'], ['search'], ['source-control']];
  assert.deepEqual(nextRetainedWorkbenchSideRoots(groups, ['agents'], 'source-control'), ['agents', 'source-control']);
  assert.deepEqual(nextRetainedWorkbenchSideRoots(groups.slice(1), ['agents', 'source-control'], 'search'), [
    'search',
    'source-control',
  ]);
});

function iconBarHarness(t) {
  const { dom, restore } = installTestDom(null, {
    jsdom: { url: 'http://localhost/' },
    expose: ['navigator', 'Element', 'HTMLElement'],
  });

  const root = createRoot(document.getElementById('root'));
  t.after(async () => {
    await act(async () => root.unmount());
    restore();
  });
  const moves = [];
  const Icon = () => React.createElement('span');
  const descriptors = new Map([
    ['projects', { id: 'projects', label: 'Projects', icon: Icon }],
    ['extensions', { id: 'extensions', label: 'Workflows', icon: Icon }],
  ]);
  const transferData = new Map();
  const dataTransfer = {
    effectAllowed: 'none',
    dropEffect: 'none',
    get types() {
      return [...transferData.keys()];
    },
    setData(type, value) {
      transferData.set(type, value);
    },
    getData(type) {
      return transferData.get(type) ?? '';
    },
    setDragImage() {},
  };
  const dragEvent = (type, clientY) => {
    const event = new dom.window.Event(type, { bubbles: true, cancelable: true });
    Object.defineProperty(event, 'dataTransfer', { value: dataTransfer });
    Object.defineProperty(event, 'clientX', { value: 24 });
    Object.defineProperty(event, 'clientY', { value: clientY });
    return event;
  };
  const renderBar = (side) =>
    act(async () =>
      root.render(
        React.createElement(WorkbenchSideIconBar, {
          side,
          groups: [['projects'], ['extensions']],
          activeRoot: 'projects',
          descriptors,
          orientation: 'vertical',
          onSelect() {},
          onMoveGroup(...args) {
            moves.push(args);
          },
          onMoveView(...args) {
            moves.push(args);
          },
        })
      )
    );
  return { moves, dragEvent, dataTransfer, renderBar };
}

test('the whole activity bar accepts a drag and drops after the last icon', async (t) => {
  const { moves, dragEvent, dataTransfer, renderBar } = iconBarHarness(t);
  await renderBar('left');
  const bar = document.querySelector('.workbench-side-icon-bar');
  const buttons = [...bar.querySelectorAll('button')];
  assert.equal(buttons.length, 2);
  buttons[0].getBoundingClientRect = () => ({
    x: 0,
    y: 0,
    top: 0,
    right: 48,
    bottom: 48,
    left: 0,
    width: 48,
    height: 48,
    toJSON() {},
  });
  buttons[1].getBoundingClientRect = () => ({
    x: 0,
    y: 48,
    top: 48,
    right: 48,
    bottom: 96,
    left: 0,
    width: 48,
    height: 48,
    toJSON() {},
  });

  await act(async () => {
    buttons[0].dispatchEvent(dragEvent('dragstart', 24));
  });
  const over = dragEvent('dragover', 130);
  await act(async () => {
    bar.dispatchEvent(over);
  });
  assert.equal(over.defaultPrevented, true);
  assert.equal(dataTransfer.dropEffect, 'move');
  assert.equal(buttons[1].dataset.dropPosition, 'after');

  await act(async () => {
    bar.dispatchEvent(dragEvent('drop', 130));
  });
  assert.deepEqual(moves, [['projects', 'left', 'extensions', 'after']]);
});

test('the right activity bar belongs to the pane: its icons cannot be picked up and a drop changes nothing', async (t) => {
  const { moves, dragEvent, renderBar } = iconBarHarness(t);
  await renderBar('right');
  const bar = document.querySelector('.workbench-side-icon-bar');
  assert.equal(
    [...bar.querySelectorAll('button')].some((button) => button.draggable),
    false
  );
  const over = dragEvent('dragover', 130);
  await act(async () => {
    bar.dispatchEvent(over);
    bar.dispatchEvent(dragEvent('drop', 130));
  });
  assert.equal(over.defaultPrevented, false);
  assert.deepEqual(moves, []);
});

test('a left activity icon shows its grab handle, is held itself, refuses itself and moves with Alt+Arrow', async (t) => {
  const { moves, dragEvent, dataTransfer, renderBar } = iconBarHarness(t);
  await renderBar('left');
  const bar = document.querySelector('.workbench-side-icon-bar');
  const [projects, extensions] = bar.querySelectorAll('button');
  projects.getBoundingClientRect = () => ({ top: 0, bottom: 48, left: 0, right: 48, width: 48, height: 48 });
  extensions.getBoundingClientRect = () => ({ top: 48, bottom: 96, left: 0, right: 48, width: 48, height: 48 });
  assert.equal(projects.dataset.dragHandle, '');
  assert.equal(projects.getAttribute('aria-keyshortcuts'), 'Alt+ArrowUp Alt+ArrowDown');
  await act(async () => projects.dispatchEvent(dragEvent('dragstart', 24)));
  assert.equal(document.querySelector('.drag-lift-item').dataset.sideView, 'projects', 'the icon itself is held');
  assert.equal(projects.dataset.reordering, 'true');
  const overSelf = dragEvent('dragover', 10);
  await act(async () => bar.dispatchEvent(overSelf));
  assert.equal(overSelf.defaultPrevented, false);
  assert.equal(dataTransfer.dropEffect, 'none');
  assert.equal(bar.querySelector('[data-drop-position]'), null);
  await act(async () => bar.dispatchEvent(dragEvent('dragover', 90)));
  assert.equal(extensions.dataset.dropPosition, 'after');
  const overOwnPlace = dragEvent('dragover', 52);
  await act(async () => bar.dispatchEvent(overOwnPlace));
  assert.equal(overOwnPlace.defaultPrevented, false, 'above its neighbour it would stay');
  assert.equal(bar.querySelector('[data-drop-position]'), null);
  await act(async () => projects.dispatchEvent(dragEvent('dragend', 10)));
  assert.equal(bar.querySelector('[data-reordering]'), null);
  assert.deepEqual(moves, []);

  const press = async (element, key) => {
    const event = new window.KeyboardEvent('keydown', { key, altKey: true, bubbles: true, cancelable: true });
    await act(async () => element.dispatchEvent(event));
    return event.defaultPrevented;
  };
  assert.equal(await press(projects, 'ArrowUp'), false);
  assert.equal(await press(projects, 'ArrowDown'), true);
  assert.equal(await press(extensions, 'ArrowUp'), true);
  assert.deepEqual(moves, [
    ['projects', 'left', 'extensions', 'after'],
    ['extensions', 'left', 'projects', 'before'],
  ]);

  await renderBar('right');
  assert.equal(bar.querySelector('[data-drag-handle], [aria-keyshortcuts]'), null);
  assert.equal(await press(bar.querySelector('button'), 'ArrowDown'), false);
});

test('a left view held by its title dims in place, and the body refuses a drop that changes nothing', async (t) => {
  const { root, document, window } = installTestDom(t, { rootId: 'root', expose: ['HTMLElement'] });
  const dataTransfer = {
    types: [],
    dropEffect: 'none',
    setData(type) {
      this.types.push(type);
    },
    getData: () => '',
    setDragImage() {},
  };
  const dragEvent = (type) => {
    const event = new window.Event(type, { bubbles: true, cancelable: true });
    Object.defineProperty(event, 'dataTransfer', { value: dataTransfer });
    Object.defineProperty(event, 'clientY', { value: 10 });
    return event;
  };
  await act(async () =>
    root.render(
      React.createElement(WorkbenchSidePanel, {
        side: 'left',
        open: true,
        embedded: true,
        groups: [['sessions']],
        activeRoot: 'sessions',
        descriptors: new Map([['sessions', { id: 'sessions', label: 'Sessions', icon: () => null }]]),
        onSelect() {},
        onMoveGroup() {},
        onMoveView() {},
        renderView: (_id, _active, titleDragProps) =>
          React.createElement('header', { ...titleDragProps, 'data-title': true }, 'Sessions'),
      })
    )
  );
  const title = document.querySelector('[data-title]');
  const section = title.closest('.workbench-side-section');
  await act(async () => title.dispatchEvent(dragEvent('dragstart')));
  await act(async () => new Promise((resolve) => setTimeout(resolve, 20)));
  assert.equal(section.dataset.reordering, 'true');
  const over = dragEvent('dragover');
  await act(async () => section.dispatchEvent(over));
  assert.equal(over.defaultPrevented, false, 'a lone view dropped on itself stays put');
  assert.equal(dataTransfer.dropEffect, 'none');
  assert.equal(document.querySelector('.pane-drop-overlay'), null);
  await act(async () => title.dispatchEvent(dragEvent('dragend')));
  assert.equal(section.hasAttribute('data-reordering'), false);
});

test('a view dragged over the stacked panes wears the pane mark, one element without a line of its own', async (t) => {
  const { root, document, window } = installTestDom(t, { rootId: 'root', expose: ['HTMLElement'] });
  const dataTransfer = {
    types: [],
    dropEffect: 'none',
    setData(type) {
      this.types.push(type);
    },
    getData: () => '',
    setDragImage() {},
  };
  const fire = (node, type, clientY = 0) =>
    act(async () => {
      const event = new window.Event(type, { bubbles: true, cancelable: true });
      Object.assign(event, { dataTransfer, clientY, relatedTarget: null });
      node.dispatchEvent(event);
    });
  await act(async () =>
    root.render(
      React.createElement(WorkbenchSidePanel, {
        side: 'left',
        open: true,
        embedded: true,
        groups: [['projects', 'agents']],
        activeRoot: 'projects',
        descriptors: new Map([
          ['projects', { id: 'projects', label: 'Projects', icon: () => null }],
          ['agents', { id: 'agents', label: 'Agents', icon: () => null }],
        ]),
        onSelect() {},
        onMoveGroup() {},
        onMoveView() {},
        renderView: (id, _active, titleDragProps) =>
          React.createElement('header', { ...titleDragProps, 'data-title': id }, id),
      })
    )
  );
  const title = document.querySelector('[data-title="agents"]');
  const body = document.querySelector('.workbench-side-panel-body');
  const place = (node, top, bottom) => {
    node.getBoundingClientRect = () => ({ top, bottom, left: 0, right: 300, width: 300, height: bottom - top });
  };
  place(body, 0, 200);
  [...body.querySelectorAll('.workbench-side-section')].forEach((pane, index) => {
    place(pane, index * 100, (index + 1) * 100);
  });
  const marks = () =>
    [...body.querySelectorAll('.pane-drop-overlay')].map((mark) => [
      mark.style.top,
      mark.style.height,
      mark.childElementCount,
    ]);

  await fire(title, 'dragstart');
  await act(async () => new Promise((resolve) => setTimeout(resolve, 20)));
  const held = document.querySelector('.drag-lift-item');
  assert.equal(held.className.includes('workbench-side-section'), true, 'the whole view is held');
  assert.equal(held.textContent, 'agents');
  await fire(body, 'dragover', 20);
  assert.deepEqual(marks(), [['0px', '50px', 0]]);
  await fire(body, 'dragover', 120);
  assert.deepEqual(marks(), [], 'its own place');
  await fire(body, 'dragover', 20);
  await fire(body, 'dragleave');
  assert.deepEqual(marks(), [], 'left');
  await fire(body, 'dragover', 20);
  await fire(title, 'dragend');
  assert.deepEqual(marks(), [], 'the drag ended elsewhere');
});

async function mountControlledResize(t) {
  const { root, document, window } = installTestDom(t, { rootId: 'root', expose: ['HTMLElement', 'Element'] });
  window.Element.prototype.setPointerCapture = () => {};
  window.Element.prototype.releasePointerCapture = () => {};
  window.Element.prototype.hasPointerCapture = () => true;
  const calls = [];
  await act(async () =>
    root.render(
      React.createElement(WorkbenchSidePanel, {
        side: 'right',
        open: true,
        embedded: true,
        hideTabs: true,
        groups: [['sessions']],
        activeRoot: 'sessions',
        descriptors: new Map([['sessions', { id: 'sessions', label: 'sessions', icon: () => null }]]),
        onSelect() {},
        onMoveGroup() {},
        onMoveView() {},
        widthOverride: 400,
        onWidthDrag: (width, phase) => calls.push([width, phase]),
        renderView: () => null,
      })
    )
  );
  const handle = document.querySelector('.workbench-side-panel-resize');
  const fire = (type, clientX) => {
    const event = new window.MouseEvent(type, { bubbles: true, button: 0, clientX });
    Object.defineProperty(event, 'pointerId', { value: 1 });
    handle.dispatchEvent(event);
  };
  return { calls, fire, handle, window };
}

test('the resize edge is a focusable separator the arrow keys move: the arrow away from the panel widens it', async (t) => {
  const { calls, handle, window } = await mountControlledResize(t);
  assert.equal(handle.tabIndex, 0);
  const press = (key) =>
    handle.dispatchEvent(new window.KeyboardEvent('keydown', { key, bubbles: true, cancelable: true }));
  await act(async () => {
    press('ArrowLeft');
    press('ArrowRight');
  });
  assert.deepEqual(calls, [
    [416, 'commit'],
    [384, 'commit'],
  ]);
});

test('a controlled resize aborted by pointercancel reports preview then cancel', async (t) => {
  const { calls, fire } = await mountControlledResize(t);
  await act(async () => {
    fire('pointerdown', 100);
    fire('pointermove', 60);
    fire('pointercancel', 60);
  });
  assert.deepEqual(
    calls.map(([, phase]) => phase),
    ['preview', 'cancel']
  );
});

test('a controlled resize released by pointerup reports preview then commit at the dragged width', async (t) => {
  const { calls, fire } = await mountControlledResize(t);
  await act(async () => {
    fire('pointerdown', 100);
    fire('pointermove', 60);
    fire('pointerup', 60);
  });
  assert.deepEqual(calls, [
    [440, 'preview'],
    [440, 'commit'],
  ]);
});
