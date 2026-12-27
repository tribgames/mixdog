import assert from 'node:assert/strict';
import { test } from 'node:test';
import React, { act } from 'react';
import { fire } from './test-support/session-drag.mjs';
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

// Recent leaves a project session to its folder: it is listed there only.
const projectRow = (document, id) => document.querySelector(`.project-group [data-session-id="${id}"]`);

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
