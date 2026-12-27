// The Workflows page lists agents (delegation roles) only: shipped roles and
// ones made here (`kind: agent`), never bots (agent-mode contacts). Built-in
// helpers keep their own group.
import assert from 'node:assert/strict';
import test from 'node:test';
import React, { act } from 'react';
import { createRoot } from 'react-dom/client';
import { installTestDom } from './test-support/test-dom.mjs';

const { dom } = installTestDom(null, {
  html: '<!doctype html><html><body></body></html>',
  jsdom: { url: 'https://mixdog.test/' },
  expose: ['HTMLElement'],
  actEnvironment: false,
});
globalThis.React = React;
Object.defineProperty(globalThis, 'navigator', { configurable: true, value: dom.window.navigator });
globalThis.IS_REACT_ACT_ENVIRONMENT = true;
window.HTMLElement.prototype.attachEvent = () => {};
window.HTMLElement.prototype.detachEvent = () => {};
window.matchMedia = () => ({ matches: false, addEventListener() {}, removeEventListener() {} });
window.mixdogDesktop = { setTitleBarDimmed() {}, rendererDiagnostic() {} };

const { WorkflowsPane } = await import('./WorkflowsView.tsx');
const { adoptSidebarReferenceHost, resetSidebarReferenceCache, updateSidebarReference } = await import(
  './sidebar-reference-cache.ts'
);

const AGENTS = [
  { id: 'maintainer', label: 'Maintainer', locked: true, disabled: true, route: {} },
  { id: 'worker', custom: true, label: 'Worker', kind: null, route: {} },
  { id: 'triage', custom: true, label: 'Triage', kind: 'agent', route: {} },
  { id: 'github-watcher', custom: true, label: 'GitHub Watcher', kind: 'bot', route: {} },
  // Made before bots existed: no marker, a workflow agent as in 1.2.6.
  { id: 'legacy', custom: true, label: 'Legacy', kind: null, route: {} },
  { id: 'legacy-off', custom: true, label: 'Legacy Off', kind: null, disabled: true, route: {} },
];

test('the Lead row and editor follow the stored Lead preset live (a setup change), not the empty snapshot', async (t) => {
  const { SETUP_CHANGED_EVENT } = await import('./setup-change-refresh.ts');
  let preset = null;
  const api = {
    async invokeCapability({ capability }) {
      return { value: capability === 'listPresets' && preset ? [preset] : undefined };
    },
    async listProviderModels() {
      return [];
    },
    async getSnapshot() {
      return {};
    },
    async setModelRoute(selection) {
      return { ...selection };
    },
  };
  resetSidebarReferenceCache();
  adoptSidebarReferenceHost(api);
  updateSidebarReference('workflows', []);
  updateSidebarReference('agents', AGENTS);
  updateSidebarReference('webSearchRoute', {});
  updateSidebarReference('webSearchModels', []);
  updateSidebarReference('providerSetup', {});
  updateSidebarReference('quickProviderModels', []);
  const host = document.createElement('main');
  document.body.append(host);
  const root = createRoot(host);
  t.after(async () => {
    await act(async () => root.unmount());
    host.remove();
    resetSidebarReferenceCache();
  });
  await act(async () => {
    root.render(React.createElement(WorkflowsPane, { api, active: true }));
  });
  const leadRow = () => host.querySelector('section[aria-label="Lead agent"] .sidebar-resource-row');
  assert.doesNotMatch(leadRow().textContent, /gpt-picked/i);
  preset = { id: 'workflow-lead', name: 'WORKFLOW LEAD', provider: 'openai', model: 'gpt-picked' };
  await act(async () => window.dispatchEvent(new dom.window.Event(SETUP_CHANGED_EVENT)));
  await act(async () => new Promise((resolve) => setTimeout(resolve, 0)));
  assert.match(leadRow().textContent, /gpt-picked/i);
});
