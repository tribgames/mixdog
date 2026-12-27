import assert from 'node:assert/strict';
import test from 'node:test';
import React, { act, useRef, useState } from 'react';
import { createRoot } from 'react-dom/client';
import { normalizeActivityRailLayout } from '../shared/activity-rail-layout.ts';
import { ActivityRailNavigation } from './activity-rail-navigation.tsx';
import { railItems } from './activity-rail-places.ts';
import { installTestDom } from './test-support/test-dom.mjs';
import { useActivityRailLayout } from './use-activity-rail-layout.ts';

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
