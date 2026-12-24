import assert from 'node:assert/strict';
import test from 'node:test';
import React, { act } from 'react';
import { installTestDom } from './test-support/test-dom.mjs';
import {
  WorkbenchSidePanel,
  discardLayoutForPaneBoundRight,
  initialActiveWorkbenchSideViews,
  normalizeWorkbenchSideViewLayout,
  pinnedRailViews,
  retainedSideViews,
  workbenchSideBarDropPlacement,
} from './workbench-side-view-layout.tsx';
import { normalizeSideSplitSizes, resizeSideSplitSizes } from './side-view-split.tsx';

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
  assert.equal(session.closest('.workbench-side-section').hidden, true);
  assert.equal(session.closest('.workbench-side-section').getAttribute('aria-hidden'), 'true');

  await act(async () => render('sessions'));
  assert.equal(document.querySelector('[data-view="sessions"]'), session);
  assert.equal(document.querySelector('[data-view="agents"]'), agent);
  assert.equal(session.querySelector('input'), input);
  assert.equal(input.value, 'unfinished draft');
  assert.equal(session.scrollTop, 47);
  assert.equal(session.querySelector('button').textContent, '1');
  assert.equal(session.closest('.workbench-side-section').hidden, false);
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

test('a view keeps what it holds while others are attached, taken out and reordered around it', async (t) => {
  const { root, document } = installTestDom(t, { rootId: 'root', expose: ['HTMLElement'] });
  const mounts = [];
  function View({ id }) {
    // biome-ignore lint/correctness/useExhaustiveDependencies: counts mounts only, so it must run once
    React.useEffect(() => {
      mounts.push(id);
    }, []);
    return React.createElement('input', { 'data-view': id, defaultValue: '' });
  }
  const descriptors = new Map(
    ['sessions', 'agents', 'search', 'usage'].map((id) => [id, { id, label: id, icon: () => null }])
  );
  const show = (activeRoot, groups) =>
    act(async () =>
      root.render(
        React.createElement(WorkbenchSidePanel, {
          side: 'left',
          open: true,
          embedded: true,
          groups,
          activeRoot,
          descriptors,
          onSelect() {},
          renderView: (id) => React.createElement(View, { id }),
        })
      )
    );
  const parts = () =>
    [...document.querySelectorAll('.workbench-side-section:not([hidden]), .side-view-sash')].map(
      (part) => part.dataset.sidePart ?? '|'
    );
  const apart = [['sessions'], ['agents'], ['search']];
  for (const id of ['sessions', 'search', 'agents', 'sessions']) await show(id, apart);
  for (const field of document.querySelectorAll('[data-view]')) field.value = `${field.dataset.view} draft`;

  await show('search', [['search', 'sessions'], ['agents']]);
  assert.deepEqual(parts(), ['search', '|', 'sessions']);
  await show('usage', [['usage', 'search', 'sessions'], ['agents']]);
  assert.deepEqual(parts(), ['usage', '|', 'search', '|', 'sessions']);
  await show('usage', [['sessions', 'usage', 'search'], ['agents']]);
  assert.deepEqual(parts(), ['sessions', '|', 'usage', '|', 'search']);
  await show('sessions', apart);
  assert.deepEqual(parts(), ['sessions']);
  // The first view of a hidden group leaves it for the side panel.
  await show('sessions', [['sessions'], ['agents', 'search']]);
  await show('sessions', [['sessions'], ['search']]);
  await show('search', [['sessions'], ['search']]);

  assert.deepEqual(mounts, ['sessions', 'search', 'agents', 'usage']);
  assert.deepEqual([...document.querySelectorAll('[data-view]')].map((field) => field.value).sort(), [
    'search draft',
    'sessions draft',
  ]);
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

test('a view on screen skips rendering while nothing it shows changed', async (t) => {
  const { root } = installTestDom(t, { rootId: 'root' });
  let renders = 0;
  const View = React.memo(() => {
    renders++;
    return null;
  });
  const props = {
    side: 'left',
    open: true,
    embedded: true,
    groups: [['sessions']],
    activeRoot: 'sessions',
    descriptors: new Map([['sessions', { id: 'sessions', label: 'Sessions', icon: () => null }]]),
    onSelect() {},
    renderView: () => React.createElement(View),
  };
  const render = () => act(async () => root.render(React.createElement(WorkbenchSidePanel, props)));
  await render();
  const before = renders;
  for (let index = 0; index < 5; index++) await render();
  assert.equal(renders, before);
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

test('visited views stay retained where they stand in the page, removed ones are pruned', () => {
  const groups = [['agents'], ['search'], ['source-control']];
  assert.deepEqual(retainedSideViews(groups, ['agents'], ['source-control']), ['agents', 'source-control']);
  assert.deepEqual(retainedSideViews(groups, ['source-control', 'agents'], ['agents']), ['source-control', 'agents']);
  assert.deepEqual(retainedSideViews(groups.slice(1), ['agents', 'source-control'], ['search']), [
    'source-control',
    'search',
  ]);
  const joined = [['search', 'agents'], ['source-control']];
  assert.deepEqual(retainedSideViews(joined, ['agents', 'source-control', 'search'], joined[0]), [
    'source-control',
    'search',
    'agents',
  ]);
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
