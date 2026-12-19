import assert from 'node:assert/strict';
import { test } from 'node:test';
import React, { act } from 'react';
import { createRoot, installDom, installTestDom, polyfillPropertyChange } from './session-sidebar-fixtures.mjs';

test('auxiliary sidebars omit duplicate lists while a visited Sessions surface keeps its state', async (t) => {
  const { root, document } = installTestDom(t, { rootId: 'root', expose: ['HTMLElement', 'CustomEvent'] });
  polyfillPropertyChange();
  const { SessionSidebar } = await import('./session-sidebar.tsx');
  let sessions = Array.from({ length: 100 }, (_, index) => ({
    id: `retained-${index}`,
    title: `Original ${index}`,
    preview: '',
    updatedAt: 100 - index,
    activityAt: 100 - index,
    messageCount: 1,
    cwd: '',
    classification: 'task',
    projectPath: null,
    working: false,
  }));
  const props = {
    sessionsReady: true,
    selection: { kind: 'new' },
    onNewTask() {},
    onResumeSession() {},
    async onRenameSession() {},
    async onArchiveSession() {},
    async onDeleteSession() {},
  };
  const render = (open, panelActive = false) =>
    act(async () =>
      root.render(
        React.createElement(
          React.Fragment,
          null,
          ...Array.from({ length: 5 }, (_, index) =>
            React.createElement(SessionSidebar, {
              ...props,
              key: index,
              sessions,
              open: index === 0 && open,
              panelActive: index === 0 ? panelActive : true,
              panelTitle: `Panel ${index}`,
              // biome-ignore lint/correctness/noChildrenProp: props object passed through to createElement
              children: React.createElement('span', null, `Panel body ${index}`),
            })
          )
        )
      )
    );
  await render(true);
  const rows = document.querySelectorAll('.session-row[data-session-id]');
  const row = rows[0];
  const scroller = document.querySelector('.session-sidebar-sessions .session-sidebar-scroll');
  assert.equal(document.querySelectorAll('.session-sidebar-sessions').length, 1);
  assert.ok(rows.length > 0 && rows.length < sessions.length);
  assert.equal(document.querySelectorAll('.session-sidebar-panels').length, 5);
  scroller.scrollTop = 47;
  await render(false);
  await render(false, true);
  assert.equal(document.querySelector('.session-sidebar-sessions .session-sidebar-scroll'), scroller);
  assert.equal(scroller.scrollTop, 47);
  sessions = sessions.map((entry, index) => (index === 0 ? { ...entry, title: 'Updated while hidden' } : entry));
  await render(false, true);
  await render(true);
  assert.equal(document.querySelector('.session-row[data-session-id]'), row);
  assert.match(row.textContent, /Updated while hidden/);
  assert.equal(scroller.scrollTop, 47);
});

test('the header + starts a task and no launcher rows remain', async () => {
  const { restore } = installDom();

  const { SessionSidebar } = await import('./session-sidebar.tsx');
  const root = createRoot(document.getElementById('root'));
  const calls = [];
  try {
    await act(async () =>
      root.render(
        React.createElement(SessionSidebar, {
          open: true,
          sessions: [
            {
              id: 'recent-one',
              title: 'recent-one',
              preview: '',
              updatedAt: 1,
              activityAt: 1,
              messageCount: 1,
              cwd: '',
              classification: 'task',
              projectPath: null,
              working: false,
            },
          ],
          sessionsReady: true,
          selection: { kind: 'new' },
          onNewTask() {
            calls.push('task');
          },
          onResumeSession() {},
          async onRenameSession() {},
          async onArchiveSession() {},
          async onDeleteSession() {},
        })
      )
    );
    assert.equal(document.querySelector('.session-sidebar-launchers'), null, 'no launcher block');
    assert.equal(document.querySelector('nav[aria-label="New"]'), null);
    const actions = [...document.querySelectorAll('.session-panel-header-actions > :is(button, .row-overflow)')];
    assert.equal(actions.length, 3);
    assert.ok(actions[0].classList.contains('session-search-open'), 'search first');
    assert.ok(actions[1].classList.contains('row-overflow'), 'the ⋯ menu second');
    const plus = actions[2];
    assert.equal(plus.getAttribute('aria-label'), 'New task', '+ is rightmost');
    await act(async () => {
      plus.click();
    });
    assert.deepEqual(calls, ['task']);
  } finally {
    await act(async () => root.unmount());
    restore();
  }
});

test('native sidebar drag preserves the existing session title in the pane selection', async () => {
  const { dom, restore } = installDom();

  const [{ SessionSidebar }, { currentPaneDrag }] = await Promise.all([
    import('./session-sidebar.tsx'),
    import('./pane-drag-session.ts'),
  ]);
  const root = createRoot(document.getElementById('root'));
  const session = {
    id: 'named-session',
    title: 'Existing display title',
    preview: 'Original prompt',
    updatedAt: 1,
    activityAt: 1,
    messageCount: 1,
    cwd: '',
    classification: 'task',
    projectPath: null,
    working: false,
  };
  const transferData = new Map();
  const dataTransfer = {
    effectAllowed: 'none',
    dropEffect: 'none',
    setData(type, value) {
      transferData.set(type, value);
    },
    getData(type) {
      return transferData.get(type) ?? '';
    },
    setDragImage() {},
  };
  const dragEvent = (type) => {
    const event = new dom.window.Event(type, {
      bubbles: true,
      cancelable: true,
    });
    Object.defineProperty(event, 'dataTransfer', { value: dataTransfer });
    return event;
  };

  try {
    await act(async () =>
      root.render(
        React.createElement(SessionSidebar, {
          open: true,
          sessions: [session],
          sessionsReady: true,
          selection: { kind: 'new' },
          onNewTask() {},
          onResumeSession() {},
          async onRenameSession() {},
          async onArchiveSession() {},
          async onDeleteSession() {},
        })
      )
    );
    const row = document.querySelector('[data-session-id="named-session"]');
    assert.ok(row);

    await act(async () => {
      row.dispatchEvent(dragEvent('dragstart'));
    });

    assert.deepEqual(currentPaneDrag()?.selection, {
      kind: 'session',
      id: 'named-session',
      title: 'Existing display title',
    });
    assert.equal(dataTransfer.getData('text/plain'), 'Existing display title');

    await act(async () => {
      row.dispatchEvent(dragEvent('dragend'));
    });
    assert.equal(currentPaneDrag(), null);
  } finally {
    await act(async () => root.unmount());
    restore();
  }
});

test('double-clicking a captured session row starts rename without action-button spillover', async () => {
  const { dom, restore } = installDom();

  const { SessionSidebar } = await import('./session-sidebar.tsx');
  const root = createRoot(document.getElementById('root'));
  const session = {
    id: 'rename-session',
    title: 'Rename me',
    preview: 'Original prompt',
    updatedAt: 1,
    activityAt: 1,
    messageCount: 1,
    cwd: '',
    classification: 'task',
    projectPath: null,
    working: false,
  };

  try {
    await act(async () =>
      root.render(
        React.createElement(SessionSidebar, {
          open: true,
          sessions: [session],
          sessionsReady: true,
          selection: { kind: 'new' },
          onNewTask() {},
          onResumeSession() {},
          async onRenameSession() {},
          async onArchiveSession() {},
          async onDeleteSession() {},
        })
      )
    );
    const row = document.querySelector('[data-session-id="rename-session"]');
    const action = row?.querySelector('.session-row-action');
    const input = row?.querySelector('.session-title-input');
    assert.ok(row);
    assert.ok(action);
    assert.ok(input);

    await act(async () => {
      action.dispatchEvent(new dom.window.MouseEvent('dblclick', { bubbles: true, button: 0 }));
    });
    assert.equal(input.disabled, true);

    await act(async () => {
      row.dispatchEvent(new dom.window.MouseEvent('dblclick', { bubbles: true, button: 0 }));
    });
    assert.equal(input.disabled, false);
    assert.equal(document.activeElement, input);
  } finally {
    await act(async () => root.unmount());
    restore();
  }
});

test('right-click menus offer per-target actions for sessions and project folders', async () => {
  const { restore } = installDom();
  const { SessionSidebar } = await import('./session-sidebar.tsx');
  const root = createRoot(document.getElementById('root'));
  const calls = [];
  const row = (id, fields = {}) => ({
    id,
    title: id,
    preview: '',
    updatedAt: 1,
    activityAt: 1,
    messageCount: 1,
    cwd: 'C:/Work/Alpha',
    classification: 'task',
    projectPath: null,
    working: false,
    ...fields,
  });
  const tick = () => new Promise((resolve) => setTimeout(resolve, 0));
  const menuLabels = () =>
    [...document.querySelectorAll('[role="menu"] [role="menuitem"]')].map((item) => item.textContent);
  const choose = (label) =>
    [...document.querySelectorAll('[role="menu"] [role="menuitem"]')]
      .find((item) => item.textContent === label)
      .click();
  const rightClick = (element) =>
    element.dispatchEvent(
      new window.MouseEvent('contextmenu', { bubbles: true, cancelable: true, clientX: 5, clientY: 5 })
    );
  try {
    await act(async () =>
      root.render(
        React.createElement(SessionSidebar, {
          open: true,
          sessions: [row('live'), row('parked', { archived: true })],
          sessionsReady: true,
          projects: [{ name: 'Alpha', path: 'C:/Work/Alpha', alias: null }],
          selection: { kind: 'new' },
          onNewTask() {},
          onNewProjectTask: (path) => calls.push(['new-task', path]),
          onResumeSession: (id) => calls.push(['open', id]),
          onOpenSessionInSplit: (id) => calls.push(['split', id]),
          onInheritSession: (id) => calls.push(['inherit', id]),
          onRenameProject: (path, alias) => calls.push(['rename-project', path, alias]),
          onRevealProject: (path) => calls.push(['reveal', path]),
          onOpenProjectSettings: (path) => calls.push(['settings', path]),
          async onRenameSession() {},
          async onArchiveSession(id, archived) {
            calls.push(['archive', id, archived]);
          },
          async onFavoriteSession() {},
          async onDeleteSession() {},
        })
      )
    );
    const liveRow = document.querySelector('.project-group .session-row[data-session-id="live"]');
    await act(async () => rightClick(liveRow));
    assert.deepEqual(menuLabels(), [
      'Open',
      'Open in split pane',
      'Rename',
      'Fork session',
      'Copy',
      'Add to favorites',
      'Archive',
      'Delete',
    ]);
    await act(async () => choose('Open in split pane'));
    assert.deepEqual(calls.pop(), ['split', 'live']);
    // Delete only arms the row's inline confirmation; nothing is deleted yet.
    await act(async () => rightClick(liveRow));
    await act(async () => {
      choose('Delete');
      await tick();
    });
    assert.ok(liveRow.classList.contains('confirming-delete'));
    assert.ok(liveRow.querySelector('.session-row-delete-confirm'));
    assert.equal(liveRow.querySelector('.session-row-favorite'), null);

    // Archived rows trade favorite/archive/inherit for restore.
    await act(async () => {
      document.querySelector('section[aria-label="Archived sessions"] .sidebar-heading-toggle').click();
    });
    const parkedRow = document.querySelector('.session-row[data-session-id="parked"]');
    await act(async () => rightClick(parkedRow));
    assert.deepEqual(menuLabels(), ['Open', 'Open in split pane', 'Rename', 'Copy', 'Restore', 'Delete']);
    await act(async () => choose('Restore'));
    assert.deepEqual(calls.pop(), ['archive', 'parked', false]);

    // Project folder menu, then an inline rename committed with Enter.
    const folder = document.querySelector('.project-folder');
    await act(async () => rightClick(folder));
    assert.deepEqual(menuLabels(), [
      'New task',
      'Collapse Alpha',
      'Reveal in Explorer',
      'Copy path',
      'Rename',
      'Project settings',
    ]);
    await act(async () => choose('Project settings'));
    assert.deepEqual(calls.pop(), ['settings', 'C:/Work/Alpha']);
    await act(async () => rightClick(folder));
    await act(async () => {
      choose('Rename');
      await tick();
    });
    const input = folder.querySelector('.project-folder-rename');
    assert.ok(input);
    await act(async () => {
      const setValue = Object.getOwnPropertyDescriptor(window.HTMLInputElement.prototype, 'value').set;
      setValue.call(input, 'Alpha App');
      input.dispatchEvent(new window.Event('input', { bubbles: true }));
    });
    await act(async () => {
      input.dispatchEvent(new window.KeyboardEvent('keydown', { key: 'Enter', bubbles: true }));
    });
    assert.deepEqual(calls.pop(), ['rename-project', 'C:/Work/Alpha', 'Alpha App']);
    assert.equal(folder.querySelector('.project-folder-rename'), null);
  } finally {
    await act(async () => root.unmount());
    restore();
  }
});

test('the session menu copies the session name, its id and its project name', async () => {
  const { restore } = installDom();
  const { SessionSidebar } = await import('./session-sidebar.tsx');
  const root = createRoot(document.getElementById('root'));
  const row = (id, fields = {}) => ({
    id,
    title: `${id} title`,
    preview: '',
    updatedAt: 1,
    activityAt: 1,
    messageCount: 1,
    cwd: 'C:/Work/Alpha',
    classification: 'task',
    projectPath: null,
    working: false,
    ...fields,
  });
  const writes = [];
  let writeText = async (value) => {
    writes.push(value);
  };
  Object.defineProperty(navigator, 'clipboard', {
    configurable: true,
    value: { writeText: (value) => writeText(value) },
  });
  const toasts = [];
  window.addEventListener('mixdog:desktop-toast', (event) => toasts.push(event.detail));
  const rightClick = (element) =>
    element.dispatchEvent(
      new window.MouseEvent('contextmenu', { bubbles: true, cancelable: true, clientX: 5, clientY: 5 })
    );
  const menuItem = (menu, label) =>
    [...document.querySelectorAll(`${menu} [role="menuitem"]`)].find((item) => item.textContent === label);
  const copyLabels = () =>
    [...document.querySelectorAll('[role="menu"][aria-label="Copy"] [role="menuitem"]')].map(
      (item) => item.textContent
    );
  /** Opens the row's Copy submenu; returns its labels, then picks `label` from it. */
  const copyFrom = async (sessionId, label) => {
    await act(async () => rightClick(document.querySelector(`.session-row[data-session-id="${sessionId}"]`)));
    await act(async () => menuItem('[role="menu"]', 'Copy').click());
    const labels = copyLabels();
    await act(async () => {
      menuItem('[role="menu"][aria-label="Copy"]', label).click();
      await new Promise((resolve) => setTimeout(resolve, 0));
    });
    return labels;
  };
  try {
    await act(async () =>
      root.render(
        React.createElement(SessionSidebar, {
          open: true,
          sessions: [row('live'), row('loose', { cwd: 'D:/elsewhere' }), row('parked', { archived: true })],
          sessionsReady: true,
          projects: [{ name: 'Alpha', path: 'C:/Work/Alpha', alias: 'Alpha App' }],
          selection: { kind: 'new' },
          onNewTask() {},
          onResumeSession() {},
          async onRenameSession() {},
          async onArchiveSession() {},
          async onFavoriteSession() {},
          async onDeleteSession() {},
        })
      )
    );
    // A project session: its name, id, link and the project's sidebar name.
    assert.deepEqual(await copyFrom('live', 'Session name'), [
      'Session name',
      'Session ID',
      'Session link',
      'Project name',
    ]);
    await copyFrom('live', 'Session ID');
    await copyFrom('live', 'Session link');
    await copyFrom('live', 'Project name');
    assert.deepEqual(writes, ['live title', 'live', 'mixdog://session/live', 'Alpha App']);
    assert.deepEqual(
      toasts.map((toast) => [toast.tone, toast.text]),
      Array(4).fill(['success', 'Copied'])
    );
    // A session outside every project has no project name to copy.
    assert.deepEqual(await copyFrom('loose', 'Session ID'), ['Session name', 'Session ID', 'Session link']);
    assert.equal(writes.at(-1), 'loose');
    // An archived session still belongs to its project.
    await act(async () => {
      document.querySelector('section[aria-label="Archived sessions"] .sidebar-heading-toggle').click();
    });
    assert.deepEqual(await copyFrom('parked', 'Project name'), [
      'Session name',
      'Session ID',
      'Session link',
      'Project name',
    ]);
    assert.equal(writes.at(-1), 'Alpha App');
    // A refused clipboard write reports the failure, not "Copied".
    toasts.length = 0;
    writeText = async () => {
      throw new Error('Document is not focused.');
    };
    await copyFrom('live', 'Session ID');
    assert.deepEqual(
      toasts.map((toast) => [toast.tone, toast.text]),
      [['error', 'Copy failed']]
    );
  } finally {
    await act(async () => root.unmount());
    restore();
  }
});

test('the Sessions header menu offers Add project, also with zero projects', async () => {
  const { restore } = installDom();
  const { SessionSidebar } = await import('./session-sidebar.tsx');
  const root = createRoot(document.getElementById('root'));
  let adds = 0;
  const render = (projects) =>
    act(async () =>
      root.render(
        React.createElement(SessionSidebar, {
          open: true,
          sessions: [],
          sessionsReady: true,
          projects,
          selection: { kind: 'new' },
          onAddProject() {
            adds += 1;
          },
          onNewTask() {},
          onResumeSession() {},
          async onRenameSession() {},
          async onArchiveSession() {},
          async onDeleteSession() {},
        })
      )
    );
  try {
    for (const projects of [[], [{ name: 'Alpha', path: 'C:/Work/Alpha', alias: null }]]) {
      await render(projects);
      const header = document.querySelector('.session-panel-header');
      await act(async () => header.querySelector('.row-overflow-trigger').click());
      const item = [...document.querySelectorAll('[role="menuitem"]')].find(
        (n) => n.textContent.trim() === 'Add project'
      );
      assert.ok(item, 'Add project is in the header menu');
      await act(async () => item.click());
    }
    assert.equal(adds, 2);
  } finally {
    await act(async () => root.unmount());
    restore();
  }
});
