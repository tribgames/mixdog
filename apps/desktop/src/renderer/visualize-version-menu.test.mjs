import assert from 'node:assert/strict';
import test from 'node:test';
import React, { act } from 'react';
import { createRoot } from 'react-dom/client';
import { installTestDom } from './test-support/test-dom.mjs';
import { DockHeaderRow } from './pane-dock-chrome.tsx';
import { visualizeVersionActions } from './VisualizePanelExtras.tsx';
const { overrideConfirmAction } = await import('./app-confirm.tsx');

const versions = [
  { n: 1, at: 1000 },
  { n: 2, at: 2000 },
  { n: 3, at: 3000 },
];
const baseTab = { id: 't1', label: 'a.html', revision: 0, panes: [{ target: 'a.html', version: undefined }], versions };

async function mount(tab, { confirm = () => true, setNotice = () => {}, answer = () => ({}) } = {}) {
  const { restore } = installTestDom(null, {
    html: '<!doctype html><html><body><main id="root"></main></body></html>',
    expose: ['navigator', 'Element', 'HTMLElement', 'Node', 'window'],
  });
  const sent = [];
  overrideConfirmAction(confirm);
  window.mixdogDesktop = {
    visualizeCommand: async (command) => {
      sent.push(command);
      return answer(command);
    },
  };
  const action = visualizeVersionActions('s1', tab, setNotice);
  const root = createRoot(document.getElementById('root'));
  await act(async () =>
    root.render(React.createElement(DockHeaderRow, { left: 'x', actions: action ? [action] : [] }))
  );
  return { sent, action, root, restore };
}
const more = () => document.querySelector('.dock-header-more');
const items = () => [...document.querySelectorAll('.dock-header-menu button')];
/** The Versions ⋯ item (the menu open on its top level). */
const versionsItem = () => items().find((item) => item.textContent.startsWith('Versions'));
/** ⋯ → Versions: the version list shows in the menu's place. */
async function openVersions() {
  await act(async () => more().click());
  await act(async () => versionsItem().click());
}

async function close({ root, restore }) {
  await act(async () => root.unmount());
  restore();
}

test('a past version: attention icon, read-only tooltip, Back to current first, restore confirms', async () => {
  const asked = [];
  const m = await mount(
    { ...baseTab, version: 2, panes: [{ target: 'a.html', version: 2 }] },
    {
      confirm: (message) => {
        asked.push(message);
        return true;
      },
    }
  );
  try {
    assert.ok(document.querySelector('.dock-header-more-dot'), 'the ⋯ button carries the attention dot');
    await act(async () => more().click());
    assert.equal(versionsItem().dataset.attention, 'true');
    assert.match(versionsItem().textContent, /Viewing v2 · read-only$/);
    await act(async () => versionsItem().click());
    const list = items();
    assert.equal(list[0].textContent, 'Back to current version');
    assert.equal(list.at(-1).textContent, 'Restore');
    assert.equal(list.find((item) => item.textContent.startsWith('v2')).getAttribute('aria-checked'), 'true');
    await act(async () => list.at(-1).click());
    assert.equal(asked.length, 1);
    assert.match(asked[0], /Restore v2\?/);
    assert.equal(m.sent.at(-1).action, 'restore');
  } finally {
    await close(m);
  }
});

test('declining the restore confirm sends nothing; Back to current shows live', async () => {
  const m = await mount(
    { ...baseTab, version: 1, panes: [{ target: 'a.html', version: 1 }] },
    { confirm: () => false }
  );
  try {
    await openVersions();
    await act(async () => items().at(-1).click());
    assert.deepEqual(m.sent, []);
    await openVersions();
    await act(async () => items()[0].click());
    assert.deepEqual(
      m.sent.map((c) => [c.action, c.version]),
      [['version', null]]
    );
  } finally {
    await close(m);
  }
});
