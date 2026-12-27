import assert from 'node:assert/strict';
import test from 'node:test';

import React, { act } from 'react';
import { installTestDom } from '../test-support/test-dom.mjs';

const { restore } = installTestDom(null, {
  html: '<!doctype html><html><body><main></main></body></html>',
  jsdom: { url: 'https://mixdog.test/' },
  expose: ['HTMLElement', 'Event', 'MouseEvent', 'CustomEvent'],
  globals: { React },
});
test.after(restore);
window.matchMedia ??= () => ({ matches: false, addEventListener() {}, removeEventListener() {} });

const { createRoot } = await import('react-dom/client');
const { useHarnessController } = await import('./harness-state.ts');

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
    await controller.current.toggleClassTool('lead', 'shell', false);
    await controller.current.saveGroupOrder('shared', ['rules']);
    assert.deepEqual(writes, []);
  };
  assert.equal(controller.current.loading, true);
  await act(tryWrites);
  const good = {
    instructionFiles: [makeFile('shared', 'rules', 'original')],
    harnessMeta: {
      disabledBlocks: ['role/lead'],
      order: { role: ['lead'] },
      disabledTools: ['read'],
      classDisabledTools: {},
    },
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

test('useHarnessController class tool lists copy disabledTools once, write only that class, reset drops the key, and roll back', async (t) => {
  const calls = [];
  const firstSave = deferred();
  let fail = false;
  const api = {
    async invokeCapability({ capability }) {
      if (capability !== 'listHarnessTools') return { value: [] };
      return {
        value: [
          { id: 'read', group: 'files', automatic: false, disabled: false, featureBlocked: false },
          { id: 'shell', group: 'execution', automatic: false, disabled: true, featureBlocked: false },
          {
            id: 'agent',
            group: 'agents',
            automatic: false,
            disabled: false,
            featureBlocked: false,
            classLocked: ['agent'],
          },
          { id: 'load_tool', group: 'bridge', automatic: true, disabled: false, featureBlocked: false },
        ],
      };
    },
  };
  const context = {
    api,
    data: {
      instructionFiles: [],
      harnessMeta: { disabledBlocks: [], order: {}, disabledTools: ['shell'], classDisabledTools: { bot: ['read'] } },
      __loadedSections: ['instructionFiles', 'harnessMeta'],
    },
    pending: '',
    async run(capability, args) {
      calls.push([capability, args]);
      if (calls.length === 1) return firstSave.promise;
      if (fail) throw new Error('save failed');
      return { disabledBlocks: [], order: {}, disabledTools: ['shell'], ...args[0] };
    },
    async refreshHarness() {},
    notice() {},
  };
  const controller = await mountController(t, context, { loadTools: true });

  let pending;
  await act(async () => {
    pending = controller.current.toggleClassTool('agent', 'read', false);
  });
  assert.deepEqual(calls, [['saveHarnessMeta', [{ classDisabledTools: { bot: ['read'], agent: ['shell', 'read'] } }]]]);
  assert.deepEqual(controller.current.meta.classDisabledTools, { bot: ['read'], agent: ['shell', 'read'] });
  assert.deepEqual(controller.current.meta.disabledTools, ['shell']);
  assert.equal(controller.current.tools.find((tool) => tool.id === 'read')?.disabled, false);
  await act(async () => {
    firstSave.resolve({
      disabledBlocks: [],
      order: {},
      disabledTools: ['shell'],
      classDisabledTools: { bot: ['read'], agent: ['shell', 'read'] },
    });
    await pending;
  });

  // Class-locked and automatic tools never write
  await act(async () => {
    assert.equal(await controller.current.toggleClassTool('agent', 'agent', true), undefined);
    assert.equal(await controller.current.toggleClassTool('lead', 'load_tool', false), undefined);
  });
  assert.equal(calls.length, 1);

  await act(async () => {
    await controller.current.resetClassTools('bot');
  });
  assert.deepEqual(calls.at(-1), ['saveHarnessMeta', [{ classDisabledTools: { agent: ['shell', 'read'] } }]]);
  assert.deepEqual(controller.current.meta.classDisabledTools, { agent: ['shell', 'read'] });

  fail = true;
  let outcome;
  await act(async () => {
    outcome = await controller.current.toggleClassTool('lead', 'read', false);
  });
  assert.equal(outcome, undefined);
  assert.deepEqual(calls.at(-1), [
    'saveHarnessMeta',
    [{ classDisabledTools: { agent: ['shell', 'read'], lead: ['shell', 'read'] } }],
  ]);
  assert.deepEqual(controller.current.meta.classDisabledTools, { agent: ['shell', 'read'] });

  // A toggle that brings the class back to disabledTools drops its key in the same patch
  fail = false;
  await act(async () => {
    await controller.current.toggleClassTool('agent', 'READ', true);
  });
  assert.deepEqual(calls.at(-1), ['saveHarnessMeta', [{ classDisabledTools: {} }]]);
  assert.deepEqual(controller.current.meta.classDisabledTools, {});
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
    ['saveInstructionFile', [{ group: 'shared', id: 'rules', body: 'my stale edit', expectedRevision: 'rules-1' }]],
    ['getInstructionFile', ['shared', 'rules']],
  ]);
  assert.equal(controller.current.fileFor('shared', 'rules')?.body, 'updated elsewhere');
  assert.equal(controller.current.fileFor('shared', 'rules')?.revision, 'rules-2');
  assert.equal(notices.length, 1);
  assert.equal(notices[0][1], 'warn');
});
