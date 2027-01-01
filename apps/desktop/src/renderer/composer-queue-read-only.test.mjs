import assert from 'node:assert/strict';
import { readFileSync } from 'node:fs';
import test, { after } from 'node:test';
import React, { act } from 'react';
import { installTestDom } from './test-support/test-dom.mjs';

const { restore: restoreBootstrapDom } = installTestDom(null);
after(restoreBootstrapDom);
const { Conversation } = await import('./Conversation.tsx');

const noop = () => {};
const snapshot = {
  sessionId: 'sess_read',
  busy: true,
  turnId: 'turn-a',
  items: [{ kind: 'user', id: 'p1', text: 'run the tests' }],
  queued: [
    { id: 'h1', text: 'write the commit message', priority: 'later', mode: 'prompt' },
    { id: 'q1', text: 'also check lint', priority: 'next', mode: 'prompt' },
  ],
};

test('a read-only pane keeps its held messages in the tray, offering no action it cannot perform', async (t) => {
  const { document, root } = installTestDom(t, {
    jsdom: { url: 'https://mixdog.test/', pretendToBeVisual: true },
    expose: ['navigator', 'HTMLElement', 'Element', 'Node', 'MouseEvent', 'Event', 'MutationObserver'],
    rootId: 'root',
  });
  const style = document.createElement('style');
  style.textContent = readFileSync(new URL('./desktop/composer-queue.css', import.meta.url), 'utf8');
  document.head.append(style);
  await act(async () =>
    root.render(
      React.createElement(Conversation, {
        snapshot,
        routeSnapshot: snapshot,
        readOnly: true,
        invokeResult: (action) => Promise.resolve().then(action),
        errors: [],
        submit: async () => true,
        applySnapshot: noop,
        transitioning: false,
        composerFocusRequest: 0,
        onNewTask: noop,
        onClearProject: noop,
        onResumeSession: noop,
        onOpenSessions: noop,
        onOpenProjects: noop,
        onOpenSettings: noop,
        projects: [],
        showProjectSelector: false,
        activeProjectPath: '',
        activeProjectLabel: '',
        onSelectProject: noop,
        onOpenCommandSurface: noop,
      })
    )
  );
  assert.equal(document.querySelector('form.composer'), null, 'no composer in a read-only pane');
  const tray = document.querySelector('.composer-region > .composer-queue');
  assert.ok(tray, 'the held message is still shown');
  assert.deepEqual(
    [...tray.querySelectorAll('.composer-queue-row')].map((row) => row.dataset.queueId),
    ['h1']
  );
  assert.equal(tray.querySelector('button'), null, 'nothing to send, edit or cancel from here');
  // No prompt card under it: nothing covers its foot.
  const box = document.defaultView.getComputedStyle(tray);
  assert.equal(box.marginBottom, '0px');
  assert.equal(box.paddingBottom, 'var(--composer-queue-end)');
});
