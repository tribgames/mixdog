import assert from 'node:assert/strict';
import { test } from 'node:test';
import React, { act } from 'react';
import { installTestDom } from './test-support/test-dom.mjs';

const A = { path: 'C:\\Work\\Alpha', name: 'Alpha', alias: null };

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

async function mount(t, sessions = [row('star', { favorite: true }), row('free')], projects = [A]) {
  const { root, document, window } = installTestDom(t, { rootId: 'root', expose: ['HTMLElement', 'CustomEvent'] });
  window.requestAnimationFrame = globalThis.requestAnimationFrame;
  window.cancelAnimationFrame = globalThis.cancelAnimationFrame;
  const { SessionSidebar } = await import('./session-sidebar.tsx');
  const favorited = [];
  const moves = [];
  await act(async () =>
    root.render(
      React.createElement(SessionSidebar, {
        open: true,
        sessions,
        sessionsReady: true,
        projects,
        selection: { kind: 'new' },
        onNewTask() {},
        onResumeSession() {},
        async onRenameSession() {},
        async onArchiveSession() {},
        async onFavoriteSession(id, favorite) {
          favorited.push([id, favorite]);
        },
        async onDeleteSession() {},
        async onMoveSessionToProject(id, path) {
          moves.push([id, path]);
        },
      })
    )
  );
  return { document, window, favorited, moves };
}

const dataTransfer = () => ({ setData() {}, getData: () => '', setDragImage() {}, effectAllowed: '', dropEffect: '' });
const fire = (window, target, type, init = {}) => {
  const event = new window.Event(type, { bubbles: true, cancelable: true });
  Object.assign(event, { dataTransfer: dataTransfer(), clientX: 5, clientY: 5, relatedTarget: null, ...init });
  target.dispatchEvent(event);
  return event;
};
const rect = (top, bottom) => ({ top, bottom, left: 0, right: 300, width: 300, height: bottom - top });
const recentRow = (document, id) => document.querySelector(`.recent-session-list [data-session-id="${id}"]`);
const favoriteRow = (document, id) => document.querySelector(`.favorite-session-list [data-session-id="${id}"]`);
const projectRow = (document, id) => document.querySelector(`.project-group [data-session-id="${id}"]`);
const recentSection = (document) => document.querySelector('#recent-session-list').closest('section');

test('a favorite dragged onto Recent is unfavorited', async (t) => {
  const { document, window, favorited, moves } = await mount(t);
  const recent = recentSection(document);
  await act(async () => void fire(window, favoriteRow(document, 'star'), 'dragstart'));
  const over = fire(window, recent, 'dragover');
  await act(async () => void 0);
  assert.equal(over.defaultPrevented, true, 'Recent accepts the drop');
  assert.equal(recent.dataset.sessionDrop, 'true');

  await act(async () => void fire(window, recent, 'drop'));
  assert.deepEqual(favorited, [['star', false]]);
  assert.deepEqual(moves, []);
  assert.equal(recent.dataset.sessionDrop, undefined);
});

test('a session dragged out of a project folder onto Recent leaves the project', async (t) => {
  const { document, window, favorited, moves } = await mount(t, [row('inA', { cwd: 'C:\\Work\\Alpha' })]);
  assert.equal(document.querySelector('#recent-session-list'), null, 'an empty Recent is hidden beside a project');
  // The drag brings Recent out as a target.
  await act(async () => void fire(window, projectRow(document, 'inA'), 'dragstart'));
  const recent = recentSection(document);
  await act(async () => void fire(window, recent, 'dragover'));
  assert.equal(recent.dataset.sessionDrop, 'true');
  await act(async () => void fire(window, recent, 'drop'));
  assert.deepEqual(moves, [['inA', '']]);
  assert.deepEqual(favorited, []);
  assert.equal(document.querySelector('[data-session-drop="true"]'), null);
});

test('a favorite in a project dragged from Favorites onto an empty Recent is unfavorited and stays in its project', async (t) => {
  const { document, window, favorited, moves } = await mount(t, [
    row('starA', { cwd: 'C:\\Work\\Alpha', favorite: true }),
  ]);
  assert.equal(document.querySelector('#recent-session-list'), null, 'Recent lists no session, so it is hidden');
  await act(async () => void fire(window, favoriteRow(document, 'starA'), 'dragstart'));
  const recent = recentSection(document);
  await act(async () => void fire(window, recent, 'dragover'));
  assert.equal(recent.dataset.sessionDrop, 'true');
  await act(async () => void fire(window, recent, 'drop'));
  assert.deepEqual(favorited, [['starA', false]]);
  assert.deepEqual(moves, []);
});

test('a session dragged from Recent is no Recent target and leaves the gap to its neighbours', async (t) => {
  const { document, window, favorited, moves } = await mount(t, [row('star', { favorite: true }), row('free')]);
  const scroller = document.querySelector('.session-sidebar-sessions > .session-sidebar-scroll');
  const favorites = document.querySelector('.sidebar-favorites');
  const recent = recentSection(document);
  favorites.getBoundingClientRect = () => rect(100, 200);
  recent.getBoundingClientRect = () => rect(212, 400);

  await act(async () => void fire(window, recentRow(document, 'free'), 'dragstart'));
  const over = fire(window, recent, 'dragover');
  await act(async () => void 0);
  assert.equal(over.defaultPrevented, false, 'Recent accepts no drop');
  assert.equal(recent.dataset.sessionDrop, undefined);
  // The gap nearer Recent still reaches Favorites.
  await act(async () => void fire(window, scroller, 'dragover', { clientY: 208 }));
  assert.equal(favorites.dataset.sessionDrop, 'true');
  assert.equal(recent.dataset.sessionDrop, undefined);
  await act(async () => void fire(window, recent, 'drop'));
  await act(async () => void fire(window, recentRow(document, 'free'), 'dragend'));
  assert.deepEqual(moves, []);
  assert.deepEqual(favorited, []);

  // A favorite's drag: the same gap resolves to Recent.
  await act(async () => void fire(window, favoriteRow(document, 'star'), 'dragstart'));
  await act(async () => void fire(window, scroller, 'dragover', { clientY: 208 }));
  assert.equal(recent.dataset.sessionDrop, 'true');
  assert.equal(favorites.dataset.sessionDrop, undefined);
  await act(async () => void fire(window, scroller, 'drop', { clientY: 208 }));
  assert.deepEqual(favorited, [['star', false]]);
});

test('the scroller padding strips and the gap under Favorites still target Favorites', async (t) => {
  const { document, window, favorited } = await mount(t);
  const scroller = document.querySelector('.session-sidebar-sessions > .session-sidebar-scroll');
  const favorites = document.querySelector('.sidebar-favorites');
  favorites.getBoundingClientRect = () => rect(100, 200);

  await act(async () => void fire(window, recentRow(document, 'free'), 'dragstart'));
  // Pointer in the scroller's side padding strip, level with Favorites.
  const strip = fire(window, scroller, 'dragover', { clientX: 2, clientY: 150 });
  await act(async () => void 0);
  assert.equal(strip.defaultPrevented, true, 'the strip accepts the drop');
  assert.equal(favorites.dataset.sessionDrop, 'true');

  // Pointer in the gap below Favorites: still inside the reach, no flicker.
  await act(async () => void fire(window, scroller, 'dragover', { clientY: 215 }));
  assert.equal(favorites.dataset.sessionDrop, 'true');

  await act(async () => void fire(window, scroller, 'drop', { clientY: 215 }));
  assert.deepEqual(favorited, [['free', true]]);
  assert.equal(favorites.dataset.sessionDrop, undefined);

  // Far from every target the scroller accepts nothing and keeps no outline.
  await act(async () => void fire(window, recentRow(document, 'free'), 'dragend'));
  await act(async () => void fire(window, recentRow(document, 'free'), 'dragstart'));
  await act(async () => void fire(window, scroller, 'dragover', { clientY: 150 }));
  assert.equal(favorites.dataset.sessionDrop, 'true');
  const far = fire(window, scroller, 'dragover', { clientY: 400 });
  await act(async () => void 0);
  assert.equal(far.defaultPrevented, false);
  assert.equal(favorites.dataset.sessionDrop, undefined);
});

test('the gap reach accepts exactly 20 px and rejects 20.5 px', async (t) => {
  const { document, window } = await mount(t);
  const scroller = document.querySelector('.session-sidebar-sessions > .session-sidebar-scroll');
  const favorites = document.querySelector('.sidebar-favorites');
  favorites.getBoundingClientRect = () => rect(100, 200);
  await act(async () => void fire(window, recentRow(document, 'free'), 'dragstart'));

  const at = fire(window, scroller, 'dragover', { clientY: 220 });
  await act(async () => void 0);
  assert.equal(at.defaultPrevented, true);
  assert.equal(favorites.dataset.sessionDrop, 'true');

  const past = fire(window, scroller, 'dragover', { clientY: 220.5 });
  await act(async () => void 0);
  assert.equal(past.defaultPrevented, false);
  assert.equal(favorites.dataset.sessionDrop, undefined);
});

test('a gap highlight clears when the drag leaves the scroller', async (t) => {
  const { document, window } = await mount(t);
  const scroller = document.querySelector('.session-sidebar-sessions > .session-sidebar-scroll');
  const favorites = document.querySelector('.sidebar-favorites');
  favorites.getBoundingClientRect = () => rect(100, 200);
  await act(async () => void fire(window, recentRow(document, 'free'), 'dragstart'));
  await act(async () => void fire(window, scroller, 'dragover', { clientY: 210 }));
  assert.equal(favorites.dataset.sessionDrop, 'true');

  // Moving between elements inside the scroller keeps the outline.
  await act(async () => void fire(window, scroller, 'dragleave', { relatedTarget: favorites }));
  assert.equal(favorites.dataset.sessionDrop, 'true');

  // Leaving to outside the scroller (or the window: null) clears it.
  await act(async () => void fire(window, scroller, 'dragleave', { relatedTarget: document.body }));
  assert.equal(favorites.dataset.sessionDrop, undefined);

  await act(async () => void fire(window, scroller, 'dragover', { clientY: 210 }));
  assert.equal(favorites.dataset.sessionDrop, 'true');
  await act(async () => void fire(window, scroller, 'dragleave', { relatedTarget: null }));
  assert.equal(favorites.dataset.sessionDrop, undefined);
});

test('the Favorites outline clears when the pointer is over a non-target without a dragleave', async (t) => {
  const { document, window } = await mount(t);
  const favorites = document.querySelector('.sidebar-favorites');
  await act(async () => void fire(window, recentRow(document, 'free'), 'dragstart'));
  await act(async () => void fire(window, favorites, 'dragover'));
  assert.equal(favorites.dataset.sessionDrop, 'true');
  // Chromium can skip the dragleave (pointer left fast, content scrolled under it).
  await act(async () => void fire(window, recentRow(document, 'free'), 'dragover'));
  assert.equal(favorites.dataset.sessionDrop, undefined);
});

// The edge scroll once took every dragover near the list as a move, so a gap showed no no-drop cursor.
test('a session-move drag near the sidebar edge auto-scrolls the list and leaves the drop to what is under it', async (t) => {
  const { document, window } = await mount(t);
  const scroller = document.querySelector('.session-sidebar-sessions > .session-sidebar-scroll');
  scroller.getBoundingClientRect = () => rect(100, 500);
  Object.defineProperty(scroller, 'scrollHeight', { configurable: true, value: 2000 });
  Object.defineProperty(scroller, 'clientHeight', { configurable: true, value: 400 });
  Object.defineProperty(scroller, 'scrollTop', { configurable: true, writable: true, value: 0 });

  await act(async () => void fire(window, recentRow(document, 'free'), 'dragstart'));
  let edge;
  await act(async () => {
    edge = fire(window, document.body, 'dragover', { clientX: 50, clientY: 495 });
  });
  assert.equal(edge.defaultPrevented, false, 'a position nothing takes shows the no-drop cursor');
  assert.equal(edge.dataTransfer.dropEffect, '');
  await new Promise((resolve) => setTimeout(resolve, 80));
  assert.ok(scroller.scrollTop > 0, 'bottom edge scrolls down');
  await act(async () => void fire(window, recentRow(document, 'free'), 'dragend'));
});

// HTML5-dragged rows, folders and sections had no keyboard path.
test('Alt+Arrow moves a session row, a project folder and a section heading one shown place', async (t) => {
  const B = { path: 'C:\\Work\\Beta', name: 'Beta', alias: null };
  const { document, window } = await mount(
    t,
    [
      row('one', { activityAt: 30 }),
      row('two', { activityAt: 20 }),
      row('star', { favorite: true, activityAt: 5 }),
      row('inA', { cwd: A.path, activityAt: 40 }),
      row('inB', { cwd: B.path, activityAt: 10 }),
    ],
    [A, B]
  );
  const key = (target) =>
    act(async () =>
      target.dispatchEvent(
        new window.KeyboardEvent('keydown', { key: 'ArrowDown', altKey: true, bubbles: true, cancelable: true })
      )
    );
  const swapped = (list) => [list[1], list[0], ...list.slice(2)];

  const recentIds = () =>
    [...document.querySelectorAll('.recent-session-list [data-session-id]')].map((node) => node.dataset.sessionId);
  const rows = recentIds();
  assert.deepEqual(rows.slice(0, 2), ['one', 'two']);
  await key(recentRow(document, 'one').querySelector('button'));
  assert.deepEqual(recentIds(), swapped(rows));

  const folders = () => [...document.querySelectorAll('section.project-group')];
  const shelves = folders();
  assert.equal(shelves.length, 2);
  await key(shelves[0].querySelector('.project-folder-toggle'));
  assert.deepEqual(folders(), swapped(shelves));

  // Needs you and Working sit hidden between Favorites and Recent: one press passes both.
  const sections = () => [...document.querySelectorAll('section[data-drop-line]:not(.project-group)')];
  const shown = sections();
  assert.equal(shown[0], document.querySelector('.sidebar-favorites'));
  for (const section of [...shown, ...folders()]) {
    assert.equal(section.hasAttribute('data-drag-handle'), false, 'the drop target is no grip');
    assert.equal(section.querySelectorAll(':scope > [data-drag-handle]').length, 1, 'its heading is the one grip');
  }
  await key(shown[0].querySelector(':scope > .sidebar-category-header button'));
  assert.deepEqual(sections(), swapped(shown));
});

// A project with no sessions has no folder, yet Alt+Arrow swapped with it (and with a Projects section of only
// such projects): the press moved nothing the user could see.
test('Alt+Arrow steps over the empty project folders the sidebar hides', async (t) => {
  const project = (name) => ({ path: `C:\\Space\\${name}`, name, alias: null });
  const [gamma, delta, empty] = [project('Gamma'), project('Delta'), project('Empty')];
  const key = (target, name) =>
    act(async () =>
      target.dispatchEvent(
        new window.KeyboardEvent('keydown', { key: name, altKey: true, bubbles: true, cancelable: true })
      )
    );
  const { document, window } = await mount(
    t,
    [row('g', { cwd: gamma.path, activityAt: 40 }), row('d', { cwd: delta.path, activityAt: 10 })],
    [gamma, delta, empty]
  );
  const folders = () =>
    [...document.querySelectorAll('section.project-group')].map((node) => node.getAttribute('aria-label'));
  assert.deepEqual(folders(), ['Gamma', 'Delta']);
  const toggle = (name) => document.querySelector(`section.project-group[aria-label="${name}"] .project-folder-toggle`);
  await key(toggle('Delta'), 'ArrowDown');
  await key(toggle('Delta'), 'ArrowUp');
  assert.deepEqual(folders(), ['Delta', 'Gamma'], 'down had no shown folder to pass; up passed Gamma');
});

test('Alt+Arrow on the last shown section does not swap it with a Projects section of empty projects', async (t) => {
  const { document, window } = await mount(t, [row('star', { favorite: true }), row('free')], [A]);
  const key = (target, name) =>
    act(async () =>
      target.dispatchEvent(
        new window.KeyboardEvent('keydown', { key: name, altKey: true, bubbles: true, cancelable: true })
      )
    );
  assert.equal(document.querySelector('section.project-group'), null, 'Alpha has no session, so no folder');
  const sections = () => [...document.querySelectorAll('section[data-drop-line]:not(.project-group)')];
  const shown = sections();
  const last = shown.at(-1);
  await key(last.querySelector(':scope > .sidebar-category-header button'), 'ArrowDown');
  await key(last.querySelector(':scope > .sidebar-category-header button'), 'ArrowUp');
  assert.deepEqual(sections(), [...shown.slice(0, -2), last, shown.at(-2)]);
});
