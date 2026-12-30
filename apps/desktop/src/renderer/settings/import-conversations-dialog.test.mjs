import assert from 'node:assert/strict';
import test from 'node:test';
import { waitFor } from '../test-support/wait-for.mjs';

import React, { act } from 'react';
import { installTestDom } from '../test-support/test-dom.mjs';

const { dom } = installTestDom(null, {
  html: '<!doctype html><html><body></body></html>',
  jsdom: { url: 'https://mixdog.test/' },
  expose: ['HTMLElement', 'HTMLInputElement', 'CustomEvent', 'Event'],
  actEnvironment: false,
});
globalThis.React = React;
Object.defineProperty(globalThis, 'navigator', { configurable: true, value: dom.window.navigator });
globalThis.IS_REACT_ACT_ENVIRONMENT = true;
window.HTMLElement.prototype.attachEvent = () => {};
window.HTMLElement.prototype.detachEvent = () => {};
window.matchMedia = () => ({ matches: false, addEventListener() {}, removeEventListener() {} });

const { createRoot } = await import('react-dom/client');
const { ImportConversationsDialog } = await import('./import-conversations-dialog.tsx');
const model = await import('./import-conversations-model.ts');

const row = (id, importedSessionId = null) => ({
  id,
  source: 'codex',
  title: `Conversation ${id}`,
  cwd: `C:\\Project\\${id}`,
  modifiedAt: Date.now() - 1000,
  messageCount: id === 'c' ? null : 12,
  importedSessionId,
  warnings: [],
});

const job = (overrides = {}) => ({
  jobId: 'job-1',
  seq: 1,
  state: 'running',
  total: 2,
  processed: 0,
  imported: 0,
  skippedAlreadyImported: 0,
  failed: 0,
  byProject: [],
  results: [],
  ...overrides,
});

test('an already-imported row cannot be selected', () => {
  const imported = row('x', 'session-1');
  const selection = model.toggleImportRow(model.EMPTY_IMPORT_SELECTION, imported);
  assert.equal(selection.ids.size, 0);
  assert.equal(model.isRowSelected({ all: true, ids: new Set() }, imported), false);
});

async function mount(t, { rows, calls, api = {}, invoke, complete = true }) {
  const previous = window.mixdogDesktop;
  window.mixdogDesktop = {
    setTitleBarDimmed() {},
    rendererDiagnostic() {},
    listProjects: async () => [],
    addProject: async () => undefined,
    readCapabilities: async ([request]) => {
      calls.push(['read', request.capability, request.args[0]]);
      return [
        {
          ok: true,
          value: {
            searchedRoot: 'C:\\Users\\me\\.codex\\sessions',
            viewId: 'view-1',
            complete,
            matchedCount: rows.length,
            selectableCount: rows.filter((entry) => !entry.importedSessionId).length,
            projects: [],
            rows,
            nextCursor: null,
          },
        },
      ];
    },
    ...api,
    invokeCapability: async ({ capability, args }) => {
      calls.push(['invoke', capability, args[0]]);
      const custom = invoke?.(capability, args[0]);
      if (custom !== undefined) return { value: custom };
      if (capability === 'getConversationImportJobs') return { value: { jobs: [] } };
      return { value: job() };
    },
  };
  const host = document.createElement('main');
  document.body.append(host);
  const root = createRoot(host);
  await act(async () => root.render(React.createElement(ImportConversationsDialog, { onClose() {} })));
  await act(async () => new Promise((resolve) => setTimeout(resolve, 10)));
  t.after(async () => {
    await act(async () => root.unmount());
    host.remove();
    window.mixdogDesktop = previous;
  });
}

const click = (element) => act(async () => element.click());
const rowBoxes = () => [...document.querySelectorAll('.settings-import-item > input')];
const primary = () => document.querySelector('.mx-dialog-foot .is-primary');

test('a single import joins early app progress to its start response and ignores acknowledged replay', async (t) => {
  const { announcedEvent } = await import('../../shared/core-announcements.ts');
  const { importJobStore } = await import('../import-job-store.ts');
  const listeners = new Set();
  const opened = [];
  const onOpen = (event) => opened.push(event.detail.sessionId);
  window.addEventListener('mixdog:open-imported-session', onOpen);
  t.after(() => {
    window.removeEventListener('mixdog:open-imported-session', onOpen);
    importJobStore.dispose();
  });
  const publish = (snapshot) => {
    const event = announcedEvent('import/progress/updated', { job: snapshot });
    assert.equal(event?.name, 'conversation-import-progress');
    for (const listener of listeners) listener(event.value);
  };
  const completed = job({
    state: 'completed',
    seq: 3,
    results: [
      { candidateId: 'b', status: 'imported', sessionId: 'other', warnings: [] },
      { candidateId: 'a', status: 'imported', sessionId: 'chosen', warnings: [] },
    ],
  });
  const unrelated = { ...completed, jobId: 'unrelated' };
  await mount(t, {
    calls: [],
    rows: [row('a')],
    api: {
      subscribeConversationImportProgress(listener) {
        listeners.add(listener);
        return () => listeners.delete(listener);
      },
    },
    invoke(capability) {
      if (capability !== 'startConversationImport') return undefined;
      publish(unrelated);
      publish(completed);
      return job();
    },
  });
  await click(rowBoxes()[0]);
  await click(primary());
  await act(async () => publish(completed));
  assert.deepEqual(opened, ['chosen']);
  assert.equal(importJobStore.get()?.jobId, 'unrelated');
});

test('a terminal start reply stays available when the dialog closes before the session opens', async (t) => {
  const { importJobStore } = await import('../import-job-store.ts');
  t.after(() => importJobStore.dispose());
  const completed = job({
    state: 'completed',
    imported: 1,
    results: [{ candidateId: 'a', status: 'imported', sessionId: 'chosen', warnings: [] }],
  });
  let releaseProjects;
  await t.test('close while preparing the project', async (dialog) => {
    await mount(dialog, {
      rows: [row('a')],
      calls: [],
      api: {
        listProjects: () =>
          new Promise((resolve) => {
            releaseProjects = resolve;
          }),
      },
      invoke: (capability) => (capability === 'startConversationImport' ? completed : undefined),
    });
    await click(rowBoxes()[0]);
    await click(primary());
    await click(document.querySelector('.mx-dialog-close'));
  });
  await act(async () => releaseProjects([]));
  await mount(t, { rows: [row('a')], calls: [] });
  assert.match(document.body.textContent, /Imported 1 conversation(?!s)/);
});

test('dialog: choose file from the empty state pins the returned row and imports it by id', async (t) => {
  const calls = [];
  const picked = { ...row('picked'), title: 'Picked file' };
  await mount(t, {
    rows: [],
    calls,
    api: { chooseConversationImportFile: async () => 'C:\\x\\picked.jsonl' },
    invoke: (capability) => (capability === 'registerConversationImportFile' ? { row: picked } : undefined),
  });
  await click(document.querySelector('.settings-import-empty button'));
  await act(async () => new Promise((resolve) => setTimeout(resolve, 10)));
  const items = document.querySelectorAll('.settings-import-item');
  assert.equal(items.length, 1);
  assert.match(items[0].textContent, /Picked file/);
  assert.equal(items[0].querySelector('input').checked, true);
  assert.equal(primary().textContent, 'Import and continue');
  await click(primary());
  const start = calls.find((call) => call[1] === 'startConversationImport');
  assert.deepEqual(start[2].selection, { ids: ['picked'] });
});

test('dialog: a selection made before a query refresh is dropped and cannot be submitted', async (t) => {
  const calls = [];
  let release;
  const page = (viewId) => ({
    searchedRoot: 'C:\\root',
    viewId,
    complete: true,
    matchedCount: 2,
    selectableCount: 2,
    projects: [],
    rows: [row('a'), row('b')],
    nextCursor: null,
  });
  let reads = 0;
  await mount(t, {
    rows: [row('a'), row('b')],
    calls,
    api: {
      readCapabilities: async () => {
        reads += 1;
        if (reads === 1) return [{ ok: true, value: page('view-1') }];
        await new Promise((resolve) => {
          release = resolve;
        });
        return [{ ok: true, value: page('view-2') }];
      },
    },
  });
  await click(rowBoxes()[0]);
  assert.equal(primary().textContent, 'Import and continue');

  const search = document.querySelector('input[type="search"]');
  await act(async () => {
    Object.getOwnPropertyDescriptor(window.HTMLInputElement.prototype, 'value').set.call(search, 'zzz');
    search.dispatchEvent(new window.Event('input', { bubbles: true }));
  });
  assert.equal(primary().disabled, true);
  assert.equal(primary().textContent, 'Import');
  await waitFor(() => reads === 2);
  // The refresh is in flight: nothing is selected and nothing can be picked or submitted.
  assert.equal(primary().disabled, true);
  assert.equal(
    rowBoxes().every((box) => box.disabled),
    true
  );
  await click(primary());
  assert.equal(
    calls.some((call) => call[1] === 'startConversationImport'),
    false
  );
  await act(async () => release());
  assert.equal(rowBoxes()[0].checked, false);
  assert.equal(rowBoxes()[0].disabled, false);
});

test('dialog: "Import and continue" is only for exactly one conversation, never a partial select-all', async (t) => {
  await mount(t, { rows: [row('a'), row('b')], calls: [], complete: false });
  const selectAll = document.querySelector('.settings-import-select-all input');
  assert.equal(selectAll.disabled, true);
  const boxes = rowBoxes();
  await click(boxes[0]);
  assert.equal(primary().textContent, 'Import and continue');
  await click(boxes[1]);
  assert.equal(primary().textContent, 'Import 2');
});

for (const picked of ['one', 'several']) {
  test(`dialog: an import of ${picked} that a restarted core no longer knows is over, and is told as interrupted`, async (t) => {
    const { importJobStore } = await import('../import-job-store.ts');
    t.after(() => importJobStore.dispose());
    await mount(t, { rows: [row('a'), row('b')], calls: [] });
    const boxes = rowBoxes();
    await click(boxes[0]);
    if (picked === 'several') await click(boxes[1]);
    await click(primary());
    const read = () => act(async () => window.dispatchEvent(new window.Event('focus')));
    await read();
    assert.match(document.body.textContent, /Interrupted by app restart/);
    assert.equal(document.querySelector('.mx-dialog-close').disabled, false);
    assert.equal(document.querySelector('.settings-import-progress'), null);
  });
}

test('dialog: a read that fails or gives no list leaves a running import running', async (t) => {
  let answer = { jobs: null };
  await mount(t, {
    rows: [row('a'), row('b')],
    calls: [],
    invoke: (capability) => {
      if (capability !== 'getConversationImportJobs') return undefined;
      if (answer instanceof Error) throw answer;
      return answer;
    },
  });
  for (const box of rowBoxes()) await click(box);
  await click(primary());
  const read = () => act(async () => window.dispatchEvent(new window.Event('focus')));
  await read();
  answer = new Error('unreachable');
  await read();
  assert.match(document.body.textContent, /Importing conversations/);
});

test('dialog: the core connection coming back asks after a running import, with nothing pressed', async (t) => {
  const { importJobStore } = await import('../import-job-store.ts');
  t.after(() => importJobStore.dispose());
  let tell;
  const sections = {
    subscribe(listener) {
      tell = listener;
      return () => {};
    },
  };
  await mount(t, { rows: [row('a'), row('b')], calls: [], api: { sections } });
  for (const box of rowBoxes()) await click(box);
  await click(primary());
  assert.match(document.body.textContent, /Importing conversations/);
  await act(async () => tell?.({ kind: 'status', status: 'connecting' }));
  assert.match(document.body.textContent, /Importing conversations/);
  await act(async () => tell?.({ kind: 'status', status: 'ready' }));
  assert.match(document.body.textContent, /Interrupted by app restart/);
});
