import assert from 'node:assert/strict';
import test from 'node:test';

import { parseRemoteScreenInput } from '../shared/remote-webrtc.ts';
import { createScreenGestureAdapter } from './remote-screen-gesture.ts';
import { screenGestureFromTouch } from './remote-screen-touch.ts';

const SIZE = { width: 1920, height: 1080 };
const at = { x: 100, y: 50 };
const pointer = (action, x, y, button) => ({
  type: 'screen-pointer',
  action,
  ...(button ? { button } : {}),
  x,
  y,
});
const messages = (...touchActions) => {
  const adapter = createScreenGestureAdapter({ size: () => SIZE });
  return touchActions.flatMap((touch) => {
    const action = screenGestureFromTouch(touch);
    return action ? adapter.screenInputFromGesture(action) : [];
  });
};

test('every touch action maps to the right screen messages', () => {
  assert.deepEqual(messages({ type: 'click', button: 'left', at, count: 1 }), [
    pointer('move', 100, 50),
    pointer('down', 100, 50, 'left'),
    pointer('up', 100, 50, 'left'),
  ]);
  assert.deepEqual(
    messages({ type: 'click', button: 'right', at, count: 1 }).map((m) => m.button ?? m.action),
    ['move', 'right', 'right']
  );
  assert.deepEqual(
    messages({ type: 'click', button: 'middle', at, count: 1 }).at(-1),
    pointer('up', 100, 50, 'middle')
  );
  // The second click of a double-click is one more press and lift at the point.
  assert.deepEqual(
    messages({ type: 'click', button: 'left', at, count: 1 }, { type: 'click', button: 'left', at, count: 2 }).map(
      (m) => m.action
    ),
    ['move', 'down', 'up', 'move', 'down', 'up']
  );
  // press / drag / release hold the left button across moves.
  assert.deepEqual(
    messages(
      { type: 'press', at },
      { type: 'drag', at: { x: 120, y: 60 } },
      { type: 'release', at: { x: 130, y: 70 } }
    ),
    [
      pointer('move', 100, 50),
      pointer('down', 100, 50, 'left'),
      pointer('move', 120, 60),
      pointer('move', 130, 70),
      pointer('up', 130, 70, 'left'),
    ]
  );
  assert.deepEqual(messages({ type: 'move', at }), [pointer('move', 100, 50)]);
  assert.deepEqual(messages({ type: 'wheel', at, deltaX: -50, deltaY: 100 }), [
    { type: 'screen-wheel', x: 100, y: 50, deltaX: -60, deltaY: 120 },
  ]);
  // A feedback ring is drawn, never sent.
  assert.equal(screenGestureFromTouch({ type: 'feedback', x: 1, y: 2, radius: 25 }), null);
  assert.deepEqual(messages({ type: 'feedback', x: 1, y: 2, radius: 25 }), []);
  for (const input of messages(
    { type: 'click', button: 'left', at, count: 1 },
    { type: 'wheel', at, deltaX: 0, deltaY: 120 }
  )) {
    assert.deepEqual(parseRemoteScreenInput(input), input);
  }
});
