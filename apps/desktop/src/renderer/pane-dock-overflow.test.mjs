import assert from 'node:assert/strict';
import test from 'node:test';
import React, { act } from 'react';
import { drawnMenuRow } from './test-support/menu-rows.mjs';
import { installTestDom } from './test-support/test-dom.mjs';

const ANDROID_PHONE =
  'Mozilla/5.0 (Linux; Android 14; Pixel 8) AppleWebKit/537.36 (KHTML, like Gecko) Chrome/130.0.0.0 Mobile Safari/537.36';
const ELECTRON_DESKTOP =
  'Mozilla/5.0 (Windows NT 10.0; Win64; x64) AppleWebKit/537.36 (KHTML, like Gecko) mixdog/1.0.0 Chrome/130.0.0.0 Electron/33.0.0 Safari/537.36';
const LABELS = { visualize: 'Visualize', browser: 'Browser', terminal: 'Terminal' };
const LEAF = 'leaf-overflow';

function install(userAgent) {
  const installed = installTestDom(null, {
    html: '<!doctype html><html><body><div id="root"></div></body></html>',
    jsdom: { url: 'https://mixdog.test/' },
    expose: ['Element', 'HTMLElement', 'Node', 'KeyboardEvent', 'MouseEvent', 'Event', 'CustomEvent'],
    globals: { navigator: { userAgent, platform: 'Linux armv8l', maxTouchPoints: 5 } },
  });
  const { window } = installed;
  window.requestAnimationFrame = (callback) => window.setTimeout(callback, 0);
  window.cancelAnimationFrame = (handle) => window.clearTimeout(handle);
  globalThis.ResizeObserver = window.ResizeObserver = class {
    observe() {}
    unobserve() {}
    disconnect() {}
  };
  globalThis.MutationObserver ??= window.MutationObserver;
  return installed;
}

/** The pane strip over `groups`, with the pane's conversation offering its find bar. */
async function mountStrip({ userAgent = ANDROID_PHONE, groups, sessionId = '', coarse = false, sessionPanel = false }) {
  const installed = install(userAgent);
  const { document, window } = installed;
  window.matchMedia = (query) => ({
    matches: query === '(pointer: coarse)' && coarse,
    addEventListener() {},
    removeEventListener() {},
  });
  const { createRoot } = await import('react-dom/client');
  const { PaneDockToggles } = await import('./pane-dock-toggles.tsx');
  const { offerConversationFind } = await import('./conversation-find-store.ts');
  const withdraw = offerConversationFind(LEAF, { open: false, toggle() {} });
  const Icon = () => React.createElement('svg');
  const descriptors = new Map(Object.entries(LABELS).map(([id, label]) => [id, { id, label, icon: Icon }]));
  const calls = [];
  const host = document.getElementById('root');
  const root = createRoot(host);
  const render = (activeRoot = null) =>
    act(async () =>
      root.render(
        React.createElement(PaneDockToggles, {
          groups,
          descriptors,
          activeRoot,
          sessionBound: true,
          sessionId,
          sessionPanel,
          leafId: LEAF,
          onSelect: (id) => calls.push(['select', id]),
          onClose: () => calls.push(['close']),
        })
      )
    );
  await render();
  return {
    document,
    calls,
    render,
    strip: () => [...host.querySelectorAll('.pane-dock-toggles > button')].map((b) => b.getAttribute('aria-label')),
    more: () => host.querySelector('.pane-dock-toggles > button[aria-label="More"]'),
    menuItems: () =>
      [...document.querySelectorAll('[role="menu"] [data-action-id]')].map((item) => [
        item.textContent,
        item.getAttribute('aria-checked'),
      ]),
    item: (id) => document.querySelector(`[role="menu"] [data-action-id="${id}"]`),
    click: (element) => act(async () => element.click()),
    dispose: async () => {
      await act(async () => root.unmount());
      withdraw();
      installed.restore();
    },
  };
}

const ALL = [['visualize'], ['browser'], ['terminal']];

test('the phone header shows find, Visualize and ⋯; the other panels open and close from the ⋯ menu', async () => {
  const view = await mountStrip({ groups: ALL });
  try {
    assert.deepEqual(view.strip(), ['Find in conversation', 'Visualize', 'More']);
    assert.equal(view.more().getAttribute('aria-pressed'), 'false');
    await view.click(view.more());
    assert.deepEqual(view.menuItems(), [
      ['Browser', 'false'],
      ['Terminal', 'false'],
    ]);
    await view.click(view.item('browser'));
    assert.deepEqual(view.calls, [['select', 'browser']]);
    assert.equal(view.item('browser'), null, 'choosing a panel closes the menu');
    // The terminal open: ⋯ tells something under it is open, and its row reads open.
    await view.render('terminal');
    assert.equal(view.more().getAttribute('aria-pressed'), 'true');
    await view.click(view.more());
    assert.deepEqual(view.menuItems(), [
      ['Browser', 'false'],
      ['Terminal', 'true'],
    ]);
    assert.deepEqual(
      ['browser', 'terminal'].map((id) => drawnMenuRow(view.item(id))),
      [
        ['icon', 'Browser', 'slot'],
        ['icon', 'Terminal', 'check'],
      ],
      'the open panel is checked at the row’s end, beside its icon'
    );
    await view.click(view.item('terminal'));
    assert.deepEqual(view.calls.at(-1), ['close']);
  } finally {
    await view.dispose();
  }
});

test('a panel the user hid stays out of ⋯, a session without Visualize has no slot, and nothing under ⋯ drops it', async () => {
  const hidden = await mountStrip({ groups: [['browser'], ['terminal']] });
  try {
    hidden.document.defaultView.localStorage.setItem('mixdog.desktop.hidden-dock-icons.v1', '["browser"]');
    await act(async () =>
      hidden.document.defaultView.dispatchEvent(
        new hidden.document.defaultView.StorageEvent('storage', { key: 'mixdog.desktop.hidden-dock-icons.v1' })
      )
    );
    assert.deepEqual(hidden.strip(), ['Find in conversation', 'More']);
    await hidden.click(hidden.more());
    assert.deepEqual(hidden.menuItems(), [['Terminal', 'false']]);
  } finally {
    hidden.document.defaultView.localStorage.clear();
    await hidden.dispose();
  }
  const bare = await mountStrip({ groups: [['visualize']] });
  try {
    assert.deepEqual(bare.strip(), ['Find in conversation', 'Visualize']);
  } finally {
    await bare.dispose();
  }
});

test('the phone has no session panel, so its icon menu offers none of its sections', async () => {
  const view = await mountStrip({ groups: ALL, sessionPanel: true });
  try {
    const strip = view.document.querySelector('.pane-dock-toggles');
    await act(async () =>
      strip.dispatchEvent(new MouseEvent('contextmenu', { button: 2, bubbles: true, cancelable: true }))
    );
    assert.deepEqual(
      view.menuItems().map(([label]) => label),
      ['Visualize', 'Browser', 'Terminal']
    );
  } finally {
    await view.dispose();
  }
});

test("the terminal's run dot rides on ⋯ and beside Terminal while a command runs with the terminal closed", async () => {
  const sid = 'sess-overflow';
  const terminalId = `session-terminal:${sid}`;
  const view = await mountStrip({ groups: ALL, sessionId: sid });
  const { handleTerminalRunRequest } = await import('./terminal-command-request.ts');
  const { applyTerminalActivity } = await import('./terminal-activity-store.ts');
  const { releaseSessionTerminalTabs } = await import('./session-terminal-tabs.ts');
  try {
    assert.equal(view.more().querySelector('.pane-dock-dot'), null);
    await act(async () => handleTerminalRunRequest({ sessionId: sid, terminalId }));
    await act(async () => applyTerminalActivity({ id: terminalId, state: 'running' }));
    const dot = view.more().querySelector('.pane-dock-dot');
    assert.ok(dot?.classList.contains('is-running'));
    assert.equal(dot.getAttribute('aria-label'), 'Running a command in the terminal.');
    await view.click(view.more());
    assert.ok(view.item('terminal').querySelector('.pane-dock-dot.is-running'));
    assert.equal(view.item('browser').querySelector('.pane-dock-dot'), null);
  } finally {
    await act(async () => applyTerminalActivity({ id: terminalId, state: null }));
    releaseSessionTerminalTabs(sid);
    await view.dispose();
  }
});

test('desktop and a touch tablet keep every toggle in the strip, with no ⋯', async () => {
  const desktop = await mountStrip({ userAgent: ELECTRON_DESKTOP, groups: ALL });
  try {
    assert.deepEqual(desktop.strip(), ['Visualize', 'Browser', 'Terminal']);
  } finally {
    await desktop.dispose();
  }
  const tablet = await mountStrip({ userAgent: ELECTRON_DESKTOP, groups: ALL, coarse: true });
  try {
    assert.deepEqual(tablet.strip(), ['Find in conversation', 'Visualize', 'Browser', 'Terminal']);
  } finally {
    await tablet.dispose();
  }
});
