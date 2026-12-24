import assert from 'node:assert/strict';
import test from 'node:test';
import React, { act } from 'react';
import { createRoot } from 'react-dom/client';
import { drawnMenuRow } from './test-support/menu-rows.mjs';
import { installTestDom } from './test-support/test-dom.mjs';
import { useDockVisibilityMenu } from './dock-icon-visibility.tsx';
import { WorkbenchSideIconBar } from './workbench-side-view-layout.tsx';
import { PaneDockToggles } from './pane-dock-toggles.tsx';

test('dock check menus hide and restore icons, share panes, and survive remounts without changing selections', async () => {
  const { restore } = installTestDom(null, {
    html: "<!doctype html><div id='root'></div>",
    jsdom: { url: 'http://localhost/' },
    expose: ['navigator', 'Element', 'HTMLElement', 'Node'],
  });
  let root = createRoot(document.getElementById('root'));
  const actions = [];
  const Icon = () => React.createElement('span');
  const entries = [
    { id: 'projects', label: 'Projects' },
    { id: 'search', label: 'Search' },
  ];
  const descriptors = new Map(
    [...entries, { id: 'terminal', label: 'Terminal' }, { id: 'browser', label: 'Browser' }].map((entry) => [
      entry.id,
      { ...entry, icon: Icon },
    ])
  );
  const groups = [['projects'], ['search']];
  function LeftRail() {
    const { menuProps, menu } = useDockVisibilityMenu(entries, 'Activity Bar');
    return React.createElement(
      'aside',
      { ...menuProps, id: 'rail' },
      React.createElement(WorkbenchSideIconBar, {
        side: 'left',
        groups,
        descriptors,
        activeRoot: 'projects',
        orientation: 'vertical',
        onSelect: (id) => actions.push(id),
        onMoveGroup() {},
        onMoveView() {},
      }),
      menu
    );
  }
  function App() {
    return React.createElement(
      React.Fragment,
      null,
      React.createElement(LeftRail),
      ...[0, 1].map((key) =>
        React.createElement(PaneDockToggles, {
          key,
          groups: [['terminal'], ['browser']],
          descriptors,
          activeRoot: 'terminal',
          sessionBound: true,
          onSelect: (id) => actions.push(id),
          onClose: () => actions.push('close'),
        })
      )
    );
  }
  const open = async (element, keyboard = false) => {
    await act(async () =>
      element.dispatchEvent(
        keyboard
          ? new window.KeyboardEvent('keydown', { key: 'F10', shiftKey: true, bubbles: true, cancelable: true })
          : new window.MouseEvent('contextmenu', {
              button: 2,
              clientX: 100,
              clientY: 100,
              bubbles: true,
              cancelable: true,
            })
      )
    );
  };
  const item = (id) => document.querySelector(`[role="menuitemcheckbox"][data-action-id="${id}"]`);
  const click = async (element) => {
    assert.ok(element);
    await act(async () => element.click());
  };
  const rail = () => document.getElementById('rail');
  const dock = () => document.querySelector('.pane-dock-toggles');
  try {
    // Corrupt preferences must not hide any shipped icons.
    window.localStorage.setItem('mixdog.desktop.hidden-dock-icons.v1', '{broken');
    await act(async () => root.render(React.createElement(App)));
    assert.equal(rail().querySelectorAll('button').length, 2);
    await open(rail().querySelector('button'));
    assert.equal(item('projects').getAttribute('aria-checked'), 'true');
    assert.equal(document.activeElement, item('projects'));
    await act(async () =>
      item('projects').dispatchEvent(new window.KeyboardEvent('keydown', { key: 'ArrowDown', bubbles: true }))
    );
    assert.equal(document.activeElement, item('search'));
    await click(item('projects'));
    assert.equal(rail().querySelectorAll('button').length, 1);
    assert.equal(document.querySelector('[role="menu"]'), null);
    await open(rail(), true);
    assert.equal(item('projects').getAttribute('aria-checked'), 'false');
    await click(item('search'));
    assert.equal(rail().querySelectorAll('button').length, 0);
    // The container remains a recovery target even with every icon hidden.
    await open(rail());
    await click(item('projects'));
    assert.equal(rail().querySelector('button').getAttribute('aria-current'), 'page');
    assert.deepEqual(groups, [['projects'], ['search']]);

    await open(dock());
    await click(item('terminal'));
    assert.equal(document.querySelectorAll('.pane-dock-toggle[aria-pressed="true"]').length, 0);
    assert.equal(document.querySelectorAll('.pane-dock-toggle').length, 2);
    await open(dock());
    await click(item('browser'));
    assert.equal(document.querySelectorAll('.pane-dock-toggle').length, 0);
    assert.equal(document.querySelectorAll('.pane-dock-toggles').length, 2);
    assert.deepEqual(actions, []);

    await act(async () => root.unmount());
    root = createRoot(document.getElementById('root'));
    await act(async () => root.render(React.createElement(App)));
    assert.equal(rail().querySelectorAll('button').length, 1);
    assert.equal(document.querySelectorAll('.pane-dock-toggle').length, 0);
    await open(dock(), true);
    assert.equal(item('terminal').getAttribute('aria-checked'), 'false');
    await click(item('terminal'));
    assert.equal(document.querySelectorAll('.pane-dock-toggle[aria-pressed="true"]').length, 2);
    await open(dock());
    await act(async () =>
      document.dispatchEvent(new window.KeyboardEvent('keydown', { key: 'Escape', bubbles: true }))
    );
    assert.equal(document.querySelector('[role="menu"]'), null);
    await open(dock());
    await act(async () => document.body.dispatchEvent(new window.Event('pointerdown', { bubbles: true })));
    assert.equal(document.querySelector('[role="menu"]'), null);
    // Cross-window preference changes also update every mounted consumer.
    window.localStorage.removeItem('mixdog.desktop.hidden-dock-icons.v1');
    await act(async () =>
      window.dispatchEvent(new window.StorageEvent('storage', { key: 'mixdog.desktop.hidden-dock-icons.v1' }))
    );
    assert.equal(rail().querySelectorAll('button').length, 2);
    assert.equal(document.querySelectorAll('.pane-dock-toggle').length, 4);
  } finally {
    await act(async () => root.unmount());
    restore();
  }
});

test('the pane strip’s menu ends with the session panel’s sections, by pointer and by keyboard, only where a panel exists', async () => {
  const { restore } = installTestDom(null, {
    html: "<!doctype html><div id='root'></div>",
    jsdom: { url: 'http://localhost/' },
    expose: ['navigator', 'Element', 'HTMLElement', 'Node'],
  });
  const HIDDEN = 'mixdog.desktop.session-rail-hidden.v1';
  const root = createRoot(document.getElementById('root'));
  const Icon = () => React.createElement('span');
  const descriptors = new Map(
    ['routines', 'room'].map((id) => [id, { id, label: id === 'room' ? 'Room' : 'Routines', icon: Icon }])
  );
  const strip = (props) =>
    act(async () =>
      root.render(
        React.createElement(PaneDockToggles, {
          groups: [['routines'], ['room']],
          descriptors,
          activeRoot: null,
          sessionBound: true,
          onSelect() {},
          onClose() {},
          ...props,
        })
      )
    );
  const rightClick = (element) =>
    act(async () =>
      element.dispatchEvent(
        new window.MouseEvent('contextmenu', { button: 2, clientX: 50, clientY: 50, bubbles: true, cancelable: true })
      )
    );
  const key = (element, init) =>
    act(async () =>
      element.dispatchEvent(new window.KeyboardEvent('keydown', { bubbles: true, cancelable: true, ...init }))
    );
  const menus = () => [...document.querySelectorAll('[role="menu"]')];
  const rows = (menu) => [...menu.querySelectorAll('[data-action-id]')].map(drawnMenuRow);
  const panelRow = () => document.querySelector('[data-action-id="session-panel"]');
  const toggle = () => document.querySelector('[data-view="session-panel"]');
  try {
    // A strip of other icons (a bot chat or a room) keeps its own list above the panel's row.
    await strip({ sessionPanel: true });
    await rightClick(toggle());
    assert.deepEqual(rows(menus()[0]), [
      ['Routines', 'check'],
      ['Room', 'check'],
      ['Session panel', 'arrow'],
    ]);
    assert.ok(panelRow().classList.contains('menu-separator'), 'a divider parts the panel from the icons');
    await act(async () => panelRow().click());
    await strip({ sessionPanel: true });
    assert.equal(menus().length, 2, 'a strip drawn again keeps the open submenu');
    assert.deepEqual(
      rows(menus()[1]),
      ['Info', 'Context', 'Goal', 'To-do', 'Agents', 'Shell', 'Outputs', 'Changes', 'Git'].map((name) => [
        name,
        'check',
      ])
    );
    await act(async () => menus()[1].querySelector('[data-action-id="goal"]').click());
    assert.deepEqual(menus(), [], 'a choice closes the menu');
    assert.equal(window.localStorage.getItem(HIDDEN), '["goal"]');

    // Shift+F10 on the panel toggle, then ArrowRight on the panel's row into its sections.
    toggle().focus();
    await key(toggle(), { key: 'F10', shiftKey: true });
    assert.equal(document.activeElement.dataset.actionId, 'routines');
    await act(async () => panelRow().focus());
    await key(panelRow(), { key: 'ArrowRight' });
    assert.equal(document.activeElement.dataset.actionId, 'info');
    const goal = menus()[1].querySelector('[data-action-id="goal"]');
    assert.equal(goal.getAttribute('aria-checked'), 'false');
    await act(async () => goal.click());
    assert.equal(window.localStorage.getItem(HIDDEN), '[]');
    assert.equal(document.activeElement, toggle(), 'focus returns to the toggle');

    // No icons of its own: the panel's row alone, with nothing to part it from.
    await strip({ groups: [], sessionPanel: true });
    await rightClick(toggle());
    assert.deepEqual(rows(menus()[0]), [['Session panel', 'arrow']]);
    assert.equal(panelRow().classList.contains('menu-separator'), false);
    await key(document.activeElement, { key: 'Escape' });

    // A pane without a session panel: its icons alone.
    await strip({ sessionPanel: false });
    await rightClick(document.querySelector('.pane-dock-toggles'));
    assert.deepEqual(rows(menus()[0]), [
      ['Routines', 'check'],
      ['Room', 'check'],
    ]);
  } finally {
    await act(async () => root.unmount());
    window.localStorage.clear();
    restore();
  }
});
