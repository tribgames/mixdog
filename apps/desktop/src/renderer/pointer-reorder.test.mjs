import assert from 'node:assert/strict';
import test from 'node:test';

import React, { act } from 'react';
import { OpenSelect } from './OpenSelect.tsx';
import { usePointerReorder } from './pointer-reorder.ts';
import { installTestDom } from './test-support/test-dom.mjs';

const ROW = 20;

/** Any list of ids: rows are plain divs (not <li>), each with a grip that is its handle. */
function renderList(t, ids, options = {}) {
  const { root, document, window } = installTestDom(t, { rootId: 'root' });
  const moves = [];
  function List() {
    const { listRef, beginDrag, moveDrag, endDrag, clearGesture, keyDown, rowStyle } = usePointerReorder({
      ids,
      onReorder: (from, to) => moves.push([from, to]),
      rowSelector: '.row',
      ...options,
    });
    return React.createElement(
      'div',
      { ref: listRef },
      ids.map((id, index) =>
        React.createElement(
          'div',
          { key: id, id, className: 'row', style: rowStyle(index) },
          React.createElement('span', {
            className: 'grip',
            tabIndex: 0,
            'data-drag-handle': '',
            onPointerDown: (event) => beginDrag(event, id),
            onPointerMove: moveDrag,
            onPointerUp: endDrag,
            onPointerCancel: clearGesture,
            onKeyDown: (event) => keyDown(event, id),
          })
        )
      )
    );
  }
  const rect = (top, height) => ({ top, height, bottom: top + height, left: 0, right: 100, width: 100, x: 0, y: top });
  const captures = { taken: 0, released: 0 };
  window.HTMLElement.prototype.setPointerCapture = () => {
    captures.taken += 1;
  };
  window.HTMLElement.prototype.releasePointerCapture = () => {
    captures.released += 1;
  };
  const layout = () => {
    const list = document.getElementById('root').firstElementChild;
    list.getBoundingClientRect = () => rect(0, ROW * ids.length);
    ids.forEach((id, index) => {
      document.getElementById(id).getBoundingClientRect = () => rect(ROW * index, ROW);
    });
  };
  const pointer = (type, clientY, pointerType = 'mouse') => {
    const event = new window.MouseEvent(type, {
      bubbles: true,
      cancelable: true,
      clientY,
      button: 0,
      buttons: type === 'pointerup' ? 0 : 1,
    });
    Object.defineProperty(event, 'pointerId', { value: 1 });
    Object.defineProperty(event, 'pointerType', { value: pointerType });
    return event;
  };
  const grip = (id) => document.querySelector(`#${id} .grip`);
  const fire = (element, event) => act(async () => element.dispatchEvent(event));
  return {
    moves,
    captures,
    grip,
    fire,
    pointer,
    document,
    window,
    render: async () => {
      await act(async () => root.render(React.createElement(List)));
      layout();
    },
  };
}

test('any id list reorders by lifting a row past its neighbours, its handle grabbing while it drags', async (t) => {
  const list = renderList(t, ['alpha', 'beta', 'gamma']);
  await list.render();
  const grip = list.grip('alpha');
  await list.fire(grip, list.pointer('pointerdown', 10));
  await list.fire(grip, list.pointer('pointermove', 50));
  assert.equal(list.captures.taken, 1, 'the handle captures the pointer once the drag begins');
  assert.equal(grip.dataset.dragging, 'true', 'the handle is marked dragging for the grabbing cursor');
  assert.match(list.document.getElementById('alpha').style.transform, /translateY\(40px\)/);
  assert.match(list.document.getElementById('gamma').style.transform, /translateY\(-20px\)/);
  await list.fire(grip, list.pointer('pointerup', 50));
  assert.deepEqual(list.moves, [[0, 2]]);
  assert.equal(grip.dataset.dragging, undefined, 'the mark leaves with the drag');
  assert.equal(list.document.getElementById('alpha').style.transform, '');
});

test('touch drags only when the list takes them', async (t) => {
  const mouseOnly = renderList(t, ['a', 'b']);
  await mouseOnly.render();
  await mouseOnly.fire(mouseOnly.grip('a'), mouseOnly.pointer('pointerdown', 10, 'touch'));
  await mouseOnly.fire(mouseOnly.grip('a'), mouseOnly.pointer('pointermove', 30, 'touch'));
  await mouseOnly.fire(mouseOnly.grip('a'), mouseOnly.pointer('pointerup', 30, 'touch'));
  assert.deepEqual(mouseOnly.moves, []);
});

test('a list that takes touch reorders from a finger', async (t) => {
  const list = renderList(t, ['a', 'b'], { touch: true });
  await list.render();
  await list.fire(list.grip('a'), list.pointer('pointerdown', 10, 'touch'));
  await list.fire(list.grip('a'), list.pointer('pointermove', 30, 'touch'));
  await list.fire(list.grip('a'), list.pointer('pointerup', 30, 'touch'));
  assert.deepEqual(list.moves, [[0, 1]]);
});

test('Escape cancels a drag and Alt+Arrow moves a row one place', async (t) => {
  const list = renderList(t, ['a', 'b', 'c']);
  await list.render();
  const grip = list.grip('c');
  await list.fire(grip, list.pointer('pointerdown', 50));
  await list.fire(grip, list.pointer('pointermove', 10));
  await list.fire(list.document.body, new list.window.KeyboardEvent('keydown', { key: 'Escape', bubbles: true }));
  assert.equal(grip.dataset.dragging, undefined);
  await list.fire(grip, list.pointer('pointerup', 10));
  assert.deepEqual(list.moves, [], 'a cancelled drag commits nothing');

  const arrow = (id, key) =>
    list.fire(list.grip(id), new list.window.KeyboardEvent('keydown', { key, altKey: true, bubbles: true }));
  await arrow('b', 'ArrowUp');
  await arrow('c', 'ArrowDown');
  assert.deepEqual(list.moves, [[1, 0]], 'the last row has no place below it');
});

test('Escape gives the pointer back, and a blurred window or a lost capture ends the drag', async (t) => {
  const list = renderList(t, ['a', 'b', 'c']);
  await list.render();
  const grip = list.grip('c');
  const lifted = () => list.document.getElementById('c').style.transform;
  const start = async () => {
    await list.fire(grip, list.pointer('pointerdown', 50));
    await list.fire(grip, list.pointer('pointermove', 10));
    assert.equal(grip.dataset.dragging, 'true');
  };

  await start();
  await list.fire(list.document.body, new list.window.KeyboardEvent('keydown', { key: 'Escape', bubbles: true }));
  assert.equal(list.captures.released, 1, 'Escape releases the capture at once');

  await start();
  await list.fire(list.window, new list.window.Event('blur'));
  assert.equal(grip.dataset.dragging, undefined, 'Alt+Tab mid-drag drops the drag');
  assert.equal(lifted(), '');
  assert.equal(list.document.getElementById('a').style.transform, '', 'the neighbours settle back');
  await list.fire(list.document.body, new list.window.KeyboardEvent('keydown', { key: 'Escape', bubbles: true }));

  await start();
  await list.fire(grip, new list.window.Event('lostpointercapture'));
  assert.equal(grip.dataset.dragging, undefined, 'a capture the system takes away ends the drag');
  assert.equal(lifted(), '');
  await list.fire(grip, list.pointer('pointerup', 10));
  assert.deepEqual(list.moves, [], 'no cancelled drag commits');
});

test('Alt+Arrow inside a text field stays with the field', async (t) => {
  const { root, window } = installTestDom(t, { rootId: 'root' });
  const moves = [];
  function Row() {
    const { keyDown } = usePointerReorder({ ids: ['a', 'b'], onReorder: (from, to) => moves.push([from, to]) });
    return React.createElement('div', { onKeyDown: (event) => keyDown(event, 'b') }, React.createElement('input'));
  }
  await act(async () => root.render(React.createElement(Row)));
  await act(async () =>
    window.document
      .querySelector('input')
      .dispatchEvent(new window.KeyboardEvent('keydown', { key: 'ArrowUp', altKey: true, bubbles: true }))
  );
  assert.deepEqual(moves, []);
});

// An account row's cap dropdown opened on Alt+Down and the same key moved the account.
test('Alt+Arrow on a dropdown in a row opens the dropdown and moves nothing', async (t) => {
  const { root, window } = installTestDom(t, { rootId: 'root' });
  const moves = [];
  function Row() {
    const { keyDown } = usePointerReorder({ ids: ['a', 'b'], onReorder: (from, to) => moves.push([from, to]) });
    return React.createElement(
      'div',
      { onKeyDown: (event) => keyDown(event, 'a') },
      React.createElement(OpenSelect, {
        ariaLabel: 'Cap',
        value: '50',
        options: [
          { value: '50', label: '50%' },
          { value: '100', label: 'None' },
        ],
        onChange: () => {},
      })
    );
  }
  await act(async () => root.render(React.createElement(Row)));
  const trigger = window.document.querySelector('[role="combobox"]');
  trigger.focus();
  await act(async () =>
    trigger.dispatchEvent(
      new window.KeyboardEvent('keydown', { key: 'ArrowDown', altKey: true, bubbles: true, cancelable: true })
    )
  );
  assert.equal(trigger.getAttribute('aria-expanded'), 'true', 'the dropdown opens');
  assert.deepEqual(moves, []);
});

// A disabled list refused the pointer but still moved on Alt+Arrow; each caller patched its own check in.
test('a disabled list moves nothing from the keyboard and leaves the key alone', async (t) => {
  const list = renderList(t, ['a', 'b'], { disabled: true });
  await list.render();
  const key = new list.window.KeyboardEvent('keydown', {
    key: 'ArrowUp',
    altKey: true,
    bubbles: true,
    cancelable: true,
  });
  await list.fire(list.grip('b'), key);
  assert.deepEqual(list.moves, []);
  assert.equal(key.defaultPrevented, false);
});
