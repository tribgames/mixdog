import assert from 'node:assert/strict';
import test from 'node:test';

import React, { act } from 'react';
import { createRoot } from 'react-dom/client';
import { installTestDom } from './test-support/test-dom.mjs';

installTestDom(null, {
  html: '<!doctype html><html><body></body></html>',
  jsdom: { url: 'https://mixdog.test/' },
  expose: ['Element', 'HTMLElement', 'KeyboardEvent', 'MouseEvent', 'Event', 'CustomEvent', 'navigator'],
});
window.requestAnimationFrame = (callback) => window.setTimeout(callback, 0);
window.cancelAnimationFrame = (handle) => window.clearTimeout(handle);
window.HTMLElement.prototype.attachEvent = () => {};
window.HTMLElement.prototype.detachEvent = () => {};
globalThis.ResizeObserver = window.ResizeObserver = class {
  observe() {}
  unobserve() {}
  disconnect() {}
};
globalThis.MutationObserver ??= window.MutationObserver;

const { WorkspaceTabStrip } = await import('./WorkspaceTabStrip.tsx');
const { useComposerFocus } = await import('./use-composer-focus.ts');

const sessionTab = { key: 'session:s1', title: 'Old title', selection: { kind: 'session', id: 's1' } };
const fileTab = {
  key: 'file:p:a.txt',
  title: 'a.txt',
  selection: { kind: 'file', project: 'p', rel: 'a.txt' },
};

async function mount(tabs, calls) {
  const host = document.createElement('div');
  document.body.append(host);
  const root = createRoot(host);
  await act(async () =>
    root.render(
      React.createElement(WorkspaceTabStrip, {
        tabs,
        activeKey: tabs[0].key,
        onSelectTab() {},
        onCloseTab() {},
        onReorderTab() {},
        onPinTab: (tab) => calls.pinned.push(tab.key),
        onRenameSession: (id, title) => calls.renamed.push([id, title]),
        ...(calls.draftRenamed
          ? { onRenameDraft: (draft, title) => calls.draftRenamed.push([draft.draftId, title]) }
          : {}),
        onNewTask() {},
        sessions: [{ id: 's1', title: 'Old title', preview: '', updatedAt: 1, messageCount: 1 }],
      })
    )
  );
  return {
    host,
    tab: (key) => host.querySelector(`.workspace-tab[data-tab-key="${key}"]`),
    async unmount() {
      await act(async () => root.unmount());
      host.remove();
    },
  };
}

const dblclick = (node) => node.dispatchEvent(new window.MouseEvent('dblclick', { bubbles: true }));
const type = (input, value) => {
  input.value = value;
  input.dispatchEvent(new window.Event('input', { bubbles: true }));
};
const key = (input, name) => input.dispatchEvent(new window.KeyboardEvent('keydown', { key: name, bubbles: true }));

test('double-clicking a session tab renames it in place; Enter commits the trimmed title', async () => {
  const calls = { pinned: [], renamed: [] };
  const view = await mount([sessionTab], calls);
  try {
    await act(async () => dblclick(view.tab(sessionTab.key).querySelector('.workspace-tab-main')));
    const input = view.tab(sessionTab.key).querySelector('.workspace-tab-title-input');
    assert.ok(input, 'rename field opens');
    assert.equal(input.value, 'Old title');
    assert.equal(view.tab(sessionTab.key).getAttribute('draggable'), 'false');
    await act(async () => type(input, '  New title  '));
    await act(async () => key(input, 'Enter'));
    assert.deepEqual(calls.renamed, [['s1', 'New title']]);
    assert.equal(view.tab(sessionTab.key).querySelector('.workspace-tab-title-input'), null);
  } finally {
    await view.unmount();
  }
});

test('Escape, an empty draft or an unchanged title never renames', async () => {
  const calls = { pinned: [], renamed: [] };
  const view = await mount([sessionTab], calls);
  try {
    for (const [draft, finish] of [
      ['Changed', 'Escape'],
      ['   ', 'Enter'],
      ['Old title', 'Enter'],
    ]) {
      await act(async () => dblclick(view.tab(sessionTab.key).querySelector('.workspace-tab-main')));
      const input = view.tab(sessionTab.key).querySelector('.workspace-tab-title-input');
      await act(async () => type(input, draft));
      await act(async () => key(input, finish));
      assert.equal(view.tab(sessionTab.key).querySelector('.workspace-tab-title-input'), null);
    }
    assert.deepEqual(calls.renamed, []);
  } finally {
    await view.unmount();
  }
});

// The app's activation path: every tab press asks the focused pane's composer
// to take focus (useComposerFocus defers it one timer tick).
function ActivationHarness({ calls }) {
  const textarea = React.useRef(null);
  const [focusRequest, setFocusRequest] = React.useState(0);
  useComposerFocus({ textarea, transitioning: false, focusRequest, paneActive: true });
  return React.createElement(
    React.Fragment,
    null,
    React.createElement(WorkspaceTabStrip, {
      tabs: [sessionTab],
      activeKey: sessionTab.key,
      onSelectTab() {
        setFocusRequest((value) => value + 1);
      },
      onCloseTab() {},
      onReorderTab() {},
      onPinTab: (tab) => calls.pinned.push(tab.key),
      onRenameSession: (id, title) => calls.renamed.push([id, title]),
      onNewTask() {},
    }),
    React.createElement('textarea', { ref: textarea, className: 'composer-input' })
  );
}

const settle = () => new Promise((resolve) => window.setTimeout(resolve, 20));
// One physical press as the browser delivers it: mousedown moves focus onto
// the button, then mouseup and click.
function press(node, detail) {
  node.dispatchEvent(new window.MouseEvent('mousedown', { bubbles: true, button: 0, detail }));
  node.focus();
  node.dispatchEvent(new window.MouseEvent('mouseup', { bubbles: true, button: 0, detail }));
  node.dispatchEvent(new window.MouseEvent('click', { bubbles: true, button: 0, detail }));
}

test('a real double-click keeps the rename field focused after tab activation asks for the composer', async () => {
  const calls = { pinned: [], renamed: [] };
  const host = document.createElement('div');
  document.body.append(host);
  const root = createRoot(host);
  try {
    await act(async () => root.render(React.createElement(ActivationHarness, { calls })));
    await act(settle);
    const composer = host.querySelector('textarea');
    const main = host.querySelector('.workspace-tab-main');

    // A single click still hands focus to the composer.
    main.focus();
    await act(async () => press(main, 1));
    await act(settle);
    assert.equal(document.activeElement, composer, 'single click activation focuses the composer');

    // Click 1, then click 2 + dblclick in the same task: the composer's deferred
    // focus tick runs after the editor has mounted and taken focus.
    await act(async () => press(main, 1));
    await act(async () => {
      press(main, 2);
      main.dispatchEvent(new window.MouseEvent('dblclick', { bubbles: true, detail: 2 }));
    });
    await act(settle);
    const input = host.querySelector('.workspace-tab-title-input');
    assert.ok(input, 'rename field is still open');
    assert.equal(document.activeElement, input, 'rename field keeps focus');

    await act(async () => type(input, 'Renamed'));
    await act(async () => key(input, 'Enter'));
    assert.deepEqual(calls.renamed, [['s1', 'Renamed']]);
    assert.equal(host.querySelector('.workspace-tab-title-input'), null);
  } finally {
    await act(async () => root.unmount());
    host.remove();
  }
});

test("clicking a terminal tab focuses that tab's terminal", async () => {
  const { registerActiveTerminalFocus, clearTerminalFocusRequest } = await import('./terminal-command-request.ts');
  const terminalTab = { key: 'terminal:t1', title: 'Terminal', selection: { kind: 'terminal', id: 't1' } };
  const focused = [];
  const stop = registerActiveTerminalFocus('t1', () => focused.push('t1'));
  const view = await mount([sessionTab, terminalTab], { pinned: [], renamed: [] });
  try {
    await act(async () => view.tab(terminalTab.key).querySelector('.workspace-tab-main').click());
    assert.deepEqual(focused, ['t1']);
  } finally {
    stop();
    clearTerminalFocusRequest();
    await view.unmount();
  }
});

const draftTab = { key: 'new:d1', title: 'New task', selection: { kind: 'new', draftId: 'd1' } };

test('a New task draft tab names the draft on double-click; an emptied name drops it', async () => {
  const calls = { pinned: [], renamed: [], draftRenamed: [] };
  const view = await mount([draftTab, sessionTab], calls);
  try {
    const open = async () => {
      await act(async () => dblclick(view.tab(draftTab.key).querySelector('.workspace-tab-main')));
      return view.tab(draftTab.key).querySelector('.workspace-tab-title-input');
    };
    let input = await open();
    assert.ok(input, 'rename field opens on the draft tab');
    assert.equal(input.value, 'New task');
    await act(async () => type(input, ' Release plan '));
    await act(async () => key(input, 'Enter'));
    assert.deepEqual(calls.draftRenamed, [['d1', 'Release plan']]);

    input = await open();
    await act(async () => type(input, '   '));
    await act(async () => key(input, 'Enter'));
    assert.deepEqual(calls.draftRenamed.at(-1), ['d1', '']);

    input = await open();
    await act(async () => type(input, 'Discarded'));
    await act(async () => key(input, 'Escape'));
    assert.equal(calls.draftRenamed.length, 2, 'Escape names nothing');
    assert.deepEqual(calls.renamed, [], 'a draft never renames a session');
  } finally {
    await view.unmount();
  }
});

test('without a draft rename a New task tab opens no rename field', async () => {
  const view = await mount([draftTab], { pinned: [], renamed: [] });
  try {
    await act(async () => dblclick(view.tab(draftTab.key).querySelector('.workspace-tab-main')));
    assert.equal(view.host.querySelector('.workspace-tab-title-input'), null);
  } finally {
    await view.unmount();
  }
});

test('the tab menu offers Rename on session and draft tabs and opens the same field', async () => {
  const calls = { pinned: [], renamed: [], draftRenamed: [] };
  // A sub-agent's session opened as a tab is not in the catalog: no rename reaches it.
  const agentTab = { key: 'session:agent-1', title: 'worker', selection: { kind: 'session', id: 'agent-1' } };
  const view = await mount([draftTab, sessionTab, fileTab, agentTab], calls);
  const menuItems = () => [...document.querySelectorAll('[role="menu"] [role="menuitem"]')];
  const openMenu = (tabKey) =>
    act(async () =>
      view
        .tab(tabKey)
        .dispatchEvent(new window.MouseEvent('contextmenu', { bubbles: true, cancelable: true, clientX: 10 }))
    );
  const rename = async (tabKey, title) => {
    await openMenu(tabKey);
    await act(async () =>
      menuItems()
        .find((item) => item.textContent === 'Rename')
        .click()
    );
    assert.equal(menuItems().length, 0, 'choosing Rename closes the menu');
    const input = view.tab(tabKey).querySelector('.workspace-tab-title-input');
    assert.equal(document.activeElement, input, 'the field takes the caret');
    await act(async () => type(input, title));
    await act(async () => key(input, 'Enter'));
  };
  try {
    await rename(draftTab.key, 'Release plan');
    assert.deepEqual(calls.draftRenamed, [['d1', 'Release plan']]);
    await rename(sessionTab.key, 'Renamed session');
    assert.deepEqual(calls.renamed, [['s1', 'Renamed session']]);

    for (const other of [fileTab, agentTab]) {
      await openMenu(other.key);
      assert.ok(menuItems().length > 0);
      assert.equal(
        menuItems().some((item) => item.textContent === 'Rename'),
        false,
        `${other.key} has no Rename`
      );
      await act(async () => document.dispatchEvent(new window.KeyboardEvent('keydown', { key: 'Escape' })));
    }
  } finally {
    await view.unmount();
  }
});

test('non-session tabs keep double-click as pin and open no rename field', async () => {
  const calls = { pinned: [], renamed: [] };
  const view = await mount([fileTab, sessionTab], calls);
  try {
    await act(async () => dblclick(view.tab(fileTab.key).querySelector('.workspace-tab-main')));
    assert.deepEqual(calls.pinned, [fileTab.key]);
    assert.equal(view.host.querySelector('.workspace-tab-title-input'), null);
  } finally {
    await view.unmount();
  }
});
