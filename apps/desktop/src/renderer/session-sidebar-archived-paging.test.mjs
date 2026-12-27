import assert from 'node:assert/strict';
import { test } from 'node:test';
import React, { act } from 'react';
import { createRoot } from 'react-dom/client';
import { installTestDom } from './test-support/test-dom.mjs';

// Paging rides the scroller's scroll events (no IntersectionObserver, which
// kept Chromium producing a main-thread frame every vsync while any
// compositor animation ran).
async function mountArchived() {
  const { dom, restore } = installTestDom(null, {
    html: '<!doctype html><div id="root"></div>',
    jsdom: { url: 'http://localhost/' },
    expose: ['navigator', 'CustomEvent'],
  });
  const { SessionSidebar } = await import('./session-sidebar.tsx');
  const root = createRoot(document.getElementById('root'));
  const sessions = Array.from({ length: 120 }, (_, i) => ({
    id: `archived-${i}`,
    title: `Archived ${i}`,
    preview: '',
    updatedAt: 120 - i,
    activityAt: 120 - i,
    messageCount: 1,
    cwd: '',
    classification: 'task',
    projectPath: null,
    working: false,
    archived: true,
  }));
  const restored = [];
  const deleted = [];
  const props = {
    open: true,
    sessions,
    sessionsReady: true,
    selection: { kind: 'new' },
    onNewTask() {},
    onResumeSession() {},
    async onRenameSession() {},
    async onArchiveSession(id, archived) {
      restored.push([id, archived]);
    },
    async onDeleteSession(id) {
      deleted.push(id);
    },
  };
  const render = async (extra = {}) =>
    act(async () => root.render(React.createElement(SessionSidebar, { ...props, ...extra })));
  const click = async (selector) =>
    act(async () => {
      const target = document.querySelector(selector);
      assert.ok(target, selector);
      target.click();
    });
  const rows = () => document.querySelectorAll('.archived-session-list .session-row').length;
  const scroller = () => document.querySelector('.sidebar-archived').closest('.session-sidebar-scroll');
  const page = async () => act(async () => scroller().dispatchEvent(new dom.window.Event('scroll')));
  await render();
  assert.equal(rows(), 0);
  await click('.sidebar-archived-toggle');
  return {
    sessions,
    restored,
    deleted,
    render,
    click,
    rows,
    page,
    close: async () => {
      await act(async () => root.unmount());
      restore();
    },
  };
}

test('delete-all-archived deletes every archived session only after confirmation', async () => {
  const { sessions, deleted, click, close } = await mountArchived();
  try {
    await click('.sidebar-archived .row-overflow-trigger');
    await click('[data-action-id="delete-all-archived"]');
    assert.equal(deleted.length, 0);
    await click('[data-action-id="confirm-delete-all-archived"]');
    assert.deepEqual(new Set(deleted), new Set(sessions.map(({ id }) => id)));
  } finally {
    await close();
  }
});

test('deleting every archived session asks the save question once, for all of them', async () => {
  const { sessions, deleted, render, click, close } = await mountArchived();
  const held = [];
  try {
    await render({ onCloseSessions: (ids, run) => held.push([ids, run]) });
    await click('.sidebar-archived .row-overflow-trigger');
    await click('[data-action-id="delete-all-archived"]');
    await click('[data-action-id="confirm-delete-all-archived"]');
    assert.equal(held.length, 1);
    assert.deepEqual(new Set(held[0][0]), new Set(sessions.map(({ id }) => id)));
    assert.equal(deleted.length, 0);
    await act(async () => held[0][1]());
    assert.equal(deleted.length, sessions.length);
  } finally {
    await close();
  }
});
