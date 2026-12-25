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
const { overrideConfirmAction } = await import('./app-confirm.tsx');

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

test('a project renamed or removed by another client while its settings are open says so and keeps the typed name', async (t) => {
  const root = mountRoot(t);
  const ref = React.createRef();
  const show = (stored) =>
    act(async () =>
      root.render(React.createElement(ProjectEditorDialog, { ref, projects: stored, onRename() {}, onRemove() {} }))
    );
  const input = () => document.querySelector('input[name="project-alias"]');
  const notice = () => document.querySelector('.projects-edit-dialog .changed-elsewhere');
  await show(projects);
  await act(async () => ref.current.open('/work/alpha'));
  assert.equal(notice(), null);
  await act(async () => {
    Object.getOwnPropertyDescriptor(window.HTMLInputElement.prototype, 'value').set.call(input(), 'Typed');
    input().dispatchEvent(new window.Event('input', { bubbles: true }));
  });
  await show([{ ...projects[0], alias: 'Theirs' }]);
  assert.equal(input().value, 'Typed');
  assert.match(notice()?.textContent ?? '', /Changed elsewhere · Load again/);
  await act(async () => notice().querySelector('button').click());
  assert.equal(input().value, 'Theirs');
  assert.equal(notice(), null);
  await show([]);
  assert.equal(notice()?.textContent, 'Changed elsewhere');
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
    root.render(
      React.createElement(ProjectEditorDialog, { ref, projects, onMemoryControl, onRename() {}, onRemove() {} })
    )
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
  new Error(
    ipcErrorFromEnvelope(structuredClone(ipcErrorEnvelope(Object.assign(new Error(message), { code })))).message
  );

test('the instructions pane names the step of a memory database still opening and shows the rows once it is open', async (t) => {
  const { reads, settle, pane } = await memoryEditor(t);
  await settle(({ reject }) =>
    reject(refusedOverIpc('memory runtime is starting (phase: starting, 3 s)', 'MEMORY_RUNTIME_STARTING'))
  );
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
  const cause =
    'PostgreSQL cannot use the folder C:/Users/x: move the Mixdog data folder to a path of letters your system code page can write.';
  await settle(({ reject }) => reject(refusedOverIpc(cause, 'MEMORY_RUNTIME_UNSUPPORTED_PATH')));
  const notice = pane().querySelector('.error-notice');
  assert.match(notice.textContent, /Memory cannot use its data folder\./);
  assert.match(
    notice.textContent,
    /set MIXDOG_DATA_DIR to a folder elsewhere \(Mixdog then starts with empty memory; your memories stay in the old folder\), then restart Mixdog\./
  );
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
  assert.doesNotMatch(
    notice.textContent,
    /did not become ready|postgres runtime/,
    'the internal chain is not the body'
  );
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

const flush = () => act(async () => new Promise((resolve) => setTimeout(resolve, 0)));

function undoSnapshotFixture(t, initial = null, initialError = null) {
  const calls = [];
  let state = initial ? { ...initial } : null;
  let readError = initialError;
  const previous = window.mixdogDesktop;
  window.mixdogDesktop = {
    invokeCapability: async ({ capability, args }) => {
      calls.push([capability, ...args]);
      if (capability === 'getProjectConnectors') return { value: [] };
      if (capability === 'getProjectUndoSnapshots') {
        if (readError) throw readError;
        return { value: { ...state } };
      }
      if (capability === 'clearProjectUndoSnapshots') {
        const [, expectedRoot, expectedBytes] = args;
        if (!state || state.repositoryRoot === null) {
          throw new Error('Undo snapshots are unavailable for this project.');
        }
        if (state.repositoryRoot !== expectedRoot) {
          throw new Error('Undo snapshots target repository changed before clearing.');
        }
        if (state.busy) {
          throw new Error('Folder is in use.');
        }
        if (state.exists && state.bytes !== expectedBytes) {
          throw new Error('Undo snapshot usage changed before clearing.');
        }
        const cleared = state.exists;
        const freedBytes = cleared ? state.bytes : 0;
        state = { ...state, bytes: 0, exists: false, canClear: false };
        return { value: { cleared, freedBytes, remainingBytes: 0 } };
      }
      throw new Error(`unexpected capability: ${capability}`);
    },
  };
  t.after(() => {
    window.mixdogDesktop = previous;
  });
  return {
    calls,
    getState() {
      return state ? { ...state } : null;
    },
    setState(next) {
      state = { ...next };
      readError = null;
    },
    setReadError(error) {
      readError = error;
    },
  };
}

const undoSnapshotSection = () =>
  [...document.querySelectorAll('.projects-edit-dialog .extensions-section')].find(
    (section) => section.querySelector('h3')?.textContent === 'Checkpoints'
  ) ?? null;

const undoSnapshotClearButton = (section) =>
  [...(section?.querySelectorAll('button') ?? [])].find((button) => /clear/i.test(button.textContent ?? '')) ?? null;

const snapshotCalls = (calls, name) => calls.filter(([capability]) => capability === name);

test('project settings show Undo snapshots for registered projects only and confirm Undo loss on clear', async (t) => {
  const projectPath = '/work/repo/apps/web';
  const repositoryRoot = '/work/repo';
  const scopedProjects = [...projects, { path: projectPath, name: 'web', alias: '' }];
  const fixture = undoSnapshotFixture(t, {
    projectPath,
    repositoryRoot,
    bytes: 128 * 1024 * 1024,
    exists: true,
    busy: false,
    canClear: true,
  });
  const prompts = [];
  let approve = false;
  overrideConfirmAction((message, options) => {
    prompts.push({ message, options });
    return approve;
  });
  t.after(() => overrideConfirmAction(null));

  const root = mountRoot(t);
  const ref = React.createRef();
  await act(async () =>
    root.render(
      React.createElement(ProjectEditorDialog, { ref, projects: scopedProjects, onRename() {}, onRemove() {} })
    )
  );

  await act(async () => ref.current.open(null));
  await flush();
  assert.ok(document.querySelector('.projects-edit-dialog'));
  assert.equal(undoSnapshotSection(), null, 'Common Memory does not show Undo snapshots');
  assert.deepEqual(snapshotCalls(fixture.calls, 'getProjectUndoSnapshots'), []);

  await act(async () => ref.current.open(projectPath));
  await flush();
  assert.deepEqual(snapshotCalls(fixture.calls, 'getProjectUndoSnapshots'), [['getProjectUndoSnapshots', projectPath]]);
  const section = undoSnapshotSection();
  assert.ok(section, 'registered project shows an Undo snapshots section');
  assert.match(section.textContent, /128 MB/);
  const clear = undoSnapshotClearButton(section);
  assert.ok(clear && !clear.disabled, 'Clear action is enabled when snapshots can be cleared');

  approve = false;
  await act(async () => clear.click());
  await flush();
  assert.equal(prompts.length, 1);
  assert.equal(prompts[0].options.danger, true);
  const confirmText = [prompts[0].options.title, prompts[0].message, prompts[0].options.description]
    .filter(Boolean)
    .join('\n');
  assert.match(confirmText, /\/work\/repo(?![/\\])/, 'confirmation names repositoryRoot');
  assert.match(confirmText, /subproject|other projects|shared/i, 'confirmation mentions shared subprojects');
  assert.match(confirmText, /undo/i, 'confirmation states Undo is lost');
  assert.match(confirmText, /review|change/i, 'confirmation states previous review is lost');
  assert.match(confirmText, /lost|removed|cleared|unavailable|permanently|cannot/i);
  assert.match(confirmText, /files/i, 'confirmation states current files are preserved');
  assert.match(confirmText, /history|conversation/i, 'confirmation states history is preserved');
  assert.match(confirmText, /preserv|unchanged|untouched|unaffected|stay|kept|keep|intact|remain/i);
  assert.deepEqual(snapshotCalls(fixture.calls, 'clearProjectUndoSnapshots'), []);
  assert.match(undoSnapshotSection().textContent, /128 MB/);

  approve = true;
  await act(async () => undoSnapshotClearButton(undoSnapshotSection()).click());
  await flush();
  assert.deepEqual(snapshotCalls(fixture.calls, 'clearProjectUndoSnapshots'), [
    ['clearProjectUndoSnapshots', projectPath, repositoryRoot, 128 * 1024 * 1024],
  ]);
  assert.deepEqual(
    snapshotCalls(fixture.calls, 'getProjectUndoSnapshots'),
    [['getProjectUndoSnapshots', projectPath]],
    'clean clear does not perform a duplicate usage scan'
  );
  assert.doesNotMatch(undoSnapshotSection().textContent, /128 MB/);
  assert.match(undoSnapshotSection().textContent, /No checkpoints stored/);
  assert.equal(undoSnapshotClearButton(undoSnapshotSection())?.disabled, true);
});

test('project Undo snapshot cleanup is disabled when busy or unavailable', async (t) => {
  const scenarioProjects = [
    { path: '/work/busy', name: 'busy', alias: '' },
    { path: '/work/no-repo', name: 'no-repo', alias: '' },
    { path: '/work/unavailable', name: 'unavailable', alias: '' },
  ];
  const cases = [
    {
      label: 'busy',
      path: '/work/busy',
      state: {
        projectPath: '/work/busy',
        repositoryRoot: '/work/busy',
        bytes: 64 * 1024 * 1024,
        exists: true,
        busy: true,
        canClear: false,
      },
      requireButton: true,
    },
    {
      label: 'unavailable (no repository)',
      path: '/work/no-repo',
      state: {
        projectPath: '/work/no-repo',
        repositoryRoot: null,
        bytes: 0,
        exists: false,
        busy: false,
        canClear: false,
      },
      requireButton: true,
    },
    {
      label: 'unavailable (read error)',
      path: '/work/unavailable',
      error: new Error('undo snapshots unavailable'),
      requireButton: false,
    },
  ];
  const fixture = undoSnapshotFixture(t);
  const prompts = [];
  overrideConfirmAction((message, options) => {
    prompts.push({ message, options });
    return true;
  });
  t.after(() => overrideConfirmAction(null));

  for (const scenario of cases) {
    fixture.calls.length = 0;
    if (scenario.error) fixture.setReadError(scenario.error);
    else fixture.setState(scenario.state);
    const host = document.createElement('main');
    document.body.append(host);
    const root = createRoot(host);
    try {
      const ref = React.createRef();
      await act(async () =>
        root.render(
          React.createElement(ProjectEditorDialog, { ref, projects: scenarioProjects, onRename() {}, onRemove() {} })
        )
      );
      await act(async () => ref.current.open(scenario.path));
      await flush();
      const section = undoSnapshotSection();
      assert.ok(section, `${scenario.label}: Undo snapshots section renders`);
      const clear = undoSnapshotClearButton(section);
      if (scenario.requireButton) {
        assert.ok(clear, `${scenario.label}: Clear action renders`);
        assert.equal(clear.disabled, true, `${scenario.label}: Clear action is disabled`);
      } else if (clear) {
        assert.equal(clear.disabled, true, `${scenario.label}: Clear action is disabled`);
      }
      if (clear) {
        await act(async () => clear.click());
        await flush();
      }
      assert.equal(prompts.length, 0, `${scenario.label}: disabled Clear does not prompt`);
      assert.deepEqual(snapshotCalls(fixture.calls, 'clearProjectUndoSnapshots'), []);
    } finally {
      await act(async () => root.unmount());
      host.remove();
    }
  }
});

test('switching projects while Undo snapshot confirmation is open aborts confirmation without clearing', async (t) => {
  const twoProjects = [
    { path: '/work/alpha', name: 'alpha', alias: '' },
    { path: '/work/beta', name: 'beta', alias: '' },
  ];
  const usageByPath = new Map([
    [
      '/work/alpha',
      {
        projectPath: '/work/alpha',
        repositoryRoot: '/work/alpha',
        bytes: 128 * 1024 * 1024,
        exists: true,
        busy: false,
        canClear: true,
      },
    ],
    [
      '/work/beta',
      {
        projectPath: '/work/beta',
        repositoryRoot: '/work/beta',
        bytes: 32 * 1024 * 1024,
        exists: true,
        busy: false,
        canClear: true,
      },
    ],
  ]);
  const calls = [];
  const previous = window.mixdogDesktop;
  window.mixdogDesktop = {
    invokeCapability: async ({ capability, args }) => {
      calls.push([capability, ...args]);
      if (capability === 'getProjectConnectors') return { value: [] };
      if (capability === 'getProjectUndoSnapshots') return { value: { ...usageByPath.get(args[0]) } };
      if (capability === 'clearProjectUndoSnapshots') {
        return { value: { cleared: true, freedBytes: 0, remainingBytes: 0 } };
      }
      throw new Error(`unexpected capability: ${capability}`);
    },
  };
  t.after(() => {
    window.mixdogDesktop = previous;
  });

  const prompts = [];
  overrideConfirmAction(
    (message, options) =>
      new Promise((resolve) => {
        prompts.push({ message, options, resolve });
      })
  );
  t.after(() => overrideConfirmAction(null));

  const root = mountRoot(t);
  const ref = React.createRef();
  const render = (active = true) =>
    act(async () =>
      root.render(
        React.createElement(ProjectEditorDialog, {
          ref,
          active,
          projects: twoProjects,
          onRename() {},
          onRemove() {},
        })
      )
    );
  await render(true);
  await act(async () => ref.current.open('/work/alpha'));
  await flush();
  assert.match(undoSnapshotSection().textContent, /128 MB/);

  const alphaClear = undoSnapshotClearButton(undoSnapshotSection());
  await act(async () => {
    alphaClear.click();
    alphaClear.click();
  });
  await flush();
  assert.equal(prompts.length, 1, 'duplicate clicks do not open a second confirmation');
  assert.equal(undoSnapshotClearButton(undoSnapshotSection()).disabled, true);
  assert.equal(prompts[0].options.signal?.aborted, false);

  await act(async () => ref.current.open('/work/beta'));
  await flush();
  assert.equal(prompts[0].options.signal?.aborted, true, 'switching projects aborts the open confirmation');
  assert.match(undoSnapshotSection().textContent, /32 MB/);
  assert.equal(undoSnapshotClearButton(undoSnapshotSection()).disabled, false);

  await act(async () => prompts[0].resolve(true));
  await flush();
  assert.deepEqual(snapshotCalls(calls, 'clearProjectUndoSnapshots'), []);

  await act(async () => undoSnapshotClearButton(undoSnapshotSection()).click());
  await flush();
  assert.equal(prompts.length, 2);
  assert.equal(prompts[1].options.signal?.aborted, false);

  await render(false);
  await flush();
  assert.equal(prompts[1].options.signal?.aborted, true, 'dismissing the dialog aborts the open confirmation');

  await act(async () => prompts[1].resolve(true));
  await flush();
  assert.deepEqual(snapshotCalls(calls, 'clearProjectUndoSnapshots'), []);
});

test('changed repository target or size while confirming rejects stale clear and refreshes displayed usage', async (t) => {
  const projectPath = '/work/repo/apps/web';
  const scopedProjects = [{ path: projectPath, name: 'web', alias: '' }];
  const fixture = undoSnapshotFixture(t, {
    projectPath,
    repositoryRoot: '/work/repo',
    bytes: 128 * 1024 * 1024,
    exists: true,
    busy: false,
    canClear: true,
  });
  const prompts = [];
  overrideConfirmAction(
    (message, options) =>
      new Promise((resolve) => {
        prompts.push({ message, options, resolve });
      })
  );
  t.after(() => overrideConfirmAction(null));

  const root = mountRoot(t);
  const ref = React.createRef();
  await act(async () =>
    root.render(
      React.createElement(ProjectEditorDialog, { ref, projects: scopedProjects, onRename() {}, onRemove() {} })
    )
  );
  await act(async () => ref.current.open(projectPath));
  await flush();
  assert.match(undoSnapshotSection().textContent, /128 MB/);
  assert.match(undoSnapshotSection().textContent, /\/work\/repo/);

  await act(async () => undoSnapshotClearButton(undoSnapshotSection()).click());
  await flush();
  assert.equal(prompts.length, 1);
  assert.match(prompts[0].message, /128 MB/);
  assert.match(prompts[0].message, /\/work\/repo(?![/\\])/);

  fixture.setState({
    projectPath,
    repositoryRoot: '/work/other-repo',
    bytes: 64 * 1024 * 1024,
    exists: true,
    busy: false,
    canClear: true,
  });
  await act(async () => prompts[0].resolve(true));
  await flush();
  assert.deepEqual(snapshotCalls(fixture.calls, 'clearProjectUndoSnapshots'), [
    ['clearProjectUndoSnapshots', projectPath, '/work/repo', 128 * 1024 * 1024],
  ]);
  assert.equal(
    snapshotCalls(fixture.calls, 'getProjectUndoSnapshots').length,
    2,
    'initial read plus post-rejection refresh without a duplicate pre-clear scan'
  );
  assert.equal(fixture.getState().bytes, 64 * 1024 * 1024, 'new repository snapshots remain intact');
  assert.match(undoSnapshotSection().textContent, /64 MB/);
  assert.match(undoSnapshotSection().textContent, /\/work\/other-repo/);
  assert.equal(undoSnapshotClearButton(undoSnapshotSection()).disabled, false);
  const rootMismatchNotice = undoSnapshotSection().querySelector('.error-notice');
  assert.ok(rootMismatchNotice);
  assert.match(rootMismatchNotice.textContent, /Couldn't clear checkpoints\./);
  assert.ok((await openedDetails(rootMismatchNotice)).includes('target repository changed'));

  await act(async () => undoSnapshotClearButton(undoSnapshotSection()).click());
  await flush();
  assert.equal(prompts.length, 2);
  assert.match(prompts[1].message, /64 MB/);
  assert.match(prompts[1].message, /\/work\/other-repo(?![/\\])/);

  fixture.setState({
    projectPath,
    repositoryRoot: '/work/other-repo',
    bytes: 96 * 1024 * 1024,
    exists: true,
    busy: false,
    canClear: true,
  });
  await act(async () => prompts[1].resolve(true));
  await flush();
  assert.deepEqual(snapshotCalls(fixture.calls, 'clearProjectUndoSnapshots'), [
    ['clearProjectUndoSnapshots', projectPath, '/work/repo', 128 * 1024 * 1024],
    ['clearProjectUndoSnapshots', projectPath, '/work/other-repo', 64 * 1024 * 1024],
  ]);
  assert.equal(
    snapshotCalls(fixture.calls, 'getProjectUndoSnapshots').length,
    3,
    'only refreshes after rejection without a pre-clear scan'
  );
  assert.equal(fixture.getState().bytes, 96 * 1024 * 1024, 'grown snapshot tree remains intact');
  assert.match(undoSnapshotSection().textContent, /96 MB/);
  const sizeMismatchNotice = undoSnapshotSection().querySelector('.error-notice');
  assert.ok(sizeMismatchNotice);
  assert.ok((await openedDetails(sizeMismatchNotice)).includes('usage changed'));

  await act(async () => undoSnapshotClearButton(undoSnapshotSection()).click());
  await flush();
  assert.equal(prompts.length, 3);
  assert.match(prompts[2].message, /96 MB/);
  assert.match(prompts[2].message, /\/work\/other-repo(?![/\\])/);

  await act(async () => prompts[2].resolve(true));
  await flush();
  assert.deepEqual(snapshotCalls(fixture.calls, 'clearProjectUndoSnapshots'), [
    ['clearProjectUndoSnapshots', projectPath, '/work/repo', 128 * 1024 * 1024],
    ['clearProjectUndoSnapshots', projectPath, '/work/other-repo', 64 * 1024 * 1024],
    ['clearProjectUndoSnapshots', projectPath, '/work/other-repo', 96 * 1024 * 1024],
  ]);
  assert.equal(snapshotCalls(fixture.calls, 'getProjectUndoSnapshots').length, 3);
  assert.equal(fixture.getState().exists, false);
  assert.equal(undoSnapshotSection().querySelector('.error-notice'), null);
  assert.match(undoSnapshotSection().textContent, /No checkpoints stored/);
  assert.equal(undoSnapshotClearButton(undoSnapshotSection()).disabled, true);
});

test('failed Undo snapshot clear refreshes usage while preserving the error state', async (t) => {
  const projectPath = '/work/repo/apps/web';
  const scopedProjects = [{ path: projectPath, name: 'web', alias: '' }];
  let state = {
    projectPath,
    repositoryRoot: '/work/repo',
    bytes: 128 * 1024 * 1024,
    exists: true,
    busy: false,
    canClear: true,
  };
  const calls = [];
  let pendingClear = null;
  const previous = window.mixdogDesktop;
  window.mixdogDesktop = {
    invokeCapability: async ({ capability, args }) => {
      calls.push([capability, ...args]);
      if (capability === 'getProjectConnectors') return { value: [] };
      if (capability === 'getProjectUndoSnapshots') return { value: { ...state } };
      if (capability === 'clearProjectUndoSnapshots') {
        return new Promise((resolve, reject) => {
          pendingClear = { resolve, reject };
        });
      }
      throw new Error(`unexpected capability: ${capability}`);
    },
  };
  t.after(() => {
    window.mixdogDesktop = previous;
  });
  overrideConfirmAction(() => true);
  t.after(() => overrideConfirmAction(null));

  const root = mountRoot(t);
  const ref = React.createRef();
  await act(async () =>
    root.render(
      React.createElement(ProjectEditorDialog, { ref, projects: scopedProjects, onRename() {}, onRemove() {} })
    )
  );
  await act(async () => ref.current.open(projectPath));
  await flush();

  const clearButton = undoSnapshotClearButton(undoSnapshotSection());
  await act(async () => clearButton.click());
  await flush();
  assert.ok(pendingClear, 'clear request is in flight');
  assert.equal(undoSnapshotClearButton(undoSnapshotSection()).disabled, true);
  assert.match(undoSnapshotClearButton(undoSnapshotSection()).textContent, /Clearing…/);

  await act(async () => undoSnapshotClearButton(undoSnapshotSection()).click());
  await flush();
  assert.deepEqual(
    snapshotCalls(calls, 'clearProjectUndoSnapshots'),
    [['clearProjectUndoSnapshots', projectPath, '/work/repo', 128 * 1024 * 1024]],
    'duplicate clicks while clearing do not submit twice and confirmed target/size are submitted'
  );

  state = {
    ...state,
    bytes: 64 * 1024 * 1024,
    busy: true,
    canClear: false,
  };
  await act(async () => pendingClear.reject(new Error('EACCES: snapshot directory locked')));
  await flush();

  assert.equal(
    snapshotCalls(calls, 'getProjectUndoSnapshots').length,
    2,
    'usage refreshes after a failed clear without a duplicate pre-clear scan'
  );
  const section = undoSnapshotSection();
  assert.match(section.textContent, /64 MB/);
  assert.match(section.textContent, /In use/);
  assert.equal(undoSnapshotClearButton(section).disabled, true);

  const notice = section.querySelector('.error-notice');
  assert.ok(notice, 'failed clear keeps an error notice visible after refreshing usage');
  assert.match(notice.textContent, /Couldn't clear checkpoints\./);
  assert.ok((await openedDetails(notice)).includes('EACCES: snapshot directory locked'));
});

test('failed Undo snapshot clear preserves the clear error even when the follow-up usage refresh fails', async (t) => {
  const projectPath = '/work/repo/apps/web';
  const scopedProjects = [{ path: projectPath, name: 'web', alias: '' }];
  let readCount = 0;
  const previous = window.mixdogDesktop;
  window.mixdogDesktop = {
    invokeCapability: async ({ capability }) => {
      if (capability === 'getProjectConnectors') return { value: [] };
      if (capability === 'getProjectUndoSnapshots') {
        readCount += 1;
        if (readCount === 1) {
          return {
            value: {
              projectPath,
              repositoryRoot: '/work/repo',
              bytes: 128 * 1024 * 1024,
              exists: true,
              busy: false,
              canClear: true,
            },
          };
        }
        throw new Error('secondary usage refresh failed');
      }
      if (capability === 'clearProjectUndoSnapshots') {
        throw new Error('primary clear failed: snapshot locked');
      }
      throw new Error(`unexpected capability: ${capability}`);
    },
  };
  t.after(() => {
    window.mixdogDesktop = previous;
  });
  overrideConfirmAction(() => true);
  t.after(() => overrideConfirmAction(null));

  const root = mountRoot(t);
  const ref = React.createRef();
  await act(async () =>
    root.render(
      React.createElement(ProjectEditorDialog, { ref, projects: scopedProjects, onRename() {}, onRemove() {} })
    )
  );
  await act(async () => ref.current.open(projectPath));
  await flush();

  await act(async () => undoSnapshotClearButton(undoSnapshotSection()).click());
  await flush();

  assert.equal(readCount, 2);
  const notice = undoSnapshotSection().querySelector('.error-notice');
  assert.ok(notice);
  assert.match(notice.textContent, /Couldn't clear checkpoints\./);
  const details = await openedDetails(notice);
  assert.ok(details.includes('primary clear failed: snapshot locked'));
  assert.ok(!details.includes('secondary usage refresh failed'));
});
