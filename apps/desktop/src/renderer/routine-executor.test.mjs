import assert from 'node:assert/strict';
import test from 'node:test';
import React, { act } from 'react';
import { createRoot } from 'react-dom/client';
import { installTestDom } from './test-support/test-dom.mjs';

installTestDom(null, {
  html: '<!doctype html><html><body><main></main></body></html>',
  expose: ['navigator', 'HTMLElement', 'Node', 'Event', 'CustomEvent'],
  globals: {
    ResizeObserver: class {
      observe() {}
      disconnect() {}
    },
  },
});
globalThis.FormData = window.FormData;
window.matchMedia ??= () => ({ matches: false, addEventListener() {}, removeEventListener() {} });
Object.defineProperty(window.navigator, 'userAgent', {
  configurable: true,
  value: `${window.navigator.userAgent} Electron/38.0.0`,
});

const { resetSidebarReferenceCache, updateSidebarReference } = await import('./sidebar-reference-cache.ts');
const { SchedulesPane } = await import('./SchedulesView.tsx');

const AGENTS = [
  { id: 'worker', label: 'Worker', custom: false },
  { id: 'reviewer', label: 'Reviewer', disabled: true },
  { id: 'explore', label: 'Explore' },
  { id: 'github-watcher', label: 'GitHub Watcher', custom: true, kind: 'bot' },
];

/** Mount `Pane` over a channel setup; resolves every save and records it. */
async function mount(t, Pane, setup, saveCapability) {
  resetSidebarReferenceCache();
  updateSidebarReference('channelSetup', setup);
  updateSidebarReference('projects', []);
  updateSidebarReference('agents', AGENTS);
  const saves = [];
  const api = {
    getTaskWorkspace: () => Promise.resolve(''),
    invokeCapability(request) {
      if (request.capability === 'getLeadStatus') return Promise.resolve({ value: { created: true } });
      if (request.capability === saveCapability) {
        saves.push(request.args[0]);
        return Promise.resolve({ value: {} });
      }
      return new Promise(() => {});
    },
  };
  const root = createRoot(document.querySelector('main'));
  t.after(async () => {
    await act(async () => root.unmount());
    resetSidebarReferenceCache();
  });
  await act(async () => root.render(React.createElement(Pane, { api, active: true })));
  return saves;
}

const picker = (label) => document.querySelector(`[aria-label="${label}"]`);
const shown = (label) => picker(label).querySelector('.mx-select-value').textContent;
const save = () =>
  act(async () =>
    document.querySelector('form').dispatchEvent(new window.Event('submit', { bubbles: true, cancelable: true }))
  );

test('a schedule shows its executor on the row and writes it back untouched', async (t) => {
  const saves = await mount(
    t,
    SchedulesPane,
    {
      schedules: [
        {
          name: 'daily',
          whenCron: '0 9 * * *',
          instructions: 'Report',
          enabled: true,
          owner: 'lead',
          executorAgentId: 'worker',
        },
      ],
      webhooks: [],
    },
    'saveSchedule'
  );
  assert.match(document.querySelector('.routines-sub').textContent, / · Worker · /);
  await act(async () => document.querySelector('.routines-open').click());
  assert.equal(shown('Executor'), 'Worker');
  await save();
  assert.equal(saves[0].executorAgentId, 'worker', 'an untouched draft writes the executor back');
});
