import assert from 'node:assert/strict';
import test from 'node:test';

import React, { act } from 'react';
import { installTestDom } from '../test-support/test-dom.mjs';

const { dom, restore } = installTestDom(null, {
  html: '<!doctype html><html><body><main></main></body></html>',
  jsdom: { url: 'https://mixdog.test/' },
  expose: [
    'HTMLElement',
    'HTMLInputElement',
    'HTMLTextAreaElement',
    'HTMLButtonElement',
    'Event',
    'MouseEvent',
    'PointerEvent',
    'KeyboardEvent',
    'Node',
    'Element',
  ],
  actEnvironment: false,
});
test.after(restore);
globalThis.React = React;
globalThis.IS_REACT_ACT_ENVIRONMENT = true;
window.matchMedia ??= () => ({ matches: false, addEventListener() {}, removeEventListener() {} });
window.mixdogDesktop = { setTitleBarDimmed() {}, rendererDiagnostic() {} };

const { createRoot } = await import('react-dom/client');
const { HarnessSystemPanel } = await import('./harness-system-panel.tsx');
const { HarnessModelPanel } = await import('./harness-model-panel.tsx');
const { HarnessToolsPanel } = await import('./harness-tools-panel.tsx');
const { HarnessOutputStylePanel, HarnessDelegationPanel } = await import('./harness-style-mode-panels.tsx');
const { prefetchHarnessTools } = await import('./harness-state.ts');

const makeFile = (group, id, body, extra = {}) => ({
  group,
  id,
  label: extra.label ?? id,
  body,
  defaultBody: extra.defaultBody ?? body,
  userOverride: extra.userOverride ?? false,
  modified: extra.modified ?? false,
  revision: extra.revision ?? `${id}-1`,
  ...extra,
});

function makeContext(overrides = {}) {
  return {
    api: {},
    data: {
      instructionFiles: [],
      harnessMeta: { disabledBlocks: [], order: {}, disabledTools: [] },
      __loadedSections: ['instructionFiles', 'harnessMeta', 'profile', 'outputStyles', 'orchestrationMode'],
      ...(overrides.data ?? {}),
    },
    snapshot: overrides.snapshot ?? null,
    pending: '',
    async run() {
      return undefined;
    },
    async refreshExtensions() {},
    async refreshHarness() {},
    async route() {},
    async setFast() {},
    confirm() {},
    notice() {},
    updaterState: { status: 'idle' },
    async checkDesktopUpdate() {},
    async installDesktopUpdate() {},
    ...overrides,
    ...(overrides.data
      ? {
          data: {
            instructionFiles: [],
            harnessMeta: { disabledBlocks: [], order: {}, disabledTools: [] },
            __loadedSections: ['instructionFiles', 'harnessMeta', 'profile', 'outputStyles', 'orchestrationMode'],
            ...overrides.data,
          },
        }
      : {}),
  };
}

async function mountPanel(ctx, Component, initialContext) {
  const host = document.createElement('div');
  document.body.append(host);
  const root = createRoot(host);
  const render = (nextContext) =>
    act(async () => {
      root.render(React.createElement(Component, nextContext));
    });
  await render(initialContext);
  ctx.after(async () => {
    await act(async () => root.unmount());
    host.remove();
    for (const node of document.querySelectorAll('.mx-dialog-layer, .mx-menu')) node.remove();
  });
  return { host, render };
}
async function click(node) {
  assert.ok(node, 'expected element to click');
  await act(async () => {
    node.dispatchEvent(new window.MouseEvent('click', { bubbles: true, cancelable: true }));
  });
}

async function pointerOpen(combobox) {
  assert.ok(combobox, 'expected combobox to open');
  await act(async () => {
    combobox.dispatchEvent(new window.MouseEvent('click', { bubbles: true, cancelable: true, detail: 0 }));
  });
}

async function setControlValue(node, value) {
  assert.ok(node, 'expected input/textarea');
  const proto =
    node.tagName === 'TEXTAREA' ? dom.window.HTMLTextAreaElement.prototype : dom.window.HTMLInputElement.prototype;
  const setter = Object.getOwnPropertyDescriptor(proto, 'value').set;
  await act(async () => {
    setter.call(node, value);
    node.dispatchEvent(new dom.window.Event('input', { bubbles: true }));
    node.dispatchEvent(new dom.window.Event('change', { bubbles: true }));
  });
}

const findButton = (root, text) =>
  [...root.querySelectorAll('button')].find((node) => node.textContent.trim() === text);
const findGroup = (root, title) =>
  [...root.querySelectorAll('.settings-group')].find(
    (group) => group.querySelector('header h3')?.textContent === title
  );
const rowTitles = (root) => [...root.querySelectorAll('.harness-row-title')].map((node) => node.textContent);
// Mirrors the core: a listed tool has a default loading for every class it is not fixed off in.
const withLoading = (tools) =>
  tools.map((tool) =>
    tool.automatic || tool.defaultLoading
      ? tool
      : {
          ...tool,
          defaultLoading: Object.fromEntries(
            ['lead', 'bot', 'agent', 'readonlyAgent']
              .filter((toolClass) => !tool.classLocked?.includes(toolClass))
              .map((toolClass) => [toolClass, 'eager'])
          ),
        }
  );

function assertNoLeakage(root, forbiddenPaths = []) {
  const text = root.textContent || '';
  assert.doesNotMatch(text, /\bomit:/i, 'must not render raw omit: directive');
  for (const forbidden of forbiddenPaths) {
    assert.ok(!text.includes(forbidden), `must not render path hint: ${forbidden}`);
  }
}

test('HarnessSystemPanel: language change, ordering, toggles, edit/cancel/reset, conflict reload, and no path hints', async (ctx) => {
  const calls = [];
  const notices = [];
  let failConflict = false;
  const files = [
    makeFile('shared', '05-tool-calls', 'Call tools in parallel.', {
      label: 'Tool Calls',
      path: '/secret/rules/shared/05-tool-calls.md',
      revision: 'tc-1',
      tools: ['recall', 'memory'],
    }),
    makeFile('shared', '10-workflow', 'Follow workflow.', {
      label: 'Tool Workflow',
      userOverride: true,
      modified: true,
      path: '/secret/rules/shared/10-workflow.md',
      revision: 'wf-1',
    }),
  ];
  const context = makeContext({
    data: {
      profile: {
        language: 'en',
        languages: [
          { id: 'system', label: 'System (locale)' },
          { id: 'en', label: 'English' },
          { id: 'ko', label: 'Korean' },
        ],
      },
      instructionFiles: files,
      harnessMeta: { disabledBlocks: [], order: { shared: ['10-workflow', '05-tool-calls'] }, disabledTools: [] },
    },
    async run(capability, args) {
      calls.push([capability, args]);
      if (capability === 'saveHarnessMeta') {
        return {
          disabledBlocks: args[0].disabledBlocks ?? [],
          order: args[0].order ?? { shared: ['10-workflow', '05-tool-calls'] },
          disabledTools: [],
        };
      }
      if (capability === 'saveInstructionFile') {
        if (failConflict) throw new Error('INSTRUCTION_FILE_CONFLICT: stale');
        return makeFile('shared', args[0].id, args[0].body, {
          label: 'Tool Calls',
          userOverride: true,
          modified: true,
          revision: 'tc-2',
        });
      }
      if (capability === 'getInstructionFile') {
        return makeFile('shared', '05-tool-calls', 'Server latest text.', {
          label: 'Tool Calls',
          userOverride: true,
          modified: true,
          revision: 'tc-3',
        });
      }
      if (capability === 'resetInstructionFile') {
        return makeFile('shared', '10-workflow', 'Follow workflow.', {
          label: 'Tool Workflow',
          userOverride: false,
          modified: false,
          revision: 'wf-2',
        });
      }
      return { ok: true };
    },
    notice(message, tone) {
      notices.push([message, tone]);
    },
  });

  const { host } = await mountPanel(ctx, HarnessSystemPanel, context);
  assert.deepEqual(rowTitles(host), ['Tool Workflow', 'Tool calls']);
  assertNoLeakage(host, ['/secret/rules/shared/05-tool-calls.md', '05-tool-calls.md', '10-workflow.md']);
  const blocks = [...host.querySelectorAll('.harness-block')];
  assert.equal(blocks[0].querySelector('.harness-row-code'), null);
  assert.equal(blocks[1].querySelector('.harness-row-code')?.textContent, 'recall, memory');
  assert.deepEqual(
    blocks.map((node) => node.querySelector('.harness-row > .settings-status-text')?.textContent),
    [undefined, undefined]
  );

  // Change language via SelectRow -> OpenSelect
  const langCombo = host.querySelector('button[role="combobox"][aria-label="Language"]');
  await pointerOpen(langCombo);
  const koOption = [...document.querySelectorAll('[role="option"]')].find((node) =>
    node.textContent.includes('Korean')
  );
  await click(koOption);
  assert.deepEqual(calls.at(-1), ['setProfile', [{ language: 'ko' }]]);

  // Toggle a single row off; there is no group-wide switch
  const workflowSwitch = host.querySelector('input[type="checkbox"][aria-label="Tool Workflow"]');
  assert.equal(workflowSwitch.checked, true);
  await click(workflowSwitch);
  assert.deepEqual(calls.at(-1), ['saveHarnessMeta', [{ disabledBlocks: ['shared/10-workflow'] }]]);
  assert.equal(host.querySelector('input[type="checkbox"][aria-label="System rules"]'), null);

  // The grip moves Tool calls up ahead of Tool Workflow from the keyboard
  const grip = host.querySelector('button.harness-system-grip[aria-label="Move Tool calls"]');
  await act(async () => {
    grip.dispatchEvent(new window.KeyboardEvent('keydown', { key: 'ArrowUp', altKey: true, bubbles: true }));
  });
  assert.deepEqual(calls.at(-1), ['saveHarnessMeta', [{ order: { shared: ['05-tool-calls', '10-workflow'] } }]]);

  // Non-overridden row has NO Reset to default and NO Delete
  const toolCallsTrigger = [...host.querySelectorAll('.harness-row-trigger')].find((node) =>
    node.textContent.includes('Tool calls')
  );
  await click(toolCallsTrigger);
  const toolCallsBlock = toolCallsTrigger.closest('.harness-block');
  assert.equal(findButton(toolCallsBlock, 'Reset to default'), undefined);
  assert.equal(findButton(toolCallsBlock, 'Delete'), undefined);
  const textarea = toolCallsBlock.querySelector('textarea');
  await setControlValue(textarea, 'Updated draft');
  await click(findButton(toolCallsBlock, 'Save'));
  assert.deepEqual(calls.at(-1), [
    'saveInstructionFile',
    [{ group: 'shared', id: '05-tool-calls', body: 'Updated draft', expectedRevision: 'tc-1' }],
  ]);
  assert.equal(findButton(toolCallsBlock, 'Save').disabled, true, 'draft clean after save');

  // Conflict reload syncs draft and baseRevision
  failConflict = true;
  await setControlValue(textarea, 'Conflicting draft');
  await click(findButton(toolCallsBlock, 'Save'));
  assert.equal(textarea.value, 'Server latest text.');
  assert.equal(notices.length, 1);
  assert.equal(notices[0][1], 'warn');
  failConflict = false;
  await setControlValue(textarea, 'Reapplied draft');
  await click(findButton(toolCallsBlock, 'Save'));
  assert.equal(calls.at(-1)[1][0].expectedRevision, 'tc-3');

  // Cancel resets draft and collapses
  await setControlValue(textarea, 'Discard me');
  await click(findButton(toolCallsBlock, 'Cancel'));
  assert.equal(toolCallsBlock.querySelector('textarea'), null);

  // Overridden row shows Reset to default (and NO Delete)
  const workflowTrigger = [...host.querySelectorAll('.harness-row-trigger')].find((node) =>
    node.textContent.includes('Tool Workflow')
  );
  await click(workflowTrigger);
  const workflowBlock = workflowTrigger.closest('.harness-block');
  assert.equal(findButton(workflowBlock, 'Delete'), undefined);
  await click(findButton(workflowBlock, 'Reset to default'));
  const confirmDialog = document.querySelector('[role="alertdialog"]');
  await click(findButton(confirmDialog, 'Reset'));
  assert.deepEqual(calls.at(-1), ['resetInstructionFile', ['shared', '10-workflow', 'wf-1']]);
  assert.equal(findButton(workflowBlock, 'Reset to default'), undefined);
});

test('HarnessSystemPanel: + adds a custom rule at the end; a custom rule edits its title and body inline, shows its badge, and deletes after confirm', async (ctx) => {
  const calls = [];
  const notices = [];
  let deleteConflict = false;
  const shipped = makeFile('shared', '05-tool-calls', 'Call tools in parallel.', {
    label: 'Tool Calls',
    userOverride: true,
    modified: true,
  });
  const custom = makeFile('shared', 'user-commit', 'Commit in Korean.', {
    label: 'Korean commits',
    custom: true,
    modified: true,
    revision: 'uc-1',
  });
  const context = makeContext({
    data: { instructionFiles: [custom, shipped] },
    async run(capability, args) {
      calls.push([capability, args]);
      if (capability === 'saveSystemRule') {
        const { id = 'user-new', label, body } = args[0];
        return makeFile('shared', id, body, { label, custom: true, revision: `${id}-2` });
      }
      if (capability === 'deleteSystemRule') {
        if (deleteConflict) throw new Error('INSTRUCTION_FILE_CONFLICT: stale');
        return { id: args[0], deleted: true };
      }
      if (capability === 'getInstructionFile') {
        return makeFile('shared', args[1], 'Recreated elsewhere.', {
          label: 'Commits in Korean',
          custom: true,
          revision: 'uc-3',
        });
      }
      return undefined;
    },
    notice(message, tone) {
      notices.push([message, tone]);
    },
  });
  const { host } = await mountPanel(ctx, HarnessSystemPanel, context);
  const block = (title) =>
    [...host.querySelectorAll('.harness-block')].find(
      (node) => node.querySelector('.harness-row-title')?.textContent === title
    );
  const badges = (title) => [...block(title).querySelectorAll('.mx-chip')].map((node) => node.textContent);
  assert.deepEqual(rowTitles(host), ['Korean commits', 'Tool calls'], 'custom rules sit among shipped rules');
  assert.deepEqual(badges('Korean commits'), ['Custom'], 'a custom rule is never marked modified');
  assert.equal(badges('Tool calls').includes('Custom'), false);
  assert.ok(block('Korean commits').querySelector('button.harness-system-grip[aria-label="Move Korean commits"]'));

  // Shipped rows keep Reset to default and never offer Delete.
  await click(block('Tool calls').querySelector('.harness-row-trigger'));
  assert.ok(findButton(block('Tool calls'), 'Reset to default'));
  assert.equal(findButton(block('Tool calls'), 'Delete'), undefined);
  assert.equal(block('Tool calls').querySelector('input[name="system-rule-label"]'), null);

  // + opens the add dialog; it saves title and body with no id, and the new rule lands last.
  const addButton = findGroup(host, 'System rules').querySelector('button[aria-label="Add system rule"]');
  await click(addButton);
  const dialog = document.querySelector('[role="dialog"]');
  assert.equal(dialog.querySelector('h2')?.textContent, 'Add system rule');
  assert.equal(dialog.querySelector('footer .harness-core-model-note')?.textContent, 'Applies from the next request');
  await click(findButton(dialog, 'Add'));
  assert.ok(dialog.textContent.includes('Enter a title.'));
  await setControlValue(dialog.querySelector('input[name="system-rule-label"]'), '  Short answers ');
  await setControlValue(dialog.querySelector('textarea[name="system-rule-body"]'), 'Answer briefly.');
  await click(findButton(dialog, 'Add'));
  assert.deepEqual(calls.filter(([capability]) => capability === 'saveSystemRule').at(-1), [
    'saveSystemRule',
    [{ label: 'Short answers', body: 'Answer briefly.' }],
  ]);
  assert.equal(document.querySelector('[role="dialog"]'), null);
  assert.deepEqual(rowTitles(host), ['Korean commits', 'Tool calls', 'Short answers']);

  // A custom rule edits its title and body inline, with Delete where shipped rules show Reset to default.
  await click(block('Korean commits').querySelector('.harness-row-trigger'));
  const customBlock = block('Korean commits');
  assert.equal(findButton(customBlock, 'Reset to default'), undefined);
  assert.ok(findButton(customBlock, 'Delete'));
  assert.equal(customBlock.querySelector('.harness-editor .mx-field-label')?.textContent, 'Title');
  await setControlValue(customBlock.querySelector('input[name="system-rule-label"]'), 'Commits in Korean');
  assert.equal(findButton(customBlock, 'Save').disabled, false, 'a title edit alone is saveable');
  await setControlValue(customBlock.querySelector('input[name="system-rule-label"]'), ' ');
  assert.equal(findButton(customBlock, 'Save').disabled, true, 'an empty title cannot save');
  await setControlValue(customBlock.querySelector('input[name="system-rule-label"]'), 'Commits in Korean');
  await click(findButton(customBlock, 'Save'));
  assert.deepEqual(calls.at(-1), [
    'saveSystemRule',
    [{ id: 'user-commit', label: 'Commits in Korean', body: 'Commit in Korean.', expectedRevision: 'uc-1' }],
  ]);

  // A confirm that lost to a change elsewhere keeps the rule, loads the latest text and warns.
  deleteConflict = true;
  await click(findButton(block('Commits in Korean'), 'Delete'));
  const staleConfirm = document.querySelector('[role="alertdialog"]');
  assert.equal(staleConfirm.querySelector('h2')?.textContent, 'Delete custom rule?');
  await click(findButton(staleConfirm, 'Delete'));
  assert.deepEqual(
    calls.filter(([capability]) => capability === 'deleteSystemRule').at(-1),
    ['deleteSystemRule', ['user-commit', 'user-commit-2']],
    'the delete names the revision the user confirmed'
  );
  assert.deepEqual(notices.at(-1)?.[1], 'warn');
  assert.equal(block('Commits in Korean').querySelector('textarea').value, 'Recreated elsewhere.');

  deleteConflict = false;
  await click(findButton(block('Commits in Korean'), 'Delete'));
  await click(findButton(document.querySelector('[role="alertdialog"]'), 'Delete'));
  assert.deepEqual(calls.at(-1), ['deleteSystemRule', ['user-commit', 'uc-3']]);
  assert.deepEqual(rowTitles(host), ['Tool calls', 'Short answers']);
});

test('HarnessSystemPanel: a dragged rule is held itself while a line marks where it lands, an off-list drop is refused, Escape cancels, Alt+Arrow keeps focus while saving', async (ctx) => {
  const calls = [];
  const files = ['alpha', 'beta', 'gamma'].map((id) => makeFile('shared', id, `${id} body`, { label: id }));
  const context = makeContext({
    data: { instructionFiles: files },
    async run(capability, args) {
      calls.push([capability, args]);
      if (capability === 'saveHarnessMeta')
        return { disabledBlocks: [], order: args[0].order ?? {}, disabledTools: [] };
      return { ok: true };
    },
  });
  const { host, render } = await mountPanel(ctx, HarnessSystemPanel, context);
  const rect = (top, height, width = 300) => ({ top, height, bottom: top + height, left: 0, right: width, width });
  const blocks = () => [...host.querySelectorAll('.harness-block')];
  // alpha stands open (an editor under its head); each rule sits below the ones before it.
  const heightOf = (block) => (block.querySelector('.harness-row-title').textContent === 'alpha' ? 120 : 40);
  const topOf = (block) =>
    blocks()
      .slice(0, blocks().indexOf(block))
      .reduce((sum, before) => sum + heightOf(before), 0);
  blocks()[0].parentElement.getBoundingClientRect = () => rect(0, 200);
  for (const block of blocks()) block.getBoundingClientRect = () => rect(topOf(block), heightOf(block));
  window.HTMLElement.prototype.setPointerCapture = () => {};
  window.HTMLElement.prototype.releasePointerCapture = () => {};
  const pointer = (type, clientX, clientY) => {
    const event = new window.MouseEvent(type, {
      bubbles: true,
      cancelable: true,
      clientX,
      clientY,
      button: 0,
      buttons: type === 'pointerup' ? 0 : 1,
    });
    Object.defineProperty(event, 'pointerId', { value: 1 });
    Object.defineProperty(event, 'pointerType', { value: 'mouse' });
    return event;
  };
  const fire = (node, event) => act(async () => node.dispatchEvent(event));
  const grip = (title) => host.querySelector(`button.harness-system-grip[aria-label="Move ${title}"]`);
  const titleOf = (block) => block.querySelector('.harness-row-title').textContent;
  /** The held rule, the rule the line stands at and what the pointer carries. */
  const marks = () => [
    blocks()
      .filter((block) => block.dataset.reordering)
      .map(titleOf),
    blocks()
      .filter((block) => block.dataset.dropPosition)
      .map((block) => `${block.dataset.dropPosition} ${titleOf(block)}`),
    [...document.querySelectorAll('.drag-lift-item')].map(titleOf),
  ];
  const NO_MARKS = [[], [], []];
  const orderSaves = () => calls.filter(([capability]) => capability === 'saveHarnessMeta');
  const arrowUp = (title) =>
    fire(grip(title), new window.KeyboardEvent('keydown', { key: 'ArrowUp', altKey: true, bubbles: true }));

  // gamma (40px) rises past the open alpha (120px): the slot comes from the rows' own heights.
  assert.equal(grip('gamma').dataset.dragHandle, 'grip touch');
  await fire(grip('gamma'), pointer('pointerdown', 10, 170));
  await fire(grip('gamma'), pointer('pointermove', 10, 50));
  assert.deepEqual(marks(), [['gamma'], ['before alpha'], ['gamma']]);
  assert.equal(grip('gamma').dataset.dragging, 'true', 'the grip holds the pointer');
  await fire(grip('gamma'), pointer('pointerup', 10, 50));
  assert.deepEqual(orderSaves(), [['saveHarnessMeta', [{ order: { shared: ['gamma', 'alpha', 'beta'] } }]]]);
  assert.deepEqual(rowTitles(host), ['gamma', 'alpha', 'beta']);
  assert.deepEqual(marks(), NO_MARKS);

  await fire(grip('beta'), pointer('pointerdown', 10, 170));
  await fire(grip('beta'), pointer('pointermove', 10, 10));
  assert.deepEqual(marks()[1], ['before gamma']);
  await fire(grip('beta'), pointer('pointermove', 420, 10));
  await act(async () => new Promise((resolve) => requestAnimationFrame(resolve)));
  assert.equal(grip('beta').dataset.dragInvalid, '', 'off the list the held grip shows not-allowed');
  assert.deepEqual(marks()[1], [], 'a refused drop has no line');
  await fire(grip('beta'), pointer('pointerup', 420, 10));
  assert.equal(orderSaves().length, 1, 'an off-list drop keeps the order');
  assert.equal(grip('beta').dataset.dragInvalid, undefined);

  await fire(grip('beta'), pointer('pointerdown', 10, 170));
  await fire(grip('beta'), pointer('pointermove', 10, 10));
  await fire(document.body, new window.KeyboardEvent('keydown', { key: 'Escape', bubbles: true }));
  assert.deepEqual(marks(), NO_MARKS);
  await fire(grip('beta'), pointer('pointerup', 10, 10));
  assert.equal(orderSaves().length, 1, 'a cancelled drag keeps the order');

  // The order saves optimistically: while it saves the grip stays live and focused for the next move.
  await act(async () => grip('beta').focus());
  await arrowUp('beta');
  assert.deepEqual(orderSaves().at(-1), ['saveHarnessMeta', [{ order: { shared: ['gamma', 'beta', 'alpha'] } }]]);
  await render({ ...context, pending: 'harness-meta' });
  assert.equal(grip('beta').disabled, false);
  assert.equal(document.activeElement === grip('beta'), true, 'focus stays on the moved rule');
  await arrowUp('beta');
  assert.deepEqual(orderSaves().at(-1), ['saveHarnessMeta', [{ order: { shared: ['beta', 'gamma', 'alpha'] } }]]);
  assert.equal(document.activeElement === grip('beta'), true);
  await render(context);

  // Grabbed by the top of its grip and dragged down past the next rule's middle.
  await fire(grip('beta'), pointer('pointerdown', 10, 5));
  await fire(grip('beta'), pointer('pointermove', 10, 60));
  assert.deepEqual(marks()[1], ['after gamma']);
  await fire(grip('beta'), pointer('pointerup', 10, 60));
  assert.deepEqual(orderSaves().at(-1), ['saveHarnessMeta', [{ order: { shared: ['gamma', 'beta', 'alpha'] } }]]);
});

test('HarnessSystemPanel: a rule cannot be reordered while a category reset is in flight', async (ctx) => {
  const calls = [];
  let finishReset;
  const files = ['alpha', 'beta'].map((id) => makeFile('shared', id, `${id} body`, { label: id }));
  const context = makeContext({
    data: {
      instructionFiles: files,
      harnessMeta: { disabledBlocks: [], order: { shared: ['beta', 'alpha'] }, disabledTools: [] },
    },
    async run(capability, args) {
      calls.push([capability, args]);
      if (capability === 'resetHarnessCategory') {
        await new Promise((resolve) => (finishReset = resolve));
        return { category: 'system', removed: [], meta: { disabledBlocks: [], order: {}, disabledTools: [] } };
      }
      if (capability === 'saveHarnessMeta')
        return { disabledBlocks: [], order: args[0].order ?? {}, disabledTools: [] };
      return undefined;
    },
  });
  const { host } = await mountPanel(ctx, HarnessSystemPanel, context);
  const grip = (title) => host.querySelector(`button.harness-system-grip[aria-label="Move ${title}"]`);
  assert.deepEqual(rowTitles(host), ['beta', 'alpha']);
  await click(findButton(host, 'Reset'));
  await click(findButton(document.querySelector('[role="alertdialog"]'), 'Reset'));
  assert.equal(typeof finishReset, 'function', 'the reset is in flight');

  // A save queued behind the reset would write the pre-reset order back over it.
  assert.equal(grip('alpha').disabled, true);
  await act(async () =>
    grip('alpha').dispatchEvent(new window.KeyboardEvent('keydown', { key: 'ArrowUp', altKey: true, bubbles: true }))
  );
  assert.deepEqual(
    calls.filter(([capability]) => capability === 'saveHarnessMeta'),
    []
  );

  await act(async () => finishReset());
  assert.deepEqual(rowTitles(host), ['alpha', 'beta'], 'the reset order shows');
  assert.equal(grip('alpha').disabled, false);
});

test('HarnessSystemPanel: preview opens from Common settings, shows the whole Lead prompt with tools, and Back keeps the unsaved draft', async (ctx) => {
  const calls = [];
  const file = makeFile('shared', '05-tool-calls', 'Original', { label: 'Tool Calls' });
  const context = makeContext({
    data: { models: [], instructionFiles: [file] },
    async run(capability, args) {
      calls.push([capability, args]);
      if (capability === 'previewHarness') {
        return {
          text: 'Preview text',
          blocks: { base: 'Preview text' },
          tools: {
            immediate: [{ name: 'read', description: 'Read a file.', inputSchema: { type: 'object' } }],
            deferred: [],
          },
        };
      }
      return undefined;
    },
  });
  const { host } = await mountPanel(ctx, HarnessSystemPanel, context);
  assert.equal(host.querySelector('.harness-toolbar'), null, 'no reorder/preview toolbar');
  assert.equal(findButton(host, 'Reorder'), undefined);
  assert.equal(host.querySelector('input[type="checkbox"][aria-label="System rules"]'), null, 'no group switch');
  await click(host.querySelector('.harness-row-trigger'));
  await setControlValue(host.querySelector('textarea'), 'Draft body');

  const previewButton = findButton(findGroup(host, 'Common settings'), 'Preview');
  assert.equal(previewButton.textContent.trim(), 'Preview');
  await click(previewButton);
  assert.ok(host.querySelector('textarea')?.closest('[hidden]'));
  assert.ok(host.querySelector('.harness-system-preview-code').textContent.includes('Preview text'));

  const code = host.querySelector('.harness-system-preview-code').textContent;
  assert.ok(code.indexOf('Preview text') < code.indexOf('"name": "read"'), 'prompt first, then tools');
  assert.equal(host.querySelector('.harness-system-preview [role="combobox"], .harness-system-preview select'), null);
  assert.equal(host.querySelector('.harness-system-preview input'), null);
  assert.deepEqual(
    calls.filter(([capability]) => capability === 'previewHarness'),
    [['previewHarness', [{ role: 'lead' }]]]
  );
  await click(host.querySelector('.harness-system-preview button[aria-label="Back"]'));
  assert.equal(host.querySelector('textarea').closest('[hidden]'), null);
  assert.equal(host.querySelector('textarea').value, 'Draft body');
});

test('HarnessToolsPanel: mockup groups/labels, no category switches/delete/preview, automatic badge, per-tool toggle, reset, excerpts', async (ctx) => {
  const calls = [];
  const context = makeContext({
    api: {
      async invokeCapability(request) {
        if (request.capability === 'listHarnessTools') {
          return {
            value: withLoading([
              { id: 'load_tool', group: 'bridge', automatic: true, disabled: false, featureBlocked: false },
              { id: 'Agent', group: 'other', automatic: false, disabled: false, featureBlocked: false },
              { id: 'mcp__gmail__send_email', group: 'mcp', automatic: false, disabled: false, featureBlocked: false },
              { id: 'read', group: 'files', automatic: false, disabled: false, featureBlocked: false },
              { id: 'explore', group: 'files', automatic: false, disabled: false, featureBlocked: false },
              { id: 'shell', group: 'execution', automatic: false, disabled: false, featureBlocked: false },
              { id: 'ask_user', group: 'agents', automatic: false, disabled: false, featureBlocked: false },
              { id: 'web_fetch', group: 'extensions', automatic: false, disabled: true, featureBlocked: true },
            ]),
          };
        }
        return { value: [] };
      },
    },
    data: {
      models: [],
      instructionFiles: [
        makeFile(
          'shared',
          '05-tool-calls',
          [
            '# Tool Calls',
            '<!-- omit: read -->',
            '- Run explore alone in its response.',
            '  omit: hidden_internal',
          ].join('\n'),
          { label: 'Tool Calls', path: '/secret/rules/shared/05-tool-calls.md', tools: ['explore'] }
        ),
      ],
      harnessMeta: { disabledBlocks: [], order: {}, disabledTools: ['web_fetch'] },
    },
    async run(capability, args) {
      calls.push([capability, args]);
      if (capability === 'saveHarnessMeta') {
        return { disabledBlocks: [], order: {}, disabledTools: ['web_fetch'], ...args[0] };
      }
      if (capability === 'resetHarnessCategory') {
        return { category: 'tools', removed: [], meta: { disabledBlocks: [], order: {}, disabledTools: [] } };
      }
      return undefined;
    },
  });

  const { host } = await mountPanel(ctx, HarnessToolsPanel, context);

  // No category-wide master switches, no preview toolbar, and no delete buttons anywhere
  assert.equal(host.querySelectorAll('.settings-group > header input[type="checkbox"]').length, 0);
  const toolbar = host.querySelector('.harness-toolbar');
  assert.equal(toolbar.querySelector('button[role="combobox"][aria-label="Session type"]').textContent, 'Leads');
  assert.equal(findButton(toolbar, 'Reset'), undefined);
  assert.equal(findButton(host, 'Preview'), undefined);
  assert.equal(
    [...host.querySelectorAll('button')].find((node) => /delete/i.test(node.textContent || '')),
    undefined
  );

  const groupTitles = [...host.querySelectorAll('.settings-group > header h3')].map((node) => node.textContent);
  assert.deepEqual(groupTitles, ['Default']);
  assert.equal(host.querySelector('.harness-page-note')?.textContent, 'Changes apply to new conversations.');
  assert.deepEqual(rowTitles(host), [
    'Read file',
    'Code exploration',
    'Execute command',
    'Ask user',
    'Read web page',
    'mcp__gmail__send_email',
    'Agent',
  ]);

  const rowFor = (codeOrId) =>
    [...host.querySelectorAll('.harness-block')].find(
      (node) =>
        node.querySelector('.harness-row-code')?.textContent === codeOrId ||
        node.querySelector('.harness-row-title')?.textContent === codeOrId
    );
  assert.equal(rowFor('read').querySelector('.harness-row-code')?.textContent, 'read');
  assert.equal(rowFor('mcp__gmail__send_email').querySelector('.harness-row-code'), null);
  assert.equal(rowFor('Agent').querySelector('.harness-row-code'), null);

  // load_tool is automatic: it has no row to switch or move
  assert.equal(rowFor('load_tool'), undefined);
  assert.doesNotMatch(host.textContent, /Automatic/);

  // read is NOT collapsible (no excerpt, not web_fetch)
  const readRow = rowFor('read');
  assert.equal(readRow.querySelector('.harness-row-trigger'), null);
  assert.ok(readRow.querySelector('.harness-row-static'));

  // explore IS collapsible and shows sanitized shared rule excerpt without omit: or file path
  const exploreBlock = rowFor('explore');
  await click(exploreBlock.querySelector('.harness-row-trigger'));
  assert.ok(exploreBlock.querySelector('.harness-core-tool-details'));
  assert.ok(exploreBlock.textContent.includes('Run explore alone in its response.'));
  assert.equal(exploreBlock.querySelector('textarea'), null, 'excerpt is read-only');

  // web_fetch is feature-blocked: Feature off warning badge, switch locked OFF without duplicate Inactive text
  const webFetchBlock = rowFor('web_fetch');
  assert.ok(webFetchBlock.querySelector('.mx-chip[data-tone="warn"]')?.textContent.includes('Feature off'));
  const webFetchSwitch = webFetchBlock.querySelector('input[type="checkbox"]');
  assert.equal(webFetchSwitch.checked, false);
  assert.equal(webFetchSwitch.disabled, true);
  assert.ok(webFetchBlock.classList.contains('is-disabled'));
  const stateText = (node) => node.querySelector('.harness-row > .settings-status-text')?.textContent;
  assert.equal(stateText(webFetchBlock), undefined);
  assert.equal(stateText(readRow), undefined);
  await click(webFetchBlock.querySelector('.harness-row-trigger'));
  assert.ok(webFetchBlock.textContent.includes('Also applies to local_fetch and image_fetch'));
  assertNoLeakage(host, ['/secret/rules/shared/05-tool-calls.md', '05-tool-calls.md']);
  assert.equal(
    [...host.querySelectorAll('button')].find((node) => /delete/i.test(node.textContent || '')),
    undefined
  );

  // Per-tool toggles for built-in, MCP, and custom/other tools write the Lead list only; feature-blocked switch ignores clicks
  await click(readRow.querySelector('input[type="checkbox"]'));
  assert.deepEqual(calls.at(-1), ['saveHarnessMeta', [{ classDisabledTools: { lead: ['web_fetch', 'read'] } }]]);
  assert.equal(readRow.querySelector('.mx-chip[data-tone="key"]')?.textContent, 'Changed');
  const callCountBeforeLockedClick = calls.length;
  await click(webFetchSwitch);
  assert.equal(calls.length, callCountBeforeLockedClick);
  await click(rowFor('mcp__gmail__send_email').querySelector('input[type="checkbox"]'));
  assert.deepEqual(calls.at(-1), [
    'saveHarnessMeta',
    [{ classDisabledTools: { lead: ['web_fetch', 'read', 'mcp__gmail__send_email'] } }],
  ]);
  await click(rowFor('Agent').querySelector('input[type="checkbox"]'));
  assert.deepEqual(calls.at(-1), [
    'saveHarnessMeta',
    [{ classDisabledTools: { lead: ['web_fetch', 'read', 'mcp__gmail__send_email', 'Agent'] } }],
  ]);
  // Footer Reset calls resetHarnessCategory('tools') and disables once cleared
  const resetBtn = host.querySelector('.harness-footer button');
  assert.equal(resetBtn.disabled, false);
  await click(resetBtn);
  const confirmDialog = document.querySelector('[role="alertdialog"]');
  assert.ok(confirmDialog.textContent.includes('Reset Tool use'));
  assert.ok(confirmDialog.textContent.includes('All tools are turned back on and loading returns to the defaults.'));
  await click(findButton(confirmDialog, 'Reset'));
  assert.ok(calls.some(([capability, args]) => capability === 'resetHarnessCategory' && args[0] === 'tools'));
  assert.equal(host.querySelector('.harness-footer button').disabled, true);
});

test('HarnessToolsPanel: the session type dropdown edits one class list copied from disabledTools, with locked and changed rows', async (ctx) => {
  const calls = [];
  let serverMeta = {
    disabledBlocks: [],
    order: {},
    disabledTools: ['shell'],
    classDisabledTools: { bot: ['read'] },
  };
  const context = makeContext({
    api: {
      async invokeCapability(request) {
        if (request.capability !== 'listHarnessTools') return { value: [] };
        return {
          value: withLoading([
            { id: 'read', group: 'files', automatic: false, disabled: false, featureBlocked: false },
            { id: 'shell', group: 'execution', automatic: false, disabled: true, featureBlocked: false },
            {
              id: 'agent',
              group: 'agents',
              automatic: false,
              disabled: false,
              featureBlocked: false,
              classLocked: ['agent', 'readonlyAgent'],
            },
            { id: 'load_tool', group: 'bridge', automatic: true, disabled: false, featureBlocked: false },
          ]),
        };
      },
    },
    data: { harnessMeta: serverMeta },
    async run(capability, args) {
      calls.push([capability, args]);
      if (capability === 'saveHarnessMeta') {
        serverMeta = { ...serverMeta, ...args[0] };
        return serverMeta;
      }
      return undefined;
    },
  });
  const { host } = await mountPanel(ctx, HarnessToolsPanel, context);
  const combo = () => host.querySelector('.harness-toolbar button[role="combobox"][aria-label="Session type"]');
  const row = (id) =>
    [...host.querySelectorAll('.harness-block')].find(
      (node) => node.querySelector('.harness-row-code')?.textContent === id
    );
  const toggle = (id) => row(id).querySelector('input[type="checkbox"]');
  const changedBadge = (id) => row(id).querySelector('.mx-chip[data-tone="key"]')?.textContent;
  const classReset = () => findButton(host.querySelector('.harness-toolbar'), 'Reset');
  const pick = async (label) => {
    await pointerOpen(combo());
    const options = [...document.querySelectorAll('[role="option"]')];
    assert.deepEqual(
      options.map((node) => node.textContent.trim()),
      ['Leads', 'Bots', 'Agents', 'Read-only agents']
    );
    await click(options.find((node) => node.textContent.trim() === label));
    assert.equal(combo().textContent, label);
  };

  // Leads by default: follows disabledTools, nothing changed, no class reset, bridge stays automatic
  assert.equal(combo().textContent, 'Leads');
  assert.equal(toggle('read').checked, true);
  assert.equal(toggle('shell').checked, false);
  assert.equal(toggle('agent').disabled, false);
  assert.equal(host.querySelector('.mx-chip[data-tone="key"]'), null);
  assert.equal(classReset(), undefined);
  assert.equal(row('load_tool'), undefined);

  // Bots has its own list: both differences from disabledTools read Changed
  await pick('Bots');
  assert.equal(toggle('read').checked, false);
  assert.equal(toggle('shell').checked, true);
  assert.deepEqual([changedBadge('read'), changedBadge('shell')], ['Changed', 'Changed']);
  assert.equal(classReset().getAttribute('aria-label'), 'Reset Bots');

  // Agents: the class-locked tool has no loading for the class, so it sits in neither section
  await pick('Agents');
  assert.equal(row('agent'), undefined);
  assert.equal(host.querySelector('.harness-row-badges .mx-chip:not([data-tone="key"])'), null);
  assert.equal(classReset(), undefined);

  // A toggle for Agents starts from a copy of disabledTools and writes only the agent key
  await click(toggle('read'));
  assert.deepEqual(calls.at(-1), [
    'saveHarnessMeta',
    [{ classDisabledTools: { bot: ['read'], agent: ['shell', 'read'] } }],
  ]);
  assert.equal(toggle('read').checked, false);
  assert.equal(changedBadge('read'), 'Changed');
  assert.equal(changedBadge('shell'), undefined);
  assert.ok(classReset());

  // Turning it back on matches disabledTools again: the agent key goes and Reset to defaults hides
  await click(toggle('read'));
  assert.deepEqual(calls.at(-1), ['saveHarnessMeta', [{ classDisabledTools: { bot: ['read'] } }]]);
  assert.equal(toggle('read').checked, true);
  assert.equal(changedBadge('read'), undefined);
  assert.equal(classReset(), undefined);

  // Read-only agents stay on the fallback and leave out the same locked tool
  await pick('Read-only agents');
  assert.equal(toggle('read').checked, true);
  assert.equal(row('agent'), undefined);

  // Reset to defaults on Bots removes only the bot key
  await pick('Bots');
  await click(classReset());
  assert.deepEqual(calls.at(-1), ['saveHarnessMeta', [{ classDisabledTools: {} }]]);
  assert.equal(classReset(), undefined);
  assert.equal(toggle('read').checked, true);
  assert.equal(toggle('shell').checked, false);
  assert.equal(host.querySelector('.mx-chip[data-tone="key"]'), null);
});

test('HarnessToolsPanel: Default and Deferred sections move tools per class, drop overrides moved back, and reset them', async (ctx) => {
  const calls = [];
  let serverMeta = {
    disabledBlocks: [],
    order: {},
    disabledTools: [],
    classToolLoading: { bot: { shell: 'deferred' } },
  };
  const context = makeContext({
    api: {
      async invokeCapability(request) {
        if (request.capability !== 'listHarnessTools') return { value: [] };
        return {
          value: [
            { id: 'load_tool', group: 'bridge', automatic: true },
            {
              id: 'web_fetch',
              group: 'extensions',
              featureBlocked: true,
              defaultLoading: { lead: 'deferred', bot: 'eager' },
            },
            { id: 'session', group: 'agents', defaultLoading: { lead: 'deferred', bot: 'deferred' } },
            { id: 'shell', group: 'execution', defaultLoading: { lead: 'eager', bot: 'eager' } },
            { id: 'read', group: 'files', defaultLoading: { lead: 'eager', bot: 'deferred' } },
          ],
        };
      },
    },
    data: { harnessMeta: serverMeta },
    async run(capability, args) {
      calls.push([capability, args]);
      if (capability === 'saveHarnessMeta') {
        serverMeta = { ...serverMeta, ...args[0] };
        return serverMeta;
      }
      if (capability === 'resetHarnessCategory') {
        return { category: 'tools', removed: [], meta: { disabledBlocks: [], order: {}, disabledTools: [] } };
      }
      return undefined;
    },
  });
  const { host } = await mountPanel(ctx, HarnessToolsPanel, context);
  const sectionIds = (title) =>
    [...(findGroup(host, title)?.querySelectorAll('.harness-row-code') ?? [])].map((node) => node.textContent);
  const row = (id) =>
    [...host.querySelectorAll('.harness-block')].find(
      (node) => node.querySelector('.harness-row-code')?.textContent === id
    );
  const move = (id) => row(id).querySelector('[data-tooltip^="Move to"]');
  const changed = (id) => row(id).querySelector('.mx-chip[data-tone="key"]')?.textContent;
  const classReset = () => findButton(host.querySelector('.harness-toolbar'), 'Reset');
  const footerReset = () => host.querySelector('.harness-footer button');
  const pick = async (label) => {
    await pointerOpen(host.querySelector('.harness-toolbar button[role="combobox"]'));
    await click([...document.querySelectorAll('[role="option"]')].find((node) => node.textContent.trim() === label));
  };

  // Leads: class defaults split the rows, group order holds inside each, the bridge tool has no row
  assert.deepEqual(
    [...host.querySelectorAll('.settings-group > header h3')].map((node) => node.textContent),
    ['Default', 'Deferred']
  );
  assert.equal(host.querySelector('.settings-group > header p'), null);
  assert.deepEqual(sectionIds('Default'), ['read', 'shell']);
  assert.deepEqual(sectionIds('Deferred'), ['session', 'web_fetch']);
  assert.equal(row('load_tool'), undefined);
  assert.equal(move('read').getAttribute('aria-label'), 'Read file · read · Move to Deferred');
  assert.equal(move('read').getAttribute('data-tooltip'), 'Move to Deferred');
  assert.equal(move('session').getAttribute('data-tooltip'), 'Move to Default');
  assert.equal(move('web_fetch').disabled, true);
  assert.equal(host.querySelector('.mx-chip[data-tone="key"]'), null);
  assert.equal(classReset(), undefined);
  assert.equal(footerReset().disabled, false, 'a stored loading override alone allows the page reset');

  // The move sits between the Inactive text and the switch
  const switchControl = [...row('read').querySelector('.harness-row').children].at(-1);
  assert.ok(switchControl.classList.contains('compact-switch'));

  // Move read down: lead override, Changed, focus follows the button, class Reset appears
  await click(move('read'));
  assert.deepEqual(calls.at(-1), [
    'saveHarnessMeta',
    [{ classToolLoading: { bot: { shell: 'deferred' }, lead: { read: 'deferred' } } }],
  ]);
  assert.deepEqual(sectionIds('Default'), ['shell']);
  assert.deepEqual(sectionIds('Deferred'), ['read', 'session', 'web_fetch']);
  assert.equal(changed('read'), 'Changed');
  assert.equal(document.activeElement, move('read'));
  assert.equal(move('read').getAttribute('data-tooltip'), 'Move to Default');
  assert.equal(classReset().getAttribute('aria-label'), 'Reset Leads');

  // Moving it back to its default removes the override and the class Reset
  await click(move('read'));
  assert.deepEqual(calls.at(-1), ['saveHarnessMeta', [{ classToolLoading: { bot: { shell: 'deferred' } } }]]);
  assert.deepEqual(sectionIds('Default'), ['read', 'shell']);
  assert.equal(changed('read'), undefined);
  assert.equal(classReset(), undefined);

  // A switched-off tool cannot move
  await click(row('session').querySelector('input[type="checkbox"]'));
  assert.deepEqual(calls.at(-1), ['saveHarnessMeta', [{ classDisabledTools: { lead: ['session'] } }]]);
  assert.equal(move('session').disabled, true);
  const callsBeforeOffMove = calls.length;
  await click(move('session'));
  assert.equal(calls.length, callsBeforeOffMove);
  assert.deepEqual(sectionIds('Deferred'), ['session', 'web_fetch']);

  // Bots read their own defaults and overrides
  await pick('Bots');
  assert.deepEqual(sectionIds('Default'), ['web_fetch']);
  assert.deepEqual(sectionIds('Deferred'), ['read', 'shell', 'session']);
  assert.equal(changed('shell'), 'Changed');
  assert.equal(changed('read'), undefined);
  assert.equal(classReset().getAttribute('aria-label'), 'Reset Bots');

  // Class Reset clears only the bot loading map
  await click(classReset());
  assert.deepEqual(calls.at(-1), [
    'saveHarnessMeta',
    [{ classDisabledTools: { lead: ['session'] }, classToolLoading: {} }],
  ]);
  assert.deepEqual(sectionIds('Default'), ['shell', 'web_fetch']);
  assert.equal(classReset(), undefined);

  // Page Reset brings every class back to its defaults
  await pick('Leads');
  await click(move('read'));
  await click(footerReset());
  await click(findButton(document.querySelector('[role="alertdialog"]'), 'Reset'));
  assert.deepEqual(calls.at(-1), ['resetHarnessCategory', ['tools']]);
  assert.deepEqual(sectionIds('Default'), ['read', 'shell']);
  assert.deepEqual(sectionIds('Deferred'), ['session', 'web_fetch']);
  assert.equal(host.querySelector('.mx-chip[data-tone="key"]'), null);
  assert.equal(footerReset().disabled, true);
});

test('HarnessToolsPanel: class-locked tools and tools without a class default sit in neither section; stray override keys do not count', async (ctx) => {
  const context = makeContext({
    api: {
      async invokeCapability(request) {
        if (request.capability !== 'listHarnessTools') return { value: [] };
        return {
          value: [
            { id: 'read', group: 'files', defaultLoading: { lead: 'eager', agent: 'eager' } },
            { id: 'react', group: 'agents', classLocked: ['lead', 'agent'], defaultLoading: { bot: 'eager' } },
            { id: 'session', group: 'agents', classLocked: ['agent'], defaultLoading: { lead: 'deferred' } },
            { id: 'mystery', group: 'other' },
          ],
        };
      },
    },
    data: {
      harnessMeta: {
        disabledBlocks: [],
        order: {},
        disabledTools: [],
        classToolLoading: { lead: { ghost: 'deferred', react: 'deferred', mystery: 'deferred' } },
      },
    },
  });
  const { host } = await mountPanel(ctx, HarnessToolsPanel, context);
  const sectionTitles = () => [...host.querySelectorAll('.settings-group > header h3')].map((node) => node.textContent);
  const ids = () =>
    [...host.querySelectorAll('.harness-block')].map(
      (node) => (node.querySelector('.harness-row-code') ?? node.querySelector('.harness-row-title')).textContent
    );
  const classReset = () => findButton(host.querySelector('.harness-toolbar'), 'Reset');

  assert.deepEqual(sectionTitles(), ['Default', 'Deferred']);
  assert.deepEqual(ids(), ['read', 'session']);
  assert.equal(host.querySelector('.mx-chip[data-tone="key"]'), null);
  assert.equal(classReset(), undefined);
  assert.equal(host.querySelector('.harness-footer button').disabled, true);

  await pointerOpen(host.querySelector('.harness-toolbar button[role="combobox"]'));
  await click([...document.querySelectorAll('[role="option"]')].find((node) => node.textContent.trim() === 'Agents'));
  assert.deepEqual(sectionTitles(), ['Default']);
  assert.deepEqual(ids(), ['read']);
});

test('HarnessToolsPanel: the first paint shows loading, never the empty list, until the tools arrive', async (ctx) => {
  const listed = Promise.withResolvers();
  const context = makeContext({
    api: {
      invokeCapability(request) {
        return request.capability === 'listHarnessTools' ? listed.promise : Promise.resolve({ value: [] });
      },
    },
  });
  const painted = [];
  function FirstPaint(props) {
    const ref = React.useRef(null);
    React.useLayoutEffect(() => {
      painted.push(ref.current.textContent);
    }, []);
    return React.createElement('div', { ref }, React.createElement(HarnessToolsPanel, props));
  }
  const { host } = await mountPanel(ctx, FirstPaint, context);
  assert.equal(painted.length, 1);
  assert.match(painted[0], /Loading tools…/);
  assert.doesNotMatch(painted[0], /No tools available\./);
  assert.match(host.textContent, /Loading tools…/);

  await act(async () => {
    listed.resolve({
      value: withLoading([{ id: 'read', group: 'files', automatic: false, disabled: false, featureBlocked: false }]),
    });
  });
  assert.deepEqual(rowTitles(host), ['Read file']);
  assert.doesNotMatch(host.textContent, /Loading tools…|No tools available\./);
});

test('HarnessToolsPanel: tools fetched when Settings opened paint on the first frame', async (ctx) => {
  const api = {
    async invokeCapability(request) {
      if (request.capability !== 'listHarnessTools') return { value: [] };
      return {
        value: withLoading([{ id: 'read', group: 'files', automatic: false, disabled: false, featureBlocked: false }]),
      };
    },
  };
  await act(async () => {
    prefetchHarnessTools(api);
  });
  const painted = [];
  function FirstPaint(props) {
    const ref = React.useRef(null);
    React.useLayoutEffect(() => {
      painted.push(ref.current.querySelector('.harness-row-title')?.textContent);
    }, []);
    return React.createElement('div', { ref }, React.createElement(HarnessToolsPanel, props));
  }
  await mountPanel(ctx, FirstPaint, makeContext({ api }));
  assert.deepEqual(painted, ['Read file']);
});

test('HarnessToolsPanel: Korean catalog matches mockup labels and keeps custom tool names literal', async (ctx) => {
  const { readFileSync } = await import('node:fs');
  const { default: i18next } = await import('../i18n.ts');
  const previous = i18next.language;
  const ko = JSON.parse(readFileSync(new URL('../locales/ko.json', import.meta.url), 'utf8'));
  i18next.addResourceBundle('ko-tools-test', 'translation', ko);
  ctx.after(async () => {
    await i18next.changeLanguage(previous);
    i18next.removeResourceBundle('ko-tools-test', 'translation');
  });
  await i18next.changeLanguage('ko-tools-test');

  const context = makeContext({
    api: {
      async invokeCapability(request) {
        if (request.capability === 'listHarnessTools') {
          return {
            value: withLoading([
              { id: 'read', group: 'files', automatic: false, disabled: false, featureBlocked: false },
              { id: 'shell', group: 'execution', automatic: false, disabled: false, featureBlocked: false },
              { id: 'react', group: 'agents', automatic: false, disabled: false, featureBlocked: false },
              {
                id: 'browser',
                group: 'extensions',
                automatic: false,
                disabled: false,
                featureBlocked: false,
                defaultLoading: { lead: 'deferred' },
              },
              { id: 'mcp__gmail__send_email', group: 'mcp', automatic: false, disabled: false, featureBlocked: false },
              { id: 'load_tool', group: 'bridge', automatic: true, disabled: false, featureBlocked: false },
              { id: 'call_tool', group: 'bridge', automatic: true, disabled: false, featureBlocked: false },
              { id: 'Agent', group: 'other', automatic: false, disabled: false, featureBlocked: false },
            ]),
          };
        }
        return { value: [] };
      },
    },
    data: { harnessMeta: { disabledBlocks: [], order: {}, disabledTools: [] } },
  });

  const { host } = await mountPanel(ctx, HarnessToolsPanel, context);
  assert.deepEqual(
    [...host.querySelectorAll('.settings-group > header h3')].map((node) => node.textContent),
    ['기본', '지연 로딩']
  );
  assert.deepEqual(rowTitles(host), [
    '파일 읽기',
    '커맨드 실행',
    '메시지 반응 · 봇 전용',
    'mcp__gmail__send_email',
    'Agent',
    '브라우저 조작',
  ]);
  const browserMove = [...host.querySelectorAll('[data-tooltip$="옮기기"]')].at(-1);
  assert.equal(browserMove.getAttribute('aria-label'), '브라우저 조작 · browser · 기본으로 옮기기');
  assert.equal(host.querySelector('[data-tooltip$="옮기기"]').getAttribute('data-tooltip'), '지연 로딩으로 옮기기');
  assert.equal(host.querySelector('.harness-page-note').textContent, '새 대화부터 적용');
  assert.equal(findButton(host, '초기화').disabled, true);
});

test('HarnessOutputStylePanel: radio selection, inline edit/reset without toggle/delete, and common format without tool activity', async (ctx) => {
  const calls = [];
  const context = makeContext({
    data: {
      models: [],
      outputStyles: {
        current: { id: 'detailed' },
        styles: [
          { id: 'detailed', label: 'Detailed' },
          { id: 'simple', label: 'Simple' },
          { id: 'minimal', label: 'Minimal' },
          { id: 'extreme-minimal', label: 'Extreme Minimal' },
        ],
      },
      instructionFiles: [
        makeFile('outputStyle', 'detailed', 'Detailed body.', {
          label: 'Detailed',
          path: '/secret/output-styles/detailed.md',
        }),
        makeFile('outputStyle', 'simple', 'Simple body.', {
          label: 'Simple',
          userOverride: true,
          modified: true,
        }),
        makeFile('outputStyle', 'common', 'Common format.', { label: 'Shared Output Format' }),
      ],
    },
    async run(capability, args) {
      calls.push([capability, args]);
      if (capability === 'saveInstructionFile') {
        return makeFile('outputStyle', args[0].id, args[0].body, {
          label: 'Shared Output Format',
          userOverride: true,
          modified: true,
          revision: 'common-2',
        });
      }
      return { ok: true };
    },
  });

  const { host } = await mountPanel(ctx, HarnessOutputStylePanel, context);
  assertNoLeakage(host, ['/secret/output-styles/detailed.md', 'detailed.md']);
  assert.equal(host.querySelectorAll('input[type="checkbox"]').length, 0, 'no toggles on output style panel');

  const detailedRadio = host.querySelector('input[type="radio"][aria-label="Detailed"]');
  const simpleRadio = host.querySelector('input[type="radio"][aria-label="Simple"]');
  assert.equal(detailedRadio.checked, true);
  assert.equal(simpleRadio.checked, false);
  await click(simpleRadio);
  assert.deepEqual(calls.at(-1), ['setOutputStyle', ['simple']]);

  // Shared output format group and inline save
  const commonGroup = findGroup(host, 'Shared output format');
  assert.ok(commonGroup);
  await click(commonGroup.querySelector('.harness-row-trigger'));
  await setControlValue(commonGroup.querySelector('textarea'), 'Updated common format.');
  assert.equal(findButton(commonGroup, 'Delete'), undefined);
  await click(findButton(commonGroup, 'Save'));
  assert.deepEqual(calls.at(-1), [
    'saveInstructionFile',
    [{ group: 'outputStyle', id: 'common', body: 'Updated common format.', expectedRevision: 'common-1' }],
  ]);

  // Expand tool activity moved to Settings → Display.
  assert.equal(findGroup(host, 'Tool activity'), undefined);
  assert.equal(host.querySelector('button[role="combobox"][aria-label="Expand tool activity"]'), null);
});

test('HarnessDelegationPanel: edits only the default mode, with no scope switcher, and inline edit', async (ctx) => {
  const calls = [];
  const invoked = [];
  const context = makeContext({
    api: {
      async invokeCapability(request) {
        invoked.push(request);
        return {
          value: { mode: request.args[0] },
          snapshot: { sessionId: 'sess_1', orchestrationMode: request.args[0] },
        };
      },
    },
    snapshot: { sessionId: 'sess_1', orchestrationMode: 'focused' },
    data: {
      models: [],
      orchestrationMode: 'balanced',
      instructionFiles: [
        makeFile('delegation', 'none', 'Solo body.', { label: 'Solo', path: '/secret/orchestration/none.md' }),
        makeFile('delegation', 'focused', 'Focused body.', { label: 'Focused' }),
        makeFile('delegation', 'balanced', 'Balanced body.', { label: 'Balanced' }),
        makeFile('delegation', 'swarm', 'Swarm body.', { label: 'Swarm', userOverride: true, modified: true }),
      ],
    },
    async run(capability, args) {
      calls.push([capability, args]);
      if (capability === 'saveInstructionFile') {
        return makeFile('delegation', args[0].id, args[0].body, {
          label: 'Swarm',
          userOverride: true,
          modified: true,
          revision: 'swarm-2',
        });
      }
      return { mode: args[0] };
    },
  });

  const { host } = await mountPanel(ctx, HarnessDelegationPanel, context);
  assertNoLeakage(host, ['/secret/orchestration/none.md', 'none.md']);
  assert.equal(host.querySelectorAll('input[type="checkbox"]').length, 0);

  // No default / current-session switcher: an open session does not change what this page edits.
  assert.equal(host.querySelector('[role="group"][aria-label="Scope"]'), null);
  assert.equal(findButton(host, 'Default value'), undefined);
  assert.equal(findButton(host, 'Current session'), undefined);
  assert.equal(host.querySelector('input[type="radio"][aria-label="Collaborative"]').checked, true);
  await click(host.querySelector('input[type="radio"][aria-label="Solo"]'));
  assert.deepEqual(calls.at(-1), ['setOrchestrationMode', ['none']]);
  assert.deepEqual(invoked, []);

  // Inline edit works with no Delete button
  const swarmTrigger = [...host.querySelectorAll('.harness-row-trigger')].find((node) =>
    node.textContent.includes('Swarm')
  );
  await click(swarmTrigger);
  const swarmBlock = swarmTrigger.closest('.harness-block');
  assert.equal(findButton(swarmBlock, 'Delete'), undefined);
  await setControlValue(swarmBlock.querySelector('textarea'), 'Updated swarm.');
  await click(findButton(swarmBlock, 'Save'));
  assert.deepEqual(calls.at(-1), [
    'saveInstructionFile',
    [{ group: 'delegation', id: 'swarm', body: 'Updated swarm.', expectedRevision: 'swarm-1' }],
  ]);
});

const selectedMode = (host) => host.querySelector('input[type="radio"]:checked')?.getAttribute('aria-label');

const styleChoices = [{ id: 'simple' }, { id: 'team', label: 'Team' }];
for (const { Panel, section, group, id, initial, recovered, selection } of [
  {
    Panel: HarnessOutputStylePanel,
    section: 'outputStyles',
    group: 'outputStyle',
    id: 'team',
    initial: { configured: 'team', styles: styleChoices },
    recovered: { configured: 'simple', styles: styleChoices },
    selection: 'Simple',
  },
  {
    Panel: HarnessDelegationPanel,
    section: 'orchestrationMode',
    group: 'delegation',
    id: 'focused',
    initial: 'focused',
    recovered: 'balanced',
    selection: 'Collaborative',
  },
]) {
  test(`${Panel.name}: failed ${section} refresh preserves the open draft and its original revision`, async (ctx) => {
    const file = makeFile(group, id, 'Original', { userOverride: true, revision: 'original' });
    const latest = { ...file, body: 'Edited elsewhere', revision: 'newer' };
    const calls = [];
    const context = makeContext({
      data: { instructionFiles: [file], [section]: initial },
      async run(capability, args) {
        calls.push([capability, args]);
        if (capability === 'saveInstructionFile') throw new Error('INSTRUCTION_FILE_CONFLICT');
        if (capability === 'getInstructionFile') return latest;
      },
    });
    const failed = {
      ...context,
      data: {
        ...context.data,
        [section]: { error: 'Read failed' },
        __loadedSections: context.data.__loadedSections.filter((key) => key !== section),
      },
    };
    const { host, render } = await mountPanel(ctx, Panel, failed);
    const error = () => host.querySelector('.error-notice[role="status"]');
    assert.ok(error());
    assert.equal(host.querySelector('input[type="radio"]'), null, 'no choices on the initial failure');

    await render(context);
    await click(host.querySelector('.harness-row-trigger'));
    const editor = host.querySelector('textarea');
    await setControlValue(editor, 'Draft');
    await render(failed);
    assert.ok(error());
    assert.equal(host.querySelector('textarea')?.value, 'Draft', 'failed refresh must not discard the draft');
    assert.equal(host.querySelector('input[type="radio"]:enabled'), null);
    assert.equal(findButton(host, 'Save').disabled, true);
    assert.equal(findButton(host, 'Reset to default').disabled, true);
    assert.deepEqual(calls, []);

    await render({ ...context, data: { ...context.data, [section]: recovered, instructionFiles: [latest] } });
    assert.equal(error(), null);
    assert.equal(selectedMode(host), selection);
    assert.equal(host.querySelector('textarea'), editor);
    assert.equal(editor.value, 'Draft');
    await click(findButton(host, 'Save'));
    assert.deepEqual(calls, [
      ['saveInstructionFile', [{ group, id, body: 'Draft', expectedRevision: 'original' }]],
      ['getInstructionFile', [group, id]],
    ]);
    assert.equal(editor.value, 'Edited elsewhere');
  });
}

test('Harness labels: built-in styles, modes, roles and the shipped rule are localized, matching user names stay literal', async (ctx) => {
  const { default: i18next } = await import('../i18n.ts');
  const previous = i18next.language;
  i18next.addResourceBundle('zz', 'translation', {
    Detailed: 'Translated detailed',
    Simple: 'Translated simple',
    Minimal: 'Translated minimal',
    'Extreme Minimal': 'Translated extreme minimal',
    'Shared output format': 'Translated common',
    Solo: 'Translated solo',
    Assisted: 'Translated assisted',
    Collaborative: 'Translated collaborative',
    Swarm: 'Translated swarm',
    Agent: 'Translated agent',
    'Claude Opus 5.5 response language': 'Translated shipped rule',
  });
  ctx.after(async () => {
    await i18next.changeLanguage(previous);
    i18next.removeResourceBundle('zz', 'translation');
  });
  await i18next.changeLanguage('zz');
  const context = makeContext({
    data: {
      models: [],
      outputStyles: {
        configured: 'custom',
        styles: [
          { id: 'detailed', label: 'Detailed' },
          { id: 'simple', label: 'Simple' },
          { id: 'minimal', label: 'Minimal' },
          { id: 'extreme-minimal', label: 'Extreme Minimal' },
          { id: 'custom', label: 'Simple' },
        ],
      },
      instructionFiles: [
        makeFile('outputStyle', 'common', 'Shared', { label: 'Shared Output Format' }),
        makeFile('delegation', 'none', 'Solo text', { label: 'Solo' }),
        makeFile('model', 'opus-5-5-language', 'Rule text', {
          label: 'Claude Opus 5.5 response language',
          role: ['lead'],
          shipped: true,
        }),
        makeFile('model', 'custom', 'Model text', { label: 'Agent', role: ['worker'], shipped: false }),
      ],
    },
  });
  const { host: styles } = await mountPanel(ctx, HarnessOutputStylePanel, context);
  assert.deepEqual(rowTitles(styles), [
    'Translated detailed',
    'Translated simple',
    'Translated minimal',
    'Translated extreme minimal',
    'Simple',
    'Translated common',
  ]);
  assert.equal(selectedMode(styles), 'Simple');
  const { host: modes } = await mountPanel(ctx, HarnessDelegationPanel, context);
  assert.deepEqual(rowTitles(modes), [
    'Translated solo · Solo',
    'Translated assisted · Assisted',
    'Translated collaborative · Collaborative',
    'Translated swarm · Swarm',
  ]);
  const { host: models } = await mountPanel(ctx, HarnessModelPanel, context);
  assert.deepEqual(rowTitles(models), ['Translated shipped rule', 'Agent']);
  assert.match([...models.querySelectorAll('.harness-core-rule-scope')].at(-1).textContent, /^Translated agent/);
});

test('HarnessToolsPanel and HarnessSystemPanel cascade locked-OFF state and restore saved settings', async (ctx) => {
  const calls = [];
  let featureBlockedWeb = true;
  const featureBlockedRecall = true;
  let featureBlockedMemory = false;

  const makeApi = () => ({
    async invokeCapability(request) {
      if (request.capability !== 'listHarnessTools') return { value: [] };
      return {
        value: withLoading([
          { id: 'todo', group: 'execution', automatic: false, disabled: true, featureBlocked: false },
          {
            id: 'web_search',
            group: 'extensions',
            automatic: false,
            disabled: false,
            featureBlocked: featureBlockedWeb,
          },
          { id: 'recall', group: 'agents', automatic: false, disabled: false, featureBlocked: featureBlockedRecall },
          { id: 'memory', group: 'agents', automatic: false, disabled: false, featureBlocked: featureBlockedMemory },
        ]),
      };
    },
  });

  const toolFiles = [makeFile('shared', '05-tool-calls', 'Always on.')];
  const toolCtx = makeContext({
    api: makeApi(),
    data: { instructionFiles: toolFiles, harnessMeta: { disabledBlocks: [], order: {}, disabledTools: ['todo'] } },
    async run(capability, args) {
      calls.push([capability, args]);
      return { ok: true };
    },
  });
  const toolsMount = await mountPanel(ctx, HarnessToolsPanel, toolCtx);
  const toolRow = (id) =>
    [...toolsMount.host.querySelectorAll('.harness-block')].find(
      (node) => node.querySelector('.harness-row-code')?.textContent === id
    );
  const webSwitch = toolRow('web_search').querySelector('input[type="checkbox"]');
  assert.equal(webSwitch.checked, false);
  assert.equal(webSwitch.disabled, true);
  assert.ok(toolRow('web_search').classList.contains('is-disabled'));
  assert.equal(toolRow('web_search').querySelector('.harness-row > .settings-status-text'), null);
  assert.equal(toolRow('todo').querySelector('.harness-row > .settings-status-text')?.textContent, 'Inactive');
  await act(async () => {
    webSwitch.dispatchEvent(new Event('change', { bubbles: true }));
  });
  await click(webSwitch);
  assert.equal(calls.length, 0);

  // Re-enabling the feature restores web_search to its last saved ON state without mutating harnessMeta
  featureBlockedWeb = false;
  await toolsMount.render({ ...toolCtx, api: makeApi() });
  assert.equal(toolRow('web_search').querySelector('input[type="checkbox"]').checked, true);
  assert.equal(toolRow('web_search').querySelector('input[type="checkbox"]').disabled, false);

  // System panel: feature-off, tool-off (with Modified kept), multi-tool OR, and user-disabled preservation
  featureBlockedWeb = true;
  const ruleFiles = [
    makeFile('shared', '52-plan', 'Plan with todo.', { tools: ['todo'], modified: true, userOverride: true }),
    makeFile('shared', '54-research', 'Search web.', { tools: ['web_search'] }),
    makeFile('shared', '70-recall', 'Recall or memory.', { tools: ['recall', 'memory'] }),
    makeFile('shared', '72-memory', 'Save memory.', { tools: ['memory'] }),
  ];
  const makeSysCtx = (disabledTools, disabledBlocks, classDisabledTools) =>
    makeContext({
      api: makeApi(),
      data: {
        profile: { language: 'en', languages: [{ id: 'en', label: 'English' }] },
        instructionFiles: ruleFiles,
        harnessMeta: {
          disabledBlocks,
          order: {},
          disabledTools,
          ...(classDisabledTools ? { classDisabledTools } : {}),
        },
      },
      async run(capability, args) {
        calls.push([capability, args]);
        return { ok: true };
      },
    });
  const sysMount = await mountPanel(ctx, HarnessSystemPanel, makeSysCtx(['todo'], ['shared/72-memory']));
  const ruleRow = (labelText) =>
    [...sysMount.host.querySelectorAll('.harness-block')].find(
      (node) => node.querySelector('.harness-row-title')?.textContent === labelText
    );
  const stateText = (node) => node.querySelector('.harness-row > .settings-status-text')?.textContent;

  const plan = ruleRow('Plan');
  assert.equal(plan.querySelector('input[type="checkbox"]').checked, false);
  assert.equal(plan.querySelector('input[type="checkbox"]').disabled, true);
  assert.equal(stateText(plan), undefined);
  const planBadges = [...plan.querySelectorAll('.harness-row-badges .mx-chip')];
  assert.deepEqual(
    planBadges.map((n) => n.textContent),
    ['Modified', 'Tool off']
  );
  assert.equal(planBadges[1].classList.contains('settings-status--warning'), false);
  await click(plan.querySelector('.harness-row-trigger'));
  assert.ok(plan.textContent.includes('Excluded from the prompt while the tool is off.'));

  const research = ruleRow('Research');
  assert.equal(research.querySelector('input[type="checkbox"]').checked, false);
  assert.equal(research.querySelector('input[type="checkbox"]').disabled, true);
  assert.ok(research.querySelector('.mx-chip[data-tone="warn"]')?.textContent.includes('Feature off'));
  assert.equal(stateText(research), undefined);
  await click(research.querySelector('.harness-row-trigger'));
  assert.ok(research.textContent.includes('Excluded from the prompt while the feature is off.'));

  // Multi-tool rule stays unlocked while memory is still callable
  assert.equal(ruleRow('Recall').querySelector('input[type="checkbox"]').checked, true);
  assert.equal(ruleRow('Recall').querySelector('input[type="checkbox"]').disabled, false);

  // Disabling memory in disabledTools locks Recall with Tool off (turning memory back on unlocks it)
  await sysMount.render(makeSysCtx(['todo', 'memory'], ['shared/72-memory']));
  assert.equal(ruleRow('Recall').querySelector('input[type="checkbox"]').checked, false);
  assert.equal(ruleRow('Recall').querySelector('input[type="checkbox"]').disabled, true);
  assert.equal(ruleRow('Recall').querySelector('.harness-row-badges .mx-chip')?.textContent, 'Tool off');
  assert.equal(ruleRow('Memory').querySelector('input[type="checkbox"]').disabled, true);

  // Re-enabling memory feature/tool keeps Memory OFF (its saved setting) and unlocks it
  featureBlockedMemory = true;
  await sysMount.render(makeSysCtx(['todo'], ['shared/72-memory']));
  assert.ok(ruleRow('Memory').querySelector('.mx-chip[data-tone="warn"]')?.textContent.includes('Feature off'));
  featureBlockedMemory = false;
  await sysMount.render(makeSysCtx(['todo'], ['shared/72-memory']));
  assert.equal(ruleRow('Memory').querySelector('input[type="checkbox"]').checked, false);
  assert.equal(ruleRow('Memory').querySelector('input[type="checkbox"]').disabled, false);
  assert.equal(stateText(ruleRow('Memory')), 'Inactive');

  // Per-class lists: Tool off only when every class has the tool off (a class list overrides disabledTools)
  const planLocked = () => ruleRow('Plan').querySelector('input[type="checkbox"]').disabled;
  await sysMount.render(makeSysCtx(['todo'], ['shared/72-memory'], { bot: [] }));
  assert.equal(planLocked(), false);
  await sysMount.render(
    makeSysCtx([], ['shared/72-memory'], { lead: ['todo'], bot: ['todo'], agent: ['todo'], readonlyAgent: ['todo'] })
  );
  assert.equal(planLocked(), true);
  assert.deepEqual(
    [...ruleRow('Plan').querySelectorAll('.harness-row-badges .mx-chip')].map((n) => n.textContent),
    ['Modified', 'Tool off']
  );
  await sysMount.render(makeSysCtx([], ['shared/72-memory'], { lead: ['todo'], bot: ['todo'], agent: ['todo'] }));
  assert.equal(planLocked(), false);
});

test('HarnessSystemPanel guards tool-gated toggles while loading/failing and discards stale prefetch/setup cache', async (ctx) => {
  const calls = [];
  let mode = 'pending';
  const resolvers = [];
  const api = {
    invokeCapability(request) {
      if (request.capability !== 'listHarnessTools') return Promise.resolve({ value: [] });
      if (mode === 'fail') return Promise.reject(new Error('boom'));
      return new Promise((resolve) => resolvers.push(resolve));
    },
  };
  const files = [
    makeFile('shared', '05-tool-calls', 'Always on.'),
    makeFile('shared', '54-research', 'Search web.', { tools: ['web_search'] }),
  ];
  const makeCtx = () =>
    makeContext({
      api,
      data: {
        profile: { language: 'en', languages: [{ id: 'en', label: 'English' }] },
        instructionFiles: files,
        harnessMeta: { disabledBlocks: [], order: {}, disabledTools: [] },
      },
      async run(capability, args) {
        calls.push([capability, args]);
        return { ok: true };
      },
    });

  // Start a slow prefetch, then mount (which starts a newer fetchTools) and resolve the newer fetch first.
  prefetchHarnessTools(api);
  const mount = await mountPanel(ctx, HarnessSystemPanel, makeCtx());
  const switchFor = (title) =>
    [...mount.host.querySelectorAll('.harness-block')]
      .find((node) => node.querySelector('.harness-row-title')?.textContent === title)
      .querySelector('input[type="checkbox"]');

  assert.equal(switchFor('Research').disabled, true, 'tool-gated rule stays disabled while tools load');
  assert.equal(switchFor('Tool calls').disabled, false, 'ungated rule stays editable while tools load');

  // Resolve newer fetchTools with featureBlocked: true, then settle stale prefetch with featureBlocked: false.
  await act(async () => {
    resolvers[1]({
      value: withLoading([
        { id: 'web_search', group: 'extensions', automatic: false, disabled: false, featureBlocked: true },
      ]),
    });
  });
  await act(async () => {
    resolvers[0]({
      value: withLoading([
        { id: 'web_search', group: 'extensions', automatic: false, disabled: false, featureBlocked: false },
      ]),
    });
  });
  assert.equal(switchFor('Research').disabled, true);
  assert.equal(switchFor('Research').checked, false);

  // Setup change invalidates the cached tool list on the same api; a failing fetch keeps the tool-gated rule disabled.
  mode = 'fail';
  await act(async () => {
    window.dispatchEvent(new Event('mixdog:setup-changed'));
  });
  assert.equal(switchFor('Research').disabled, true, 'tool-gated rule stays disabled when tool list fails');
  assert.equal(calls.length, 0);
});
