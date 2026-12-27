import assert from 'node:assert/strict';
import test from 'node:test';
import React, { act } from 'react';
import { installTestDom } from './test-support/test-dom.mjs';

const { restore } = installTestDom(null, {
  html: '<!doctype html><html><body><main></main></body></html>',
  expose: ['HTMLElement', 'Element', 'Node', 'Event', 'MouseEvent', 'PointerEvent', 'FocusEvent', 'KeyboardEvent'],
  actEnvironment: false,
});
test.after(restore);
const { createRoot } = await import('react-dom/client');
const { SessionSidebarRow } = await import('./session-sidebar-rows.tsx');
const { requestSessionRead } = await import('./session-read-request.ts');
const { defaultSessionLaneStore } = await import('./session-lane-store.ts');

globalThis.IS_REACT_ACT_ENVIRONMENT = true;

const session = { id: 'pd-1', title: 'Pointer session', updatedAt: 1, createdAt: 1 };

function rowProps(over) {
  const noop = () => {};
  return {
    session,
    active: false,
    attention: '',
    rowKey: 'recent:pd-1',
    editingRowKey: '',
    sessionTitleDraft: '',
    sessionTitleInvalid: false,
    confirmingSessionId: '',
    deletingSessionId: '',
    onTitleDraftChange: noop,
    onStartRename: noop,
    onCancelRename: noop,
    onCommitRename: noop,
    onPrefetchSession: noop,
    onResumeSession: noop,
    onCloseEditor: noop,
    onSetConfirming: noop,
    onSetDeleting: noop,
    onRequestDelete: noop,
    onArchiveSession: async () => {},
    onFavoriteSession: async () => {},
    onDeleteSession: async () => {},
    ...over,
  };
}

test('pressing a session row requests its lane read at once, with no timer, and the open joins it', async (t) => {
  let reads = 0;
  let finish;
  window.mixdogDesktop = {
    prefetchSession: () => {
      reads += 1;
      return new Promise((resolve) => {
        finish = () => {
          defaultSessionLaneStore.apply({
            sessionId: 'pd-1',
            snapshot: { sessionId: 'pd-1', items: [{ id: 'x', role: 'user' }] },
          });
          resolve(true);
        };
      });
    },
  };
  t.after(() => {
    delete window.mixdogDesktop;
  });
  const root = createRoot(document.querySelector('main'));
  t.after(async () => act(async () => root.unmount()));
  await act(async () =>
    root.render(React.createElement(SessionSidebarRow, rowProps({ onPrefetchSession: (id) => requestSessionRead(id) })))
  );
  const row = document.querySelector('.session-row');
  assert.equal(defaultSessionLaneStore.get('pd-1'), null);
  await act(async () => {
    row.dispatchEvent(new window.MouseEvent('pointerdown', { bubbles: true, button: 0 }));
  });
  assert.equal(reads, 1, 'the press itself started the read (no hover delay)');
  // The click's open joins the in-flight read instead of fetching again.
  const joined = requestSessionRead('pd-1');
  assert.equal(reads, 1);
  await act(async () => finish());
  assert.equal(await joined, true);
  assert.ok(defaultSessionLaneStore.get('pd-1'), 'the lane is held by the time the click commits');
  await requestSessionRead('pd-1');
  assert.equal(reads, 1, 'a held lane is never read again');
});
