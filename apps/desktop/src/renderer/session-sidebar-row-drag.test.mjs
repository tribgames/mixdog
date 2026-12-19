import assert from 'node:assert/strict';
import test from 'node:test';
import React, { act } from 'react';

import { createRowReorderCache, renderSessionRow } from './session-sidebar-render.tsx';
import { SessionSidebarRow } from './session-sidebar-rows.tsx';
import { installTestDom } from './test-support/test-dom.mjs';

function rowContext(calls) {
  return {
    editor: {},
    selection: { kind: 'none' },
    attentionOf: () => '',
    rowReorders: createRowReorderCache(),
    sessionReorder: { getReorderProps: () => ({ onDragStart() {}, onDragEnd() {}, onDragOver() {}, onDrop() {} }) },
    setDraggedSession: (id, from) => calls.push(['dragged', id, from]),
    setSessionDropKey: (key) => calls.push(['drop', key]),
  };
}

test('a session in a list with no order of its own still tells the folders it is being dragged', () => {
  const calls = [];
  const row = renderSessionRow({ id: 's1', archived: false }, undefined, rowContext(calls));
  row.props.reorder.onDragStart({});
  row.props.reorder.onDragEnd();
  assert.deepEqual(calls, [
    ['dragged', 's1', undefined],
    ['dragged', '', undefined],
    ['drop', ''],
  ]);
  // No drop line and no drop target: the list keeps no order to change.
  assert.deepEqual(Object.keys(row.props.reorder).sort(), ['onDragEnd', 'onDragStart']);
});

test('an archived session and a fork under its original announce no drag', () => {
  const calls = [];
  const ctx = rowContext(calls);
  assert.equal(renderSessionRow({ id: 's2', archived: true }, undefined, ctx).props.reorder, undefined);
  const fork = { kind: 'child', rootId: 's1', n: 1, last: true };
  assert.equal(renderSessionRow({ id: 's3', archived: false }, undefined, ctx, fork).props.reorder, undefined);
});

test('a session in an ordered list names the list its drag started in', () => {
  const calls = [];
  const row = renderSessionRow({ id: 's4', archived: false }, 'recent', rowContext(calls));
  row.props.reorder.onDragStart({});
  assert.deepEqual(calls, [['dragged', 's4', 'recent']]);
});

test('a row with no list order is still a grip and dims in place while it is dragged', async (t) => {
  const { root, document, window } = installTestDom(t, { rootId: 'root', expose: ['HTMLElement', 'CustomEvent'] });
  const noop = () => {};
  const done = async () => {};
  const session = {
    id: 's1',
    title: 'One',
    preview: '',
    updatedAt: 1,
    activityAt: 1,
    messageCount: 1,
    cwd: '/tasks',
    classification: 'task',
    projectPath: null,
  };
  const props = (confirmingSessionId = '') => ({
    session,
    active: false,
    attention: '',
    rowKey: 's1',
    editingRowKey: '',
    sessionTitleDraft: '',
    sessionTitleInvalid: false,
    confirmingSessionId,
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
    onArchiveSession: done,
    onFavoriteSession: done,
    onDeleteSession: done,
  });
  await act(async () => root.render(React.createElement(SessionSidebarRow, props())));
  const row = document.querySelector('[data-session-id="s1"]');
  assert.equal(row.dataset.dragHandle, '', 'the row is its own grip');
  assert.equal(row.dataset.reordering, undefined);
  const fire = (type) => {
    const event = new window.Event(type, { bubbles: true, cancelable: true });
    const dataTransfer = { setData() {}, getData: () => '', setDragImage() {}, effectAllowed: '', dropEffect: '' };
    Object.assign(event, { dataTransfer, clientX: 5, clientY: 5 });
    row.dispatchEvent(event);
  };
  await act(async () => fire('dragstart'));
  assert.equal(row.dataset.reordering, 'true', 'dimmed while it travels');
  await act(async () => fire('dragend'));
  assert.equal(row.dataset.reordering, undefined);
  // A row confirming its delete takes no drag, so it shows no grip.
  await act(async () => root.render(React.createElement(SessionSidebarRow, props('s1'))));
  assert.equal(row.hasAttribute('data-drag-handle'), false);
});
