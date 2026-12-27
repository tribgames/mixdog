import assert from 'node:assert/strict';
import { test } from 'node:test';
import React, { act } from 'react';
import { installTestDom } from './test-support/test-dom.mjs';

const COUNT = 320;

function catalog() {
  return Array.from({ length: COUNT }, (_, i) => ({
    id: `s-${i}`,
    title: `Session ${i}`,
    preview: '',
    updatedAt: COUNT - i,
    activityAt: COUNT - i,
    messageCount: 1,
    cwd: '',
    classification: 'task',
    projectPath: null,
    working: false,
  }));
}

test('a long Recent list mounts only the rows near the viewport', async () => {
  const { dom, restore } = installTestDom(null, {
    html: '<!doctype html><div id="root"></div>',
    jsdom: { url: 'http://localhost/' },
    expose: ['navigator', 'CustomEvent'],
  });
  const { SessionSidebar } = await import('./session-sidebar.tsx');
  const { createRoot } = await import('react-dom/client');
  const root = createRoot(document.getElementById('root'));
  const sessions = catalog();
  const props = {
    open: true,
    sessions,
    sessionsReady: true,
    selection: { kind: 'new' },
    onNewTask() {},
    onResumeSession() {},
    async onRenameSession() {},
    async onArchiveSession() {},
    async onFavoriteSession() {},
    async onDeleteSession() {},
  };
  const render = async (extra = {}) =>
    act(async () => root.render(React.createElement(SessionSidebar, { ...props, ...extra })));
  const rows = () => [...document.querySelectorAll('.recent-session-list .session-row[data-session-id]')];
  const scroller = () => document.querySelector('.session-sidebar-sessions .session-sidebar-scroll');
  try {
    // A selection deep in the catalog reveals the list down to it, but the
    // window stays bounded and the selected row itself stays mounted.
    const deep = sessions[COUNT - 5].id;
    await render({ selection: { kind: 'session', id: deep } });
    const mounted = rows();
    assert.ok(mounted.length < 80, `bounded window, got ${mounted.length}`);
    assert.ok(
      mounted.some((row) => row.dataset.sessionId === deep),
      'the selected row is mounted'
    );
    assert.ok(
      mounted.some((row) => row.dataset.sessionId === sessions[0].id),
      'the top of the list is mounted'
    );
    assert.ok(document.querySelector('.recent-session-list .session-list-spacer'));

    // Scrolling moves the window: rows far below mount, the top ones leave.
    let top = 0;
    Object.defineProperty(scroller(), 'scrollTop', {
      configurable: true,
      get: () => top,
      set: (value) => {
        top = value;
      },
    });
    top = 150 * 32;
    await act(async () => scroller().dispatchEvent(new dom.window.Event('scroll')));
    await act(async () => new Promise((resolve) => setTimeout(resolve, 0)));
    const scrolled = rows().map((row) => row.dataset.sessionId);
    assert.ok(scrolled.includes('s-150'), 'rows at the new offset are mounted');
    assert.ok(!scrolled.includes('s-0'), 'rows far above are released');
    assert.ok(scrolled.length < 80);
  } finally {
    await act(async () => root.unmount());
    restore();
  }
});
