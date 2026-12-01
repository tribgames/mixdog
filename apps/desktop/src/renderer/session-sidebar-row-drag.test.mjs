import assert from 'node:assert/strict';
import test from 'node:test';

import { createRowReorderCache, renderSessionRow } from './session-sidebar-render.tsx';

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
