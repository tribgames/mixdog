import assert from 'node:assert/strict';
import test from 'node:test';

import React, { act } from 'react';
import { installTestDom } from './test-support/test-dom.mjs';
import { dragEdgeScrollDelta, mergeNewAtDefault, usePersistedListOrder } from './use-persisted-list-order.ts';

// A session row dragged while its list re-rendered it away stayed dimmed for good: its drag never ended for the list.
test('a row removed from the list mid-drag is no longer the dragged row once its drag ends', async (t) => {
  const { root, document } = installTestDom(t, { rootId: 'root' });
  function List({ ids }) {
    const order = usePersistedListOrder('test:list-order', ids, { onCommit: () => {} });
    return React.createElement(
      'ul',
      null,
      ids.map((id) => {
        const { draggable, onDragStart, onDragEnd, 'data-reordering': reordering } = order.getReorderProps(id);
        return React.createElement('li', {
          key: id,
          id,
          draggable,
          onDragStart,
          onDragEnd,
          'data-reordering': reordering,
        });
      })
    );
  }
  const render = (ids) => act(async () => root.render(React.createElement(List, { ids })));
  await render(['a', 'b']);
  const dragged = document.getElementById('a');
  const start = new window.Event('dragstart', { bubbles: true });
  Object.defineProperty(start, 'dataTransfer', { value: { setData() {}, setDragImage() {}, effectAllowed: '' } });
  await act(async () => dragged.dispatchEvent(start));
  assert.equal(dragged.getAttribute('data-reordering'), 'true');

  await render(['b']);
  await act(async () => dragged.dispatchEvent(new window.Event('dragend', { bubbles: true })));
  await render(['a', 'b']);
  assert.equal(document.getElementById('a').getAttribute('data-reordering'), null);
});

test('a saved order missing a newer id keeps that id at its default place', () => {
  const ids = ['agents', 'favorites', 'projects', 'recent', 'archived'];
  // Bots joined the section order after users had saved one: they stay on top.
  assert.deepEqual(mergeNewAtDefault(['recent', 'projects'], ids), [
    'agents',
    'favorites',
    'recent',
    'archived',
    'projects',
  ]);
  // The status groups joined later still: they follow Favorites wherever the user put it.
  const withStatus = ['agents', 'favorites', 'needs', 'working', 'recent', 'projects', 'archived'];
  assert.deepEqual(mergeNewAtDefault(['recent', 'favorites', 'agents', 'projects', 'archived'], withStatus), [
    'recent',
    'favorites',
    'needs',
    'working',
    'agents',
    'projects',
    'archived',
  ]);
  // A saved order that already places them keeps them there; the rest follow their default neighbours.
  assert.deepEqual(mergeNewAtDefault(['projects', 'agents'], ids), [
    'projects',
    'recent',
    'archived',
    'agents',
    'favorites',
  ]);
});

test('drag edge scrolling accelerates toward and beyond the top edge', () => {
  assert.equal(dragEdgeScrollDelta(148, 100, 500), 0);
  assert.equal(dragEdgeScrollDelta(124, 100, 500), -9);
  assert.equal(dragEdgeScrollDelta(100, 100, 500), -18);
  assert.equal(dragEdgeScrollDelta(80, 100, 500), -18);
});

test('drag edge scrolling accelerates toward and beyond the bottom edge', () => {
  assert.equal(dragEdgeScrollDelta(452, 100, 500), 0);
  assert.equal(dragEdgeScrollDelta(476, 100, 500), 9);
  assert.equal(dragEdgeScrollDelta(500, 100, 500), 18);
  assert.equal(dragEdgeScrollDelta(520, 100, 500), 18);
});

function mountKeyed(t, ids, options) {
  const { root, document, window } = installTestDom(t, { rootId: 'root' });
  window.localStorage.clear();
  function List() {
    const order = usePersistedListOrder('test:keyed-order', ids, options);
    return React.createElement(
      'ul',
      null,
      order.orderedIds.map((id) =>
        React.createElement(
          'li',
          { key: id, id, ...order.getReorderProps(id) },
          React.createElement('button', { type: 'button' }, id),
          React.createElement('input', { 'aria-label': id })
        )
      )
    );
  }
  const shown = () => [...document.querySelectorAll('li')].map((row) => row.id);
  const key = async (target, init) => {
    const event = new window.KeyboardEvent('keydown', { bubbles: true, cancelable: true, ...init });
    await act(async () => target.dispatchEvent(event));
    return event;
  };
  return { render: () => act(async () => root.render(React.createElement(List))), document, window, shown, key };
}

// HTML5-dragged lists (Projects, Workflows, the sidebar) had no keyboard path of their own.
test('Alt+Arrow from a row moves it one place into the saved order, not from its text field', async (t) => {
  const list = mountKeyed(t, ['a', 'b', 'c']);
  await list.render();
  const button = (id) => list.document.querySelector(`#${id} button`);
  assert.equal(list.document.getElementById('a').getAttribute('aria-keyshortcuts'), 'Alt+ArrowUp Alt+ArrowDown');
  // The dragged item itself is the drag handle; it keeps its own cursor at rest.
  assert.equal(list.document.getElementById('a').getAttribute('data-drag-handle'), '');
  const down = await list.key(button('a'), { key: 'ArrowDown', altKey: true });
  assert.equal(down.defaultPrevented, true);
  assert.deepEqual(list.shown(), ['b', 'a', 'c']);
  assert.deepEqual(JSON.parse(list.window.localStorage.getItem('test:keyed-order')), ['b', 'a', 'c']);
  await list.key(button('b'), { key: 'ArrowUp', altKey: true });
  await list.key(button('c'), { key: 'ArrowDown' });
  assert.deepEqual(list.shown(), ['b', 'a', 'c'], 'no place above the first row; a plain arrow is not a move');
  const typed = await list.key(list.document.querySelector('#c input'), { key: 'ArrowUp', altKey: true });
  assert.equal(typed.defaultPrevented, false, 'a text field keeps Alt+Arrow');
  assert.deepEqual(list.shown(), ['b', 'a', 'c']);
});

test('a keyboard move steps over ids the list refuses and reports through onCommit', async (t) => {
  const commits = [];
  const list = mountKeyed(t, ['a', 'hidden', 'c'], {
    accepts: (_source, target) => target !== 'hidden',
    onCommit: (next, source) => commits.push([next, source]),
  });
  await list.render();
  await list.key(list.document.querySelector('#a button'), { key: 'ArrowDown', altKey: true });
  assert.deepEqual(commits, [[['hidden', 'c', 'a'], 'a']]);
  await list.key(list.document.querySelector('#c button'), { key: 'ArrowDown', altKey: true });
  assert.equal(commits.length, 1, 'nothing below the last row');
});

// The line stayed on the last row the pointer had passed, so a drag into a folder showed two landings.
test('one line at a time: it goes where the pointer leaves, where the drop is refused and where it would change nothing', async (t) => {
  const commits = [];
  const list = mountKeyed(t, ['a', 'b', 'c', 'hidden', 'd'], {
    accepts: (_source, target) => target !== 'hidden',
    onCommit: (next, source) => commits.push([next, source]),
  });
  await list.render();
  const row = (id) => list.document.getElementById(id);
  for (const id of list.shown())
    row(id).getBoundingClientRect = () => ({ top: 0, height: 20, bottom: 20, left: 0, right: 100, width: 100 });
  const fire = async (target, type, { clientY = 0, relatedTarget = null } = {}) => {
    const event = new list.window.Event(type, { bubbles: true, cancelable: true });
    const dataTransfer = {
      setData() {},
      getData: () => '',
      setDragImage() {},
      effectAllowed: '',
      dropEffect: '',
    };
    Object.assign(event, { dataTransfer, clientY, relatedTarget });
    await act(async () => target.dispatchEvent(event));
    return event;
  };
  const lines = () =>
    [...list.document.querySelectorAll('[data-drop-position]')].map(
      (node) => `${node.dataset.dropPosition} ${node.id}`
    );
  const UPPER = { clientY: 2 };
  const LOWER = { clientY: 18 };

  await fire(row('c'), 'dragstart');
  assert.equal(list.document.querySelector('.drag-lift-item').textContent, 'c', 'the row itself is held');
  const over = () => fire(row('a'), 'dragover', UPPER);
  assert.equal((await over()).defaultPrevented, true);
  assert.deepEqual(lines(), ['before a']);

  await fire(row('a'), 'dragleave', { relatedTarget: row('a').firstElementChild });
  assert.deepEqual(lines(), ['before a'], 'still inside the row');
  await fire(row('a'), 'dragleave', { relatedTarget: list.document.body });
  assert.deepEqual(lines(), [], 'left');
  await over();
  await fire(list.document.body, 'dragover');
  assert.deepEqual(lines(), [], 'left without a dragleave');

  // Beside itself, d being its neighbour past the hidden one, nothing would change.
  for (const [id, where] of [
    ['hidden', UPPER],
    ['c', LOWER],
    ['b', LOWER],
    ['d', UPPER],
  ]) {
    await over();
    const refused = await fire(row(id), 'dragover', where);
    assert.equal(refused.defaultPrevented, false, `${id}: the no-drop cursor`);
    assert.deepEqual(lines(), [], id);
  }
  await fire(row('d'), 'dragover', LOWER);
  assert.deepEqual(lines(), ['after d']);
  await fire(row('d'), 'drop', LOWER);
  assert.deepEqual(commits, [[['a', 'b', 'hidden', 'd', 'c'], 'c']]);
  assert.deepEqual(lines(), []);
});
