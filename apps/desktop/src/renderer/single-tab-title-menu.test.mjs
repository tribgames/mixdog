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
globalThis.ResizeObserver = window.ResizeObserver = class {
  observe() {}
  unobserve() {}
  disconnect() {}
};
globalThis.MutationObserver ??= window.MutationObserver;
// React-DOM loaded before this DOM, so it takes the input-event fallback.
window.HTMLElement.prototype.attachEvent ??= () => {};
window.HTMLElement.prototype.detachEvent ??= () => {};

const { WorkspaceTabStrip } = await import('./WorkspaceTabStrip.tsx');
const { agentHomeSessionId } = await import('../shared/core-src/runtime/agent/orchestrator/session/agent-home.mjs');

const releaseTab = { key: 'session:release', title: 'Release prep', selection: { kind: 'session', id: 'release' } };
const releaseRow = {
  id: 'release',
  title: 'Release prep',
  preview: '',
  updatedAt: 1,
  messageCount: 2,
  cwd: 'C:\\work\\mixdog',
  classification: 'user',
  projectPath: null,
  favorite: false,
};

async function mount(t, tab = releaseTab, withDraftRename = false) {
  const host = document.createElement('div');
  document.body.append(host);
  const root = createRoot(host);
  const calls = { favorites: [], renames: [], copies: [], selects: [], draftRenames: [] };
  Object.defineProperty(navigator, 'clipboard', {
    configurable: true,
    value: { writeText: async (value) => calls.copies.push(value) },
  });
  // The catalog hands the strip its tabs and rows anew on every change.
  const render = (shown, rows = [releaseRow]) =>
    act(async () =>
      root.render(
        React.createElement(WorkspaceTabStrip, {
          tabs: [shown],
          activeKey: shown.key,
          sessions: rows,
          single: true,
          focused: true,
          onSelectTab: (selected) => calls.selects.push(selected.key),
          onCloseTab() {},
          onReorderTab() {},
          onNewTask() {},
          onRenameSession: (id, title) => calls.renames.push([id, title]),
          onFavoriteSession: async (id, favorite) => {
            calls.favorites.push([id, favorite]);
          },
          ...(withDraftRename ? { onRenameDraft: (key, title) => calls.draftRenames.push([key, title]) } : {}),
        })
      )
    );
  await render(tab);
  t.after(async () => {
    await act(async () => root.unmount());
    host.remove();
    delete navigator.clipboard;
  });
  const title = () => host.querySelector('button.workspace-tab-compact-current');
  const items = () => [...document.querySelectorAll('[role="menu"] [role="menuitem"]')];
  const choose = async (label) => {
    await act(async () => title().click());
    await act(async () => {
      items()
        .find((item) => item.textContent === label)
        .click();
      // Rename starts once the closing menu has handed focus back.
      await new Promise((resolve) => setTimeout(resolve, 0));
    });
  };
  return { host, calls, title, items, choose, render };
}

async function typeAndPress(input, value, key) {
  await act(async () => {
    Object.getOwnPropertyDescriptor(window.HTMLInputElement.prototype, 'value').set.call(input, value);
    input.dispatchEvent(new window.Event('input', { bubbles: true }));
  });
  await act(async () => input.dispatchEvent(new window.KeyboardEvent('keydown', { key, bubbles: true })));
}

test('single tab: the title opens the session’s actions, and each runs the app’s own action', async (t) => {
  const { calls, title, items, choose } = await mount(t);
  assert.equal(title().getAttribute('aria-haspopup'), 'menu');
  assert.equal(title().getAttribute('aria-expanded'), 'false');

  await act(async () => title().click());
  assert.equal(title().getAttribute('aria-expanded'), 'true');
  assert.deepEqual(
    items().map((item) => item.textContent),
    ['Rename', 'Add to favorites', 'Copy working directory', 'Copy session ID']
  );
  await act(async () => title().click());
  assert.equal(items().length, 0, 'the title closes its own menu');

  await choose('Add to favorites');
  assert.deepEqual(calls.favorites, [['release', true]]);
  assert.equal(items().length, 0, 'choosing an action closes the menu');
  await choose('Copy working directory');
  await choose('Copy session ID');
  assert.deepEqual(calls.copies, ['C:\\work\\mixdog', 'release']);
});

test('single tab: Rename edits the name in place; Enter saves it, Escape keeps the old name', async (t) => {
  const { host, calls, title, choose } = await mount(t);
  await choose('Rename');
  const field = host.querySelector('.workspace-tab-compact-title-input');
  assert.ok(field, 'the name turns into a field');
  assert.equal(field.value, 'Release prep');
  assert.equal(document.activeElement, field);
  assert.equal(title(), null, 'the field takes the title’s place');

  await typeAndPress(field, 'Launch checklist', 'Enter');
  assert.deepEqual(calls.renames, [['release', 'Launch checklist']]);
  assert.equal(host.querySelector('.workspace-tab-compact-title-input'), null);
  assert.equal(document.activeElement, title(), 'focus returns to the title');

  await choose('Rename');
  await typeAndPress(host.querySelector('.workspace-tab-compact-title-input'), 'Discarded', 'Escape');
  assert.deepEqual(calls.renames, [['release', 'Launch checklist']], 'Escape saves nothing');
  assert.equal(title().textContent, 'Release prep');
});

test('single tab: a title the catalog changes while the menu is open is the one Rename edits', async (t) => {
  const { host, calls, title, items, render } = await mount(t);
  await act(async () => title().click());
  const retitled = { ...releaseTab, title: 'Release prep v2' };
  await render(retitled, [{ ...releaseRow, title: 'Release prep v2' }]);
  await act(async () => {
    items()
      .find((item) => item.textContent === 'Rename')
      .click();
    await new Promise((resolve) => setTimeout(resolve, 0));
  });
  const field = host.querySelector('.workspace-tab-compact-title-input');
  assert.equal(field.value, 'Release prep v2');
  await act(async () => field.blur());
  assert.equal(host.querySelector('.workspace-tab-compact-title-input'), null, 'clicking away closes the field');
  assert.deepEqual(calls.renames, [], 'an untouched field saves nothing');
  assert.equal(title().textContent, 'Release prep v2');
});

test('single tab: a title the catalog changes under the open field is kept when the field is left untouched', async (t) => {
  const { host, calls, title, choose, render } = await mount(t);
  await choose('Rename');
  await render({ ...releaseTab, title: 'Release prep v2' }, [{ ...releaseRow, title: 'Release prep v2' }]);
  await act(async () => host.querySelector('.workspace-tab-compact-title-input').blur());
  assert.deepEqual(calls.renames, [], 'the old name is not saved back over the new title');
  assert.equal(title().textContent, 'Release prep v2');

  await choose('Rename');
  await typeAndPress(host.querySelector('.workspace-tab-compact-title-input'), 'Launch checklist', 'Enter');
  assert.deepEqual(calls.renames, [['release', 'Launch checklist']], 'an edited name still saves');
});

test('single tab: a bot chat’s title opens its profile and a new task’s is plain text, neither with a menu', async (t) => {
  const bot = { key: 'session:bot', title: 'Lead', selection: { kind: 'session', id: agentHomeSessionId('lead') } };
  const { host, calls, render } = await mount(t, bot);
  const current = () => host.querySelector('.workspace-tab-compact-current');
  assert.equal(current().tagName, 'BUTTON');
  assert.equal(current().getAttribute('aria-haspopup'), null);
  assert.equal(current().querySelector('.workspace-tab-compact-chevron'), null);
  await act(async () => current().click());
  assert.deepEqual(calls.selects, ['session:bot'], 'the bot chat’s title opens its profile');
  assert.equal(document.querySelector('[role="menu"]'), null);

  await render({ key: 'new:1', title: 'New task', selection: { kind: 'new' } });
  assert.equal(current().tagName, 'DIV', 'a new task’s title is not a control');
  assert.equal(current().textContent, 'New task');
  assert.equal(current().querySelector('.workspace-tab-compact-chevron'), null);
  await act(async () => current().click());
  assert.equal(document.querySelector('[role="menu"]'), null);
  assert.deepEqual(calls.selects, ['session:bot']);
});

test('single tab: a New task draft’s title names the draft in place, with no menu', async (t) => {
  const draft = { key: 'new:d1', title: 'New task', selection: { kind: 'new', draftId: 'd1' } };
  const { host, calls, title, render } = await mount(t, draft, true);
  assert.equal(title().getAttribute('aria-haspopup'), null);
  assert.equal(title().querySelector('.workspace-tab-compact-chevron'), null);

  await act(async () => title().click());
  assert.equal(document.querySelector('[role="menu"]'), null);
  const field = host.querySelector('.workspace-tab-compact-title-input');
  assert.ok(field, 'the title turns into a field');
  assert.equal(field.value, 'New task');
  assert.equal(document.activeElement, field);
  await typeAndPress(field, 'Release plan', 'Enter');
  assert.deepEqual(calls.draftRenames, [['new:d1', 'Release plan']]);
  assert.equal(document.activeElement, title(), 'focus returns to the title');

  // The app hands the named draft back under its title; it stays editable.
  await render({ ...draft, title: 'Release plan' });
  assert.equal(title().textContent, 'Release plan');
  await act(async () => title().click());
  await typeAndPress(host.querySelector('.workspace-tab-compact-title-input'), '', 'Enter');
  assert.deepEqual(calls.draftRenames.at(-1), ['new:d1', ''], 'an emptied name drops the draft’s title');

  await act(async () => title().click());
  await typeAndPress(host.querySelector('.workspace-tab-compact-title-input'), 'Discarded', 'Escape');
  assert.equal(calls.draftRenames.length, 2, 'Escape names nothing');
  assert.deepEqual(calls.renames, [], 'a draft never renames a session');
});
