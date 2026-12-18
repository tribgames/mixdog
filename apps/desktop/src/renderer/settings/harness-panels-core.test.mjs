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
const { defaultSessionLaneStore } = await import('../session-lane-store.ts');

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
    for (const node of document.querySelectorAll('.settings-confirm-layer, .mx-menu')) node.remove();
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

const findButton = (root, text) => [...root.querySelectorAll('button')].find((node) => node.textContent.trim() === text);
const findGroup = (root, title) =>
  [...root.querySelectorAll('.settings-group')].find((group) => group.querySelector('header h3')?.textContent === title);
const rowTitles = (root) => [...root.querySelectorAll('.harness-row-title')].map((node) => node.textContent);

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
  assert.deepEqual(rowTitles(host), ['Tool Workflow', 'Tool Calls']);
  assertNoLeakage(host, ['/secret/rules/shared/05-tool-calls.md', '05-tool-calls.md', '10-workflow.md']);

  // Change language via SelectRow -> OpenSelect
  const langCombo = host.querySelector('button[role="combobox"][aria-label="Language"]');
  await pointerOpen(langCombo);
  const koOption = [...document.querySelectorAll('[role="option"]')].find((node) => node.textContent.includes('Korean'));
  await click(koOption);
  assert.deepEqual(calls.at(-1), ['setProfile', [{ language: 'ko' }]]);

  // Toggle a single row off; there is no group-wide switch
  const workflowSwitch = host.querySelector('input[type="checkbox"][aria-label="Tool Workflow"]');
  assert.equal(workflowSwitch.checked, true);
  await click(workflowSwitch);
  assert.deepEqual(calls.at(-1), ['saveHarnessMeta', [{ disabledBlocks: ['shared/10-workflow'] }]]);
  assert.equal(host.querySelector('input[type="checkbox"][aria-label="System rules"]'), null);

  // The grip moves Tool Calls up ahead of Tool Workflow from the keyboard
  const grip = host.querySelector('button.harness-system-grip[aria-label="Move Tool Calls"]');
  await act(async () => {
    grip.dispatchEvent(new window.KeyboardEvent('keydown', { key: 'ArrowUp', altKey: true, bubbles: true }));
  });
  assert.deepEqual(calls.at(-1), ['saveHarnessMeta', [{ order: { shared: ['05-tool-calls', '10-workflow'] } }]]);

  // Non-overridden row has NO Reset to default and NO Delete
  const toolCallsTrigger = [...host.querySelectorAll('.harness-row-trigger')].find((node) =>
    node.textContent.includes('Tool Calls')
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

test('HarnessSystemPanel: preview opens from Common settings, lists roles and tools, and Back keeps the unsaved draft', async (ctx) => {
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
          tools: { immediate: [{ name: 'read', description: 'Read a file.', inputSchema: { type: 'object' } }], deferred: [] },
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

  const previewButton = findGroup(host, 'Common settings').querySelector('.harness-system-preview-btn');
  assert.equal(previewButton.textContent.trim(), 'Preview');
  await click(previewButton);
  assert.ok(host.querySelector('textarea')?.closest('[hidden]'));
  assert.ok(host.querySelector('.harness-system-preview-code').textContent.includes('Preview text'));

  await pointerOpen(host.querySelector('[aria-label="Category"]'));
  const categories = [...document.querySelectorAll('[role="option"]')].map((node) => node.textContent);
  assert.ok(categories.includes('Tools'), categories.join(','));
  await click([...document.querySelectorAll('[role="option"]')].find((node) => node.textContent === 'Tools'));
  assert.ok(host.querySelector('.harness-system-preview-code').textContent.includes('"name": "read"'));

  await click(host.querySelector('.harness-system-preview-toggle'));
  await pointerOpen(host.querySelector('[aria-label="Preview role"]'));
  const choices = [...document.querySelectorAll('[role="option"]')];
  assert.deepEqual(choices.map((node) => node.textContent), ['Lead', 'Bot', 'Mixy', 'Agent', 'Explorer']);
  await click(choices.find((node) => node.textContent === 'Explorer'));
  assert.deepEqual(
    calls.filter(([capability]) => capability === 'previewHarness'),
    [
      ['previewHarness', [{ role: 'lead' }]],
      ['previewHarness', [{ role: 'explorer' }]],
    ]
  );
  await click(host.querySelector('.harness-system-preview-back'));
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
            value: [
              { id: 'load_tool', group: 'bridge', automatic: true, disabled: false, featureBlocked: false },
              { id: 'Agent', group: 'other', automatic: false, disabled: false, featureBlocked: false },
              { id: 'mcp__gmail__send_email', group: 'mcp', automatic: false, disabled: false, featureBlocked: false },
              { id: 'read', group: 'files', automatic: false, disabled: false, featureBlocked: false },
              { id: 'explore', group: 'files', automatic: false, disabled: false, featureBlocked: false },
              { id: 'shell', group: 'execution', automatic: false, disabled: false, featureBlocked: false },
              { id: 'ask_user', group: 'agents', automatic: false, disabled: false, featureBlocked: false },
              { id: 'web_fetch', group: 'extensions', automatic: false, disabled: true, featureBlocked: true },
            ],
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
            '<!-- tools: explore -->',
            '- Run explore alone in its response.',
            '  omit: hidden_internal',
          ].join('\n'),
          { label: 'Tool Calls', path: '/secret/rules/shared/05-tool-calls.md' }
        ),
      ],
      harnessMeta: { disabledBlocks: [], order: {}, disabledTools: ['web_fetch'] },
    },
    async run(capability, args) {
      calls.push([capability, args]);
      if (capability === 'saveHarnessMeta') {
        return { disabledBlocks: [], order: {}, disabledTools: args[0].disabledTools ?? [] };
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
  assert.equal(host.querySelector('.harness-toolbar'), null);
  assert.equal(findButton(host, 'Preview'), undefined);
  assert.equal(
    [...host.querySelectorAll('button')].find((node) => /delete/i.test(node.textContent || '')),
    undefined
  );

  const groupTitles = [...host.querySelectorAll('.settings-group > header h3')].map((node) => node.textContent);
  assert.deepEqual(groupTitles, [
    'Files and code',
    'Execution and tasks',
    'Agents and conversation',
    'Extensions',
    'Connected tools · MCP',
    'Tool bridge',
    'Other',
  ]);
  assert.deepEqual(rowTitles(host), [
    'Read file',
    'Code exploration',
    'Execute command',
    'Ask user',
    'Read web page',
    'mcp__gmail__send_email',
    'Tool loading',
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

  // load_tool is automatic: single muted Automatic pill, no switch
  const loadToolRow = rowFor('load_tool');
  assert.equal(loadToolRow.querySelector('input[type="checkbox"]'), null);
  assert.deepEqual(
    [...loadToolRow.querySelectorAll('.harness-badge-muted')].map((node) => node.textContent),
    ['Automatic']
  );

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

  // web_fetch has Feature off warning badge and alias note when expanded
  const webFetchBlock = rowFor('web_fetch');
  assert.ok(webFetchBlock.querySelector('.settings-status--warning')?.textContent.includes('Feature off'));
  await click(webFetchBlock.querySelector('.harness-row-trigger'));
  assert.ok(webFetchBlock.textContent.includes('Also applies to local_fetch and image_fetch'));
  assertNoLeakage(host, ['/secret/rules/shared/05-tool-calls.md', '05-tool-calls.md']);
  assert.equal(
    [...host.querySelectorAll('button')].find((node) => /delete/i.test(node.textContent || '')),
    undefined
  );

  // Per-tool toggles for built-in, feature-blocked, MCP, and custom/other tools
  await click(readRow.querySelector('input[type="checkbox"]'));
  assert.deepEqual(calls.at(-1), ['saveHarnessMeta', [{ disabledTools: ['web_fetch', 'read'] }]]);
  await click(webFetchBlock.querySelector('input[type="checkbox"]'));
  assert.deepEqual(calls.at(-1), ['saveHarnessMeta', [{ disabledTools: ['read'] }]]);
  await click(rowFor('mcp__gmail__send_email').querySelector('input[type="checkbox"]'));
  assert.deepEqual(calls.at(-1), ['saveHarnessMeta', [{ disabledTools: ['read', 'mcp__gmail__send_email'] }]]);
  await click(rowFor('Agent').querySelector('input[type="checkbox"]'));
  assert.deepEqual(calls.at(-1), ['saveHarnessMeta', [{ disabledTools: ['read', 'mcp__gmail__send_email', 'Agent'] }]]);

  // Footer Reset calls resetHarnessCategory('tools') and disables once cleared
  const resetBtn = findButton(host, 'Reset');
  assert.equal(resetBtn.disabled, false);
  await click(resetBtn);
  const confirmDialog = document.querySelector('[role="alertdialog"]');
  assert.ok(confirmDialog.textContent.includes('Reset Tool use'));
  assert.ok(confirmDialog.textContent.includes('All tools are turned back on.'));
  await click(findButton(confirmDialog, 'Reset'));
  assert.ok(calls.some(([capability, args]) => capability === 'resetHarnessCategory' && args[0] === 'tools'));
  assert.equal(findButton(host, 'Reset').disabled, true);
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
            value: [
              { id: 'read', group: 'files', automatic: false, disabled: false, featureBlocked: false },
              { id: 'shell', group: 'execution', automatic: false, disabled: false, featureBlocked: false },
              { id: 'react', group: 'agents', automatic: false, disabled: false, featureBlocked: false },
              { id: 'browser', group: 'extensions', automatic: false, disabled: false, featureBlocked: false },
              { id: 'mcp__gmail__send_email', group: 'mcp', automatic: false, disabled: false, featureBlocked: false },
              { id: 'load_tool', group: 'bridge', automatic: true, disabled: false, featureBlocked: false },
              { id: 'call_tool', group: 'bridge', automatic: true, disabled: false, featureBlocked: false },
              { id: 'Agent', group: 'other', automatic: false, disabled: false, featureBlocked: false },
            ],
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
    ['파일과 코드', '실행과 작업', '에이전트와 대화', '익스텐션', '연결된 도구 · MCP', '도구 브리지', '기타']
  );
  assert.deepEqual(rowTitles(host), [
    '파일 읽기',
    '커맨드 실행',
    '메시지 반응 · 봇 전용',
    '브라우저 조작',
    'mcp__gmail__send_email',
    '도구 불러오기',
    '도구 호출',
    'Agent',
  ]);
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

test('HarnessDelegationPanel: global default vs current session scope switcher and inline edit', async (ctx) => {
  const calls = [];
  const invoked = [];
  const context = makeContext({
    api: {
      async invokeCapability(request) {
        invoked.push(request);
        return { value: { mode: request.args[0] }, snapshot: { sessionId: 'sess_1', orchestrationMode: request.args[0] } };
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

  const { host, render } = await mountPanel(ctx, HarnessDelegationPanel, context);
  assertNoLeakage(host, ['/secret/orchestration/none.md', 'none.md']);
  assert.equal(host.querySelectorAll('input[type="checkbox"]').length, 0);

  // Default scope initially
  assert.equal(findButton(host, 'Default value').getAttribute('aria-pressed'), 'true');
  assert.equal(host.querySelector('input[type="radio"][aria-label="Collaborative"]').checked, true);
  await click(host.querySelector('input[type="radio"][aria-label="Solo"]'));
  assert.deepEqual(calls.at(-1), ['setOrchestrationMode', ['none']]);

  // Switch to Current session scope
  await click(findButton(host, 'Current session'));
  assert.equal(findButton(host, 'Current session').getAttribute('aria-pressed'), 'true');
  assert.equal(host.querySelector('input[type="radio"][aria-label="Assisted"]').checked, true);
  await click(host.querySelector('input[type="radio"][aria-label="Swarm"]'));
  assert.deepEqual(invoked.at(-1), {
    capability: 'setOrchestrationMode',
    args: ['swarm', { scope: 'session' }],
    sessionId: 'sess_1',
  });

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

  await render({ ...context, snapshot: null });
  assert.equal(findButton(host, 'Current session'), undefined);
});

test('HarnessDelegationPanel: an explicit empty navigation selection excludes a stale snapshot session', async (ctx) => {
  const calls = [];
  const context = makeContext({
    sessionId: '',
    snapshot: { sessionId: 'other', orchestrationMode: 'swarm' },
    api: {
      async invokeCapability(request) {
        calls.push(request);
      },
    },
    data: { orchestrationMode: 'balanced' },
    async run(capability, args) {
      calls.push([capability, args]);
    },
  });
  const { host } = await mountPanel(ctx, HarnessDelegationPanel, context);
  assert.equal(findButton(host, 'Current session')?.textContent, undefined);
  await click(host.querySelector('input[aria-label="Solo"]'));
  assert.deepEqual(calls, [['setOrchestrationMode', ['none']]]);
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

function publishMode(sessionId, orchestrationMode, snapshotRevision) {
  return act(async () => {
    defaultSessionLaneStore.apply({
      sessionId,
      frameSource: 'live',
      snapshot: { sessionId, orchestrationMode, snapshotRevision, items: [] },
    });
  });
}

test('HarnessDelegationPanel: selected lane supersedes other snapshots and a late mode response', async (ctx) => {
  const pending = Promise.withResolvers();
  const requests = [];
  const context = makeContext({
    sessionId: 'selected',
    snapshot: { sessionId: 'other', orchestrationMode: 'swarm' },
    api: {
      invokeCapability(request) {
        requests.push(request);
        return pending.promise;
      },
    },
    data: { orchestrationMode: 'balanced' },
  });
  const { host } = await mountPanel(ctx, HarnessDelegationPanel, context);
  ctx.after(() => defaultSessionLaneStore.clear());
  await click(findButton(host, 'Current session'));
  assert.equal(selectedMode(host), 'Collaborative');
  await publishMode('selected', 'focused', 1);
  assert.equal(selectedMode(host), 'Assisted');
  await click(host.querySelector('input[aria-label="Swarm"]'));
  assert.deepEqual(requests, [
    { capability: 'setOrchestrationMode', args: ['swarm', { scope: 'session' }], sessionId: 'selected' },
  ]);
  await publishMode('selected', 'none', 2);
  assert.equal(selectedMode(host), 'Solo');
  await act(async () => pending.resolve({ snapshot: { sessionId: 'selected', orchestrationMode: 'swarm' } }));
  assert.equal(selectedMode(host), 'Solo', 'a stale reply cannot replace the newer live mode');
});

test('HarnessDelegationPanel: switching A to B isolates pending actions and their answers', async (ctx) => {
  const pending = { A: Promise.withResolvers(), B: Promise.withResolvers() };
  const requests = [];
  const context = makeContext({
    sessionId: 'A',
    snapshot: { sessionId: 'A', orchestrationMode: 'focused' },
    api: {
      invokeCapability(request) {
        requests.push(request);
        return pending[request.sessionId].promise;
      },
    },
    data: { orchestrationMode: 'balanced' },
  });
  const { host, render } = await mountPanel(ctx, HarnessDelegationPanel, context);
  ctx.after(() => defaultSessionLaneStore.clear());
  await click(findButton(host, 'Current session'));
  assert.equal(selectedMode(host), 'Assisted');
  await click(host.querySelector('input[aria-label="Swarm"]'));
  await render({ ...context, sessionId: 'B' });
  await publishMode('B', 'none', 1);
  assert.equal(selectedMode(host), 'Solo');
  const pick = host.querySelector('input[aria-label="Collaborative"]');
  assert.equal(pick.disabled, false, 'A must not block B');
  await click(pick);
  assert.deepEqual(requests, [
    { capability: 'setOrchestrationMode', args: ['swarm', { scope: 'session' }], sessionId: 'A' },
    { capability: 'setOrchestrationMode', args: ['balanced', { scope: 'session' }], sessionId: 'B' },
  ]);
  await act(async () => pending.A.resolve({ snapshot: { sessionId: 'A', orchestrationMode: 'swarm' } }));
  assert.equal(selectedMode(host), 'Solo');
  assert.equal(pick.disabled, true, 'A must not clear B’s pending state');
  await act(async () => {
    pending.B.resolve({ value: { mode: 'balanced' }, snapshot: { sessionId: 'A', orchestrationMode: 'swarm' } });
  });
  assert.equal(pick.disabled, false);
  assert.equal(selectedMode(host), 'Collaborative');
  await publishMode('B', 'focused', 2);
  assert.equal(selectedMode(host), 'Assisted');
});

test('Harness labels: keep output style names and matching user names literal while localizing modes and roles', async (ctx) => {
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
        makeFile('model', 'custom', 'Model text', { label: 'Agent', role: ['worker'], shipped: false }),
      ],
    },
  });
  const { host: styles } = await mountPanel(ctx, HarnessOutputStylePanel, context);
  assert.deepEqual(rowTitles(styles), [
    'Detailed',
    'Simple',
    'Minimal',
    'Extreme Minimal',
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
  assert.deepEqual(rowTitles(models), ['Agent']);
  assert.equal(models.querySelector('.harness-badge-muted').textContent, 'Translated agent');
});
