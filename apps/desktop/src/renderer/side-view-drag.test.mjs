// A side view held over the two columns it can stand in: a left sidebar 300px wide and a side panel at 1000px, both
// 800px high, their parts of equal height.
import assert from 'node:assert/strict';
import test from 'node:test';
import React, { act } from 'react';
import { ActivityRail } from './ActivityRail.tsx';
import { PaneDockToggles } from './pane-dock-toggles.tsx';
import { SessionRailCard } from './SessionRailCard.tsx';
import { useSideViewDrags } from './side-view-drag.ts';
import { attachSideView, DEFAULT_WORKBENCH_SIDE_VIEW_LAYOUT, detachSideView } from './side-view-groups.ts';
import { SideViewArrangementProvider, SideViewHeader, SideViewScope, SideViewTitle } from './side-view-title.tsx';
import { installTestDom } from './test-support/test-dom.mjs';
import { WorkbenchSidePanel } from './workbench-side-view-layout.tsx';

const h = React.createElement;
const Icon = () => h('svg');
const DESCRIPTORS = new Map(
  ['sessions', 'agents', 'projects', 'usage', 'terminal'].map((id) => [id, { id, label: id, icon: Icon }])
);
const separate = (...groups) => [
  ...groups,
  ...DEFAULT_WORKBENCH_SIDE_VIEW_LAYOUT.left.filter(([id]) => !groups.flat().includes(id)),
];
const titled = (id, leafId) =>
  h(SideViewScope, { id, leafId, active: true }, h(SideViewHeader, {}, h(SideViewTitle, {}, id)));

async function mount(t, { left = separate(), panel } = {}) {
  t.mock.timers.enable({ apis: ['setTimeout'] });
  const { root, document, window } = installTestDom(t, {
    rootId: 'root',
    expose: ['navigator', 'Element', 'HTMLElement', 'Node', 'CustomEvent', 'Event', 'KeyboardEvent'],
    globals: {
      ResizeObserver: class {
        observe() {}
        disconnect() {}
      },
    },
  });
  window.mixdogDesktop = {
    readActivityRailPins: async () => null,
    updateActivityRailPins: async (pins) => ({ pins, revision: 1 }),
    subscribeActivityRailPins: () => () => {},
    readSettings: async () => ({ usagePinned: false }),
    updateSetting: async () => ({}),
  };
  window.HTMLElement.prototype.getBoundingClientRect = function box() {
    const at = (left, top, width, height) => ({
      left,
      top,
      width,
      height,
      right: left + width,
      bottom: top + height,
    });
    const column = this.closest('.session-rail') ?? this.closest('.workbench-side-panel-body');
    if (!column || this.closest('[hidden]')) return at(0, 0, 0, 0);
    const x = column.matches('.session-rail') ? 1000 : 50;
    const parts = [...column.querySelectorAll(':scope > [data-side-part]:not([hidden])')];
    const index = parts.indexOf(this);
    if (index < 0) return at(x, 0, 300, 800);
    return at(x, (index * 800) / parts.length, 300, 800 / parts.length);
  };
  const app = { layout: { ...DEFAULT_WORKBENCH_SIDE_VIEW_LAYOUT, left, ...(panel && { panel }) }, focused: 0 };
  const change = (next) => {
    app.layout = next;
  };
  const moved = (id, { host, target, placement }) => attachSideView(app.layout, id, host, target, placement);
  function App() {
    const arrangement = {
      layout: app.layout,
      descriptors: DESCRIPTORS,
      canMoveTo: () => true,
      canPlace: (id, spot) => moved(id, spot) !== app.layout,
      place: (id, spot) => change(moved(id, spot)),
      takeOut: (id) => change(detachSideView(app.layout, id)),
    };
    useSideViewDrags(arrangement);
    return h(
      SideViewArrangementProvider,
      { value: arrangement },
      h(ActivityRail, {
        settingsOpen: false,
        onOpenSettings() {},
        usageApi: { readCapabilities: async (requests) => requests.map(() => ({ ok: true, value: null })) },
        navigationItems: ['sessions', 'agents', 'projects'].map((id) => DESCRIPTORS.get(id)),
        activeNavigationIds: [],
        onSelectNavigation() {},
      }),
      h(PaneDockToggles, {
        groups: [['terminal']],
        descriptors: DESCRIPTORS,
        activeRoot: null,
        sessionBound: true,
        onSelect() {},
        onClose() {},
      }),
      h(WorkbenchSidePanel, {
        side: 'left',
        open: true,
        groups: app.layout.left,
        activeRoot: app.layout.left[0][0],
        descriptors: DESCRIPTORS,
        onSelect() {},
        renderView: (id) => titled(id),
      }),
      h('textarea', { id: 'composer' }),
      h(SessionRailCard, {
        leafId: 'L',
        sessionId: 's1',
        width: 300,
        reserve: 308,
        onFocusPane: () => app.focused++,
        parts: (app.layout.panel ?? []).map((id) => ({ id, render: () => titled(id, 'L') })),
      })
    );
  }
  const render = () => act(async () => root.render(h(App)));
  await render();
  // The left panel mounts its other views, hidden, once it has idled this long.
  await act(async () => t.mock.timers.tick(400));
  assert.ok(document.querySelector('.workbench-side-panel-body > [data-side-part][hidden]'));

  let transfer;
  const fire = async (node, type, x = 0, y = 0) => {
    const event = new window.Event(type, { bubbles: true, cancelable: true });
    Object.assign(event, { dataTransfer: transfer, clientX: x, clientY: y });
    await act(async () => node.dispatchEvent(event));
    return event;
  };
  const page = document.getElementById('composer');
  return {
    app,
    document,
    window,
    /** Picks up the element, and answers what each point shows and takes. */
    async hold(selector) {
      const data = new Map();
      transfer = {
        dropEffect: 'none',
        effectAllowed: 'none',
        get types() {
          return [...data.keys()];
        },
        setData: (type, value) => data.set(type, value),
        getData: (type) => data.get(type) ?? '',
        setDragImage() {},
      };
      const source = document.querySelector(selector);
      await fire(source, 'dragstart', 5, 5);
      return {
        source,
        data,
        async over(x, y) {
          transfer.dropEffect = 'copy';
          const event = await fire(page, 'dragover', x, y);
          const mark = document.querySelector('.side-view-drop');
          return {
            claimed: event.defaultPrevented,
            effect: transfer.dropEffect,
            mark: mark && [mark.style.left, mark.style.top, mark.style.height, mark.dataset.dropEdge],
          };
        },
        async drop(x, y) {
          const event = await fire(page, 'drop', x, y);
          await render();
          return event;
        },
        letGo: () => fire(source, 'dragend'),
      };
    },
  };
}

const REFUSED = { claimed: true, effect: 'none', mark: null };
const terminalIcon = '.pane-dock-toggle[data-view="terminal"]';
const railIcon = (id) => `.activity-rail [data-side-view="${id}"]`;
const title = (id) => `[data-side-view-title="${id}"]`;

test('a header icon held over the session sections takes the half under them, whichever half it is over', async (t) => {
  const { app, document, hold } = await mount(t);
  const held = await hold(terminalIcon);
  assert.equal(document.querySelector('.drag-lift-item').dataset.view, 'terminal', 'the icon itself is held');
  assert.equal(held.data.has('text/plain'), false, 'no text field takes its name');
  for (const y of [100, 700])
    assert.deepEqual(await held.over(1100, y), {
      claimed: true,
      effect: 'move',
      mark: ['1000px', '400px', '400px', 'top'],
    });
  assert.deepEqual(await held.over(100, 700), REFUSED, 'the terminal belongs to a conversation');
  await held.drop(1100, 700);
  assert.deepEqual(app.layout.panel, ['terminal']);
  assert.equal(app.focused, 1, 'the pane it was let go on comes to the front');
  assert.equal(document.querySelector('.side-view-drop, .drag-lift, [data-lifted], [data-reordering]'), null);
  assert.equal((await held.over(1100, 700)).claimed, false, 'the drag is over');
});

test('a rail icon goes over or under the part it is held on, and nowhere on a full side', async (t) => {
  const { app, hold } = await mount(t, { left: separate(['sessions', 'usage']) });
  let held = await hold(railIcon('agents'));
  assert.deepEqual((await held.over(100, 100)).mark, ['50px', '0px', '200px', 'bottom']);
  assert.deepEqual((await held.over(100, 300)).mark, ['50px', '200px', '200px', 'top']);
  assert.deepEqual((await held.over(100, 500)).mark, ['50px', '400px', '200px', 'bottom']);
  assert.deepEqual((await held.over(100, 700)).mark, ['50px', '600px', '200px', 'top']);
  await held.drop(100, 300);
  assert.deepEqual(app.layout.left[0], ['sessions', 'agents', 'usage']);

  held = await hold(railIcon('projects'));
  assert.deepEqual(await held.over(100, 300), REFUSED);
  await held.letGo();
  held = await hold(railIcon('sessions'));
  assert.deepEqual(await held.over(100, 100), REFUSED, 'where it stands');
  assert.deepEqual((await held.over(100, 780)).mark?.at(-1), 'top');
  const outside = await held.over(600, 400);
  assert.deepEqual([outside.claimed, outside.mark], [false, null], 'an icon let go on the page does nothing');
  await held.drop(600, 400);
  assert.deepEqual(app.layout.left[0], ['sessions', 'agents', 'usage']);
});

test('a title holds its whole view, moves it, and takes it out where it is let go outside', async (t) => {
  const { app, document, hold } = await mount(t, { left: separate(['sessions', 'usage']), panel: ['terminal'] });
  let held = await hold(title('usage'));
  const card = document.querySelector('.drag-lift-item');
  assert.equal(card.dataset.sidePart, 'usage');
  assert.equal(document.querySelector('.workbench-side-panel [data-side-part="usage"]').dataset.reordering, 'true');
  assert.deepEqual(await held.over(100, 700), REFUSED);
  assert.deepEqual(await held.over(600, 400), { claimed: true, effect: 'move', mark: null });
  await held.letGo();
  assert.deepEqual(app.layout.left[0], ['sessions', 'usage'], 'given up, it stays');

  held = await hold(title('usage'));
  await held.drop(1100, 500);
  assert.deepEqual([app.layout.left[0], app.layout.panel], [['sessions'], ['usage', 'terminal']]);
  held = await hold(title('usage'));
  await held.drop(600, 400);
  assert.deepEqual(app.layout.panel, ['terminal']);

  held = await hold(title('sessions'));
  assert.equal((await held.over(600, 400)).claimed, false, 'a view in its own place is not taken out');
  await held.drop(1100, 700);
  assert.deepEqual(app.layout.panel, ['terminal', 'sessions']);
  assert.deepEqual(app.layout.left[0], ['agents']);
});

test('the Usage button opens its popup on a click, not on the press, and is held as an icon of its own', async (t) => {
  const { app, document, window, hold } = await mount(t);
  const button = document.querySelector('.sidebar-usage-toggle');
  const popup = () => document.querySelector('.rail-usage-popup');
  const send = (type) => act(async () => button.dispatchEvent(new window.MouseEvent(type, { bubbles: true })));
  await send('pointerdown');
  await send('mousedown');
  assert.equal(popup(), null);
  await send('click');
  assert.ok(popup());

  const held = await hold('.sidebar-usage-toggle');
  assert.equal(popup(), null, 'the popup is out of the way of the sidebar');
  assert.equal(button.dataset.reordering, 'true');
  assert.ok(document.querySelector('.drag-lift-item').matches('.rail-usage-held'));
  await held.drop(100, 700);
  assert.deepEqual(app.layout.left[0], ['sessions', 'usage']);
});
