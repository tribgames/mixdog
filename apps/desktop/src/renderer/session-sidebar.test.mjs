import assert from 'node:assert/strict';
import { test } from 'node:test';
import React, { act } from 'react';
import { createRoot } from 'react-dom/client';
import { installTestDom } from './test-support/test-dom.mjs';

/** A fresh jsdom window installed as the globals the sidebar reads; `restore`
 *  puts the previous globals back and closes the window. */
function installDom() {
  const dom = installTestDom(null, { jsdom: { url: 'http://localhost/' }, expose: ['navigator', 'CustomEvent'] });
  polyfillPropertyChange();
  return dom;
}

/** React's onpropertychange shim calls these when a row takes focus; jsdom has neither. */
function polyfillPropertyChange() {
  window.HTMLElement.prototype.attachEvent ??= () => {};
  window.HTMLElement.prototype.detachEvent ??= () => {};
}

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

async function renderRecentActionsSidebar() {
  const { restore } = installDom();
  const { SessionSidebar } = await import('./session-sidebar.tsx');
  const root = createRoot(document.getElementById('root'));
  const session = (id, archived = false, extra = {}) => ({
    id,
    title: id,
    preview: '',
    updatedAt: 1,
    activityAt: 1,
    messageCount: 1,
    cwd: '',
    classification: 'task',
    projectPath: null,
    working: false,
    archived,
    ...extra,
  });
  const archivedCalls = [];
  const deletedCalls = [];
  await act(async () =>
    root.render(
      React.createElement(SessionSidebar, {
        open: true,
        sessions: [session('recent-one'), session('recent-two'), session('archived-one', true)],
        sessionsReady: true,
        unreadSessionIds: new Set(['recent-one']),
        selection: { kind: 'new' },
        onNewTask() {},
        onResumeSession() {},
        async onRenameSession() {},
        async onArchiveSession(id, archived) {
          archivedCalls.push([id, archived]);
        },
        async onDeleteSession(id) {
          deletedCalls.push(id);
        },
      })
    )
  );
  return {
    archivedCalls,
    deletedCalls,
    async cleanup() {
      await act(async () => root.unmount());
      restore();
    },
  };
}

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

test('each session lists once: favourites, status groups by recency, then quiet sessions by project', async () => {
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
    // The turn ends and is seen: the session comes back to its folder, and an empty group goes.
    await act(async () =>
      root.render(
        React.createElement(SessionSidebar, {
          ...props,
          unreadSessionIds: new Set(),
          workingSessionIds: new Set(['unread-loose']),
        })
      )
    );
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

async function renderPlacementSidebar(sessions, extra = {}, storage = {}) {
  const { restore } = installDom();
  for (const [key, value] of Object.entries(storage)) window.localStorage.setItem(key, JSON.stringify(value));
  const { SessionSidebar } = await import('./session-sidebar.tsx');
  const root = createRoot(document.getElementById('root'));
  const props = {
    open: true,
    sessions,
    sessionsReady: true,
    projects: [{ name: 'Alpha', path: 'C:/Work/Alpha', alias: null }],
    selection: { kind: 'new' },
    onNewTask() {},
    onResumeSession() {},
    async onRenameSession() {},
    async onArchiveSession() {},
    async onFavoriteSession() {},
    async onDeleteSession() {},
    ...extra,
  };
  const render = (next = {}) =>
    act(async () => root.render(React.createElement(SessionSidebar, Object.assign(props, next))));
  await render();
  const sections = () =>
    [...document.querySelectorAll('.session-sidebar-scroll > section')].map((section) => [
      section.getAttribute('aria-label'),
      [...section.querySelectorAll('.session-row[data-session-id]')].map((row) => row.dataset.sessionId),
    ]);
  return {
    render,
    sections,
    async cleanup() {
      await act(async () => root.unmount());
      restore();
    },
  };
}

const placementRow = (id, activityAt, fields = {}) => ({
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

test('a rename in progress keeps its editor and draft while its session changes status or group', async () => {
  const renamed = [];
  const sessions = [placementRow('loose', 5), placementRow('other', 4)];
  const list = await renderPlacementSidebar(sessions, {
    async onRenameSession(id, title) {
      renamed.push([id, title]);
    },
  });
  try {
    const main = () => document.querySelector('.session-row[data-session-id="loose"] .session-row-main');
    await act(async () => {
      main().dispatchEvent(new window.KeyboardEvent('keydown', { key: 'F2', bubbles: true, cancelable: true }));
    });
    const input = () => document.querySelector('.session-row[data-session-id="loose"] .session-title-input');
    await act(async () => {
      Object.getOwnPropertyDescriptor(window.HTMLInputElement.prototype, 'value').set.call(input(), 'half typed');
      input().dispatchEvent(new window.Event('input', { bubbles: true }));
    });
    // A turn starts: the row being renamed stays put instead of moving to 작업 중.
    await list.render({ workingSessionIds: new Set(['loose']) });
    assert.deepEqual(list.sections()[0], ['Recent sessions', ['loose', 'other']]);
    // The catalog moves it into the project: the row in its folder still holds the editor and draft.
    await list.render({ sessions: [{ ...sessions[0], projectPath: 'C:/Work/Alpha' }, sessions[1]] });
    assert.ok(input()?.closest('.project-group'), 'the editor moved with its row');
    assert.equal(input().value, 'half typed');
    await act(async () => {
      input().dispatchEvent(new window.KeyboardEvent('keydown', { key: 'Enter', bubbles: true }));
    });
    assert.deepEqual(renamed, [['loose', 'half typed']]);
    // Once the rename ends, the running session takes its place in 작업 중.
    assert.deepEqual(list.sections()[0], ['Working', ['loose']]);
  } finally {
    await list.cleanup();
  }
});

test('the open session shows when it comes to rest in a folded folder, past its first rows', async () => {
  const sessions = Array.from({ length: 7 }, (_, index) =>
    placementRow(`p-${index}`, 10 - index, { projectPath: 'C:/Work/Alpha' })
  );
  const list = await renderPlacementSidebar(
    sessions,
    { selection: { kind: 'session', id: 'p-6' }, unreadSessionIds: new Set(['p-6']) },
    { 'mixdog:session-sidebar-project-open': { 'c:/work/alpha': false } }
  );
  try {
    assert.deepEqual(list.sections(), [
      ['Needs you', ['p-6']],
      ['Alpha', []],
    ]);
    // Opening it clears its unread turn: it rests in its folder, which opens far enough to show it.
    await list.render({ unreadSessionIds: new Set() });
    assert.deepEqual(list.sections().at(-1), ['Alpha', ['p-0', 'p-1', 'p-2', 'p-3', 'p-4', 'p-5', 'p-6']]);
    // Folding the folder again while it stays there sticks.
    await act(async () => document.querySelector('.project-folder-toggle').click());
    await list.render({ sessions: [...sessions] });
    assert.deepEqual(list.sections().at(-1), ['Alpha', []]);
  } finally {
    await list.cleanup();
  }
});

test('a folded 작업 중 stays folded when the open session starts a turn, and speaks for it', async () => {
  const sessions = [placementRow('open', 5), placementRow('other', 4)];
  const list = await renderPlacementSidebar(
    sessions,
    { selection: { kind: 'session', id: 'open' } },
    { 'mixdog:session-sidebar-section-open': { working: false } }
  );
  try {
    await list.render({ workingSessionIds: new Set(['open']) });
    const working = document.querySelector('section[aria-label="Working"]');
    assert.equal(working.querySelector('.sidebar-heading-toggle').getAttribute('aria-expanded'), 'false');
    assert.ok(
      working.querySelector('.sidebar-heading-status .session-row-spinner'),
      'the folded heading shows the turn'
    );
    assert.deepEqual(list.sections(), [
      ['Working', []],
      ['Recent sessions', ['other']],
    ]);
    // The turn ends: the session is back in Recent, where it shows.
    await list.render({ workingSessionIds: new Set() });
    assert.deepEqual(list.sections(), [['Recent sessions', ['open', 'other']]]);
  } finally {
    await list.cleanup();
  }
});

test('with 즐겨찾기 hidden a custom Recent order keeps the starred sessions it now lists', async () => {
  const list = await renderPlacementSidebar(
    [placementRow('a', 5), placementRow('star', 4, { favorite: true }), placementRow('b', 3)],
    {},
    {
      'mixdog:session-sidebar-hidden-sections': ['favorites'],
      'mixdog:session-sidebar-session-order-mode': { sessions: 'custom', favorites: 'custom' },
      'mixdog:session-sidebar-session-custom-order': { recent: ['b', 'a'] },
    }
  );
  try {
    assert.deepEqual(list.sections()[0], ['Recent sessions', ['star', 'b', 'a']]);
    const stored = JSON.parse(window.localStorage.getItem('mixdog:session-sidebar-session-custom-order'));
    assert.deepEqual(stored.recent, ['star', 'b', 'a'], 'the starred session holds its place from now on');
  } finally {
    await list.cleanup();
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

test('with 즐겨찾기 hidden a favourite lists where it rests, in its folder or in Recent', async () => {
  const list = await renderPlacementSidebar(
    [
      placementRow('star-project', 3, { favorite: true, projectPath: 'C:/Work/Alpha' }),
      placementRow('star-loose', 2, { favorite: true }),
    ],
    {},
    { 'mixdog:session-sidebar-hidden-sections': ['favorites'] }
  );
  try {
    assert.deepEqual(list.sections(), [
      ['Recent sessions', ['star-loose']],
      ['Alpha', ['star-project']],
    ]);
  } finally {
    await list.cleanup();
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
      'Copy',
      'Rename',
      'Fork session',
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
    assert.deepEqual(menuLabels(), ['Open', 'Open in split pane', 'Copy', 'Rename', 'Restore', 'Delete']);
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

test('session menu Copy submenu writes the displayed session values', async () => {
  const { restore } = installDom();
  const copied = [];
  Object.defineProperty(navigator, 'clipboard', {
    configurable: true,
    value: {
      async writeText(text) {
        copied.push(text);
      },
    },
  });
  const { SessionSidebar } = await import('./session-sidebar.tsx');
  const root = createRoot(document.getElementById('root'));
  const row = (id, fields = {}) => ({
    id,
    title: id,
    preview: '',
    updatedAt: 1,
    activityAt: 1,
    messageCount: 1,
    cwd: '',
    classification: 'task',
    projectPath: null,
    working: false,
    ...fields,
  });
  const rightClick = (element) =>
    element.dispatchEvent(
      new window.MouseEvent('contextmenu', { bubbles: true, cancelable: true, clientX: 5, clientY: 5 })
    );
  const openCopy = async (sessionId) => {
    const sessionRow = document.querySelector(`[data-session-id="${sessionId}"]`);
    assert.ok(sessionRow, `session row ${sessionId} is rendered`);
    await act(async () => rightClick(sessionRow));
    const copy = document.querySelector('[role="menu"] [data-action-id="copy"]');
    assert.ok(copy, 'session menu offers Copy');
    await act(async () => copy.click());
    return document.querySelector('[data-action-id="copy-session-name"]')?.closest('[role="menu"]');
  };
  try {
    await act(async () =>
      root.render(
        React.createElement(SessionSidebar, {
          open: true,
          sessions: [
            row('copy-session', { title: 'Displayed session name', cwd: 'C:/Work/Alpha' }),
            row('copy-without-project'),
          ],
          sessionsReady: true,
          projects: [{ name: 'Alpha', path: 'C:/Work/Alpha', alias: 'Alpha Display' }],
          selection: { kind: 'new' },
          onNewTask() {},
          onResumeSession() {},
          async onRenameSession() {},
          async onArchiveSession() {},
          async onDeleteSession() {},
        })
      )
    );
    for (const [id, expected] of [
      ['copy-session-name', 'Displayed session name'],
      ['copy-session-id', 'copy-session'],
      ['copy-project-name', 'Alpha Display'],
    ]) {
      const submenu = await openCopy('copy-session');
      assert.ok(submenu, 'Copy submenu opens');
      const item = submenu.querySelector(`[data-action-id="${id}"]`);
      assert.ok(item, `Copy submenu offers ${id}`);
      await act(async () => item.click());
      assert.equal(copied.at(-1), expected, `copy ${id} writes its displayed value`);
    }
    const submenu = await openCopy('copy-without-project');
    assert.ok(submenu, 'Copy submenu opens without a project');
    assert.deepEqual(
      [...submenu.querySelectorAll('[role="menuitem"]')].map((item) => item.textContent),
      ['Session name', 'Session ID']
    );
  } finally {
    await act(async () => root.unmount());
    restore();
  }
});

test('session menu Copy uses the grouped fork row label', async () => {
  const { restore } = installDom();
  const copied = [];
  Object.defineProperty(navigator, 'clipboard', {
    configurable: true,
    value: {
      async writeText(text) {
        copied.push(text);
      },
    },
  });
  const { SessionSidebar } = await import('./session-sidebar.tsx');
  const root = createRoot(document.getElementById('root'));
  const row = (id, fields = {}) => ({
    id,
    title: 'Shared title',
    preview: '',
    updatedAt: 1,
    activityAt: 1,
    messageCount: 1,
    cwd: '',
    classification: 'task',
    projectPath: null,
    working: false,
    ...fields,
  });
  try {
    await act(async () =>
      root.render(
        React.createElement(SessionSidebar, {
          open: true,
          sessions: [
            row('copy-fork-root', { createdAt: 1, activityAt: 10 }),
            row('copy-fork', { createdAt: 2, activityAt: 20, inheritedFromSessionId: 'copy-fork-root' }),
          ],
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
    const forkRow = document.querySelector('[data-session-id="copy-fork"]');
    const forkLabel = forkRow.querySelector('.session-row-copy b').textContent;
    assert.equal(forkLabel, 'Shared title (fork 1)', 'the fork row keeps its grouped display label');
    await act(async () =>
      forkRow.dispatchEvent(
        new window.MouseEvent('contextmenu', { bubbles: true, cancelable: true, clientX: 5, clientY: 5 })
      )
    );
    await act(async () => document.querySelector('[data-action-id="copy"]').click());
    await act(async () => document.querySelector('[data-action-id="copy-session-name"]').click());
    assert.equal(copied.at(-1), forkLabel, 'copy uses the grouped fork row label');
  } finally {
    await act(async () => root.unmount());
    restore();
  }
});

test('session menu Copy reports a rejected clipboard write', async () => {
  const { restore } = installDom();
  Object.defineProperty(navigator, 'clipboard', {
    configurable: true,
    value: {
      async writeText() {
        throw new Error('clipboard denied');
      },
    },
  });
  const { DESKTOP_TOAST_EVENT } = await import('./desktop-toasts.tsx');
  const { SessionSidebar } = await import('./session-sidebar.tsx');
  const root = createRoot(document.getElementById('root'));
  const toasts = [];
  const onToast = (event) => toasts.push(event.detail);
  window.addEventListener(DESKTOP_TOAST_EVENT, onToast);
  try {
    await act(async () =>
      root.render(
        React.createElement(SessionSidebar, {
          open: true,
          sessions: [
            {
              id: 'copy-error',
              title: 'Copy error',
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
          onNewTask() {},
          onResumeSession() {},
          async onRenameSession() {},
          async onArchiveSession() {},
          async onDeleteSession() {},
        })
      )
    );
    const sessionRow = document.querySelector('[data-session-id="copy-error"]');
    await act(async () =>
      sessionRow.dispatchEvent(
        new window.MouseEvent('contextmenu', { bubbles: true, cancelable: true, clientX: 5, clientY: 5 })
      )
    );
    await act(async () => document.querySelector('[data-action-id="copy"]').click());
    await act(async () => document.querySelector('[data-action-id="copy-session-id"]').click());
    assert.equal(toasts.length, 1, 'clipboard failure emits one toast');
    assert.equal(toasts[0].tone, 'error', 'clipboard failure is an error toast');
    assert.equal(toasts[0].text, 'Copy failed', 'clipboard failure names the failed action');
    assert.equal(toasts[0].details, 'clipboard denied', 'clipboard failure keeps the cause');
  } finally {
    window.removeEventListener(DESKTOP_TOAST_EVENT, onToast);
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
