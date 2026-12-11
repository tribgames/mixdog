import assert from 'node:assert/strict';
import test from 'node:test';
import React, { act } from 'react';
import { installTestDom } from './test-support/test-dom.mjs';

const { restore } = installTestDom(null, {
  html: '<!doctype html><html><body></body></html>',
  expose: ['HTMLElement', 'Element', 'Node', 'navigator'],
});
// The dialog's title-bar dim keeps a module-level frame loop (<= 450ms) alive
// after it unmounts; let it finish before the frame globals are removed.
test.after(async () => {
  await new Promise((resolve) => setTimeout(resolve, 500));
  restore();
});
window.matchMedia = () => ({ matches: false, addEventListener() {}, removeEventListener() {} });
window.requestAnimationFrame = (callback) => window.setTimeout(callback, 0);
window.cancelAnimationFrame = (handle) => window.clearTimeout(handle);

const { createRoot } = await import('react-dom/client');
const { ipcErrorEnvelope, ipcErrorFromEnvelope } = await import('../shared/coded-error.ts');
const { ProjectEditorDialog } = await import('./ProjectEditorDialog.tsx');
const { ProjectListSection } = await import('./ProjectListSection.tsx');

const projects = [{ path: '/work/alpha', name: 'alpha', alias: '' }];

function mountRoot(t) {
  const host = document.createElement('main');
  document.body.append(host);
  const root = createRoot(host);
  t.after(async () => {
    await act(async () => root.unmount());
    host.remove();
  });
  return root;
}

function connectorFixture(ids) {
  const calls = [];
  let rows = ids.map((id) => ({ id, enabled: true }));
  const connectorApi = {
    invokeCapability: async ({ capability, args }) => {
      calls.push([capability, ...args]);
      if (capability === 'setProjectConnectorEnabled') {
        rows = rows.map((row) => (row.id === args[1] ? { ...row, enabled: args[2] } : row));
      }
      return { value: rows };
    },
  };
  return { calls, connectorApi };
}

test('opening project settings by path shows the dialog while no Projects panel is active', async (t) => {
  const root = mountRoot(t);
  const ref = React.createRef();
  await act(async () =>
    root.render(
      React.createElement(
        React.Fragment,
        null,
        // The Projects panel exists but is inactive.
        React.createElement(ProjectListSection, {
          active: false,
          projects,
          selectedProjectPath: '',
          onChooseFolder: async () => '',
          onCreateProject() {},
          onRename() {},
          onRemove() {},
        }),
        React.createElement(ProjectEditorDialog, { ref, projects, onRename() {}, onRemove() {} })
      )
    )
  );
  assert.equal(document.querySelector('.projects-edit-dialog'), null);
  await act(async () => ref.current.open('/work/alpha'));
  assert.ok(document.querySelector('.projects-edit-dialog'), 'dialog shows for the opened project');
  assert.equal(document.querySelector('input[name="project-alias"]').value, 'alpha');
});

test('three Gmail accounts are one Gmail row whose switch writes all three; a single connector is unchanged', async (t) => {
  const root = mountRoot(t);
  const { calls, connectorApi } = connectorFixture(['gmail', 'gmail-2', 'gmail-3', 'notion']);
  const ref = React.createRef();
  await act(async () =>
    root.render(React.createElement(ProjectEditorDialog, { ref, projects, connectorApi, onRename() {}, onRemove() {} }))
  );
  await act(async () => ref.current.open('/work/alpha'));
  await act(async () => new Promise((resolve) => setTimeout(resolve, 0)));
  const list = document.querySelector('[data-connector-switches="project"]');
  const rowEls = [...list.querySelectorAll('.connector-switch-row')];
  assert.deepEqual(
    rowEls.map((row) => row.querySelector('.connector-switch-name').textContent),
    ['Gmail', 'Notion']
  );
  assert.equal(rowEls[0].querySelector('svg.lucide-plug'), null, 'the Gmail icon, not the generic plug');
  const inputs = () => [...list.querySelectorAll('input[type="checkbox"]')];
  await act(async () => inputs()[0].click());
  await act(async () => new Promise((resolve) => setTimeout(resolve, 0)));
  assert.deepEqual(calls.slice(1), [
    ['setProjectConnectorEnabled', '/work/alpha', 'gmail', false],
    ['setProjectConnectorEnabled', '/work/alpha', 'gmail-2', false],
    ['setProjectConnectorEnabled', '/work/alpha', 'gmail-3', false],
  ]);
  assert.deepEqual(
    inputs().map((input) => input.checked),
    [false, true]
  );
});

test('project settings switch a connector off for the project; every other one stays on', async (t) => {
  const root = mountRoot(t);
  const { calls, connectorApi } = connectorFixture(['github', 'notion']);
  const ref = React.createRef();
  await act(async () =>
    root.render(React.createElement(ProjectEditorDialog, { ref, projects, connectorApi, onRename() {}, onRemove() {} }))
  );
  await act(async () => ref.current.open('/work/alpha'));
  await act(async () => new Promise((resolve) => setTimeout(resolve, 0)));
  const list = document.querySelector('[data-connector-switches="project"]');
  assert.ok(list);
  assert.deepEqual(calls[0], ['getProjectConnectors', '/work/alpha']);
  const inputs = () => [...list.querySelectorAll('input[type="checkbox"]')];
  assert.deepEqual(
    inputs().map((input) => input.checked),
    [true, true]
  );
  await act(async () => inputs()[0].click());
  await act(async () => new Promise((resolve) => setTimeout(resolve, 0)));
  assert.deepEqual(calls.at(-1), ['setProjectConnectorEnabled', '/work/alpha', 'github', false]);
  assert.deepEqual(
    inputs().map((input) => input.checked),
    [false, true]
  );
});

/** Common memory's editor over a memory control whose every read waits until the test settles it. */
async function memoryEditor(t) {
  const root = mountRoot(t);
  const ref = React.createRef();
  const reads = [];
  const onMemoryControl = () => new Promise((resolve, reject) => reads.push({ resolve, reject }));
  await act(async () =>
    root.render(React.createElement(ProjectEditorDialog, { ref, projects, onMemoryControl, onRename() {}, onRemove() {} }))
  );
  await act(async () => ref.current.open(null));
  const settle = async (outcome) => {
    await act(async () => outcome(reads.at(-1)));
    await act(async () => new Promise((resolve) => setTimeout(resolve, 0)));
  };
  return { reads, settle, pane: () => document.querySelector('.projects-memory-editor') };
}

const EMPTY_CATALOG = JSON.stringify({ entries: [], projectScopes: [], nextOffset: null });

/** A core refusal as the page gets it: an Error with its code, carried across the window's IPC and `contextBridge`, which keep only the message. */
const refusedOverIpc = (message, code) =>
  new Error(ipcErrorFromEnvelope(structuredClone(ipcErrorEnvelope(Object.assign(new Error(message), { code })))).message);

test('the instructions pane names the step of a memory database still opening and shows the rows once it is open', async (t) => {
  const { reads, settle, pane } = await memoryEditor(t);
  await settle(({ reject }) => reject(refusedOverIpc('memory runtime is starting (phase: starting, 3 s)', 'MEMORY_RUNTIME_STARTING')));
  assert.match(pane().querySelector('[role="status"]').textContent, /Memory is starting its database \((\d+m )?\d+s\)/);
  await settle(({ reject }) =>
    reject(refusedOverIpc('memory runtime is starting (phase: recovering, 90 s)', 'MEMORY_RUNTIME_RECOVERING'))
  );
  assert.match(
    pane().querySelector('[role="status"]').textContent,
    /Memory is recovering its database after an unclean shutdown \((\d+m )?\d+s\)/
  );
  assert.equal(document.querySelector('.error-notice'), null, 'an opening that still runs is a state, not an error');
  assert.equal(reads.length, 3, 'the read is sent again while the opening runs');
  await settle(({ resolve }) => resolve(EMPTY_CATALOG));
  assert.equal(pane().querySelector('[role="status"]'), null);
  assert.match(pane().textContent, /No memories yet\./);
  assert.equal(document.querySelector('.error-notice'), null);
});

/** The text a notice shows once its details are opened. */
const openedDetails = async (notice) => {
  const show = [...notice.querySelectorAll('button')].find((button) => button.textContent.includes('Show details'));
  assert.ok(show, 'the refusal is behind the details control');
  await act(async () => show.click());
  return notice.querySelector('.error-notice-details').textContent;
};

test('the instructions pane tells a data folder the database cannot use once, with no Retry and no further read', async (t) => {
  const { reads, settle, pane } = await memoryEditor(t);
  const cause = 'PostgreSQL cannot use the folder C:/Users/x: move the Mixdog data folder to a path of letters your system code page can write.';
  await settle(({ reject }) => reject(refusedOverIpc(cause, 'MEMORY_RUNTIME_UNSUPPORTED_PATH')));
  const notice = pane().querySelector('.error-notice');
  assert.match(notice.textContent, /Memory cannot use its data folder\./);
  assert.match(notice.textContent, /set MIXDOG_DATA_DIR to a folder elsewhere \(Mixdog then starts with empty memory; your memories stay in the old folder\), then restart Mixdog\./);
  assert.ok(!notice.textContent.includes(cause), 'the core text is not the body');
  assert.ok((await openedDetails(notice)).includes(cause));
  assert.equal(
    [...notice.querySelectorAll('button')].some((button) => button.textContent.includes('Retry')),
    false,
    'retrying cannot help a folder only the user can change'
  );
  assert.equal(reads.length, 1);
});

test('the instructions pane shows why the memory database did not open and reads again on Retry', async (t) => {
  const { reads, settle, pane } = await memoryEditor(t);
  const chain =
    'memory runtime did not become ready: postgres runtime: pg_ctl start failed: exited\npostgres log:\nFATAL:  lock file "postmaster.pid" already exists\nHINT:  Is another postmaster (PID 4242) running in data directory "C:/x/pgdata"?';
  await settle(({ reject }) => reject(refusedOverIpc(chain, 'MEMORY_RUNTIME_FAILED')));
  const notice = pane().querySelector('.error-notice');
  assert.match(notice.textContent, /Memory could not start\./);
  assert.match(notice.textContent, /See the details for the reason, then try again\./);
  assert.doesNotMatch(notice.textContent, /did not become ready|postgres runtime/, 'the internal chain is not the body');
  const details = await openedDetails(notice);
  assert.ok(details.includes('FATAL:  lock file "postmaster.pid" already exists'), details);
  assert.ok(details.includes('HINT:  Is another postmaster (PID 4242) running'), details);
  assert.doesNotMatch(notice.textContent, /MEMORY_RUNTIME_FAILED/, 'the code trailer is not shown');
  assert.equal(reads.length, 1, 'a failed opening is not read again by itself');
  const retry = [...notice.querySelectorAll('button')].find((button) => button.textContent.includes('Retry'));
  await act(async () => retry.click());
  assert.equal(reads.length, 2);
  await settle(({ resolve }) => resolve(EMPTY_CATALOG));
  assert.equal(document.querySelector('.error-notice'), null);
  assert.match(pane().textContent, /No memories yet\./);
});
