// The tab strip's drag feedback: the dragged tab (or the whole group) is lifted
// off its place, and the keyboard moves a tab one place as a drag would.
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

const { WorkspaceTabStrip } = await import('./WorkspaceTabStrip.tsx');

const tabs = ['a', 'b', 'c'].map((id) => ({
  key: `session:${id}`,
  title: id,
  selection: { kind: 'session', id },
}));

async function mount(t) {
  const host = document.createElement('div');
  document.body.append(host);
  const root = createRoot(host);
  const reordered = [];
  await act(async () =>
    root.render(
      React.createElement(WorkspaceTabStrip, {
        tabs,
        activeKey: tabs[0].key,
        paneId: 'leaf-a',
        onSelectTab() {},
        onCloseTab() {},
        onReorderTab: (...args) => reordered.push(args),
        onNewTask() {},
      })
    )
  );
  t.after(async () => {
    await act(async () => root.unmount());
    host.remove();
  });
  const tab = (id) => host.querySelector(`.workspace-tab[data-tab-key="session:${id}"]`);
  return { host, reordered, tab };
}

function drag(type, node) {
  const event = new window.Event(type, { bubbles: true, cancelable: true });
  event.dataTransfer = {
    effectAllowed: 'none',
    dropEffect: 'none',
    setData() {},
    getData: () => '',
    setDragImage() {},
  };
  return act(async () => node.dispatchEvent(event));
}

test('a dragged tab is held itself until its drag ends', async (t) => {
  const { tab } = await mount(t);
  await drag('dragstart', tab('b'));
  assert.equal(document.querySelector('.drag-lift-item').dataset.tabKey, 'session:b');
  assert.equal(tab('b').hasAttribute('data-lifted'), true);
  assert.equal(tab('b').dataset.reordering, 'true');
  assert.equal(tab('a').dataset.reordering, undefined);
  await drag('dragend', tab('b'));
  assert.equal(tab('b').dataset.reordering, undefined);
  assert.equal(document.querySelector('.drag-lift, [data-lifted]'), null);
});

test('a group dragged by its strip is lifted with every tab', async (t) => {
  const { host } = await mount(t);
  const strip = host.querySelector('.workspace-tabs');
  await drag('dragstart', strip);
  assert.equal(strip.dataset.reordering, 'true');
  assert.equal(host.querySelectorAll('.workspace-tab[data-reordering]').length, 0);
  assert.equal(document.querySelectorAll('.drag-lift-item > .workspace-tab').length, tabs.length);
  await drag('dragend', strip);
  assert.equal(strip.dataset.reordering, undefined);
});

test('a dragged tab shows no line at its own place, on either side of it', async (t) => {
  const { host, tab } = await mount(t);
  tabs.forEach(({ selection }, index) => {
    const left = index * 100;
    tab(selection.id).getBoundingClientRect = () => ({ left, right: left + 100, width: 100, top: 0, bottom: 30 });
  });
  let refused = false;
  const over = async (clientX) => {
    const event = new window.Event('dragover', { bubbles: true, cancelable: true });
    Object.assign(event, { clientX, dataTransfer: { dropEffect: 'none', effectAllowed: 'move', types: [] } });
    await act(async () => host.querySelector('.workspace-tabs').dispatchEvent(event));
    refused = !event.defaultPrevented;
    return host.querySelectorAll('.drop-target-left, .drop-target-right').length;
  };
  await drag('dragstart', tab('b'));
  assert.ok((await over(10)) > 0, 'before a it would move');
  assert.equal(refused, false);
  for (const x of [90, 110, 190, 210]) {
    assert.equal(await over(x), 0, `${x}px: it would stay`);
    assert.equal(refused, true, `${x}px: the no-drop cursor`);
  }
  assert.ok((await over(290)) > 0, 'after c it would move');
  await drag('dragend', tab('b'));
});

test('Ctrl+Shift+PageUp/PageDown moves the focused tab one place at the drop index a drag would use', async (t) => {
  const { reordered, tab } = await mount(t);
  const press = (id, key) =>
    act(async () =>
      tab(id)
        .querySelector('.workspace-tab-main')
        .dispatchEvent(
          new window.KeyboardEvent('keydown', { key, ctrlKey: true, shiftKey: true, bubbles: true, cancelable: true })
        )
    );
  assert.equal(
    tab('b').querySelector('.workspace-tab-main').getAttribute('aria-keyshortcuts'),
    'Control+Shift+PageUp Control+Shift+PageDown'
  );
  await press('b', 'PageUp');
  await press('b', 'PageDown');
  await press('a', 'PageUp');
  await press('c', 'PageDown');
  assert.deepEqual(reordered, [
    ['session:b', 0],
    ['session:b', 3],
  ]);
});
