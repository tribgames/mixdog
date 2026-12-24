import assert from 'node:assert/strict';
import { test } from 'node:test';
import React, { act } from 'react';
import { installTestDom } from './test-support/test-dom.mjs';

const A = { path: 'C:\\Work\\Alpha', name: 'Alpha', alias: null };
const SUB = { path: 'C:\\Work\\Alpha\\packages\\sub', name: 'Sub', alias: null };
const B = { path: 'C:\\Work\\Beta', name: 'Beta', alias: null };

const row = (id, extra = {}) => ({
  id,
  title: `Title ${id}`,
  preview: '',
  updatedAt: 1,
  activityAt: 10,
  messageCount: 1,
  cwd: 'D:\\elsewhere',
  classification: 'task',
  projectPath: null,
  working: false,
  ...extra,
});

const membership = (groups) => Object.fromEntries(groups.map((g) => [g.name, g.rows.map((r) => r.id).sort()]));

test('sessions group by containing folder, worktree project, normalized path and deepest project', async (t) => {
  installTestDom(t);
  const { groupProjectSessions } = await import('./session-sidebar-sections.tsx');
  const groups = groupProjectSessions(
    [A, SUB, B],
    [
      row('exact', { cwd: 'C:\\Work\\Alpha' }),
      row('inside', { cwd: 'C:\\Work\\Alpha\\src\\deep' }),
      row('deepest', { cwd: 'C:\\Work\\Alpha\\packages\\sub\\lib' }),
      row('normalized', { cwd: 'c:/work/ALPHA/' }),
      row('lookalike', { cwd: 'C:\\Work\\AlphaBeta' }),
      row('worktree', {
        cwd: 'D:\\worktrees\\feature',
        projectPath: 'D:\\worktrees\\feature',
        workspace: {
          projectPath: 'C:\\Work\\Beta',
          repoCommonDir: null,
          cwd: 'D:\\worktrees\\feature',
          worktreeId: 'w1',
        },
      }),
      row('unrelated'),
    ]
  );
  assert.deepEqual(membership(groups), {
    Alpha: ['exact', 'inside', 'normalized'],
    Sub: ['deepest'],
    Beta: ['worktree'],
  });
});

test('a legacy stored sidebar assignment is ignored: membership follows the working folder', async (t) => {
  installTestDom(t);
  const { groupProjectSessions } = await import('./session-sidebar-sections.tsx');
  const groups = groupProjectSessions(
    [A, B],
    [
      row('moved', { cwd: 'C:\\Work\\Alpha\\x', projectAssignment: 'c:/work/beta' }),
      row('removed', { cwd: 'C:\\Work\\Alpha\\x', projectAssignment: '' }),
      row('adopted', { projectAssignment: 'C:\\Work\\Alpha' }),
    ]
  );
  assert.deepEqual(membership(groups), { Alpha: ['moved', 'removed'], Beta: [] });
});

async function mount(t, sessions, handlers = {}, prepare = () => {}) {
  const { root, document, window } = installTestDom(t, { rootId: 'root', expose: ['HTMLElement', 'CustomEvent'] });
  prepare(window);
  const { SessionSidebar } = await import('./session-sidebar.tsx');
  const moves = [];
  await act(async () =>
    root.render(
      React.createElement(SessionSidebar, {
        open: true,
        sessions,
        sessionsReady: true,
        projects: [A, B],
        selection: { kind: 'new' },
        onNewTask() {},
        onNewStudio() {},
        onResumeSession() {},
        async onRenameSession() {},
        async onArchiveSession() {},
        async onFavoriteSession() {},
        async onDeleteSession() {},
        async onMoveSessionToProject(id, path) {
          moves.push([id, path]);
        },
        ...handlers,
      })
    )
  );
  return { document, window, moves };
}

const dataTransfer = () => ({ setData() {}, getData: () => '', setDragImage() {}, effectAllowed: '', dropEffect: '' });
const fire = (window, target, type, init = {}) => {
  const event = new window.Event(type, { bubbles: true, cancelable: true });
  Object.assign(event, { dataTransfer: dataTransfer(), clientX: 5, clientY: 5, relatedTarget: null, ...init });
  target.dispatchEvent(event);
  return event;
};
/** A session row's drag begins; the sections and folders take it once its dragstart is over. */
const startDrag = (window, target) =>
  act(async () => {
    fire(window, target, 'dragstart');
    await new Promise((resolve) => setTimeout(resolve));
  });
const group = (document, name) =>
  [...document.querySelectorAll('.project-group')].find((el) => el.textContent.includes(name));
const recentRow = (document, id) => document.querySelector(`.recent-session-list [data-session-id="${id}"]`);
// Recent leaves a project session to its folder: it is listed there only.
const projectRow = (document, id) => document.querySelector(`.project-group [data-session-id="${id}"]`);

test('dragging a session outlines only valid project folders and drops move it', async (t) => {
  const { document, window, moves } = await mount(t, [row('free'), row('inA', { cwd: 'C:\\Work\\Alpha' })]);
  const alpha = group(document, 'Alpha');
  assert.equal(group(document, 'Beta'), undefined, 'a project with no session has no folder');

  // The drag brings the empty project's folder out as a target.
  await startDrag(window, recentRow(document, 'free'));
  const beta = group(document, 'Beta');
  await act(async () => void fire(window, alpha, 'dragover'));
  assert.equal(alpha.dataset.sessionDrop, 'true');
  assert.equal(beta.dataset.sessionDrop, undefined);
  await act(async () => void fire(window, alpha, 'dragleave'));
  assert.equal(alpha.dataset.sessionDrop, undefined, 'leaving the folder clears the outline');

  await act(async () => void fire(window, beta, 'dragover'));
  assert.equal(beta.dataset.sessionDrop, 'true');
  await act(async () => void fire(window, beta, 'drop'));
  assert.deepEqual(moves, [['free', B.path]]);
  assert.equal(group(document, 'Beta'), undefined, 'still empty after the drag: the folder is gone again');
  await act(async () => void fire(window, recentRow(document, 'free'), 'dragend'));

  // A session already inside a folder gets no highlight or drop on that folder.
  await startDrag(window, projectRow(document, 'inA'));
  await act(async () => void fire(window, alpha, 'dragover'));
  assert.equal(alpha.dataset.sessionDrop, undefined);
  await act(async () => void fire(window, alpha, 'drop'));
  assert.equal(moves.length, 1);
});

test('reordering folders shows the insertion state, never the session outline', async (t) => {
  const { document, window } = await mount(t, [
    row('inA', { cwd: 'C:\\Work\\Alpha' }),
    row('inB', { cwd: 'C:\\Work\\Beta' }),
  ]);
  const alpha = group(document, 'Alpha');
  const beta = group(document, 'Beta');
  await act(async () => void fire(window, beta.querySelector('.project-folder'), 'dragstart'));
  assert.equal(beta.dataset.reordering, 'true');
  const header = alpha.querySelector('.project-folder');
  header.getBoundingClientRect = () => ({ top: 0, height: 20, bottom: 20, left: 0, right: 10, width: 10 });
  await act(async () => void fire(window, alpha, 'dragover', { clientY: 2 }));
  assert.equal(alpha.dataset.dropPosition, 'before');
  assert.equal(alpha.dataset.sessionDrop, undefined);
});

test('a session dragged past a row into a folder leaves one mark: the line goes, the folder is framed', async (t) => {
  const { document, window } = await mount(t, [row('one'), row('two'), row('inA', { cwd: 'C:\\Work\\Alpha' })]);
  const alpha = group(document, 'Alpha');
  const marks = () => [
    [...document.querySelectorAll('[data-drop-position]')].map((node) => node.dataset.sessionId ?? node.className),
    [...document.querySelectorAll('[data-session-drop]')].length,
  ];
  const [first, second] = ['one', 'two'].map((id) => recentRow(document, id));
  first.getBoundingClientRect = () => ({ top: 0, height: 20, bottom: 20, left: 0, right: 10, width: 10 });
  await act(async () => void fire(window, second, 'dragstart'));
  await act(async () => void fire(window, first, 'dragover', { clientY: 2 }));
  assert.deepEqual(marks(), [['one'], 0]);
  await act(async () => void fire(window, alpha, 'dragover'));
  assert.deepEqual(marks(), [[], 1]);
  await act(async () => void fire(window, second, 'dragend'));
  assert.deepEqual(marks(), [[], 0]);
});

test('a dragged folder and a dragged section are lifted whole, their rows with them', async (t) => {
  const { document, window } = await mount(t, [row('free'), row('inA', { cwd: 'C:\\Work\\Alpha' })]);
  for (const [held, handle, id] of [
    [group(document, 'Alpha'), '.project-folder', 'inA'],
    [recentSection(document), '.sidebar-category-header', 'free'],
  ]) {
    await act(async () => void fire(window, held.querySelector(handle), 'dragstart'));
    assert.equal(held.hasAttribute('data-lifted'), true, 'the whole group leaves a gap');
    const card = document.querySelector('.drag-lift-item');
    assert.equal(card.getAttribute('aria-label'), held.getAttribute('aria-label'));
    assert.deepEqual(
      [...card.querySelectorAll('[data-session-id]')].map((row) => row.dataset.sessionId),
      [id]
    );
    await act(async () => void fire(window, held.querySelector(handle), 'dragend'));
    assert.equal(document.querySelector('.drag-lift, [data-lifted]'), null);
  }
});

// The host's stored list, as the desktop bridge serves it (getBotOrder / setBotOrder).
const hostOrder = (window, stored) => {
  const writes = [];
  window.mixdogDesktop = {
    async invokeCapability({ capability, args }) {
      if (capability === 'setBotOrder') writes.push(args[0]);
      return { value: { order: writes.at(-1) ?? stored } };
    },
  };
  return writes;
};
const recentSection = (document) => document.querySelector('.recent-session-list').closest('section');
const follows = (window, later, earlier) =>
  Boolean(earlier.compareDocumentPosition(later) & window.Node.DOCUMENT_POSITION_FOLLOWING);

test('a section heading drops after the projects, which have no heading of their own, and the order goes to the host (issue 426)', async (t) => {
  let writes;
  const { document, window } = await mount(
    t,
    [row('free'), row('inA', { cwd: 'C:\\Work\\Alpha' })],
    {},
    (win) => (writes = hostOrder(win, []))
  );
  const { resetBotOrder } = await import('./bot-order-store.ts');
  t.after(resetBotOrder);
  const alpha = group(document, 'Alpha');
  assert.ok(follows(window, alpha, recentSection(document)), 'Recent stands above the projects by default');

  await act(
    async () => void fire(window, recentSection(document).querySelector('.sidebar-category-header'), 'dragstart')
  );
  alpha.querySelector('.project-folder').getBoundingClientRect = () => ({ top: 0, height: 20, bottom: 20 });
  await act(async () => void fire(window, alpha, 'dragover', { clientY: 30 }));
  assert.equal(alpha.dataset.dropPosition, 'after', 'the line shows below the last folder');
  await act(async () => void fire(window, alpha, 'drop'));

  assert.ok(follows(window, recentSection(document), group(document, 'Alpha')), 'Recent moved below the projects');
  const sections = writes.at(-1).filter((entry) => entry.startsWith('sidebar-section:'));
  assert.ok(sections.includes('sidebar-section:projects'), `${sections}`);
  assert.ok(sections.indexOf('sidebar-section:projects') < sections.indexOf('sidebar-section:recent'), `${sections}`);
});

test("the sidebar shows the order the host holds, whatever this device kept (a phone follows the desktop's order)", async (t) => {
  const { document, window } = await mount(
    t,
    [row('free'), row('inA', { cwd: 'C:\\Work\\Alpha' }), row('inB', { cwd: 'C:\\Work\\Beta' })],
    {},
    (win) =>
      hostOrder(win, [
        'sidebar-section:projects',
        'sidebar-section:recent',
        `sidebar-project:${B.path.toLowerCase().replaceAll('\\', '/')}`,
        `sidebar-project:${A.path.toLowerCase().replaceAll('\\', '/')}`,
      ])
  );
  const { resetBotOrder } = await import('./bot-order-store.ts');
  t.after(resetBotOrder);
  await act(async () => {});
  assert.ok(follows(window, recentSection(document), group(document, 'Alpha')), 'the projects stand above Recent');
  assert.ok(follows(window, group(document, 'Alpha'), group(document, 'Beta')), 'Beta stands above Alpha');
});

test("a drop made before the host's list is read keeps the bot order that list holds", async (t) => {
  const writes = [];
  let answer;
  const { document, window } = await mount(t, [row('free'), row('inA', { cwd: 'C:\\Work\\Alpha' })], {}, (win) => {
    win.mixdogDesktop = {
      invokeCapability({ capability, args }) {
        if (capability === 'setBotOrder') return Promise.resolve(void writes.push(args[0]));
        return new Promise((resolve) => (answer = () => resolve({ value: { order: ['bot-a', 'bot-b'] } })));
      },
    };
  });
  const { resetBotOrder } = await import('./bot-order-store.ts');
  t.after(resetBotOrder);
  const alpha = group(document, 'Alpha');
  await act(
    async () => void fire(window, recentSection(document).querySelector('.sidebar-category-header'), 'dragstart')
  );
  alpha.querySelector('.project-folder').getBoundingClientRect = () => ({ top: 0, height: 20, bottom: 20 });
  await act(async () => void fire(window, alpha, 'dragover', { clientY: 30 }));
  await act(async () => void fire(window, alpha, 'drop'));
  assert.deepEqual(writes, [], 'nothing is written over a list not yet read');
  await act(async () => answer());

  assert.deepEqual(writes.at(-1).slice(0, 2), ['bot-a', 'bot-b']);
  assert.ok(follows(window, recentSection(document), group(document, 'Alpha')), 'Recent moved below the projects');
});

test('the order a desktop kept for itself reaches the host that holds none, so its phones follow it', async (t) => {
  let writes;
  const { document, window } = await mount(t, [row('free'), row('inA', { cwd: 'C:\\Work\\Alpha' })], {}, (win) => {
    win.localStorage.setItem('mixdog:session-sidebar-section-order', JSON.stringify(['projects', 'recent']));
    writes = hostOrder(win, []);
  });
  const { resetBotOrder } = await import('./bot-order-store.ts');
  t.after(resetBotOrder);
  await act(async () => {});
  assert.ok(follows(window, recentSection(document), group(document, 'Alpha')), 'the order this desktop kept');
  const sections = writes.at(-1).filter((entry) => entry.startsWith('sidebar-section:'));
  assert.ok(sections.indexOf('sidebar-section:projects') < sections.indexOf('sidebar-section:recent'), `${sections}`);
  assert.ok(sections.includes('sidebar-section:projects'), `${sections}`);
});

test('the session menu moves to another project (excluding the current one) and removes from a project', async (t) => {
  const added = [];
  const { document, window, moves } = await mount(t, [row('inA', { cwd: 'C:\\Work\\Alpha' })], {
    onAddProject(onAdded) {
      added.push(onAdded);
    },
  });
  const openMenu = async () => {
    await act(async () => void fire(window, projectRow(document, 'inA'), 'contextmenu'));
  };
  const action = (id) => document.querySelector(`.dock-scm-context-menu [data-action-id="${id}"]`);
  await openMenu();
  assert.ok(action('remove-from-project'));
  await act(async () => action('move-to-project').click());
  assert.equal(action('move-to-c:/work/alpha'), null, 'the current project is not a destination');
  assert.ok(action('move-to-c:/work/beta'));
  await act(async () => action('move-to-new-project').click());
  assert.equal(added.length, 1);
  added[0]('C:\\Work\\New');
  assert.deepEqual(moves, [['inA', 'C:\\Work\\New']]);

  await openMenu();
  await act(async () => action('remove-from-project').click());
  assert.deepEqual(moves.at(-1), ['inA', '']);
});
