import React, { act } from 'react';
import { createRoot } from 'react-dom/client';
import { installTestDom } from './test-support/test-dom.mjs';
import { WORKING_LEAVE_GRACE_MS } from './session-sidebar-status-groups.ts';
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

export {
  WORKING_LEAVE_GRACE_MS,
  createRoot,
  installDom,
  installTestDom,
  placementRow,
  polyfillPropertyChange,
  renderPlacementSidebar,
  renderRecentActionsSidebar,
};
