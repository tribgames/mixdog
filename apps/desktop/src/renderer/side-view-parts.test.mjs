import assert from 'node:assert/strict';
import test from 'node:test';
import React, { act } from 'react';
import { installFocusModality } from './focus-modality.ts';
import { SessionRailCard } from './SessionRailCard.tsx';
import { SidePanelViewPlace, SidePanelViews, useShownSidePanelViews } from './side-panel-views.tsx';
import { DEFAULT_WORKBENCH_SIDE_VIEW_LAYOUT } from './side-view-groups.ts';
import { leadToSideView } from './side-view-lead.ts';
import { SideViewArrangementProvider, SideViewHeader, SideViewScope, SideViewTitle } from './side-view-title.tsx';
import { installTestDom } from './test-support/test-dom.mjs';

const h = React.createElement;
const Icon = () => h('svg', { 'data-icon': '' });
const DESCRIPTORS = new Map(
  ['sessions', 'usage', 'search', 'terminal'].map((id) => [id, { id, label: id, icon: Icon }])
);

function mount(t) {
  const { root, document } = installTestDom(t, {
    rootId: 'root',
    expose: ['navigator', 'Element', 'HTMLElement', 'Node', 'CustomEvent', 'Event', 'KeyboardEvent'],
  });
  Object.defineProperty(window.HTMLElement.prototype, 'offsetHeight', { configurable: true, get: () => 300 });
  return { document, render: (element) => act(async () => root.render(element)) };
}

function arrangement(layout, calls = [], allowed = { left: true, panel: true }) {
  return {
    layout: { ...DEFAULT_WORKBENCH_SIDE_VIEW_LAYOUT, ...layout },
    descriptors: DESCRIPTORS,
    canMoveTo: (_id, host) => allowed[host],
    moveTo: (...args) => calls.push(['moveTo', ...args]),
    takeOut: (id) => calls.push(['takeOut', id]),
    reset: () => calls.push(['reset']),
  };
}

const titled = (value, id = 'usage') =>
  h(
    SideViewArrangementProvider,
    { value },
    h(
      SideViewScope,
      { id, active: true },
      h('section', { className: 'workbench-side-section' }, h(SideViewHeader, {}, h(SideViewTitle, {}, id)))
    )
  );
const menuItems = (document) =>
  [...document.querySelectorAll('[role="menu"] [role="menuitem"]')].map((item) => item.textContent);

test('an attached view has its icon, a take-out button and a menu that the keyboard opens too', async (t) => {
  const { document, render } = mount(t);
  const calls = [];
  await render(titled(arrangement({ panel: ['usage'] }, calls)));
  const row = document.querySelector('[data-side-view-title="usage"]');
  assert.ok(row.querySelector('[data-icon]'));
  await act(async () => row.querySelector('.side-view-take-out').click());
  assert.deepEqual(calls, [['takeOut', 'usage']]);

  const title = row.querySelector('[role="button"]');
  assert.equal(title.tabIndex, 0);
  await act(async () => title.dispatchEvent(new window.KeyboardEvent('keydown', { key: 'Enter', bubbles: true })));
  assert.deepEqual(menuItems(document), ['Take out', 'Move to the left', 'Back to the first arrangement']);
  await act(async () => document.querySelectorAll('[role="menu"] [role="menuitem"]')[1].click());
  assert.deepEqual(calls.at(-1), ['moveTo', 'usage', 'left']);
});

test('a menu opened by the pointer takes no focus to the title, so that none is handed back to it', async (t) => {
  const { document, render } = mount(t);
  await render(titled(arrangement({ panel: ['usage'] })));
  const title = document.querySelector('[data-side-view-title] [role="button"]');
  const press = (init) => {
    const event = new window.MouseEvent('mousedown', { bubbles: true, cancelable: true, ...init });
    title.dispatchEvent(event);
    return event.defaultPrevented;
  };
  assert.deepEqual([press({ button: 2 }), press({ button: 0, ctrlKey: true })], [true, true]);
  assert.equal(press({ button: 0 }), false, 'a press can still become a drag');
});

test('a text field open in the title is a text field: its text is not dragged as the view, its menu is its own', async (t) => {
  const { document, render } = mount(t);
  const row = (editing) =>
    h(
      SideViewArrangementProvider,
      { value: arrangement({ panel: ['usage'] }) },
      h(
        SideViewScope,
        { id: 'usage', active: true },
        h(SideViewHeader, { editing }, h(SideViewTitle, {}, 'usage'), editing && h('input'))
      )
    );
  await render(row(true));
  const header = document.querySelector('[data-side-view-title]');
  assert.equal(header.draggable, false);
  const field = document.querySelector('input');
  for (const event of [
    new window.MouseEvent('mousedown', { bubbles: true, cancelable: true, button: 2 }),
    new window.KeyboardEvent('keydown', { bubbles: true, cancelable: true, key: 'F10', shiftKey: true }),
    new window.MouseEvent('contextmenu', { bubbles: true, cancelable: true }),
  ]) {
    await act(async () => field.dispatchEvent(event));
    assert.equal(event.defaultPrevented, false, event.type);
  }
  assert.deepEqual(menuItems(document), []);
  await render(row(false));
  assert.equal(header.draggable, true);
});

test('a view alone in its place has neither icon nor take-out button, and is offered the other side only where it fits', async (t) => {
  const { document, render } = mount(t);
  const openMenu = () =>
    act(async () =>
      document
        .querySelector('[data-side-view-title]')
        .dispatchEvent(new window.MouseEvent('contextmenu', { bubbles: true, cancelable: true }))
    );
  await render(titled(arrangement({}), 'sessions'));
  assert.equal(document.querySelector('.side-view-take-out'), null);
  assert.equal(document.querySelector('[data-icon]'), null);
  await openMenu();
  assert.deepEqual(menuItems(document), ['Move to the right', 'Back to the first arrangement']);
  await render(titled(arrangement({}, [], { left: false, panel: false }), 'sessions'));
  assert.deepEqual(menuItems(document), ['Back to the first arrangement']);
});

test('without an arrangement (the phone, the usage popup) a title is a plain one', async (t) => {
  const { document, render } = mount(t);
  await render(titled(null));
  assert.equal(document.querySelector('[data-side-view-title]'), null);
  assert.equal(document.querySelector('header').textContent, 'usage');
  assert.equal(document.querySelector('header [role="button"]'), null);
});

test('a lead asked for before its view is drawn takes the focus to the title once it is, for the keyboard alone', async (t) => {
  const { document, render } = mount(t);
  const uninstall = installFocusModality();
  const led = async (press) => {
    await render(null);
    document.dispatchEvent(press);
    leadToSideView('usage');
    await render(titled(arrangement({ panel: ['usage'] })));
    return document.activeElement === document.querySelector('[data-side-view-title] [role="button"]');
  };
  assert.equal(await led(new window.Event('pointerdown')), false);
  assert.equal(await led(new window.KeyboardEvent('keydown', { key: 'Enter' })), true);
  uninstall();
});

const card = (props) =>
  h('div', {}, h(SessionRailCard, { leafId: 'L', sessionId: 's1', width: 320, reserve: 328, ...props }));
const part = (id, renders = []) => ({
  id,
  render: (active) => {
    renders.push([id, active]);
    return h('p', {}, id);
  },
});
const columnOf = (document) =>
  [...document.querySelectorAll('.session-rail > [data-side-part], .session-rail > .side-view-sash')].map(
    (element) => element.dataset.sidePart ?? '|'
  );

test('attached views stand under the session sections, a line between each two, and stay where there are none', async (t) => {
  const { document, render } = mount(t);
  const parts = [part('usage'), part('terminal')];
  await render(card({ parts }));
  assert.deepEqual(columnOf(document), ['session', '|', 'usage', '|', 'terminal']);
  await render(card({ parts, sessionId: '' }));
  assert.deepEqual(columnOf(document), ['usage', '|', 'terminal']);
  assert.equal(document.querySelector('.session-rail-body').hidden, true);
  assert.equal(document.querySelector('.session-rail').dataset.sections, 'none');
});

test('with nothing attached the panel is its sections alone', async (t) => {
  const { document, render } = mount(t);
  await render(card({}));
  assert.deepEqual(columnOf(document), ['session']);
  assert.equal(document.querySelector('.session-rail-body').style.flexBasis, '');
});

test('the line between two parts moves by the arrow keys, and the heights are kept for that group', async (t) => {
  const { document, render } = mount(t);
  await render(card({ parts: [part('usage')] }));
  const sash = document.querySelector('.side-view-sash');
  assert.equal(sash.getAttribute('aria-valuenow'), '50');
  await act(async () =>
    sash.dispatchEvent(new window.KeyboardEvent('keydown', { key: 'ArrowUp', bubbles: true, cancelable: true }))
  );
  const stored = JSON.parse(window.localStorage.getItem('mixdog.desktop.side-view-split.panel.session+usage.v1'));
  assert.ok(stored[0] < 50 && stored[1] > 50, JSON.stringify(stored));
  assert.equal(document.querySelector('[data-side-part="usage"]').style.flexBasis, `${stored[1]}%`);
  await render(card({ parts: [part('terminal')] }));
  assert.equal(document.querySelector('.side-view-sash').getAttribute('aria-valuenow'), '50');
});

test('a view attached in a panel that is not on screen is not mounted', async (t) => {
  const { render } = mount(t);
  const renders = [];
  await render(card({ parts: [part('usage', renders)], covered: true }));
  assert.deepEqual(renders, []);
  await render(card({ parts: [part('usage', renders)] }));
  assert.deepEqual(renders.at(-1), ['usage', true]);
  await render(card({ parts: [part('usage', renders)], covered: true }));
  assert.deepEqual(renders.at(-1), ['usage', false]);
});

test('a window-wide view is one: it goes with the pane in front, keeps its state, and waits unmounted until shown', async (t) => {
  const { document, render } = mount(t);
  const mounts = [];
  function View({ active }) {
    React.useEffect(() => {
      mounts.push('mount');
      return () => mounts.push('unmount');
    }, []);
    return h('input', { defaultValue: '', 'data-active': active });
  }
  const Shown = () => h('output', {}, useShownSidePanelViews().join());
  const shown = () => document.querySelector('output').textContent;
  const app = (leafId, active) =>
    h(
      React.Fragment,
      {},
      h(Shown),
      h(SidePanelViews, { ids: ['search'], render: (_id, shown) => h(View, { active: shown }) }),
      ['a', 'b'].map((id) =>
        h('div', { key: id, id }, leafId === id && h(SidePanelViewPlace, { id: 'search', active }))
      )
    );
  await render(app('a', false));
  assert.deepEqual([mounts, shown()], [[], '']);
  await render(app('a', true));
  assert.equal(shown(), 'search');
  const input = document.querySelector('#a input');
  input.value = 'kept';
  await render(app('b', true));
  assert.equal(document.querySelector('#b input'), input);
  assert.equal(input.value, 'kept');
  await render(app('', true));
  assert.equal(document.querySelector('.side-panel-view-parking input'), input);
  assert.equal(input.dataset.active, 'false', 'put away it is told it no longer shows');
  assert.equal(shown(), '');
  assert.deepEqual(mounts, ['mount']);
});
