import assert from 'node:assert/strict';
import test from 'node:test';

import React, { act } from 'react';
import { installTestDom } from '../test-support/test-dom.mjs';

const { dom, restore } = installTestDom(null, {
  html: '<!doctype html><html><body></body></html>',
  jsdom: { url: 'https://mixdog.test/', pretendToBeVisual: true },
  expose: ['HTMLElement', 'HTMLInputElement', 'HTMLTextAreaElement', 'Event', 'CustomEvent', 'MouseEvent', 'KeyboardEvent', 'Node', 'Element'],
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
const { WORKFLOW_AGENT_KIND } = await import('../../shared/core-src/runtime/shared/agent-route-config.mjs');
const { resetSidebarReferenceCache } = await import('../sidebar-reference-cache.ts');
const { HarnessFlowPanel } = await import('./harness-flow-panel.tsx');
const { HarnessRolesPanel } = await import('./harness-roles-panel.tsx');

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

function deferred() {
  let resolve;
  let reject;
  const promise = new Promise((res, rej) => {
    resolve = res;
    reject = rej;
  });
  return { promise, resolve, reject };
}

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

const buttonByText = (root, label) => [...root.querySelectorAll('button')].find((node) => node.textContent.trim() === label);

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

test('HarnessFlowPanel: instruction files select, no scope toggle, no reset footer, no path/omit hints', async (t) => {
  const calls = [];
  const context = makeContext({
    toolModules: { instructionFiles: 'agents' },
    instructionFiles: [
      makeFile('project', 'beta', 'Beta App', 'Use strict mode.', {
        custom: true,
        userOverride: true,
        modified: true,
        path: 'C:\\work\\beta',
      }),
      makeFile('project', 'common', 'Common', '', { custom: false, userOverride: false, modified: false }),
    ],
    workflows: [
      { id: 'default', name: 'Default', description: 'Built-in flow', source: 'built-in', active: true },
      { id: 'release', name: 'Release', description: 'Ship checks', source: 'user', active: false },
    ],
    async run(capability, args) {
      calls.push([capability, args]);
      return args[0];
    },
  });

  const { host } = await mountPanel(t, HarnessFlowPanel, context);

  // No new-task / current-session scope toggle and no reset footer.
  assert.doesNotMatch(host.textContent, /New task|Current session/i);
  assert.equal(host.querySelector('.harness-footer'), null);

  // Project instructions always list Common first, with no raw file path hints on rows.
  const projectGroup = groupByTitle(host, 'Project instructions');
  assert.deepEqual(
    [...projectGroup.querySelectorAll('.harness-row-title')].map((node) => node.textContent.trim()),
    ['Common instructions', 'Beta App']
  );
  assert.equal(projectGroup.textContent.includes('C:\\work\\beta'), false);
  assert.equal(projectGroup.textContent.includes('omit:'), false);
  assert.equal(projectGroup.querySelector('.harness-row-code'), null);

  // Instruction files select keeps exact AGENTS.md / CLAUDE.md names and calls setInstructionFiles.
  const selectTrigger = host.querySelector('button[aria-label="Project instruction files"]');
  assert.ok(selectTrigger);
  assert.match(selectTrigger.textContent, /AGENTS\.md/);
  await pickOpenSelect(selectTrigger, 'CLAUDE.md');
  assert.deepEqual(calls, [['setInstructionFiles', ['claude']]]);
});

test('HarnessFlowPanel: common project uses deleteProjectInstruction (never resetInstructionFile) and handles conflict', async (t) => {
  const calls = [];
  const notices = [];
  let commonState = makeFile('project', 'common', 'Common', 'Initial rule', {
    custom: false,
    userOverride: true,
    modified: true,
    revision: 'common-1',
  });
  let failNextSave = true;

  const context = makeContext({
    instructionFiles: [commonState],
    async run(capability, args) {
      calls.push([capability, args]);
      if (capability === 'saveProjectInstruction') {
        if (failNextSave) {
          failNextSave = false;
          commonState = makeFile('project', 'common', 'Common', 'Updated elsewhere', {
            custom: false,
            userOverride: true,
            modified: true,
            revision: 'common-2',
          });
          throw new Error('INSTRUCTION_FILE_CONFLICT: common changed');
        }
        commonState = makeFile('project', 'common', 'Common', args[0].body, {
          custom: false,
          userOverride: true,
          modified: true,
          revision: 'common-3',
        });
        return commonState;
      }
      if (capability === 'deleteProjectInstruction') {
        commonState = makeFile('project', 'common', 'Common', '', {
          custom: false,
          userOverride: false,
          modified: false,
          revision: 'common-4',
        });
        return { id: 'common', deleted: true, cleared: true };
      }
      if (capability === 'getInstructionFile') return commonState;
      return undefined;
    },
    notice(message, tone) {
      notices.push([message, tone]);
    },
  });

  const { host } = await mountPanel(t, HarnessFlowPanel, context);
  const commonRow = rowByTitle(host, 'Common instructions');
  await click(commonRow.querySelector('.harness-row-trigger'));

  // Common offers no Delete; its only way back is Reset to default.
  assert.equal(buttonByText(commonRow, 'Delete'), undefined);

  const textarea = commonRow.querySelector('textarea[name="project-body-common"]');
  await setField(textarea, 'My stale edit');
  await click(buttonByText(commonRow, 'Save'));
  assert.equal(notices.length, 1);
  assert.equal(notices[0][1], 'warn');
  assert.equal(commonRow.querySelector('textarea[name="project-body-common"]').value, 'Updated elsewhere');

  // Next save carries the reloaded revision common-2.
  await setField(commonRow.querySelector('textarea[name="project-body-common"]'), 'Merged edit');
  await click(buttonByText(commonRow, 'Save'));
  assert.deepEqual(
    calls.find(([cap, args]) => cap === 'saveProjectInstruction' && args[0].body === 'Merged edit'),
    ['saveProjectInstruction', [{ id: 'common', body: 'Merged edit', expectedRevision: 'common-2' }]]
  );

  // Resetting common clears it through deleteProjectInstruction and keeps the row mounted.
  await click(buttonByText(commonRow, 'Reset to default'));
  const dialog = document.body.querySelector('[role="alertdialog"]');
  assert.ok(dialog);
  assert.equal(dialog.querySelector('h3').textContent, 'Reset to default?');
  await click(buttonByText(dialog, 'Reset'));

  assert.ok(
    calls.some(([cap, args]) => cap === 'deleteProjectInstruction' && args[0] === 'common' && args[1] === 'common-3')
  );
  assert.equal(
    calls.some(([cap]) => cap === 'resetInstructionFile'),
    false
  );
  const afterClear = rowByTitle(host, 'Common instructions');
  assert.ok(afterClear, 'common row stays listed after clearing');
  assert.equal(afterClear.querySelector('textarea[name="project-body-common"]').value, '');
  assert.equal(buttonByText(afterClear, 'Clear'), undefined, 'cleared common hides Clear');
});

test('HarnessFlowPanel: add custom project from registered project picker and delete it', async (t) => {
  const calls = [];
  const context = makeContext({
    instructionFiles: [
      makeFile('project', 'common', 'Common', '', { custom: false, userOverride: false }),
      makeFile('project', 'existing', 'Existing', 'Keep', { custom: true, userOverride: true }),
    ],
    projects: [
      { name: 'existing', path: 'C:\\repo\\existing', alias: null },
      { name: 'My App', path: 'C:\\repo\\my-app', alias: 'My App Alias' },
    ],
    async run(capability, args) {
      calls.push([capability, args]);
      if (capability === 'saveProjectInstruction') {
        const draft = args[0];
        return makeFile('project', draft.id, draft.label || draft.id, draft.body, {
          custom: true,
          userOverride: true,
          modified: true,
          path: draft.projectPath,
          revision: `${draft.id}-1`,
        });
      }
      if (capability === 'deleteProjectInstruction') return { id: args[0], deleted: true, cleared: false };
      return undefined;
    },
  });

  const { host } = await mountPanel(t, HarnessFlowPanel, context);
  await click(host.querySelector('button[aria-label="Add project instruction"]'));
  const modal = document.body.querySelector('[role="dialog"]');
  assert.ok(modal);

  // Already-configured project is omitted from the picker.
  const projectSelect = modal.querySelector('button[aria-label="Project"]');
  await click(projectSelect);
  const optionTexts = [...document.body.querySelectorAll('[role="option"]')].map((node) => node.textContent.trim());
  assert.equal(optionTexts.includes('existing'), false);
  const targetOption = [...document.body.querySelectorAll('[role="option"]')].find(
    (node) => node.textContent.trim() === 'My App Alias'
  );
  await click(targetOption);

  assert.equal(modal.querySelector('input[name="new-project-label"]').value, 'My App Alias');
  assert.equal(modal.querySelector('input[name="new-project-id"]').value, 'my-app');
  assert.equal(modal.querySelector('input[name="new-project-path"]').value, 'C:\\repo\\my-app');

  await setField(modal.querySelector('textarea[name="new-project-body"]'), 'Run pnpm lint.');
  await click(buttonByText(modal, 'Add'));

  assert.deepEqual(calls[0], [
    'saveProjectInstruction',
    [
      {
        id: 'my-app',
        label: 'My App Alias',
        projectPath: 'C:\\repo\\my-app',
        body: 'Run pnpm lint.',
        expectedRevision: '',
      },
    ],
  ]);

  const createdRow = rowByTitle(host, 'My App Alias');
  assert.ok(createdRow);
  await click(createdRow.querySelector('.harness-row-trigger'));
  await setField(createdRow.querySelector('input[name="project-label-my-app"]'), 'My App Renamed');
  await setField(createdRow.querySelector('input[name="project-path-my-app"]'), 'C:\\repo\\my-app-2');
  await setField(createdRow.querySelector('textarea[name="project-body-my-app"]'), 'Run pnpm test.');
  await click(buttonByText(createdRow, 'Save'));
  assert.deepEqual(calls[1], [
    'saveProjectInstruction',
    [{ id: 'my-app', label: 'My App Renamed', projectPath: 'C:\\repo\\my-app-2', body: 'Run pnpm test.', expectedRevision: 'my-app-1' }],
  ]);

  await click(buttonByText(rowByTitle(host, 'My App Renamed'), 'Delete'));
  await click(buttonByText(document.body.querySelector('[role="alertdialog"]'), 'Delete'));

  assert.deepEqual(calls[2], ['deleteProjectInstruction', ['my-app', 'my-app-1']]);
  assert.equal(rowByTitle(host, 'My App Renamed'), undefined);

  // Manual Label entry auto-slugs ID via toHarnessSlug and blocks reserved/duplicate IDs.
  await click(host.querySelector('button[aria-label="Add project instruction"]'));
  const manualModal = document.body.querySelector('[role="dialog"]');
  await setField(manualModal.querySelector('input[name="new-project-label"]'), 'Docs Site!');
  assert.equal(manualModal.querySelector('input[name="new-project-id"]').value, 'docs-site');
  await setField(manualModal.querySelector('input[name="new-project-id"]'), 'common');
  assert.match(manualModal.querySelector('.harness-field-error').textContent, /reserved/i);
  assert.equal(buttonByText(manualModal, 'Add').disabled, true);
  await click(buttonByText(manualModal, 'Cancel'));
});

test('HarnessFlowPanel: project create sends expectedRevision "" and retains draft on collision', async (t) => {
  const calls = [];
  const context = makeContext({
    instructionFiles: [makeFile('project', 'common', 'Common', '', { custom: false, userOverride: false })],
    projects: [
      { name: 'My App', path: 'C:\\repo\\my-app', alias: 'My App Alias' },
      { name: 'Other App', path: 'C:\\repo\\other', alias: null },
    ],
    async run(capability, args) {
      calls.push([capability, args]);
      if (capability === 'saveProjectInstruction') {
        const draft = args[0];
        if (draft.id === 'my-app' || draft.id === 'raced-app') {
          throw new Error(`INSTRUCTION_FILE_CONFLICT: "${draft.id}" already exists`);
        }
        return makeFile('project', draft.id, draft.label || draft.id, draft.body, {
          custom: true,
          userOverride: true,
          modified: true,
          path: draft.projectPath,
          revision: `${draft.id}-1`,
        });
      }
      if (capability === 'getInstructionFile' && args[1] === 'my-app') {
        return makeFile('project', 'my-app', 'Remote App', 'Remote body', {
          custom: true,
          userOverride: true,
          modified: true,
          revision: 'remote-1',
        });
      }
      if (capability === 'getInstructionFile' && args[1] === 'raced-app') {
        throw new Error('offline');
      }
      return undefined;
    },
  });

  const { host } = await mountPanel(t, HarnessFlowPanel, context);
  await click(host.querySelector('button[aria-label="Add project instruction"]'));
  const modal = document.body.querySelector('[role="dialog"]');
  await pickOpenSelect(modal.querySelector('button[aria-label="Project"]'), 'My App Alias');
  await setField(modal.querySelector('textarea[name="new-project-body"]'), 'Local unsaved draft');
  await click(buttonByText(modal, 'Add'));

  assert.deepEqual(calls[0], [
    'saveProjectInstruction',
    [
      {
        id: 'my-app',
        label: 'My App Alias',
        projectPath: 'C:\\repo\\my-app',
        body: 'Local unsaved draft',
        expectedRevision: '',
      },
    ],
  ]);
  assert.ok(document.body.querySelector('[role="dialog"]'), 'modal stays open on collision');
  assert.equal(modal.querySelector('[role="alert"]').textContent, 'An instruction with this ID already exists.');
  assert.equal(buttonByText(modal, 'Add').disabled, true);
  assert.equal(modal.querySelector('input[name="new-project-label"]').value, 'My App Alias');
  assert.equal(modal.querySelector('input[name="new-project-id"]').value, 'my-app');
  assert.equal(modal.querySelector('input[name="new-project-path"]').value, 'C:\\repo\\my-app');
  assert.equal(modal.querySelector('textarea[name="new-project-body"]').value, 'Local unsaved draft');
  assert.match(modal.querySelector('button[aria-label="Project"]').textContent, /None/);
  assert.ok(rowByTitle(host, 'Remote App'));

  // Renaming ID clears collision notice, keeps draft, and retries create-only.
  await setField(modal.querySelector('input[name="new-project-id"]'), 'my-app-2');
  assert.equal(modal.querySelector('[role="alert"]'), null);
  assert.equal(buttonByText(modal, 'Add').disabled, false);
  await click(buttonByText(modal, 'Add'));
  assert.deepEqual(
    calls.filter(([cap]) => cap === 'saveProjectInstruction')[1],
    [
      'saveProjectInstruction',
      [
        {
          id: 'my-app-2',
          label: 'My App Alias',
          projectPath: 'C:\\repo\\my-app',
          body: 'Local unsaved draft',
          expectedRevision: '',
        },
      ],
    ]
  );
  assert.equal(document.body.querySelector('[role="dialog"]'), null);
  assert.ok(rowByTitle(host, 'My App Alias'));

  // Collision when getInstructionFile reload also fails keeps alert across body edits until ID changes.
  await click(host.querySelector('button[aria-label="Add project instruction"]'));
  const racedModal = document.body.querySelector('[role="dialog"]');
  await setField(racedModal.querySelector('input[name="new-project-label"]'), 'Raced App');
  await setField(racedModal.querySelector('textarea[name="new-project-body"]'), 'Keep my draft');
  await click(buttonByText(racedModal, 'Add'));
  assert.equal(racedModal.querySelector('[role="alert"]').textContent, 'An instruction with this ID already exists.');
  assert.equal(racedModal.querySelector('textarea[name="new-project-body"]').value, 'Keep my draft');
  await setField(racedModal.querySelector('textarea[name="new-project-body"]'), 'Keep my edited draft');
  assert.equal(racedModal.querySelector('[role="alert"]').textContent, 'An instruction with this ID already exists.');
  await click(buttonByText(racedModal, 'Cancel'));
});

test('HarnessFlowPanel: instructionFiles fails closed to Off for missing, unknown, or failed trust setting', async (t) => {
  const writes = [];
  const run = async (capability, args) => {
    writes.push([capability, args]);
    return undefined;
  };
  const triggerText = (host) => host.querySelector('button[aria-label="Project instruction files"]').textContent.trim();

  const { host, render } = await mountPanel(
    t,
    HarnessFlowPanel,
    makeContext({ toolModules: undefined, loadedSections: ['instructionFiles', 'harnessMeta'], run })
  );
  assert.equal(triggerText(host), 'Not used');

  await render(makeContext({ toolModules: {}, run }));
  assert.equal(triggerText(host), 'Not used');

  await render(makeContext({ toolModules: { instructionFiles: 'everything' }, run }));
  assert.equal(triggerText(host), 'Not used');

  await render(
    makeContext({ toolModules: { error: 'IPC timeout' }, loadedSections: ['instructionFiles', 'harnessMeta'], run })
  );
  assert.equal(triggerText(host), 'Not used');

  await render(
    makeContext({
      toolModules: { error: 'IPC timeout', instructionFiles: 'all' },
      loadedSections: ['instructionFiles', 'harnessMeta'],
      run,
    })
  );
  assert.equal(triggerText(host), 'Not used');
  assert.deepEqual(writes, []);
});

test('HarnessFlowPanel: workflow radio, lazy load with stale guard, save preserves untouched fields, custom delete & create', async (t) => {
  const calls = [];
  let workflows = [
    { id: 'default', name: 'Default', description: 'Built-in', source: 'built-in', overridesBuiltIn: true, active: true },
    { id: 'ship', name: 'Ship', description: 'Release flow', source: 'user', active: false },
  ];
  const firstLoad = deferred();
  const secondLoad = deferred();
  let shipLoads = 0;

  const context = makeContext({
    instructionFiles: [makeFile('project', 'common', 'Common', '')],
    invokeCapability: async ({ capability }) => {
      if (capability === 'listWorkflows') return { value: workflows };
      return { value: [] };
    },
    async run(capability, args, key, refresh, silent) {
      calls.push([capability, args, key, refresh, silent]);
      if (capability === 'setWorkflow') {
        workflows = workflows.map((wf) => ({ ...wf, active: wf.id === args[0] }));
        return args[0];
      }
      if (capability === 'getWorkflowPack') {
        if (args[0] === 'ship') {
          shipLoads += 1;
          return shipLoads === 1 ? firstLoad.promise : secondLoad.promise;
        }
        return { id: 'default', name: 'Default', description: 'Built-in', source: 'user', body: 'Override body', path: '/data/workflows/default/WORKFLOW.md' };
      }
      if (capability === 'saveWorkflowPack') return args[0];
      if (capability === 'deleteWorkflow') {
        workflows = workflows.filter((wf) => wf.id !== args[0]);
        return { id: args[0], deleted: true, revertedToBuiltIn: false };
      }
      if (capability === 'createWorkflow') {
        workflows = [...workflows, { id: 'qa', name: args[0].name, description: args[0].description, source: 'user', active: false }];
        return { id: 'qa', ...args[0], source: 'user' };
      }
      return undefined;
    },
  });

  const { host } = await mountPanel(t, HarnessFlowPanel, context);

  // Built-in modified workflow has Reset to default and NO Delete, and never shows its file path.
  const defaultRow = rowByTitle(host, 'Default');
  assert.match(defaultRow.textContent, /Modified/);
  await click(defaultRow.querySelector('.harness-row-trigger'));
  assert.ok(buttonByText(defaultRow, 'Reset to default'));
  assert.equal(buttonByText(defaultRow, 'Delete'), undefined);
  assert.equal(defaultRow.textContent.includes('WORKFLOW.md'), false);

  // Radio switches active workflow.
  const shipRow = rowByTitle(host, 'Ship');
  assert.match(shipRow.textContent, /Custom/);
  const shipRadio = shipRow.querySelector('input[type="radio"]');
  assert.equal(shipRadio.checked, false);
  await click(shipRadio);
  assert.deepEqual(calls.find(([cap]) => cap === 'setWorkflow')?.slice(0, 2), ['setWorkflow', ['ship']]);
  assert.equal(rowByTitle(host, 'Ship').querySelector('input[type="radio"]').checked, true);

  // Stale-request guard: collapse & re-expand before first getWorkflowPack settles.
  await click(shipRow.querySelector('.harness-row-trigger'));
  await click(shipRow.querySelector('.harness-row-trigger'));
  await click(shipRow.querySelector('.harness-row-trigger'));
  await act(async () => {
    firstLoad.resolve({ id: 'ship', name: 'Ship', description: 'Stale', body: 'STALE BODY', agents: ['worker'] });
    secondLoad.resolve({
      id: 'ship',
      name: 'Ship',
      description: 'Fresh',
      body: 'FRESH BODY',
      source: 'user',
      agents: ['worker', 'reviewer'],
      tags: ['release'],
    });
  });
  const loadCall = calls.find(([cap, args]) => cap === 'getWorkflowPack' && args[0] === 'ship');
  assert.deepEqual(loadCall, ['getWorkflowPack', ['ship'], 'workflow-load', false, true]);
  assert.equal(shipRow.querySelector('textarea[name="workflow-body-ship"]').value, 'FRESH BODY');

  // Save preserves untouched fields (agents, tags) and omits expectedRevision (unsupported by backend).
  await setField(shipRow.querySelector('textarea[name="workflow-body-ship"]'), 'UPDATED BODY');
  await click(buttonByText(shipRow, 'Save'));
  const saveCall = calls.find(([cap]) => cap === 'saveWorkflowPack');
  assert.deepEqual(saveCall[1][0], {
    id: 'ship',
    name: 'Ship',
    description: 'Fresh',
    body: 'UPDATED BODY',
    source: 'user',
    agents: ['worker', 'reviewer'],
    tags: ['release'],
  });
  assert.equal('expectedRevision' in saveCall[1][0], false);

  // Delete custom workflow.
  await click(buttonByText(shipRow, 'Delete'));
  await click(buttonByText(document.body.querySelector('[role="alertdialog"]'), 'Delete'));
  assert.deepEqual(calls.find(([cap]) => cap === 'deleteWorkflow')?.slice(0, 2), ['deleteWorkflow', ['ship']]);
  assert.equal(rowByTitle(host, 'Ship'), undefined);

  // Create workflow modal.
  await click(host.querySelector('button[aria-label="Add workflow"]'));
  const modal = document.body.querySelector('[role="dialog"]');
  await setField(modal.querySelector('input[name="new-workflow-name"]'), 'QA');
  await setField(modal.querySelector('input[name="new-workflow-description"]'), 'Verify fixes');
  await setField(modal.querySelector('textarea[name="new-workflow-body"]'), '# QA\n\nCheck everything.');
  await click(buttonByText(modal, 'Add'));
  assert.deepEqual(calls.find(([cap]) => cap === 'createWorkflow')?.slice(0, 2), [
    'createWorkflow',
    [{ name: 'QA', description: 'Verify fixes', body: '# QA\n\nCheck everything.' }],
  ]);
});

test('HarnessRolesPanel: 4 groups expanded, role reset without delete, master switches, no Explorer import', async (t) => {
  const calls = [];
  const roleFiles = [
    makeFile('role', 'lead', 'Lead', 'Lead body', { userOverride: true, modified: true, path: 'lead/LEAD.md' }),
    makeFile('role', 'lead-identity', 'Lead Identity', 'Identity body'),
    makeFile('role', 'lead-progress', 'Lead Progress', 'Progress body'),
    makeFile('role', 'bot', 'Bot', 'Bot body'),
    makeFile('role', 'bot-progress', 'Bot Progress', 'Bot progress body'),
    makeFile('role', 'mixy', 'Mixy', 'Mixy body'),
    makeFile('role', 'agent', 'Agent', 'Agent body'),
    makeFile('role', 'explorer', 'Explorer', 'Explorer body', { path: 'agent/EXPLORER.md' }),
  ];

  const context = makeContext({
    instructionFiles: roleFiles,
    agents: [
      { id: 'lead', name: 'Mixy', kind: 'bot', custom: true },
      { id: 'archived-bot', name: 'Archived', kind: 'bot', custom: true, archived: true },
      { id: 'research', label: 'Research Bot', kind: 'bot', custom: true, userOverride: true },
      { id: 'explore', label: 'Explore', locked: true, userOverride: false },
    ],
    async run(capability, args) {
      calls.push([capability, args]);
      if (capability === 'saveHarnessMeta') {
        return { disabledBlocks: args[0].disabledBlocks ?? [], order: {}, disabledTools: [] };
      }
      if (capability === 'resetInstructionFile') {
        return makeFile('role', 'lead', 'Lead', 'Default lead body', { userOverride: false, modified: false, revision: 'role-lead-2' });
      }
      if (capability === 'getAgentDefinition') {
        return {
          id: args[0],
          name: args[0] === 'explore' ? 'Explore' : 'Research Bot',
          description: '',
          body: 'Body text',
          persona: '',
          userOverride: args[0] !== 'explore',
          revision: `${args[0]}-1`,
        };
      }
      return undefined;
    },
  });

  const { host } = await mountPanel(t, HarnessRolesPanel, context);

  // All 4 groups rendered expanded simultaneously, with no filter dropdown.
  assert.deepEqual(
    [...host.querySelectorAll('.settings-group > header h3')].map((node) => node.textContent.trim()),
    ['Lead', 'Bots', 'Mixy', 'Sub-agents']
  );
  assert.equal(host.querySelector('select, [role="combobox"], .settings-select'), null);

  // Mixy (id: 'lead') and archived agents are excluded.
  assert.equal(rowByTitle(host, 'Archived'), undefined);
  const botsGroup = groupByTitle(host, 'Bots');
  assert.deepEqual(
    [...botsGroup.querySelectorAll('.harness-row-title')].map((node) => node.textContent.trim()),
    ['Common rules', 'Progress and reports', 'Research Bot']
  );
  assert.doesNotMatch(rowByTitle(botsGroup, 'Research Bot').textContent, /Modified/);
  // Explore shows once, as its read-only role row with the route switch.
  const explorerRow = rowByTitle(groupByTitle(host, 'Sub-agents'), 'Explore · Read-only');
  assert.ok(explorerRow);

  // No file path hints or omit: anywhere, and no import button on Explore.
  assert.equal(host.textContent.includes('lead/LEAD.md'), false);
  assert.equal(host.textContent.includes('EXPLORER.md'), false);
  assert.equal(host.textContent.includes('omit:'), false);
  await click(explorerRow.querySelector('.harness-row-trigger'));
  assert.doesNotMatch(explorerRow.textContent, /불러오기|Import/i);
  assert.equal(buttonByText(explorerRow, 'Delete'), undefined);
  assert.equal(buttonByText(explorerRow, 'Reset to default').disabled, true);

  // Role file with userOverride resets without Delete.
  const leadRow = rowByTitle(groupByTitle(host, 'Lead'), 'Common rules');
  await click(leadRow.querySelector('.harness-row-trigger'));
  assert.equal(buttonByText(leadRow, 'Delete'), undefined);
  await click(buttonByText(leadRow, 'Reset to default'));
  await click(buttonByText(document.body.querySelector('[role="alertdialog"]'), 'Reset'));
  assert.deepEqual(calls.find(([cap]) => cap === 'resetInstructionFile'), [
    'resetInstructionFile',
    ['role', 'lead', 'role-lead-1'],
  ]);

  // No group-wide switches: each role row has only its own switch.
  assert.equal(host.querySelector('input[type="checkbox"][aria-label="Lead group"]'), null);
  assert.equal(host.querySelector('input[type="checkbox"][aria-label="Mixy group"]'), null);
  const identitySwitch = rowByTitle(groupByTitle(host, 'Lead'), 'Identity').querySelector('input[type="checkbox"]');
  await click(identitySwitch);
  assert.deepEqual(calls.find(([cap]) => cap === 'saveHarnessMeta'), [
    'saveHarnessMeta',
    [{ disabledBlocks: ['role/lead-identity'] }],
  ]);
  assert.equal(
    calls.some(([cap]) => cap === 'saveAgentDefinition'),
    false
  );
  // Category footer Reset is enabled when a role file is disabled and calls resetHarnessCategory('roles').
  assert.equal(host.querySelector('.harness-footer button').disabled, false);

  // A bot is edited here but created and removed in Bots settings: no Delete, no Reset to default.
  const researchRow = rowByTitle(botsGroup, 'Research Bot');
  await click(researchRow.querySelector('.harness-row-trigger'));
  assert.equal(buttonByText(researchRow, 'Reset to default'), undefined);
  assert.equal(buttonByText(researchRow, 'Delete'), undefined);
});

test('HarnessRolesPanel: shipped starter resets (no delete), conflict reloads, save omits kind/route/avatar, custom create uses WORKFLOW_AGENT_KIND', async (t) => {
  const calls = [];
  const notices = [];
  let workerDef = {
    id: 'worker',
    name: 'Worker',
    description: 'General worker',
    body: 'Custom worker body',
    persona: 'Calm',
    kind: 'agent',
    custom: true,
    userOverride: true,
    noFileEdits: true,
    route: { provider: 'openai', model: 'gpt-5' },
    routeConfigured: false,
    avatar: { kind: 'mascot', color: '#5b9bff', species: 'labrador' },
    revision: 'rev-1',
    path: '/data/agents/worker/AGENT.md',
  };
  let agents = [
    { id: 'worker', label: 'Worker', custom: true, userOverride: true },
    { id: 'reviewer', label: 'Reviewer', custom: true, userOverride: false },
    { id: 'helper', label: 'Helper', kind: 'agent', custom: true, userOverride: true },
  ];
  let conflictOnce = true;

  const context = makeContext({
    instructionFiles: [makeFile('role', 'agent', 'Agent', 'Agent body')],
    invokeCapability: async ({ capability }) => {
      if (capability === 'listAgents') return { value: agents };
      return { value: [] };
    },
    async run(capability, args) {
      calls.push([capability, args]);
      if (capability === 'getAgentDefinition') {
        if (args[0] === 'worker') return workerDef;
        if (args[0] === 'reviewer') {
          return { id: 'reviewer', name: 'Reviewer', description: '', body: 'Review', persona: '', custom: true, userOverride: false, revision: 'r-1' };
        }
        return { id: 'helper', name: 'Helper', description: 'Custom', body: 'Help', persona: '', kind: 'agent', custom: true, userOverride: true, revision: 'h-1' };
      }
      if (capability === 'saveAgentDefinition') {
        if (args[0].id === 'worker' && conflictOnce) {
          conflictOnce = false;
          workerDef = { ...workerDef, body: 'Server worker body', revision: 'rev-2' };
          throw Object.assign(new Error('AGENT_DEFINITION_CONFLICT'), { code: 'AGENT_DEFINITION_CONFLICT' });
        }
        if (args[0].id === 'worker') {
          workerDef = { ...workerDef, ...args[0], revision: 'rev-3' };
          return workerDef;
        }
        agents = [...agents, { id: 'planner', label: args[0].name, kind: args[0].kind, custom: true, userOverride: true }];
        return { id: 'planner', ...args[0], revision: 'p-1' };
      }
      if (capability === 'resetAgentDefinition') {
        workerDef = { ...workerDef, body: 'Shipped worker body', persona: '', userOverride: false, revision: 'rev-0' };
        agents = agents.map((a) => (a.id === 'worker' ? { ...a, userOverride: false } : a));
        return workerDef;
      }
      if (capability === 'deleteAgentDefinition') {
        agents = agents.filter((a) => a.id !== args[0]);
        return { id: args[0], deleted: true };
      }
      return undefined;
    },
    notice(message, tone) {
      notices.push([message, tone]);
    },
  });

  const { host } = await mountPanel(t, HarnessRolesPanel, context);

  // Modified starter shows Modified; unmodified starter and custom agent do not.
  assert.match(rowByTitle(host, 'Worker').textContent, /Modified/);
  assert.doesNotMatch(rowByTitle(host, 'Reviewer').textContent, /Modified/);
  assert.doesNotMatch(rowByTitle(host, 'Helper').textContent, /Modified/);

  // Footer Reset is disabled when no role files are overridden or disabled.
  assert.equal(host.querySelector('.harness-footer button').disabled, true);

  // Expand worker: never shows AGENT.md path or Delete.
  const workerRow = rowByTitle(host, 'Worker');
  await click(workerRow.querySelector('.harness-row-trigger'));
  assert.equal(workerRow.textContent.includes('AGENT.md'), false);
  assert.equal(buttonByText(workerRow, 'Delete'), undefined);

  // Save hits conflict -> reloads server copy and warns.
  await setField(workerRow.querySelector('textarea[name="agent-body-worker"]'), 'Stale worker body');
  await click(buttonByText(workerRow, 'Save'));
  assert.equal(notices.length, 1);
  assert.equal(notices[0][1], 'warn');
  assert.equal(workerRow.querySelector('textarea[name="agent-body-worker"]').value, 'Server worker body');

  // Second save sends rev-2, keeps name/description/noFileEdits, omits kind/route/avatar.
  await setField(workerRow.querySelector('textarea[name="agent-persona-worker"]'), 'Direct');
  await setField(workerRow.querySelector('textarea[name="agent-body-worker"]'), 'Next worker body');
  await click(buttonByText(workerRow, 'Save'));
  const savedPayload = calls.filter(([cap]) => cap === 'saveAgentDefinition')[1][1][0];
  assert.deepEqual(savedPayload, {
    id: 'worker',
    name: 'Worker',
    description: 'General worker',
    noFileEdits: true,
    persona: 'Direct',
    body: 'Next worker body',
    expectedRevision: 'rev-2',
  });
  assert.equal('kind' in savedPayload, false);
  assert.equal('route' in savedPayload, false);
  assert.equal('avatar' in savedPayload, false);

  // Reset shipped starter calls resetAgentDefinition.
  await click(buttonByText(workerRow, 'Reset to default'));
  await click(buttonByText(document.body.querySelector('[role="alertdialog"]'), 'Reset'));
  assert.deepEqual(calls.find(([cap]) => cap === 'resetAgentDefinition'), ['resetAgentDefinition', ['worker']]);
  assert.equal(workerRow.querySelector('textarea[name="agent-body-worker"]').value, 'Shipped worker body');
  assert.equal(buttonByText(workerRow, 'Reset to default').disabled, true);

  // Delete custom sub-agent calls deleteAgentDefinition.
  const helperRow = rowByTitle(host, 'Helper');
  await click(helperRow.querySelector('.harness-row-trigger'));
  assert.equal(buttonByText(helperRow, 'Reset to default'), undefined);
  await click(buttonByText(helperRow, 'Delete'));
  await click(buttonByText(document.body.querySelector('[role="alertdialog"]'), 'Delete'));
  assert.deepEqual(calls.find(([cap]) => cap === 'deleteAgentDefinition'), ['deleteAgentDefinition', ['helper']]);
  assert.equal(rowByTitle(host, 'Helper'), undefined);

  // Add custom sub-agent sends kind: WORKFLOW_AGENT_KIND.
  await click(host.querySelector('button[aria-label="Add agent role"]'));
  const modal = document.body.querySelector('[role="dialog"]');
  await setField(modal.querySelector('input[name="new-agent-name"]'), 'Planner');
  await setField(modal.querySelector('input[name="new-agent-description"]'), 'Plans milestones');
  await setField(modal.querySelector('textarea[name="new-agent-persona"]'), 'Concise');
  await setField(modal.querySelector('textarea[name="new-agent-body"]'), 'Draft clear plans.');
  await click(buttonByText(modal, 'Add'));
  assert.deepEqual(calls.filter(([cap]) => cap === 'saveAgentDefinition')[2][1][0], {
    name: 'Planner',
    description: 'Plans milestones',
    persona: 'Concise',
    body: 'Draft clear plans.',
    kind: WORKFLOW_AGENT_KIND,
  });

  // Unmodified shipped starter reviewer has disabled Reset to default and no Delete.
  const reviewerRow = rowByTitle(host, 'Reviewer');
  await click(reviewerRow.querySelector('.harness-row-trigger'));
  assert.equal(buttonByText(reviewerRow, 'Reset to default').disabled, true);
  assert.equal(buttonByText(reviewerRow, 'Delete'), undefined);
});
