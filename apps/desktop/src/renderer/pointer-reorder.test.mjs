import assert from 'node:assert/strict';
import test from 'node:test';

import React, { act } from 'react';
import { OpenSelect } from './OpenSelect.tsx';
import { usePointerReorder } from './pointer-reorder.ts';
import { manualFrames } from './test-support/manual-frames.mjs';
import { installTestDom } from './test-support/test-dom.mjs';

const ROW = 20;

/** Any list of ids: rows are plain divs (not <li>), each with a grip that is its handle. */
function renderList(t, ids, options = {}) {
  const frames = manualFrames();
  const { root, document, window } = installTestDom(t, { rootId: 'root', globals: frames.globals });
  const moves = [];
  function List() {
    const { listRef, beginDrag, keyDown, rowMarks, refusedId } = usePointerReorder({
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
          { key: id, id, className: 'row', ...rowMarks(index) },
          React.createElement('span', {
            className: 'grip',
            tabIndex: 0,
            'data-drag-handle': '',
            'data-drag-invalid': refusedId === id ? '' : undefined,
            onPointerDown: (event) => beginDrag(event, id),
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
  // Where the list starts, and how often each row was measured.
  const place = { top: 0, measured: {} };
  const layout = () => {
    const list = document.getElementById('root').firstElementChild;
    list.getBoundingClientRect = () => rect(place.top, ROW * ids.length);
    ids.forEach((id, index) => {
      document.getElementById(id).getBoundingClientRect = () => {
        place.measured[id] = (place.measured[id] ?? 0) + 1;
        return rect(place.top + ROW * index, ROW);
      };
    });
  };
  const pointer = (type, clientY, pointerType = 'mouse', { pointerId = 1, isPrimary = true, clientX = 50 } = {}) => {
    const event = new window.MouseEvent(type, {
      bubbles: true,
      cancelable: true,
      clientX,
      clientY,
      button: 0,
      buttons: type === 'pointerup' ? 0 : 1,
    });
    for (const [key, value] of Object.entries({ pointerId, pointerType, isPrimary }))
      Object.defineProperty(event, key, { value });
    return event;
  };
  const grip = (id) => document.querySelector(`#${id} .grip`);
  const dispatch = (element, event) => act(async () => element.dispatchEvent(event));
  const nextFrame = () => act(async () => void frames.run());
  /** An event and the frame after it. */
  const fire = async (element, event) => {
    await dispatch(element, event);
    await nextFrame();
  };
  return {
    place,
    dispatch,
    nextFrame,
    /** Every mark on the page: the row held, the row the line stands at, what the pointer carries. */
    marks: () => ({
      dimmed: [...document.querySelectorAll('[data-reordering]')].map((row) => row.id),
      line: [...document.querySelectorAll('[data-drop-position]')].map(
        (row) => `${row.dataset.dropPosition} ${row.id}`
      ),
      card: [...document.querySelectorAll('.drag-lift .row')].map((card) => card.className),
    }),
    moves,
    captures,
    grip,
    fire,
    pointer,
    document,
    window,
    unmount: () => act(async () => root.render(null)),
    render: async () => {
      await act(async () => root.render(React.createElement(List)));
      layout();
    },
  };
}

const NO_MARKS = { dimmed: [], line: [], card: [] };
const CARD = ['row drag-lift-item'];

test('any id list reorders: the held row follows the pointer from where it was grabbed and one line marks the landing', async (t) => {
  const list = renderList(t, ['alpha', 'beta', 'gamma']);
  await list.render();
  const grip = list.grip('alpha');
  await list.fire(grip, list.pointer('pointerdown', 10));
  assert.deepEqual(list.marks(), NO_MARKS, 'a press alone marks nothing');
  await list.fire(grip, list.pointer('pointermove', 50));
  assert.equal(list.captures.taken, 1, 'the handle captures the pointer once the drag begins');
  assert.equal(grip.dataset.dragging, 'true', 'the handle is marked dragging for the grabbing cursor');
  assert.deepEqual(list.marks(), { dimmed: ['alpha'], line: ['after gamma'], card: CARD });
  const at = () => list.document.querySelector('.drag-lift-card').style.transform;
  assert.equal(at(), 'translate(0px, 40px)');
  await list.fire(grip, list.pointer('pointermove', 30));
  assert.deepEqual(list.marks().line, ['after beta'], 'the line moves with the pointer');
  assert.equal(at(), 'translate(0px, 20px)');
  await list.fire(grip, list.pointer('pointermove', 50));
  await list.fire(grip, list.pointer('pointerup', 50));
  assert.deepEqual(list.moves, [[0, 2]]);
  assert.equal(grip.dataset.dragging, undefined, 'the mark leaves with the drag');
  assert.deepEqual(list.marks(), NO_MARKS);
});

test('at its own place, off the list and where the list says no there is no line, and a release moves nothing', async (t) => {
  const list = renderList(t, ['a', 'b', 'c'], { accepts: (_from, to) => to !== 0 });
  await list.render();
  const grip = list.grip('b');
  const refused = () => grip.hasAttribute('data-drag-invalid');
  for (const [where, y, at, invalid] of [
    ['its own place', 32, {}, false],
    ['beside the list', 50, { clientX: 101 }, true],
    ['under the list', 61, {}, true],
    ['a refused place', 10, {}, true],
  ]) {
    await list.fire(grip, list.pointer('pointerdown', 30));
    await list.fire(grip, list.pointer('pointermove', 50));
    assert.deepEqual(list.marks().line, ['after c']);
    assert.equal(refused(), false);
    await list.fire(grip, list.pointer('pointermove', y, 'mouse', at));
    assert.deepEqual(list.marks(), { dimmed: ['b'], line: [], card: CARD }, where);
    assert.equal(refused(), invalid, where);
    await list.fire(grip, list.pointer('pointerup', y, 'mouse', at));
    assert.deepEqual(list.moves, [], where);
    assert.deepEqual(list.marks(), NO_MARKS, where);
  }
});

test('a list that goes away mid-drag takes its card along', async (t) => {
  const list = renderList(t, ['a', 'b']);
  await list.render();
  await list.fire(list.grip('a'), list.pointer('pointerdown', 10));
  await list.fire(list.grip('a'), list.pointer('pointermove', 30));
  assert.deepEqual(list.marks().card, CARD);
  await list.unmount();
  assert.deepEqual(list.marks(), NO_MARKS);
});

// Every move measured every row: a long list spent its frame on layout.
test('a drag measures the rows once, again only when the list has moved, and paints once per frame', async (t) => {
  const list = renderList(t, ['a', 'b', 'c', 'd', 'e']);
  await list.render();
  const grip = list.grip('a');
  await list.fire(grip, list.pointer('pointerdown', 10));
  await list.fire(grip, list.pointer('pointermove', 30));
  // The line never stands at e, so nothing else has to measure it.
  assert.equal(list.place.measured.e, 1);
  const card = list.document.querySelector('.drag-lift-card');
  for (const y of [35, 50, 55, 70, 30]) await list.dispatch(grip, list.pointer('pointermove', y));
  assert.equal(card.style.transform, 'translate(0px, 20px)', 'nothing moves before the frame');
  await list.dispatch(grip, list.pointer('pointermove', 70));
  await list.nextFrame();
  assert.equal(card.style.transform, 'translate(0px, 60px)');
  assert.deepEqual(list.marks().line, ['after d']);
  assert.equal(list.place.measured.e, 1);

  // Scrolled by a row: the same point is over another one.
  list.place.top = -ROW;
  await list.fire(grip, list.pointer('pointermove', 30));
  assert.deepEqual(list.marks().line, ['after c']);
  assert.equal(list.place.measured.e, 2);
  // The release counts where it happens, not where the last frame left the line.
  await list.dispatch(grip, list.pointer('pointermove', 5));
  await list.dispatch(grip, list.pointer('pointerup', 5));
  assert.deepEqual(list.moves, [[0, 1]]);
  assert.equal(list.place.measured.e, 2);
});

// The name line is 20px high: a quick pull was off it by its first event, which went to another element, and the page
// selected text instead.
test('a press is followed off its handle: it lifts, drops, or ends there without a trace', async (t) => {
  const list = renderList(t, ['a', 'b', 'c']);
  await list.render();
  const { body } = list.document;
  await list.fire(list.grip('a'), list.pointer('pointerdown', 10));
  assert.equal(list.captures.taken, 0, 'the press alone takes no click from what is on the handle');
  await list.fire(body, list.pointer('pointermove', 50));
  assert.equal(list.captures.taken, 1);
  assert.deepEqual(list.marks(), { dimmed: ['a'], line: ['after c'], card: CARD });
  await list.fire(body, list.pointer('pointerup', 50));
  assert.deepEqual(list.moves, [[0, 2]]);
  assert.deepEqual(list.marks(), NO_MARKS);

  for (const end of ['pointerup', 'pointercancel']) {
    await list.fire(list.grip('a'), list.pointer('pointerdown', 10));
    await list.fire(body, list.pointer(end, 12));
    await list.fire(body, list.pointer('pointermove', 50));
    assert.deepEqual(list.marks(), NO_MARKS, `${end} before the lift`);
  }
  await list.fire(list.grip('a'), list.pointer('pointerdown', 10));
  await list.fire(list.window, new list.window.Event('blur'));
  await list.fire(body, list.pointer('pointermove', 50));
  assert.deepEqual(list.marks(), NO_MARKS, 'Alt+Tab before the lift');
  await list.fire(list.grip('a'), list.pointer('pointerdown', 10));
  await list.unmount();
  let heard = false;
  const later = new list.window.MouseEvent('pointermove', { bubbles: true, buttons: 1 });
  Object.defineProperty(later, 'pointerId', { get: () => (heard = true) });
  await list.fire(body, later);
  assert.equal(heard, false, 'nothing is followed once the list is gone');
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

test("a second finger starts no drag, and neither moves, drops nor cancels the first one's", async (t) => {
  const list = renderList(t, ['a', 'b', 'c'], { touch: true });
  await list.render();
  const grip = list.grip('a');
  const first = (type, y) => list.fire(grip, list.pointer(type, y, 'touch'));
  const second = (type, y) => list.fire(grip, list.pointer(type, y, 'touch', { pointerId: 2, isPrimary: false }));
  await second('pointerdown', 10);
  await second('pointermove', 50);
  await second('pointerup', 50);
  assert.deepEqual(list.moves, []);

  await first('pointerdown', 10);
  await first('pointermove', 30);
  await second('pointerdown', 10);
  for (const type of ['pointermove', 'pointerup', 'pointercancel', 'lostpointercapture']) {
    await second(type, 50);
    assert.equal(grip.dataset.dragging, 'true', type);
    assert.deepEqual(list.marks().line, ['after b'], type);
  }
  await first('pointerup', 30);
  assert.deepEqual(list.moves, [[0, 1]]);
});

test('a pointer the handle cannot capture ends its gesture, and the next press drags', async (t) => {
  const list = renderList(t, ['a', 'b', 'c']);
  await list.render();
  const grip = list.grip('a');
  const drag = async () => {
    await list.fire(grip, list.pointer('pointerdown', 10));
    await list.fire(grip, list.pointer('pointermove', 30));
    await list.fire(grip, list.pointer('pointermove', 50));
    const lifted = grip.dataset.dragging === 'true';
    await list.fire(grip, list.pointer('pointerup', 50));
    return lifted;
  };
  const { prototype } = list.window.HTMLElement;
  const capture = prototype.setPointerCapture;
  prototype.setPointerCapture = () => {
    throw new list.window.DOMException('No active pointer with the given id is found.', 'NotFoundError');
  };
  assert.equal(await drag(), false);
  assert.deepEqual(list.moves, [], 'a drag that never lifted drops nothing');

  prototype.setPointerCapture = capture;
  assert.equal(await drag(), true);
  assert.deepEqual(list.moves, [[0, 2]]);
});

test('Escape cancels a drag and Alt+Arrow moves a row one place', async (t) => {
  const list = renderList(t, ['a', 'b', 'c']);
  await list.render();
  const grip = list.grip('c');
  await list.fire(grip, list.pointer('pointerdown', 50));
  await list.fire(grip, list.pointer('pointermove', 10));
  assert.deepEqual(list.marks().line, ['before a']);
  await list.fire(list.document.body, new list.window.KeyboardEvent('keydown', { key: 'Escape', bubbles: true }));
  assert.equal(grip.dataset.dragging, undefined);
  assert.deepEqual(list.marks(), NO_MARKS);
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
  assert.deepEqual(list.marks(), NO_MARKS);
  await list.fire(list.document.body, new list.window.KeyboardEvent('keydown', { key: 'Escape', bubbles: true }));

  await start();
  await list.fire(grip, list.pointer('lostpointercapture', 10));
  assert.equal(grip.dataset.dragging, undefined, 'a capture the system takes away ends the drag');
  assert.deepEqual(list.marks(), NO_MARKS);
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
