// The user arranges the model providers by dragging a provider's name line; the
// usage list and the Providers page show one order, kept in the host's shared list.
import assert from 'node:assert/strict';
import test from 'node:test';
import React, { act } from 'react';
import { resetBotOrder } from './bot-order-store.ts';
import { SidebarUsage } from './SidebarUsage.tsx';
import { ProvidersPanel } from './settings/provider-panel.tsx';
import { manualFrames } from './test-support/manual-frames.mjs';
import { installTestDom } from './test-support/test-dom.mjs';
import { waitFor } from './test-support/wait-for.mjs';
import { installTouchGestures } from './touch-gestures.ts';
import { PROVIDER_ACCOUNTS_CHANGED } from './usage-account-pools.ts';
import { publishUsageDashboard } from './usage-dashboard-store.ts';
import { usagePinEntries, usagePinEntriesWithRoster } from './usage-pin-entries.ts';

const ROW = 40;
const GAP = 16;
const STEP = ROW + GAP;

// The core's setup order, which is not the usage list's own.
const OAUTH = [
  'openai-oauth',
  'anthropic-oauth',
  'grok-oauth',
  'opencode-go-oauth',
  'mimo-oauth',
  'cursor-oauth',
  'devin-oauth',
];
const SETUP = {
  oauth: OAUTH.map((id) => ({ id, name: id })),
  api: [
    { id: 'openrouter', name: 'OpenRouter' },
    { id: 'gemini', name: 'Gemini API' },
    { id: 'xai', name: 'xAI API' },
    { id: 'mine', name: 'Mine', custom: true },
    { id: 'yours', name: 'Yours', custom: true },
  ],
};

const dashboardOf = (connected) => ({
  rows: OAUTH.map((id) => ({
    id,
    group: 'oauth',
    authenticated: connected.includes(id),
    windows: connected.includes(id) ? [{ label: '7D', usedPct: 10 }] : [],
  })),
});

/** The usage list and the Providers page over one host, whose stored list is `order`. */
async function mount(t, { order = [], connected }) {
  resetBotOrder();
  const frames = manualFrames();
  const { root, window, document } = installTestDom(t, {
    expose: ['HTMLElement', 'Node', 'Element', 'localStorage'],
    rootId: 'root',
    globals: frames.globals,
  });
  t.after(() => resetBotOrder());
  const host = { order, connected, opened: 0 };
  window.mixdogDesktop = {
    invokeCapability: async ({ capability, args }) => {
      if (capability === 'setBotOrder') host.order = args[0];
      return { value: { order: host.order } };
    },
  };
  const api = {
    invokeCapability: async ({ capability, args }) => {
      if (capability !== 'getProviderAccounts') return { value: { rows: [] } };
      const [id] = args;
      const accounts = host.connected.includes(id) ? [{ id: `${id}-1`, label: 'Account 1', authenticated: true }] : [];
      return { value: { selectedId: accounts[0]?.id ?? null, accounts } };
    },
  };
  const rect = (top, height) => ({ top, height, bottom: top + height, left: 0, right: 300, width: 300, x: 0, y: top });
  const blocksIn = (list) => [...list.children].filter((child) => child.matches('[data-provider-block]'));
  window.Element.prototype.getBoundingClientRect = function box() {
    if (!this.matches('[data-provider-block]')) return rect(0, 0);
    return rect(blocksIn(this.parentElement).indexOf(this) * STEP, ROW);
  };
  window.HTMLElement.prototype.setPointerCapture = () => {};
  window.HTMLElement.prototype.releasePointerCapture = () => {};
  const connect = async (next) => {
    host.connected = next;
    await act(async () => {
      publishUsageDashboard(dashboardOf(next));
      window.dispatchEvent(new window.Event(PROVIDER_ACCOUNTS_CHANGED));
    });
  };
  publishUsageDashboard(dashboardOf(connected));
  await act(async () =>
    root.render(
      React.createElement(
        React.Fragment,
        null,
        React.createElement(SidebarUsage, { api, onOpenStats: () => (host.opened += 1) }),
        React.createElement(ProvidersPanel, {
          api,
          data: { providerSetup: SETUP, __loadedSections: ['providerSetup'] },
          pending: '',
          run: async () => undefined,
          confirm() {},
        })
      )
    )
  );
  await connect(connected);

  const ids = (selector, attribute) =>
    [...document.querySelectorAll(selector)].map((node) => node.getAttribute(attribute));
  const names = (selector) => [...document.querySelectorAll(selector)].map((node) => node.textContent);
  const pointer = (type, clientY, { pointerType = 'mouse', clientX = 20 } = {}) => {
    const buttons = type === 'pointerup' ? 0 : 1;
    const init = { bubbles: true, cancelable: true, clientX, clientY, button: 0, buttons };
    const event = new window.MouseEvent(type, init);
    for (const [key, value] of Object.entries({ pointerId: 1, pointerType, isPrimary: true }))
      Object.defineProperty(event, key, { value });
    return event;
  };
  /** An event and the frame after it, on which a drag looks where it would land. */
  const fire = async (node, event) => {
    await act(async () => void node.dispatchEvent(event));
    await act(async () => void frames.run());
  };
  return {
    host,
    connect,
    pointer,
    fire,
    window,
    document,
    usage: () => ids('.sidebar-usage-row', 'data-usage-provider'),
    page: () => ids('[data-account-provider]', 'data-account-provider'),
    unconnected: () => names('.provider-accounts-empty-row > b'),
    api: () => names('.settings-api-key-providers .settings-resource-title > b'),
    custom: () => names('.settings-custom-providers .settings-resource-title > b'),
    usageName: (key) => document.querySelector(`[data-usage-provider="${key}"] .sidebar-usage-line > b`),
    pageName: (id) => document.querySelector(`[data-account-provider="${id}"] .provider-accounts-heading > b`),
    named: (selector, name) => [...document.querySelectorAll(selector)].find((node) => node.textContent === name),
    click: (node) => fire(node, new window.MouseEvent('click', { bubbles: true, cancelable: true, detail: 1 })),
    /** Presses `node`, in the block at `from`, and releases it over the block at `to`. */
    drag: async (node, from, to) => {
      const at = (index) => index * STEP + 10;
      await fire(node, pointer('pointerdown', at(from)));
      await fire(node, pointer('pointermove', at(to)));
      await fire(node, pointer('pointerup', at(to)));
    },
  };
}

test('with no order stored the usage list and the Providers page agree', async (t) => {
  const view = await mount(t, { connected: ['cursor-oauth', 'opencode-go-oauth', 'openai-oauth'] });
  assert.deepEqual(view.usage(), ['codex', 'cursor', 'opencode-go-oauth']);
  assert.deepEqual(view.page(), ['openai-oauth', 'cursor-oauth', 'opencode-go-oauth']);
});

test('one stored order arranges every list: a new provider is last, an unknown one stays stored, a reconnected one returns', async (t) => {
  const others = ['researcher', 'sidebar-project:C:/work', 'hidden:rooms'];
  const view = await mount(t, {
    order: [
      ...others,
      'provider:grok-oauth',
      'provider:gone-oauth',
      'provider:anthropic-oauth',
      'provider:openai-oauth',
    ],
    connected: ['openai-oauth', 'anthropic-oauth', 'grok-oauth'],
  });
  assert.deepEqual(view.usage(), ['grok', 'claude', 'codex']);
  assert.deepEqual(view.page(), ['grok-oauth', 'anthropic-oauth', 'openai-oauth']);
  const rail = usagePinEntries(dashboardOf(view.host.connected));
  assert.deepEqual(
    usagePinEntriesWithRoster(rail, [], 'long', view.host.order).map((entry) => entry.key),
    ['grok', 'claude', 'codex'],
    'the pinned rail'
  );

  await view.connect(['openai-oauth', 'cursor-oauth', 'grok-oauth']);
  assert.deepEqual(view.usage(), ['grok', 'codex', 'cursor']);
  assert.deepEqual(view.page(), ['grok-oauth', 'openai-oauth', 'cursor-oauth']);

  // Arranged while Claude is away.
  await view.drag(view.pageName('cursor-oauth'), 2, 0);
  assert.deepEqual(view.page(), ['cursor-oauth', 'grok-oauth', 'openai-oauth']);
  assert.deepEqual(view.usage(), ['cursor', 'grok', 'codex']);
  assert.deepEqual(view.host.order.slice(0, 3), others, 'bots, projects and hidden groups keep their entries');
  assert.ok(view.host.order.includes('provider:gone-oauth'));

  await view.connect(['openai-oauth', 'cursor-oauth', 'grok-oauth', 'anthropic-oauth']);
  assert.deepEqual(view.usage(), ['cursor', 'claude', 'grok', 'codex'], 'Claude is back in its own place');
  assert.deepEqual(view.page(), ['cursor-oauth', 'anthropic-oauth', 'grok-oauth', 'openai-oauth']);
});

test('dragging a name line past the threshold reorders; a click, a control on the line and Escape do not', async (t) => {
  const view = await mount(t, { connected: ['openai-oauth', 'anthropic-oauth', 'grok-oauth'] });
  const codex = view.usageName('codex');
  const marks = () => [
    [...view.document.querySelectorAll('[data-reordering]')].map((block) => block.dataset.usageProvider),
    [...view.document.querySelectorAll('[data-drop-position]')].map(
      (block) => `${block.dataset.dropPosition} ${block.dataset.usageProvider}`
    ),
    [...view.document.querySelectorAll('.drag-lift-item')].map((card) => card.dataset.usageProvider),
  ];

  await view.fire(codex, view.pointer('pointerdown', 10));
  await view.fire(codex, view.pointer('pointermove', 13));
  await view.fire(codex, view.pointer('pointerup', 13));
  await view.click(codex);
  assert.equal(view.host.opened, 1, 'the name still opens its usage');

  const picker = view.document.querySelector('[data-usage-provider="codex"] .provider-account-picker-trigger');
  await view.drag(picker, 0, 2);
  await view.click(picker);
  assert.equal(picker.getAttribute('aria-expanded'), 'true', 'the account menu still opens');

  await view.fire(codex, view.pointer('pointerdown', 10));
  await view.fire(codex, view.pointer('pointermove', 10 + STEP * 2));
  assert.deepEqual(marks(), [['codex'], ['after grok'], ['codex']], 'the whole block is held, one line');
  await view.fire(codex, view.pointer('pointermove', 10 + STEP * 2, { clientX: 320 }));
  assert.deepEqual(marks(), [['codex'], [], ['codex']], 'beside the list a release changes nothing');
  await view.fire(codex, view.pointer('pointermove', 10 + STEP * 2));
  await view.fire(view.document.body, new view.window.KeyboardEvent('keydown', { key: 'Escape', bubbles: true }));
  assert.deepEqual(marks(), [[], [], []]);
  await view.fire(codex, view.pointer('pointerup', 10));
  await view.click(codex);
  assert.deepEqual(view.usage(), ['codex', 'claude', 'grok']);
  assert.deepEqual(view.host.order, [], 'nothing was stored so far');
  assert.equal(view.host.opened, 1, 'the release of a cancelled drag opens nothing');

  await view.drag(codex, 0, 2);
  assert.deepEqual(view.usage(), ['claude', 'grok', 'codex']);
  assert.deepEqual(view.page(), ['anthropic-oauth', 'grok-oauth', 'openai-oauth']);
  assert.deepEqual(view.host.order, ['provider:anthropic-oauth', 'provider:grok-oauth', 'provider:openai-oauth']);
  assert.equal(view.host.opened, 1);
});

for (const pointerType of ['touch', 'pen']) {
  test(`a ${pointerType} lifts a name line by holding it still; a swipe over it stays a scroll`, async (t) => {
    const view = await mount(t, { connected: ['openai-oauth', 'anthropic-oauth', 'grok-oauth'] });
    t.after(installTouchGestures(view.window, 20));
    const codex = view.usageName('codex');
    const line = codex.parentElement;
    const press = (type, y) => view.fire(codex, view.pointer(type, y, { pointerType }));

    await press('pointerdown', 10);
    await press('pointermove', 30);
    const late = new view.window.MouseEvent('contextmenu', { bubbles: true, cancelable: true, button: 2 });
    await view.fire(codex, late);
    assert.equal(late.defaultPrevented, false);
    await press('pointermove', 10 + STEP * 2);
    await press('pointerup', 10 + STEP * 2);
    assert.deepEqual(view.usage(), ['codex', 'claude', 'grok']);

    await press('pointerdown', 10);
    await press('pointermove', 14);
    assert.equal(line.dataset.dragging, undefined, 'moving within the slop lifts nothing');
    await waitFor(() => line.dataset.dragging === 'true');
    const scroll = new view.window.Event('touchmove', { bubbles: true, cancelable: true });
    await view.fire(codex, scroll);
    assert.equal(scroll.defaultPrevented, true, 'the page holds still under a lifted block');
    await press('pointermove', 10 + STEP * 2);
    await press('pointerup', 10 + STEP * 2);
    await view.click(codex);
    assert.deepEqual(view.usage(), ['claude', 'grok', 'codex']);
    assert.equal(view.host.opened, 0);
  });
}

test('Alt+arrows move a focused provider name, and the page headings, which take no focus, gain none', async (t) => {
  const view = await mount(t, { connected: ['openai-oauth', 'anthropic-oauth'] });
  const down = () =>
    new view.window.KeyboardEvent('keydown', { key: 'ArrowDown', altKey: true, bubbles: true, cancelable: true });
  view.usageName('codex').focus();
  await view.fire(view.document.activeElement, down());
  assert.deepEqual(view.usage(), ['claude', 'codex']);
  assert.equal(view.document.activeElement, view.usageName('codex'));

  const add = view.document.querySelector('[data-account-provider="anthropic-oauth"] [aria-label="Add account"]');
  add.focus();
  await view.fire(add, down());
  assert.deepEqual(view.page(), ['anthropic-oauth', 'openai-oauth']);
  assert.equal(view.pageName('openai-oauth').closest('[tabindex]'), null);
});

test('each group of the Providers page is arranged within itself', async (t) => {
  const view = await mount(t, { connected: ['openai-oauth', 'anthropic-oauth'] });
  await view.drag(view.named('.settings-api-key-providers .settings-resource b', 'xAI API'), 2, 0);
  assert.deepEqual(view.api(), ['xAI API', 'OpenRouter', 'Gemini API']);
  await view.drag(view.named('.settings-custom-providers .settings-resource b', 'Yours'), 1, 0);
  assert.deepEqual(view.custom(), ['Yours', 'Mine']);

  const devin = view.named('.provider-accounts-empty-row b', 'devin-oauth');
  await view.drag(devin, view.unconnected().indexOf('devin-oauth'), 0);
  assert.deepEqual(view.unconnected(), [
    'devin-oauth',
    'grok-oauth',
    'opencode-go-oauth',
    'mimo-oauth',
    'cursor-oauth',
  ]);
  await view.drag(view.usageName('codex'), 0, 1);
  await view.connect(['openai-oauth', 'anthropic-oauth', 'devin-oauth']);
  assert.deepEqual(view.usage(), ['claude', 'codex', 'devin'], 'first among the unconnected, last once connected');
  assert.deepEqual(view.page(), ['anthropic-oauth', 'openai-oauth', 'devin-oauth']);
  assert.deepEqual(view.api(), ['xAI API', 'OpenRouter', 'Gemini API']);
});
