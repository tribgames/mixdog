import assert from 'node:assert/strict';
import { test } from 'node:test';
import React, { act } from 'react';
import {
  WORKING_LEAVE_GRACE_MS,
  createRoot,
  installDom,
  renderRecentActionsSidebar,
} from './session-sidebar-fixtures.mjs';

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
