import assert from 'node:assert/strict';
import test from 'node:test';
import React, { act, useMemo, useRef, useState } from 'react';
import { createRoot } from 'react-dom/client';
import { normalizeActivityRailLayout } from '../shared/activity-rail-layout.ts';
import { ActivityRail } from './ActivityRail.tsx';
import { ActivityRailNavigation } from './activity-rail-navigation.tsx';
import { railItems } from './activity-rail-places.ts';
import { useSideViewColumn, useSideViewDrags } from './side-view-drag.ts';
import { railSideViews } from './side-view-groups.ts';
import { SideViewArrangementProvider, SideViewHeader, SideViewScope, standsWithAnother } from './side-view-title.tsx';
import { installTestDom } from './test-support/test-dom.mjs';
import { useActivityRailLayout } from './use-activity-rail-layout.ts';
import { useWorkbenchSideViewLayout } from './workbench-side-view-model.ts';

const LAYOUT_KEY = 'mixdog.desktop.activity-rail-layout.v1';
const OFFERED = [
  'sessions',
  'agents',
  'schedules',
  'workflows',
  'projects',
  'source-control',
  'search',
  'usage',
  'statistics',
  'settings',
];

async function mountRail(t, { offered = OFFERED, movesAll = true, stored, globals } = {}) {
  const { restore } = installTestDom(null, {
    html: '<!doctype html><div id="root"></div>',
    jsdom: { url: 'http://localhost/' },
    expose: ['navigator', 'Element', 'HTMLElement', 'Node'],
    globals,
  });
  if (stored) window.localStorage.setItem(LAYOUT_KEY, JSON.stringify(stored));
  const selections = [];
  function App() {
    const [activeId, setActiveId] = useState('agents');
    const rail = useRef(null);
    const layout = { ...useActivityRailLayout(), movesAll };
    return React.createElement(
      'aside',
      { ref: rail },
      React.createElement(ActivityRailNavigation, {
        rail,
        room: 900,
        destinations: offered.map((id) => ({
          id,
          label: id,
          icon: () => React.createElement('span'),
          active: id === activeId,
          onSelect: () => {
            selections.push(id);
            setActiveId(id);
          },
        })),
        items: railItems(layout.layout, new Set(offered)),
        layout,
        usageHeight: 44,
        news: null,
        update: null,
      })
    );
  }
  let root;
  const mount = async () => {
    root = createRoot(document.getElementById('root'));
    await act(async () => root.render(React.createElement(App)));
  };
  const unmount = () => act(async () => root.unmount());
  await mount();
  t.after(async () => {
    await unmount();
    restore();
  });
  const click = async (element) => {
    assert.ok(element);
    await act(async () => element.click());
  };
  const more = () => document.querySelector('[data-activity-more]');
  const section = (name) =>
    [...document.querySelectorAll(`[data-rail-section="${name}"] > button:not([data-activity-more])`)].map(
      (button) => button.dataset.railKey
    );
  return {
    selections,
    click,
    more,
    remount: async () => {
      await unmount();
      await mount();
    },
    button: (id) => document.querySelector(`[data-rail-key="${id}"]`),
    action: (id) => document.querySelector(`[data-action-id="${id}"]`),
    pin: (id) => document.querySelector(`[data-pin-id="${id}"]`),
    rail: () => [section('upper'), section('lower')],
    press: (target, key, init = {}) =>
      act(async () => target.dispatchEvent(new window.KeyboardEvent('keydown', { key, bubbles: true, ...init }))),
    open: () =>
      act(async () => {
        more().focus();
        more().click();
      }),
  };
}

const UPPER = ['sessions', 'agents', 'schedules', 'workflows', 'projects'];
const LOWER = ['usage', 'statistics', 'settings'];

test('More opens every destination, and hiding or showing one keeps its place and the open view', async (t) => {
  const { selections, click, more, remount, button, action, pin, rail, open } = await mountRail(t);
  assert.deepEqual(rail(), [UPPER, LOWER]);
  assert.equal(more().getAttribute('aria-expanded'), 'false');
  assert.equal(button('agents').getAttribute('aria-current'), 'page');
  await open();
  assert.equal(document.activeElement, action('sessions'));
  assert.deepEqual(
    [...document.querySelectorAll('[data-action-id]')].map((row) => row.dataset.actionId),
    [...OFFERED, 'reset']
  );
  assert.deepEqual(
    OFFERED.filter((id) => !pin(id)),
    ['settings'],
    'every item but Settings has a pin'
  );
  await click(pin('workflows'));
  await click(pin('statistics'));
  assert.deepEqual(rail(), [
    ['sessions', 'agents', 'schedules', 'projects'],
    ['usage', 'settings'],
  ]);
  assert.ok(document.querySelector('[role="menu"]'));
  assert.deepEqual(selections, []);
  assert.equal(pin('workflows').getAttribute('aria-checked'), 'false');
  assert.equal(pin('workflows').querySelector('svg').getAttribute('fill'), 'none');
  await click(action('workflows'));
  assert.deepEqual(selections, ['workflows']);
  assert.equal(document.querySelector('[role="menu"]'), null);
  assert.equal(more().getAttribute('aria-current'), 'page');

  await remount();
  await open();
  assert.equal(button('workflows'), null, 'the hidden item stays hidden after a restart');
  await click(pin('workflows'));
  await click(pin('statistics'));
  assert.equal(pin('workflows').querySelector('svg').getAttribute('fill'), 'currentColor');
  await click(pin('search'));
  assert.deepEqual(rail(), [[...UPPER, 'search'], LOWER]);

  // Clicking the trigger again closes, including its outside-pointer handler.
  await act(async () => more().dispatchEvent(new window.Event('pointerdown', { bubbles: true })));
  await click(more());
  assert.equal(document.querySelector('[role="menu"]'), null);
  await open();
  // Arrow navigation is covered in Chromium: JSDOM groups mixed-role
  // selector results by role instead of returning document order.
  await act(async () => pin('sessions').focus());
  assert.equal(document.activeElement, pin('sessions'));
  await act(async () => document.dispatchEvent(new window.KeyboardEvent('keydown', { key: 'Escape', bubbles: true })));
  assert.equal(document.querySelector('[role="menu"]'), null);
  assert.equal(document.activeElement, more());
  await open();
  await act(async () => document.body.dispatchEvent(new window.Event('pointerdown', { bubbles: true })));
  assert.equal(document.querySelector('[role="menu"]'), null);
});

test('the keys move an item over the border and hide it, the focus following, and the default comes back', async (t) => {
  const { click, more, button, action, rail, press, open } = await mountRail(t);
  const up = { altKey: true };
  button('usage').focus();
  await press(button('usage'), 'ArrowUp', up);
  assert.deepEqual(rail(), [
    [...UPPER, 'usage'],
    ['statistics', 'settings'],
  ]);
  await press(button('usage'), 'ArrowUp', up);
  assert.deepEqual(rail()[0], ['sessions', 'agents', 'schedules', 'workflows', 'usage', 'projects']);
  assert.equal(document.activeElement, button('usage'));
  button('settings').focus();
  await press(button('settings'), 'ArrowDown', up);
  await press(button('settings'), 'Delete');
  assert.deepEqual(rail()[1], ['statistics', 'settings'], 'the last item stays, and Settings cannot be hidden');
  button('statistics').focus();
  await press(button('statistics'), 'Delete');
  assert.deepEqual(rail()[1], ['settings']);
  assert.equal(document.activeElement, more());
  await open();
  await click(action('reset'));
  assert.deepEqual(rail(), [UPPER, LOWER]);
  await open();
  assert.equal(action('reset').disabled, true);
});

test('an item the surface does not offer keeps its stored place', async (t) => {
  const stored = normalizeActivityRailLayout({ upper: ['sessions', 'usage', 'agents'], lower: ['settings'] });
  const { button, pin, press, open } = await mountRail(t, {
    offered: OFFERED.filter((id) => id !== 'usage'),
    stored,
  });
  await open();
  assert.deepEqual([button('usage'), pin('usage')], [null, null]);
  await press(document, 'Escape');
  await press(button('agents'), 'ArrowUp', { altKey: true });
  const { upper } = JSON.parse(window.localStorage.getItem(LAYOUT_KEY));
  assert.deepEqual(
    upper.filter((id) => ['sessions', 'usage', 'agents'].includes(id)),
    ['agents', 'sessions', 'usage']
  );
});

// jsdom lays nothing out: every point near its corner is over the rail's lower section.
const fire = async (target, type) => {
  const event = new window.MouseEvent(type, { bubbles: true, cancelable: true, clientX: 5, clientY: 5 });
  await act(async () => target.dispatchEvent(Object.assign(event, { pointerId: 1, pointerType: 'touch' })));
  return event;
};

test('More closing under a row held by a finger ends the drag with nothing left of it', async (t) => {
  const frames = new Map();
  const { button, action, rail, open } = await mountRail(t, {
    globals: {
      requestAnimationFrame: (callback) => frames.set(callback, callback) && callback,
      cancelAnimationFrame: (callback) => frames.delete(callback),
    },
  });
  window.HTMLElement.prototype.setPointerCapture = () => {};
  await act(async () => document.documentElement.setAttribute('data-mixdog-mobile-tabs', ''));
  const hold = async (source) => {
    await fire(source, 'pointerdown');
    await fire(source, 'contextmenu');
  };
  await open();
  await hold(action('agents'));
  assert.ok(document.querySelector('.rail-gap'));
  assert.equal((await fire(document.body, 'touchmove')).defaultPrevented, true);
  await act(async () => window.dispatchEvent(new window.Event('resize')));
  assert.equal(document.querySelector('.rail-gap, .drag-lift, [data-held]'), null);
  assert.equal((await fire(document.body, 'touchmove')).defaultPrevented, false, 'the page scrolls again');
  assert.equal(frames.size, 0, 'the edge scroll is over');
  await fire(document.body, 'pointerup');
  assert.deepEqual(rail(), [UPPER, LOWER]);
  await hold(button('schedules'));
  assert.ok(document.querySelector('.rail-gap'), 'the next item can be held');
  await fire(document.body, 'pointercancel');
});

test('an item another device hides while its row is dragged stays hidden', async (t) => {
  const { action, rail, open } = await mountRail(t);
  await open();
  await fire(action('agents'), 'dragstart');
  assert.equal((await fire(document.body, 'dragover')).defaultPrevented, true);
  assert.ok(document.querySelector('.rail-gap'));
  const hidden = normalizeActivityRailLayout(null);
  hidden.hidden.push('agents');
  window.localStorage.setItem(LAYOUT_KEY, JSON.stringify(hidden));
  await act(async () => window.dispatchEvent(new window.StorageEvent('storage', { key: LAYOUT_KEY })));
  assert.ok(action('agents').isConnected);
  assert.equal(document.querySelector('.rail-gap, .drag-lift, [data-held]'), null);
  assert.equal((await fire(document.body, 'dragover')).defaultPrevented, false);
  await fire(document.body, 'drop');
  assert.deepEqual(rail(), [UPPER.filter((id) => id !== 'agents'), LOWER]);
});

/** The whole rail beside a side panel at x 500, with the arrangement both change. */
async function mountArranged(t) {
  const { root } = installTestDom(t, {
    rootId: 'root',
    jsdom: { url: 'http://localhost/', pretendToBeVisual: true },
    expose: ['navigator', 'Element', 'HTMLElement', 'Node', 'MutationObserver'],
    globals: {
      ResizeObserver: class {
        observe() {}
        disconnect() {}
      },
    },
  });
  const app = { selected: [], shown: true };
  const views = ['sessions', 'agents', 'schedules', 'workflows', 'projects', 'usage'];
  function App() {
    const [, render] = useState(0);
    const workbench = useWorkbenchSideViewLayout(views);
    const { layout, sideOf, attach, canAttach, detach, reset } = workbench;
    const arrangement = useMemo(
      () => ({
        layout,
        sideOf,
        descriptors: new Map(),
        canPlace: (id, { host, target, placement }) => canAttach(id, host, target, placement),
        place: (id, { host, target, placement }) => attach(id, host, target, placement),
        takeOut: detach,
        reset,
      }),
      [layout, sideOf, attach, canAttach, detach, reset]
    );
    const panel = useRef(null);
    useSideViewDrags(arrangement);
    useSideViewColumn(panel, { host: 'panel', leafId: 'a', open: app.shown });
    Object.assign(app, { workbench, arrangement, render });
    const shownViews = app.shown ? (layout.panel ?? []) : [];
    return React.createElement(
      SideViewArrangementProvider,
      { value: arrangement },
      React.createElement(ActivityRail, {
        settingsOpen: false,
        onOpenSettings() {},
        navigationItems: railSideViews(layout).map((id) => ({ id, label: id, icon: () => null })),
        activeNavigationIds: [...layout.left.find((group) => group.includes('sessions')), ...shownViews],
        onSelectNavigation: (id) => app.selected.push(id),
        onShowAttachedUsage: () => Boolean(app.selected.push('usage')),
      }),
      React.createElement(
        'div',
        { ref: panel, 'data-panel': '' },
        React.createElement('div', { 'data-side-part': 'session' })
      ),
      views
        .filter((id) => standsWithAnother(arrangement, id))
        .map((id) =>
          React.createElement(SideViewScope, { key: id, id, active: true }, React.createElement(SideViewHeader))
        )
    );
  }
  await act(async () => root.render(React.createElement(App)));
  const box = { left: 500, top: 0, right: 800, bottom: 600, width: 300, height: 600 };
  for (const element of document.querySelectorAll('[data-panel], [data-side-part]'))
    element.getBoundingClientRect = () => box;
  const button = (id) => document.querySelector(`[data-rail-key="${id}"]`);
  const fireAt = (target, type, x) =>
    act(async () => {
      target.dispatchEvent(new window.MouseEvent(type, { bubbles: true, cancelable: true, clientX: x, clientY: 5 }));
    });
  return {
    app,
    button,
    more: () => button('more'),
    title: (id) => document.querySelector(`[data-side-view-title="${id}"]`),
    /** The sections' cells, with the gap where a held view would come back, and whether More wears the mark instead. */
    marked: () => [
      ...['upper', 'lower'].map((name) =>
        [...document.querySelectorAll(`[data-rail-section="${name}"] > [data-rail-key]:not([data-activity-more])`)].map(
          ({ dataset }) => (dataset.line === '' ? 'here' : dataset.railKey)
        )
      ),
      button('more').dataset.dropPosition,
    ],
    row: (id) => document.querySelector(`[data-action-id="${id}"]`),
    pinned: (id) => document.querySelector(`[data-pin-id="${id}"]`).getAttribute('aria-checked'),
    rail: () =>
      ['upper', 'lower'].map((name) =>
        [
          ...document.querySelectorAll(
            `[data-rail-section="${name}"] > button[data-rail-key]:not([data-activity-more])`
          ),
        ].map(({ dataset }) => dataset.railKey)
      ),
    click: (element) => act(async () => element.click()),
    run: (change) => act(async () => void change(app)),
    fireAt,
    dragToPanel: async (id) => {
      const source = button(id);
      source.focus();
      await fireAt(source, 'dragstart', 5);
      await fireAt(document.body, 'dragover', 600);
      await fireAt(document.body, 'drop', 600);
      assert.equal(source.isConnected, false);
      await fireAt(source, 'dragend', 600);
    },
  };
}

test('a view and the usage list dropped in the side panel, or put under another view, leave the rail for More, and come back to their places', async (t) => {
  const { app, button, more, title, marked, row, pinned, rail, click, run, fireAt, dragToPanel } =
    await mountArranged(t);
  const first = [UPPER, ['usage', 'settings']];
  assert.deepEqual(rail(), first);
  await dragToPanel('agents');
  assert.equal(document.querySelector('.rail-gap, .drag-lift, [data-held], [data-reordering]'), null);
  assert.equal(document.activeElement, more(), 'the focus of the button that left');
  await dragToPanel('usage');
  const without = [UPPER.filter((id) => id !== 'agents'), ['settings']];
  assert.deepEqual([app.workbench.layout.panel, rail()], [['agents', 'usage'], without]);
  assert.equal(more().hasAttribute('aria-current'), false, 'the left shows nothing of More');

  // The panel closed, or without room so that the left opens the view.
  await run(() => {
    app.shown = false;
    app.render((count) => count + 1);
    app.workbench.showAtHome('agents');
  });
  assert.deepEqual([app.workbench.layout.panel, rail()], [['usage'], without]);

  await click(more());
  assert.deepEqual(['sessions', 'agents', 'usage'].map(pinned), ['true', 'false', 'false']);
  await click(row('agents'));
  await click(more());
  await click(row('usage'));
  assert.deepEqual(app.selected, ['agents', 'usage']);

  // Its row held over the rail's foot, which is where jsdom has every cell.
  await click(more());
  await fireAt(row('agents'), 'dragstart', 5);
  await fireAt(document.body, 'dragover', 5);
  await fireAt(document.body, 'drop', 5);
  assert.deepEqual(app.workbench.layout.panel, ['usage']);
  assert.ok(rail()[1].includes('agents'));
  await click(document.querySelector('[data-action-id="reset"]'));
  assert.deepEqual(rail(), [UPPER, ['settings']]);

  const stored = window.localStorage.getItem(LAYOUT_KEY);
  await click(more());
  await click(document.querySelector('[data-pin-id="usage"]'));
  assert.deepEqual([app.workbench.layout.panel, rail()], [undefined, first]);
  await run(() => app.arrangement.place('agents', { host: 'panel', target: null, placement: 'after' }));
  assert.equal(button('agents'), null);
  await run(() => app.arrangement.takeOut('agents'));
  assert.deepEqual(rail(), first);
  await run(() => app.arrangement.place('usage', { host: 'panel', target: null, placement: 'after' }));
  assert.equal(button('usage'), null);
  await run(() => app.arrangement.reset());
  assert.deepEqual(rail(), first);
  assert.equal(window.localStorage.getItem(LAYOUT_KEY), stored, 'the layout the phone shares is not written');

  for (const id of ['usage', 'agents'])
    await run(() => app.arrangement.place(id, { host: 'left', target: 'sessions', placement: 'after' }));
  assert.deepEqual([app.workbench.layout.left[0], rail()], [['sessions', 'agents', 'usage'], without]);
  assert.equal(more().hasAttribute('aria-current'), false, 'the icon of the view over them is lit, not More');
  await click(document.querySelector('[data-pin-id="agents"]'));
  await run(() => app.arrangement.takeOut('usage'));
  assert.deepEqual([app.workbench.layout.left[0], rail()], [['sessions'], first]);

  // Held by its title over the rail: the mark is where the view goes, not where the pointer is.
  const agentsHere = [['sessions', 'here', ...UPPER.slice(2)], ['usage', 'settings'], undefined];
  const nowhere = [without[0], ['usage', 'settings'], undefined];
  for (const host of ['panel', 'left']) {
    const target = host === 'left' ? 'sessions' : null;
    await run(() => app.arrangement.place('agents', { host, target, placement: 'after' }));
    await fireAt(title('agents'), 'dragstart', 600);
    await fireAt(document.body, 'dragover', 5);
    assert.deepEqual(marked(), agentsHere, host);
    await fireAt(document.body, 'dragover', 300);
    assert.deepEqual(marked(), nowhere, 'off the rail');
    await fireAt(document.body, 'dragover', 5);
    await fireAt(title('agents'), 'dragend', 5);
    assert.deepEqual(marked(), nowhere, 'Escape');
    await fireAt(title('agents'), 'dragstart', 600);
    await fireAt(document.body, 'dragover', 5);
    await fireAt(document.body, 'drop', 5);
    assert.deepEqual([marked(), app.workbench.layout.panel], [[...first, undefined], undefined]);
  }
  await click(document.querySelector('[data-pin-id="agents"]'));
  await run(() => app.arrangement.place('agents', { host: 'panel', target: null, placement: 'after' }));
  // A side panel with no room: the left has the view, which is as much away from the rail.
  await run(() => app.workbench.showAtHome('agents'));
  await fireAt(title('agents'), 'dragstart', 600);
  await fireAt(document.body, 'dragover', 5);
  assert.deepEqual(marked(), [...nowhere.slice(0, 2), 'inside'], 'hidden, it goes back into More');
  await fireAt(document.body, 'drop', 5);
  assert.deepEqual([marked(), app.workbench.layout.panel], [nowhere, undefined]);
});

test('under a host that stores the pins alone only its items move, within the upper section', async (t) => {
  const { button, action, pin, rail, press, open } = await mountRail(t, { movesAll: false });
  await press(button('projects'), 'ArrowDown', { altKey: true });
  await press(button('usage'), 'ArrowUp', { altKey: true });
  await press(button('statistics'), 'Delete');
  assert.deepEqual(rail(), [UPPER, LOWER]);
  await press(button('projects'), 'ArrowUp', { altKey: true });
  assert.deepEqual(rail()[0], ['sessions', 'agents', 'schedules', 'projects', 'workflows']);
  await open();
  assert.ok(action('usage'));
  assert.deepEqual([pin('usage'), pin('statistics')], [null, null]);
  assert.ok(pin('projects'));
  const shortcuts = (id) => action(id).getAttribute('aria-keyshortcuts');
  assert.deepEqual(
    [shortcuts('search'), shortcuts('workflows'), shortcuts('agents')],
    ['Alt+ArrowUp', 'Alt+ArrowUp', 'Alt+ArrowUp Alt+ArrowDown']
  );
  action('search').focus();
  await press(action('search'), 'ArrowDown', { altKey: true });
  assert.equal(document.activeElement, action('search'), 'More stays open where the key moves nothing');
  await press(action('search'), 'ArrowUp', { altKey: true });
  assert.equal(rail()[0].at(-1), 'search');
  assert.equal(document.activeElement, button('search'));
});
