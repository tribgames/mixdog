import assert from 'node:assert/strict';
import { test } from 'node:test';
import React, { act } from 'react';
import {
  WORKING_LEAVE_GRACE_MS,
  createRoot,
  installDom,
  placementRow,
  renderPlacementSidebar,
  renderRecentActionsSidebar,
} from './session-sidebar-fixtures.mjs';

test('a legacy schedule run session lists in Recent, and saved prefs naming automations still load', async () => {
  const { restore } = installDom();
  window.localStorage.setItem(
    'mixdog:session-sidebar-section-order',
    JSON.stringify(['automations', 'recent', 'archived'])
  );
  window.localStorage.setItem('mixdog:session-sidebar-hidden-sections', JSON.stringify(['automations']));
  const { SessionSidebar } = await import('./session-sidebar.tsx');
  const root = createRoot(document.getElementById('root'));
  const run = {
    id: 'legacy-run',
    title: 'Nightly run',
    preview: '',
    updatedAt: 1,
    activityAt: 1,
    messageCount: 1,
    cwd: '',
    classification: 'task',
    projectPath: null,
    working: false,
    sourceType: 'schedule',
    sourceName: 'Nightly',
  };
  try {
    await act(async () =>
      root.render(
        React.createElement(SessionSidebar, {
          open: true,
          sessions: [run],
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
    const recent = document.querySelector('section[aria-label="Recent sessions"]');
    assert.ok(recent?.querySelector('[data-session-id="legacy-run"]'));
  } finally {
    await act(async () => root.unmount());
    restore();
  }
});

test('the Recent actions menu archives recent sessions and confirms archived deletion', async () => {
  const { archivedCalls, deletedCalls, cleanup } = await renderRecentActionsSidebar();
  try {
    const recentSection = document.querySelector('section[aria-label="Recent sessions"]');
    const archivedSection = document.querySelector('.sidebar-archived');
    const recentTrigger = recentSection?.querySelector('.row-overflow-trigger');
    const archivedTrigger = archivedSection?.querySelector('.row-overflow-trigger');
    assert.ok(recentTrigger);
    assert.ok(archivedTrigger);

    await act(async () => recentTrigger.click());
    const archiveAllRecent = document.querySelector('[data-action-id="archive-all"]');
    assert.ok(archiveAllRecent);
    await act(async () => {
      archiveAllRecent.click();
      await new Promise((resolve) => setTimeout(resolve, 0));
    });
    // recent-one's unseen turn lists it under 확인 필요, out of Recent's reach.
    assert.deepEqual(archivedCalls, [['recent-two', true]]);

    await act(async () => archivedTrigger.click());
    const restoreAll = document.querySelector('[data-action-id="restore-all"]');
    assert.ok(restoreAll);
    await act(async () => {
      restoreAll.click();
      await new Promise((resolve) => setTimeout(resolve, 0));
    });
    assert.deepEqual(archivedCalls.at(-1), ['archived-one', false]);

    await act(async () => archivedTrigger.click());
    const deleteAll = document.querySelector('[data-action-id="delete-all-archived"]');
    assert.ok(deleteAll);
    await act(async () => deleteAll.click());
    assert.deepEqual(deletedCalls, []);
    const confirmDelete = document.querySelector('[data-action-id="confirm-delete-all-archived"]');
    assert.ok(confirmDelete);
    await act(async () => {
      confirmDelete.click();
      await new Promise((resolve) => setTimeout(resolve, 0));
    });
    assert.deepEqual(deletedCalls, ['archived-one']);
  } finally {
    await cleanup();
  }
});

test('a collapsed Recent section keeps its actions, and the Archived header opens its menu by right-click or key', async () => {
  const { cleanup } = await renderRecentActionsSidebar();
  try {
    const recentSection = document.querySelector('section[aria-label="Recent sessions"]');
    const archivedSection = document.querySelector('.sidebar-archived');
    const needsSection = document.querySelector('section[aria-label="Needs you"]');
    await act(async () => {
      recentSection.querySelector('.sidebar-heading-toggle').click();
      needsSection.querySelector('.sidebar-heading-toggle').click();
    });
    // A collapsed group speaks for its rows; a collapsed section keeps its actions.
    assert.ok(needsSection.querySelector('.sidebar-heading-dot'));
    assert.ok(recentSection.querySelector('.row-overflow-trigger'));
    assert.ok(archivedSection.querySelector('.row-overflow-trigger'));

    const archivedHeader = archivedSection.querySelector('.sidebar-category-header');
    const press = (key) =>
      act(async () => {
        archivedHeader.dispatchEvent(new window.KeyboardEvent('keydown', { key, bubbles: true, cancelable: true }));
      });
    await press('Escape');
    assert.equal(document.querySelector('.row-overflow-menu'), null);
    await act(async () => {
      archivedHeader.dispatchEvent(
        new window.MouseEvent('contextmenu', { bubbles: true, cancelable: true, clientX: 40, clientY: 30 })
      );
    });
    assert.ok(document.querySelector('.row-overflow-menu'), 'menu opens');
    assert.ok(document.querySelector('.row-overflow-menu [data-action-id="restore-all"]'));
    await press('Escape');
    assert.equal(document.querySelector('.row-overflow-menu'), null);
    await press('ContextMenu');
    assert.ok(document.querySelector('.row-overflow-menu'));
    await press('Escape');
  } finally {
    await cleanup();
  }
});

test('with no saved order, Recent (open) comes before Projects', async () => {
  const { restore } = installDom();
  const { SessionSidebar } = await import('./session-sidebar.tsx');
  const root = createRoot(document.getElementById('root'));
  window.localStorage.removeItem('mixdog:session-sidebar-section-order');
  try {
    await act(async () =>
      root.render(
        React.createElement(SessionSidebar, {
          open: true,
          sessions: [
            {
              id: 'one',
              title: 'one',
              preview: '',
              updatedAt: 1,
              activityAt: 1,
              messageCount: 1,
              cwd: '',
              classification: 'task',
              projectPath: null,
              working: false,
            },
            {
              id: 'two',
              title: 'two',
              preview: '',
              updatedAt: 1,
              activityAt: 1,
              messageCount: 1,
              cwd: '',
              classification: 'task',
              projectPath: 'C:/Work/Beta',
              working: false,
            },
          ],
          sessionsReady: true,
          projects: [{ name: 'Beta', path: 'C:/Work/Beta', alias: null }],
          selection: { kind: 'new' },
          onNewTask() {},
          onResumeSession() {},
          async onRenameSession() {},
          async onArchiveSession() {},
          async onDeleteSession() {},
        })
      )
    );
    assert.deepEqual(
      [...document.querySelectorAll('.session-sidebar-scroll > section')].map((section) =>
        section.getAttribute('aria-label')
      ),
      ['Recent sessions', 'Beta']
    );
    assert.equal(document.querySelectorAll('section[aria-label="Recent sessions"] .session-row').length, 1);
  } finally {
    await act(async () => root.unmount());
    restore();
  }
});

test('each session lists once: favourites, status groups by recency, then quiet sessions by project', async (t) => {
  t.mock.timers.enable({ apis: ['setTimeout'] });
  let clock = 0;
  t.mock.method(performance, 'now', () => clock);
  const { restore } = installDom();
  const { SessionSidebar } = await import('./session-sidebar.tsx');
  const root = createRoot(document.getElementById('root'));
  window.localStorage.removeItem('mixdog:session-sidebar-section-order');
  const session = (id, activityAt, fields = {}) => ({
    id,
    title: id,
    preview: '',
    updatedAt: activityAt,
    activityAt,
    messageCount: 1,
    cwd: '',
    classification: 'task',
    projectPath: null,
    working: false,
    ...fields,
  });
  const props = {
    open: true,
    sessions: [
      session('star-in-project', 9, { favorite: true, projectPath: 'C:/Work/Alpha' }),
      session('unread-loose', 8),
      session('running-in-project', 7, { projectPath: 'C:/Work/Alpha' }),
      session('unread-in-project', 6, { projectPath: 'C:/Work/Alpha' }),
      session('quiet-loose', 5),
      session('quiet-in-project', 4, { projectPath: 'C:/Work/Alpha' }),
    ],
    sessionsReady: true,
    projects: [{ name: 'Alpha', path: 'C:/Work/Alpha', alias: null }],
    unreadSessionIds: new Set(['unread-loose', 'unread-in-project', 'star-in-project']),
    workingSessionIds: new Set(['running-in-project']),
    selection: { kind: 'new' },
    onNewTask() {},
    onResumeSession() {},
    async onRenameSession() {},
    async onArchiveSession() {},
    async onFavoriteSession() {},
    async onDeleteSession() {},
  };
  const sections = () =>
    [...document.querySelectorAll('.session-sidebar-scroll > section')].map((section) => [
      section.getAttribute('aria-label'),
      [...section.querySelectorAll('.session-row[data-session-id]')].map((row) => row.dataset.sessionId),
    ]);
  try {
    await act(async () => root.render(React.createElement(SessionSidebar, props)));
    assert.deepEqual(sections(), [
      ['Favorites', ['star-in-project']],
      ['Needs you', ['unread-loose', 'unread-in-project']],
      ['Working', ['running-in-project']],
      ['Recent sessions', ['quiet-loose']],
      ['Alpha', ['quiet-in-project']],
    ]);
    // The turn ends and is seen: the finished session keeps its place in Working for the grace, its mark already idle.
    const ended = {
      ...props,
      unreadSessionIds: new Set(),
      workingSessionIds: new Set(['unread-loose']),
    };
    await act(async () => root.render(React.createElement(SessionSidebar, ended)));
    assert.deepEqual(sections(), [
      ['Favorites', ['star-in-project']],
      ['Working', ['unread-loose', 'running-in-project']],
      ['Recent sessions', ['quiet-loose']],
      ['Alpha', ['unread-in-project', 'quiet-in-project']],
    ]);
    const finished = document.querySelector('.session-row[data-session-id="running-in-project"]');
    assert.equal(finished.querySelector('.session-row-spinner'), null, 'its mark is idle at once');
    // The timer fires early against the clock: the session stays until the deadline really passes.
    clock = WORKING_LEAVE_GRACE_MS - 500;
    await act(async () => t.mock.timers.tick(WORKING_LEAVE_GRACE_MS));
    assert.deepEqual(sections()[1], ['Working', ['unread-loose', 'running-in-project']]);
    // Then it comes back to its folder, and an empty group goes.
    clock = WORKING_LEAVE_GRACE_MS;
    await act(async () => t.mock.timers.tick(500));
    assert.deepEqual(sections(), [
      ['Favorites', ['star-in-project']],
      ['Working', ['unread-loose']],
      ['Recent sessions', ['quiet-loose']],
      ['Alpha', ['running-in-project', 'unread-in-project', 'quiet-in-project']],
    ]);
  } finally {
    await act(async () => root.unmount());
    restore();
  }
});

test('registered projects list as folders; Recent keeps the sessions outside them', async () => {
  const { restore } = installDom();
  const { SessionSidebar } = await import('./session-sidebar.tsx');
  const root = createRoot(document.getElementById('root'));
  const session = (id, activityAt, fields) => ({
    id,
    title: id,
    preview: '',
    updatedAt: activityAt,
    activityAt,
    messageCount: 1,
    cwd: '',
    classification: 'task',
    projectPath: null,
    working: false,
    ...fields,
  });
  const started = [];
  // A saved category order puts Recent above Projects; categories it does not
  // name keep their default places after it.
  window.localStorage.setItem('mixdog:session-sidebar-section-order', JSON.stringify(['recent', 'projects']));
  try {
    await act(async () =>
      root.render(
        React.createElement(SessionSidebar, {
          open: true,
          sessions: [
            session('alpha-cwd', 5, { cwd: 'C:\\Work\\Alpha\\' }),
            session('loose', 4, { cwd: 'D:/elsewhere' }),
            session('beta-project', 3, { projectPath: 'c:/work/beta' }),
            session('alpha-old', 1, { projectPath: 'C:/Work/Alpha' }),
          ],
          sessionsReady: true,
          projects: [
            { name: 'Beta', path: 'C:/Work/Beta', alias: null },
            { name: 'Alpha', path: 'C:/Work/Alpha', alias: 'alpha-app' },
            { name: 'Empty', path: 'C:/Work/Empty', alias: null },
          ],
          onNewProjectTask(path) {
            started.push(path);
          },
          selection: { kind: 'new' },
          onNewTask() {},
          onResumeSession() {},
          async onRenameSession() {},
          async onArchiveSession() {},
          async onDeleteSession() {},
        })
      )
    );
    const ids = (node) =>
      [...node.querySelectorAll('.session-row[data-session-id]')].map((row) => row.dataset.sessionId);
    const recent = document.querySelector('section[aria-label="Recent sessions"]');
    assert.deepEqual(ids(recent), ['loose']);
    assert.deepEqual(
      [...document.querySelectorAll('.session-sidebar-scroll > section')].map((section) =>
        section.getAttribute('aria-label')
      ),
      ['Recent sessions', 'alpha-app', 'Beta']
    );
    assert.equal(recent.querySelector('.sidebar-category-header').getAttribute('draggable'), 'true');
    // Each project is its own top-level category; its heading is the grip.
    const groups = () => [...document.querySelectorAll('.session-sidebar-scroll > .project-group')];
    assert.deepEqual(
      groups().map((group) => group.querySelector('.project-folder-toggle').textContent),
      ['alpha-app', 'Beta']
    );
    assert.equal(groups()[0].querySelector('.project-folder').getAttribute('draggable'), 'true');
    assert.equal(document.querySelector('section[aria-label="Projects"]'), null);
    // Folders start open: their sessions show. A project with no session has no folder.
    assert.deepEqual(ids(groups()[0]), ['alpha-cwd', 'alpha-old']);
    // Collapsing stores the explicit choice.
    await act(async () => {
      groups()[0].querySelector('.project-folder-toggle').click();
    });
    assert.deepEqual(ids(groups()[0]), []);
    assert.deepEqual(JSON.parse(window.localStorage.getItem('mixdog:session-sidebar-project-open')), {
      'c:/work/alpha': false,
    });
    await act(async () => {
      groups()[1].querySelector('.project-folder-new').click();
    });
    assert.deepEqual(started, ['C:/Work/Beta']);
  } finally {
    await act(async () => root.unmount());
    restore();
  }
});

test('sections and folders default open, persist choices, and a selected session reveals its folder once', async () => {
  const { restore } = installDom();
  const { SessionSidebar } = await import('./session-sidebar.tsx');
  const root = createRoot(document.getElementById('root'));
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
  // The new map wins over a stale legacy key (migration itself is unit-tested).
  window.localStorage.setItem('mixdog:session-sidebar-expanded-projects', JSON.stringify(['c:/work/beta']));
  window.localStorage.setItem('mixdog:session-sidebar-project-open', JSON.stringify({ 'c:/work/alpha': false }));
  const props = (selection) => ({
    open: true,
    sessions: [row('a1'), row('a2'), row('b1', { cwd: 'C:/Work/Beta' }), row('loose', { cwd: 'D:/elsewhere' })],
    sessionsReady: true,
    projects: [
      { name: 'Alpha', path: 'C:/Work/Alpha', alias: null },
      { name: 'Beta', path: 'C:/Work/Beta', alias: null },
    ],
    selection,
    onNewTask() {},
    onResumeSession() {},
    async onRenameSession() {},
    async onArchiveSession() {},
    async onDeleteSession() {},
  });
  const alphaSection = () => document.querySelector('section[aria-label="Alpha"]');
  const alphaIds = () =>
    [...alphaSection().querySelectorAll('.session-row[data-session-id]')].map((node) => node.dataset.sessionId);
  const stored = () => JSON.parse(window.localStorage.getItem('mixdog:session-sidebar-project-open'));
  try {
    await act(async () => root.render(React.createElement(SessionSidebar, props({ kind: 'new' }))));
    // The new key already exists, so the legacy key is left alone and alpha stays collapsed.
    assert.deepEqual(alphaIds(), []);
    // Selecting a session inside the collapsed folder opens it and persists.
    await act(async () => root.render(React.createElement(SessionSidebar, props({ kind: 'session', id: 'a2' }))));
    assert.deepEqual(alphaIds(), ['a1', 'a2']);
    assert.equal(stored()['c:/work/alpha'], true);
    // Collapsing while the same session stays selected is not undone by a refresh.
    await act(async () => {
      alphaSection().querySelector('.project-folder-toggle').click();
    });
    assert.deepEqual(alphaIds(), []);
    await act(async () => root.render(React.createElement(SessionSidebar, props({ kind: 'session', id: 'a2' }))));
    assert.deepEqual(alphaIds(), []);
    // Section choices persist as a map; Archived is the only default-closed section.
    const recentToggle = document.querySelector('section[aria-label="Recent sessions"] .sidebar-heading-toggle');
    await act(async () => recentToggle.click());
    assert.deepEqual(JSON.parse(window.localStorage.getItem('mixdog:session-sidebar-section-open')), {
      recent: false,
    });
  } finally {
    await act(async () => root.unmount());
    restore();
  }
});

test('a selected session reveals its collapsed branch sub-category', async () => {
  const { restore } = installDom();
  const { SessionSidebar } = await import('./session-sidebar.tsx');
  const root = createRoot(document.getElementById('root'));
  const row = (id, workspace) => ({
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
    workspace,
  });
  window.localStorage.setItem(
    'mixdog:session-sidebar-project-open',
    JSON.stringify({ 'c:/work/alpha': true, 'c:/work/alpha\nfeat/x': false })
  );
  const props = (selection) => ({
    open: true,
    sessions: [row('m1', { worktreeId: null, branch: 'main' }), row('f1', { worktreeId: 'wt-1', branch: 'feat/x' })],
    sessionsReady: true,
    projects: [{ name: 'Alpha', path: 'C:/Work/Alpha', alias: null }],
    selection,
    onNewTask() {},
    onResumeSession() {},
    async onRenameSession() {},
    async onArchiveSession() {},
    async onDeleteSession() {},
  });
  const alphaIds = () =>
    [...document.querySelectorAll('section[aria-label="Alpha"] .session-row[data-session-id]')].map(
      (node) => node.dataset.sessionId
    );
  try {
    await act(async () => root.render(React.createElement(SessionSidebar, props({ kind: 'new' }))));
    assert.deepEqual(alphaIds(), ['m1']);
    await act(async () => root.render(React.createElement(SessionSidebar, props({ kind: 'session', id: 'f1' }))));
    assert.deepEqual(alphaIds(), ['m1', 'f1']);
  } finally {
    await act(async () => root.unmount());
    restore();
  }
});

test('a pointer click on a section header releases its focus; keyboard activation keeps it', async () => {
  const { restore } = installDom();
  const { SessionSidebar } = await import('./session-sidebar.tsx');
  const root = createRoot(document.getElementById('root'));
  try {
    await act(async () =>
      root.render(
        React.createElement(SessionSidebar, {
          open: true,
          sessions: [],
          sessionsReady: true,
          projects: [],
          selection: { kind: 'new' },
          onAddProject() {},
          onNewTask() {},
          onResumeSession() {},
          async onRenameSession() {},
          async onArchiveSession() {},
          async onDeleteSession() {},
        })
      )
    );
    const toggle = () => document.querySelector('section[aria-label="Recent sessions"] .sidebar-heading-toggle');
    // Keyboard activation (Enter/Space dispatch click with detail 0) keeps the focus ring target.
    await act(async () => toggle().focus());
    await act(async () => toggle().click());
    assert.equal(document.activeElement, toggle(), 'keyboard activation keeps focus');
    // A pointer click (detail 1) must not leave a mouse-focused header: a later
    // Shift/Ctrl/arrow key would flip it to :focus-visible (the selected-looking box).
    await act(async () => toggle().focus());
    await act(async () =>
      toggle().dispatchEvent(new window.MouseEvent('click', { bubbles: true, cancelable: true, detail: 1 }))
    );
    assert.notEqual(document.activeElement, toggle(), 'pointer click released focus');
  } finally {
    await act(async () => root.unmount());
    restore();
  }
});

test('a pointer click on a project folder releases its focus; keyboard activation keeps it', async () => {
  const list = await renderPlacementSidebar([placementRow('inside', 5, { projectPath: 'C:/Work/Alpha' })]);
  try {
    const toggle = () => document.querySelector('.project-folder-toggle');
    await act(async () => toggle().focus());
    await act(async () => toggle().click());
    assert.equal(document.activeElement, toggle(), 'keyboard activation keeps focus');
    assert.equal(toggle().getAttribute('aria-expanded'), 'false');
    await act(async () => toggle().focus());
    await act(async () =>
      toggle().dispatchEvent(new window.MouseEvent('click', { bubbles: true, cancelable: true, detail: 1 }))
    );
    assert.notEqual(document.activeElement, toggle(), 'pointer click released focus');
    assert.equal(toggle().getAttribute('aria-expanded'), 'true');
  } finally {
    await list.cleanup();
  }
});
