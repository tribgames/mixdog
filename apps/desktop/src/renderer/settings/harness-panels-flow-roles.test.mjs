import assert from 'node:assert/strict';
import test from 'node:test';

import React, { act } from 'react';
import { installTestDom } from '../test-support/test-dom.mjs';

const { dom, restore } = installTestDom(null, {
  html: '<!doctype html><html><body></body></html>',
  jsdom: { url: 'https://mixdog.test/', pretendToBeVisual: true },
  expose: [
    'HTMLElement',
    'HTMLInputElement',
    'HTMLTextAreaElement',
    'Event',
    'CustomEvent',
    'MouseEvent',
    'KeyboardEvent',
    'Node',
    'Element',
  ],
  actEnvironment: false,
});
test.after(restore);
globalThis.React = React;
Object.defineProperty(globalThis, 'navigator', { configurable: true, value: dom.window.navigator });
globalThis.IS_REACT_ACT_ENVIRONMENT = true;
window.matchMedia ??= () => ({ matches: false, addEventListener() {}, removeEventListener() {} });
window.requestAnimationFrame ??= (cb) => setTimeout(() => cb(Date.now()), 0);
window.cancelAnimationFrame ??= (id) => clearTimeout(id);
globalThis.ResizeObserver ??= class {
  observe() {}
  unobserve() {}
  disconnect() {}
};
window.mixdogDesktop = { setTitleBarDimmed() {}, rendererDiagnostic() {} };

const { createRoot } = await import('react-dom/client');
const { resetSidebarReferenceCache } = await import('../sidebar-reference-cache.ts');
const { HarnessRolesPanel } = await import('./harness-roles-panel.tsx');
const { WorkPanel } = await import('./general-panel.tsx');

const makeFile = (group, id, label, body, extra = {}) => ({
  group,
  id,
  label,
  body,
  defaultBody: extra.defaultBody ?? (group === 'project' ? '' : body),
  userOverride: extra.userOverride ?? false,
  modified: extra.modified ?? false,
  revision: extra.revision ?? `${group}-${id}-1`,
  ...extra,
});

function makeContext(overrides = {}) {
  const {
    instructionFiles = [],
    harnessMeta = { disabledBlocks: [], order: {}, disabledTools: [] },
    loadedSections = ['instructionFiles', 'harnessMeta', 'toolModules'],
    workflows = [],
    agents = [],
    projects = [],
    snapshot = null,
    pending = '',
    run = async () => undefined,
    notice = () => {},
    refreshHarness = async () => {},
    invokeCapability,
  } = overrides;
  const toolModules = 'toolModules' in overrides ? overrides.toolModules : { instructionFiles: 'all' };

  return {
    api: {
      async invokeCapability(request) {
        if (invokeCapability) return invokeCapability(request);
        if (request.capability === 'listWorkflows') return { value: workflows };
        if (request.capability === 'listAgents') return { value: agents };
        return { value: [] };
      },
      async listProjects() {
        return projects;
      },
    },
    data: {
      instructionFiles,
      harnessMeta,
      toolModules,
      __loadedSections: loadedSections,
    },
    snapshot,
    pending,
    run,
    refreshHarness,
    refreshExtensions: async () => {},
    route: async () => {},
    setFast: async () => {},
    confirm: () => {},
    notice,
    updaterState: { status: 'disabled' },
    checkDesktopUpdate: async () => {},
    installDesktopUpdate: async () => {},
  };
}

async function mountPanel(t, Component, initialContext) {
  resetSidebarReferenceCache();
  const host = document.createElement('main');
  document.body.append(host);
  const root = createRoot(host);
  const render = (context) =>
    act(async () => {
      root.render(React.createElement(Component, context));
    });
  await render(initialContext);
  t.after(async () => {
    await act(async () => root.unmount());
    host.remove();
    resetSidebarReferenceCache();
  });
  return { host, render };
}

const click = (node) =>
  act(async () => {
    assert.ok(node, 'expected clickable node');
    node.dispatchEvent(new dom.window.MouseEvent('click', { bubbles: true, cancelable: true }));
  });

const setField = (node, value) =>
  act(async () => {
    assert.ok(node, 'expected input/textarea node');
    const proto =
      node.tagName === 'TEXTAREA' ? dom.window.HTMLTextAreaElement.prototype : dom.window.HTMLInputElement.prototype;
    Object.getOwnPropertyDescriptor(proto, 'value').set.call(node, value);
    node.dispatchEvent(new dom.window.Event('input', { bubbles: true }));
  });

const buttonByText = (root, label) =>
  [...root.querySelectorAll('button')].find((node) => node.textContent.trim() === label);

const rowByTitle = (root, title) =>
  [...root.querySelectorAll('.harness-block')].find(
    (block) => block.querySelector('.harness-row-title')?.textContent.trim() === title
  );

const groupByTitle = (root, title) =>
  [...root.querySelectorAll('.settings-group')].find(
    (section) => section.querySelector(':scope > header h3')?.textContent.trim() === title
  );

async function pickOpenSelect(trigger, optionLabel) {
  await click(trigger);
  const option = [...document.body.querySelectorAll('[role="option"], [role="menuitemradio"], button')].find(
    (node) => node !== trigger && node.textContent.trim() === optionLabel
  );
  assert.ok(option, `expected OpenSelect option "${optionLabel}"`);
  await click(option);
}

test('WorkPanel: instruction files keep exact file names and fail closed to Off for missing, unknown, or failed trust setting', async (t) => {
  const writes = [];
  const run = async (capability, args) => {
    writes.push([capability, args]);
    return undefined;
  };
  const trigger = (host) => host.querySelector('button[aria-label="Load instruction files"]');
  const triggerText = (host) => trigger(host).textContent.trim();

  const { host, render } = await mountPanel(
    t,
    WorkPanel,
    makeContext({ toolModules: undefined, loadedSections: ['instructionFiles', 'harnessMeta'], run })
  );
  assert.equal(triggerText(host), 'Off');

  await render(makeContext({ toolModules: {}, run }));
  assert.equal(triggerText(host), 'Off');

  await render(makeContext({ toolModules: { instructionFiles: 'everything' }, run }));
  assert.equal(triggerText(host), 'Off');

  await render(
    makeContext({ toolModules: { error: 'IPC timeout' }, loadedSections: ['instructionFiles', 'harnessMeta'], run })
  );
  assert.equal(triggerText(host), 'Off');

  await render(
    makeContext({
      toolModules: { error: 'IPC timeout', instructionFiles: 'all' },
      loadedSections: ['instructionFiles', 'harnessMeta'],
      run,
    })
  );
  assert.equal(triggerText(host), 'Off');
  assert.deepEqual(writes, []);

  await render(makeContext({ toolModules: { instructionFiles: 'agents' }, run }));
  assert.match(triggerText(host), /AGENTS\.md/);
  await pickOpenSelect(trigger(host), 'CLAUDE.md');
  assert.deepEqual(writes, [['setInstructionFiles', ['claude']]]);
});

test('HarnessRolesPanel: only the common role instructions, with save, reset and per-row switches', async (t) => {
  const calls = [];
  const roleFiles = [
    makeFile('role', 'lead', 'Lead', 'Lead body', { userOverride: true, modified: true, path: 'lead/LEAD.md' }),
    makeFile('role', 'agent', 'Agent', 'Agent body'),
    makeFile('role', 'explorer', 'Explorer', 'Explorer body', { path: 'agent/EXPLORER.md' }),
  ];
  const context = makeContext({
    instructionFiles: roleFiles,
    agents: [
      { id: 'research', label: 'Research Bot', kind: 'bot', custom: true },
      { id: 'worker', label: 'Worker', custom: true },
      { id: 'explore', label: 'Explore', locked: true },
    ],
    async run(capability, args) {
      calls.push([capability, args]);
      if (capability === 'saveHarnessMeta') {
        return { disabledBlocks: args[0].disabledBlocks ?? [], order: {}, disabledTools: [] };
      }
      if (capability === 'saveInstructionFile') {
        return makeFile('role', args[0].id, 'Agent', args[0].body, {
          userOverride: true,
          modified: true,
          revision: 'role-agent-2',
        });
      }
      if (capability === 'resetInstructionFile') {
        return makeFile('role', 'lead', 'Lead', 'Default lead body', { revision: 'role-lead-2' });
      }
      return undefined;
    },
  });

  const { host } = await mountPanel(t, HarnessRolesPanel, context);
  const titlesIn = (group) =>
    [...groupByTitle(host, group).querySelectorAll('.harness-row-title')].map((node) => node.textContent.trim());

  assert.deepEqual(
    [...host.querySelectorAll('.settings-group > header h3')].map((node) => node.textContent.trim()),
    ['Lead and bots', 'Sub-agents']
  );
  assert.deepEqual(titlesIn('Lead and bots'), ['Common rules']);
  assert.deepEqual(titlesIn('Sub-agents'), ['Common rules']);

  // Agents, bots, Mixy's profile and Explore are edited in their own windows, not here.
  for (const absent of ['Research Bot', 'Worker', 'Explore', 'Instructions', 'Persona']) {
    assert.equal(rowByTitle(host, absent), undefined, absent);
  }
  assert.equal(host.querySelector('button[aria-label="Add agent role"]'), null);
  assert.equal(host.textContent.includes('lead/LEAD.md'), false);
  assert.equal(
    calls.some(([cap]) => /AgentDefinition|LeadAgentBody|LeadPersona/.test(cap)),
    false
  );

  const leadRow = rowByTitle(groupByTitle(host, 'Lead and bots'), 'Common rules');
  await click(leadRow.querySelector('.harness-row-trigger'));
  assert.equal(buttonByText(leadRow, 'Delete'), undefined);
  await click(buttonByText(leadRow, 'Reset to default'));
  await click(buttonByText(document.body.querySelector('[role="alertdialog"]'), 'Reset'));
  assert.deepEqual(
    calls.find(([cap]) => cap === 'resetInstructionFile'),
    ['resetInstructionFile', ['role', 'lead', 'role-lead-1']]
  );

  const agentRow = rowByTitle(groupByTitle(host, 'Sub-agents'), 'Common rules');
  await click(agentRow.querySelector('.harness-row-trigger'));
  await setField(agentRow.querySelector('textarea[name="role-body-agent"]'), 'Edited agent rules');
  await click(buttonByText(agentRow, 'Save'));
  assert.deepEqual(
    calls.find(([cap]) => cap === 'saveInstructionFile'),
    [
      'saveInstructionFile',
      [{ group: 'role', id: 'agent', body: 'Edited agent rules', expectedRevision: 'role-agent-1' }],
    ]
  );

  await click(agentRow.querySelector('input[type="checkbox"]'));
  assert.deepEqual(
    calls.find(([cap]) => cap === 'saveHarnessMeta'),
    ['saveHarnessMeta', [{ disabledBlocks: ['role/agent'] }]]
  );
});
