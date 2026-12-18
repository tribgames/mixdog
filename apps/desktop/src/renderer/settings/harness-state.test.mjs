import assert from 'node:assert/strict';
import test from 'node:test';

import React, { act } from 'react';
import { installTestDom, toolModulesSource } from '../test-support/test-dom.mjs';

const { restore } = installTestDom(null, {
  html: '<!doctype html><html><body><main></main></body></html>',
  jsdom: { url: 'https://mixdog.test/' },
  expose: ['HTMLElement', 'Event', 'MouseEvent', 'CustomEvent'],
  globals: { React },
});
test.after(restore);
window.matchMedia ??= () => ({ matches: false, addEventListener() {}, removeEventListener() {} });

const { createRoot } = await import('react-dom/client');
const { announceSetupChange } = await import('../setup-change-refresh.ts');
const { HarnessPageShell, HarnessAccordionRow, HarnessMarkdownEditor } = await import('./harness-shared.tsx');
const { HarnessSystemPreview } = await import('./harness-system-preview.tsx');
const {
  applyBlockOrder,
  blockKey,
  parseHarnessMeta,
  parseHarnessPreview,
  parseHarnessTools,
  parseInstructionFiles,
  toHarnessSlug,
  updateDisabledBlocks,
  updateDisabledTools,
  updateGroupOrder,
} = await import('./harness-types.ts');
const { readRegisteredProjects, useHarnessController } = await import('./harness-state.ts');
const { resetSidebarReferenceCache, sidebarReferenceKeysForMutation } = await import('../sidebar-reference-cache.ts');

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

function deferred() {
  let resolve;
  let reject;
  const promise = new Promise((res, rej) => {
    resolve = res;
    reject = rej;
  });
  return { promise, resolve, reject };
}

async function mountController(t, initialContext, options = {}) {
  const host = document.createElement('div');
  document.body.append(host);
  const root = createRoot(host);
  let latest;
  function Probe({ context, opts }) {
    latest = useHarnessController(context, opts);
    return null;
  }
  const render = (context = initialContext, opts = options) =>
    act(async () => {
      root.render(React.createElement(Probe, { context, opts }));
    });
  await render(initialContext, options);
  t.after(async () => {
    await act(async () => root.unmount());
    host.remove();
  });
  return {
    get current() {
      return latest;
    },
    render,
  };
}

test('applyBlockOrder places named ids first, drops duplicates/unknowns, and keeps remaining order', () => {
  const items = [{ id: 'a' }, { id: 'b' }, { id: 'c' }, { id: 'd' }];
  const ordered = applyBlockOrder(items, ['c', 'missing', 'a', 'c'], (item) => item.id);
  assert.deepEqual(
    ordered.map((item) => item.id),
    ['c', 'a', 'b', 'd']
  );
  const unchanged = applyBlockOrder(items, undefined, (item) => item.id);
  assert.deepEqual(unchanged, items);
  assert.notEqual(unchanged, items);
});

test('parseHarnessMeta trims, deduplicates, strips automatic bridge tools, and drops empty groups', () => {
  assert.deepEqual(parseHarnessMeta(null), { disabledBlocks: [], order: {}, disabledTools: [] });
  assert.deepEqual(
    parseHarnessMeta({
      disabledBlocks: [' shared/a ', '', 'shared/a', 42, 'role/lead'],
      disabledTools: ['Shell', 'load_tool', 'CALL_TOOL', 'Shell', ' '],
      order: {
        shared: ['b', 'a', 'b', ' '],
        ' ': ['x'],
        empty: [' ', null],
      },
    }),
    {
      disabledBlocks: ['shared/a', 'role/lead'],
      disabledTools: ['Shell'],
      order: { shared: ['b', 'a'] },
    }
  );
});

test('parseInstructionFiles, parseHarnessTools, parseHarnessPreview, and slug helpers normalize payloads', () => {
  assert.equal(blockKey('shared', '05-tool-calls'), 'shared/05-tool-calls');
  assert.equal(toHarnessSlug(' My App..v2! '), 'my-app.v2');
  const files = parseInstructionFiles([
    null,
    { group: 'unknown', id: 'x' },
    { group: 'shared', id: '' },
    { group: 'model', id: 'gpt', label: 'GPT', body: 'hi', shipped: true, model: ['gpt-5', 'gpt-5'], revision: 'r1' },
  ]);
  assert.equal(files.length, 1);
  assert.deepEqual(files[0].model, ['gpt-5']);
  assert.equal(files[0].shipped, true);

  const tools = parseHarnessTools([
    { id: 'load_tool', group: 'bridge', automatic: false, disabled: true, featureBlocked: true },
    { id: 'mystery', group: 'nope', automatic: false, disabled: true, featureBlocked: false },
  ]);
  assert.deepEqual(tools, [
    { id: 'load_tool', group: 'bridge', automatic: true, disabled: false, featureBlocked: false },
    { id: 'mystery', group: 'other', automatic: false, disabled: true, featureBlocked: false },
  ]);

  const preview = parseHarnessPreview({
    role: 'lead',
    provider: 'openai',
    model: 'gpt-5',
    projectId: '',
    text: 'hello',
    totalChars: 5,
    blocks: { base: 'hello', stable: '', core: '', requestEnd: '' },
    sections: [{ id: 'shared/a', group: 'shared', label: 'A', tier: 'base', content: 'hello', chars: 5 }],
    tailReminders: [{ id: 'm1', label: 'M1', text: 'remember' }],
  });
  assert.equal(preview?.projectId, null);
  assert.equal(preview?.sections.length, 1);
  assert.equal(preview?.tailReminders.length, 1);
});

test('toggle and order pure helpers handle case-insensitive tools and automatic bridge tools', () => {
  assert.deepEqual(updateDisabledBlocks(['shared/a'], ['shared/b', 'shared/a'], false), ['shared/a', 'shared/b']);
  assert.deepEqual(updateDisabledBlocks(['shared/a', 'shared/b'], ['shared/a'], true), ['shared/b']);
  assert.deepEqual(updateDisabledTools(['Web_Search'], ['web_search', 'load_tool', 'shell'], false), [
    'Web_Search',
    'shell',
  ]);
  assert.deepEqual(updateDisabledTools(['Web_Search', 'shell'], ['web_search'], true), ['shell']);
  assert.deepEqual(updateGroupOrder({ shared: ['a', 'b'], role: ['lead'] }, 'shared', ['b', 'a', 'b']), {
    role: ['lead'],
    shared: ['b', 'a'],
  });
  assert.deepEqual(updateGroupOrder({ shared: ['a'] }, 'shared', []), {});
});

test('held agent and workflow reads follow late pushes and never call replaced capabilities', async (t) => {
  const source = toolModulesSource();
  source.sections.core = async () => true;
  source.publishSection('agents', [{ id: 'worker' }]);
  source.publishSection('workflows', [{ id: 'default' }]);
  const calls = [];
  const api = {
    sections: source.sections,
    async invokeCapability({ capability }) {
      calls.push(capability);
      throw new Error('This capability was replaced by a section.');
    },
  };
  const context = { api, data: { instructionFiles: [], harnessMeta: {} } };
  const controller = await mountController(t, context, { loadAgents: true, loadWorkflows: true });
  assert.deepEqual(calls, []);
  assert.deepEqual(controller.current.agents, [{ id: 'worker' }]);
  assert.deepEqual(controller.current.workflows, [{ id: 'default' }]);
  await act(async () => announceSetupChange('settings_changed'));
  await act(async () => {
    source.publishSection('agents', [{ id: 'advisor' }]);
    source.publishSection('workflows', []);
  });
  assert.deepEqual(controller.current.agents, [{ id: 'advisor' }]);
  assert.deepEqual(controller.current.workflows, []);
  assert.deepEqual(calls, []);
});

test('window sections work without an invoke bridge; non-core hosts keep their last lists until retry', async (t) => {
  const previous = window.mixdogDesktop;
  t.after(() => {
    window.mixdogDesktop = previous;
  });
  const source = toolModulesSource();
  source.sections.core = async () => true;
  source.publishSection('agents', [{ id: 'held' }]);
  source.publishSection('workflows', [{ id: 'held-flow' }]);
  window.mixdogDesktop = { sections: source.sections };
  const context = { api: {}, data: { instructionFiles: [], harnessMeta: {} } };
  const controller = await mountController(t, context, { loadAgents: true, loadWorkflows: true });
  assert.deepEqual(controller.current.agents, [{ id: 'held' }]);
  assert.deepEqual(controller.current.workflows, [{ id: 'held-flow' }]);

  window.mixdogDesktop = previous;
  let fail = false;
  let agent = 'first';
  const api = {
    async invokeCapability({ capability }) {
      if (capability === 'listWorkflows') return { value: [{ id: 'flow' }] };
      if (fail) throw new Error('Agents unavailable');
      return { value: [{ id: agent }] };
    },
  };
  await controller.render({ ...context, api });
  assert.deepEqual(controller.current.agents, [{ id: 'first' }]);
  fail = true;
  await act(async () => controller.current.reload());
  assert.match(controller.current.error, /Agents unavailable/);
  assert.deepEqual(controller.current.agents, [{ id: 'first' }]);
  assert.deepEqual(controller.current.workflows, [{ id: 'flow' }]);
  fail = false;
  agent = 'second';
  await act(async () => controller.current.reload());
  assert.equal(controller.current.error, '');
  assert.deepEqual(controller.current.agents, [{ id: 'second' }]);
});

test('failed harness reads retain the last good files and metadata but only recovered metadata can be patched', async (t) => {
  const writes = [];
  const context = {
    api: {},
    data: {},
    async run(capability, [patch]) {
      writes.push([capability, patch]);
      return patch;
    },
  };
  const controller = await mountController(t, context);
  const tryWrites = async () => {
    await controller.current.toggleBlock('shared', 'rules', false);
    await controller.current.toggleTool('shell', false);
    await controller.current.saveGroupOrder('shared', ['rules']);
    assert.deepEqual(writes, []);
  };
  assert.equal(controller.current.loading, true);
  await act(tryWrites);
  const good = {
    instructionFiles: [makeFile('shared', 'rules', 'original')],
    harnessMeta: { disabledBlocks: ['role/lead'], order: { role: ['lead'] }, disabledTools: ['read'] },
    __loadedSections: ['instructionFiles', 'harnessMeta'],
  };
  await controller.render({ ...context, data: good });
  const failed = {
    instructionFiles: { error: 'File read failed' },
    harnessMeta: { error: 'Metadata read failed' },
    __loadedSections: [],
  };
  await controller.render({ ...context, data: failed });
  assert.equal(controller.current.loading, false);
  assert.match(controller.current.error, /File read failed/);
  assert.equal(controller.current.fileFor('shared', 'rules').body, 'original');
  assert.deepEqual(controller.current.meta, good.harnessMeta);
  await act(tryWrites);
  await controller.render({ ...context, data: { instructionFiles: good.instructionFiles, harnessMeta: null } });
  await act(tryWrites);
  await controller.render({ ...context, data: { ...failed, __loadedSections: undefined } });
  assert.deepEqual(controller.current.meta, good.harnessMeta);
  await act(tryWrites);

  const recovered = {
    ...good,
    instructionFiles: [makeFile('shared', 'rules', 'recovered')],
    harnessMeta: { disabledBlocks: ['role/bot'], order: { role: ['bot'] }, disabledTools: ['grep'] },
  };
  await controller.render({ ...context, data: recovered });
  assert.equal(controller.current.error, '');
  assert.equal(controller.current.fileFor('shared', 'rules').body, 'recovered');
  await act(async () => {
    await controller.current.toggleBlock('shared', 'rules', false);
  });
  assert.deepEqual(writes, [['saveHarnessMeta', { disabledBlocks: ['role/bot', 'shared/rules'] }]]);
});

test('Preview and Back preserve the expanded editor and its unsaved draft even after a preview error', async (t) => {
  const host = document.querySelector('main');
  const root = createRoot(host);
  t.after(() => act(async () => root.unmount()));
  function Editor() {
    const [draft, setDraft] = React.useState('original');
    return React.createElement(
      HarnessAccordionRow,
      { title: 'Rules' },
      React.createElement(HarnessMarkdownEditor, {
        ariaLabel: 'Rules',
        value: draft,
        dirty: draft !== 'original',
        onChange: setDraft,
        onSave() {},
        onCancel() {},
      })
    );
  }
  let fail = true;
  const fetchPreview = async () => {
    if (fail) throw new Error('Preview unavailable');
    return parseHarnessPreview({ text: 'assembled', blocks: { base: 'assembled' } });
  };
  function Page() {
    const [open, setOpen] = React.useState(false);
    return React.createElement(
      HarnessPageShell,
      {
        category: 'system',
        preview: open
          ? React.createElement(HarnessSystemPreview, { fetchPreview, onBack: () => setOpen(false) })
          : undefined,
      },
      React.createElement('button', { type: 'button', className: 'open-preview', onClick: () => setOpen(true) }),
      React.createElement(Editor)
    );
  }
  await act(async () => {
    root.render(React.createElement(Page));
  });
  const click = (selector) => act(async () => host.querySelector(selector).click());
  await click('.harness-row-trigger');
  const field = host.querySelector('textarea');
  await act(async () => {
    Object.getOwnPropertyDescriptor(window.HTMLTextAreaElement.prototype, 'value').set.call(field, 'local draft');
    field.dispatchEvent(new window.Event('input', { bubbles: true }));
  });
  await click('.open-preview');
  assert.ok(field.closest('[hidden]'));
  assert.ok(host.querySelector('.harness-preview .error-notice-actions'));
  fail = false;
  await click('.harness-preview .error-notice-actions button:last-child');
  assert.equal(host.querySelector('.harness-preview-code').textContent, 'assembled');
  await click('.harness-system-preview-back');
});

test('useHarnessController batches rapid toggles against the latest state without wiping earlier clicks', async (t) => {
  const calls = [];
  const first = deferred();
  const second = deferred();
  let refreshed = 0;
  const context = {
    api: {},
    data: {
      instructionFiles: [],
      harnessMeta: { disabledBlocks: [], order: {}, disabledTools: [] },
      __loadedSections: ['instructionFiles', 'harnessMeta'],
    },
    pending: '',
    async run(capability, args) {
      calls.push([capability, args]);
      return calls.length === 1 ? first.promise : second.promise;
    },
    async refreshHarness() {
      refreshed += 1;
    },
    notice() {},
  };
  const controller = await mountController(t, context);
  assert.equal(controller.current.loading, false);

  let p1;
  let p2;
  await act(async () => {
    p1 = controller.current.toggleBlock('shared', 'a', false);
    p2 = controller.current.toggleBlock('shared', 'b', false);
  });
  assert.deepEqual(calls, [
    ['saveHarnessMeta', [{ disabledBlocks: ['shared/a'] }]],
    ['saveHarnessMeta', [{ disabledBlocks: ['shared/a', 'shared/b'] }]],
  ]);
  assert.deepEqual(controller.current.meta.disabledBlocks, ['shared/a', 'shared/b']);

  await act(async () => {
    first.resolve({ disabledBlocks: ['shared/a'], order: {}, disabledTools: [] });
    await p1;
  });
  // Stale first response must not overwrite the newer second optimistic toggle.
  assert.deepEqual(controller.current.meta.disabledBlocks, ['shared/a', 'shared/b']);

  await act(async () => {
    second.resolve({ disabledBlocks: ['shared/a', 'shared/b'], order: {}, disabledTools: [] });
    await p2;
  });
  assert.deepEqual(controller.current.meta.disabledBlocks, ['shared/a', 'shared/b']);
  assert.equal(refreshed, 1);
});

test('useHarnessController loads tools on demand and skips automatic bridge tools on toggle', async (t) => {
  const invoked = [];
  const metaCalls = [];
  const api = {
    async invokeCapability({ capability }) {
      invoked.push(capability);
      if (capability === 'listHarnessTools') {
        return {
          value: [
            { id: 'load_tool', group: 'bridge', automatic: true, disabled: false, featureBlocked: false },
            { id: 'shell', group: 'execution', automatic: false, disabled: false, featureBlocked: false },
          ],
        };
      }
      return { value: [] };
    },
  };
  const baseContext = {
    api,
    data: { instructionFiles: [], harnessMeta: {}, __loadedSections: ['instructionFiles', 'harnessMeta'] },
    pending: '',
    async run(capability, args) {
      metaCalls.push([capability, args]);
      return { disabledBlocks: [], order: args[0].order ?? {}, disabledTools: args[0].disabledTools ?? [] };
    },
    async refreshHarness() {},
    notice() {},
  };

  await mountController(t, baseContext);
  assert.deepEqual(invoked, [], 'no on-demand RPC fires without load flags');

  const controller = await mountController(t, baseContext, { loadTools: true });
  assert.deepEqual(invoked, ['listHarnessTools']);
  assert.equal(controller.current.tools.length, 2);

  await act(async () => {
    await controller.current.setGroupToolsEnabled(['load_tool', 'shell'], false);
    await controller.current.saveGroupOrder('shared', ['b', 'a']);
  });
  assert.deepEqual(metaCalls, [
    ['saveHarnessMeta', [{ disabledTools: ['shell'] }]],
    ['saveHarnessMeta', [{ order: { shared: ['b', 'a'] } }]],
  ]);
  assert.equal(controller.current.tools.find((tool) => tool.id === 'load_tool')?.disabled, false);
  assert.equal(controller.current.tools.find((tool) => tool.id === 'shell')?.disabled, true);
});

test('useHarnessController reloads latest file and warns on INSTRUCTION_FILE_CONFLICT', async (t) => {
  const notices = [];
  const calls = [];
  const serverFile = makeFile('shared', 'rules', 'updated elsewhere', {
    modified: true,
    userOverride: true,
    revision: 'rules-2',
  });
  const context = {
    api: {},
    data: {
      instructionFiles: [makeFile('shared', 'rules', 'initial', { revision: 'rules-1' })],
      harnessMeta: {},
      __loadedSections: ['instructionFiles', 'harnessMeta'],
    },
    pending: '',
    async run(capability, args) {
      calls.push([capability, args]);
      if (capability === 'saveInstructionFile') {
        throw new Error('INSTRUCTION_FILE_CONFLICT: rules changed');
      }
      if (capability === 'getInstructionFile') return serverFile;
      return undefined;
    },
    async refreshHarness() {},
    notice(message, tone) {
      notices.push([message, tone]);
    },
  };
  const controller = await mountController(t, context);
  let outcome;
  await act(async () => {
    outcome = await controller.current.saveInstruction({
      group: 'shared',
      id: 'rules',
      body: 'my stale edit',
      expectedRevision: 'rules-1',
    });
  });
  assert.deepEqual(outcome, { ok: false, conflict: true });
  assert.deepEqual(calls, [
    [
      'saveInstructionFile',
      [{ group: 'shared', id: 'rules', body: 'my stale edit', expectedRevision: 'rules-1' }],
    ],
    ['getInstructionFile', ['shared', 'rules']],
  ]);
  assert.equal(controller.current.fileFor('shared', 'rules')?.body, 'updated elsewhere');
  assert.equal(controller.current.fileFor('shared', 'rules')?.revision, 'rules-2');
  assert.equal(notices.length, 1);
  assert.equal(notices[0][1], 'warn');
});

test('useHarnessController handles model/project mutations, resetCategory, preview, and resetAgentDefinition cache key', async (t) => {
  const calls = [];
  let refreshed = 0;
  const context = {
    api: {
      async invokeCapability({ capability }) {
        calls.push(['invoke', capability]);
        return { value: [] };
      },
    },
    data: {
      instructionFiles: [
        makeFile('model', 'custom-m', 'old', { shipped: false }),
        makeFile('project', 'common', 'shared text', { custom: false }),
        makeFile('project', 'alpha', 'alpha text', { custom: true }),
      ],
      harnessMeta: { disabledBlocks: ['shared/a'], order: {}, disabledTools: [] },
      __loadedSections: ['instructionFiles', 'harnessMeta'],
    },
    pending: '',
    async run(capability, args) {
      calls.push([capability, args]);
      if (capability === 'deleteModelRule') return { id: 'custom-m', deleted: true };
      if (capability === 'deleteProjectInstruction') return { id: args[0], deleted: true, cleared: args[0] === 'common' };
      if (capability === 'getInstructionFile') return makeFile('project', 'common', '', { custom: false, revision: 'c-2' });
      if (capability === 'resetHarnessCategory') {
        return { category: 'system', removed: ['shared/a'], meta: { disabledBlocks: [], order: {}, disabledTools: [] } };
      }
      if (capability === 'previewHarness') {
        return {
          role: 'lead',
          provider: '',
          model: 'gpt-5',
          projectId: null,
          text: 'assembled',
          totalChars: 9,
          blocks: { base: 'assembled', stable: '', core: '', requestEnd: '' },
          sections: [],
          tailReminders: [],
        };
      }
      return undefined;
    },
    async refreshHarness() {
      refreshed += 1;
    },
    notice() {},
  };
  const controller = await mountController(t, context);
  let preview;
  await act(async () => {
    await controller.current.deleteModelRule('custom-m', 'custom-m-1');
    await controller.current.deleteProjectInstruction('alpha');
    await controller.current.deleteProjectInstruction('common');
    await controller.current.resetCategory('system');
    preview = await controller.current.fetchPreview({ role: 'lead', model: ' gpt-5 ', provider: ' ', projectId: '' });
  });
  assert.equal(controller.current.fileFor('model', 'custom-m'), undefined);
  assert.equal(controller.current.fileFor('project', 'alpha'), undefined);
  assert.equal(controller.current.fileFor('project', 'common')?.body, '');
  assert.deepEqual(controller.current.meta.disabledBlocks, []);
  assert.equal(preview?.text, 'assembled');
  assert.deepEqual(calls.at(-1), ['previewHarness', [{ role: 'lead', model: 'gpt-5' }]]);
  assert.ok(refreshed >= 4);

  resetSidebarReferenceCache();
  t.after(() => resetSidebarReferenceCache());
  const projects = await readRegisteredProjects({
    async listProjects() {
      return [{ name: 'mixdog', path: 'C:\\Project\\mixdog', alias: null }];
    },
  });
  assert.equal(projects.length, 1);
  assert.deepEqual(sidebarReferenceKeysForMutation('resetAgentDefinition'), ['agents']);
});
