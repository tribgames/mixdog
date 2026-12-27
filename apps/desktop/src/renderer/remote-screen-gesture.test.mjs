import assert from 'node:assert/strict';
import test from 'node:test';

import { createScreenGestureAdapter } from './remote-screen-gesture.ts';

const SIZE = { width: 1920, height: 1080 };
// The adapter is specified against the abstract actions the touch layer
// reports (remote-screen-touch.test.mjs drives it with the real one).
const fakeTouch =
  (adapter) =>
  (...actions) =>
    actions.flatMap((action) => adapter.screenInputFromGesture(action));
const adapterOf = (options = {}) => createScreenGestureAdapter({ size: () => SIZE, ...options });
const pointer = (action, x, y, button) => ({
  type: 'screen-pointer',
  action,
  ...(button ? { button } : {}),
  x,
  y,
});

test('direct mode: a tap moves there, presses and lifts', () => {
  const touch = fakeTouch(adapterOf());
  assert.deepEqual(touch({ type: 'tap', at: { x: 100, y: 50 } }), [
    pointer('move', 100, 50),
    pointer('down', 100, 50, 'left'),
    pointer('up', 100, 50, 'left'),
  ]);
  const double = touch({ type: 'tap', at: { x: 1, y: 2 }, button: 'right', count: 2 });
  assert.deepEqual(
    double.map((input) => `${input.action}:${input.button ?? ''}`),
    ['move:', 'down:right', 'up:right', 'down:right', 'up:right']
  );
});

test('a long-press drag holds the button across moves and lifts at its end', () => {
  const adapter = adapterOf();
  const touch = fakeTouch(adapter);
  assert.deepEqual(touch({ type: 'drag-start', at: { x: 10, y: 10 } }), [
    pointer('move', 10, 10),
    pointer('down', 10, 10, 'left'),
  ]);
  assert.deepEqual(touch({ type: 'drag-move', at: { x: 30, y: 40 } }), [pointer('move', 30, 40)]);
  assert.deepEqual(touch({ type: 'drag-end', at: { x: 50, y: 60 } }), [
    pointer('move', 50, 60),
    pointer('up', 50, 60, 'left'),
  ]);
  // Nothing held: moves and ends are ignored.
  assert.deepEqual(touch({ type: 'drag-move', at: { x: 1, y: 1 } }, { type: 'drag-end', at: { x: 1, y: 1 } }), []);
});

test('an interrupted drag lifts the button where it was pressed and releases everything', () => {
  const adapter = adapterOf();
  const touch = fakeTouch(adapter);
  touch({ type: 'drag-start', at: { x: 10, y: 10 }, button: 'right' }, { type: 'drag-move', at: { x: 90, y: 90 } });
  assert.deepEqual(adapter.cancel(), [pointer('up', 90, 90, 'right'), { type: 'screen-release' }]);
  assert.deepEqual(adapter.cancel(), []);
});
