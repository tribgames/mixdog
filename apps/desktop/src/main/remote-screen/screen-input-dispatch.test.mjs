import assert from 'node:assert/strict';
import test from 'node:test';

import { screenInputCommands } from './screen-input-dispatch.ts';

const mapping = {
  generation: 5,
  pixelWidth: 1920,
  pixelHeight: 1080,
  physical: { x: 0, y: 0, width: 1920, height: 1080 },
};

test('pointer and wheel map only at the acknowledged generation', () => {
  assert.deepEqual(screenInputCommands({ type: 'screen-pointer', action: 'move', x: 960, y: 540 }, mapping, 5), [
    { op: 'move', x: 960, y: 540 },
  ]);
  // A stale generation drops the command (phone retries after geometry-ack).
  assert.equal(screenInputCommands({ type: 'screen-pointer', action: 'move', x: 960, y: 540 }, mapping, 4), null);
  // No mapping yet: nothing dispatched.
  assert.equal(screenInputCommands({ type: 'screen-wheel', x: 1, y: 1, deltaX: 0, deltaY: 120 }, null, 5), null);
});

test('a button up always maps, releasing in place when its geometry is stale', () => {
  // A press made before a geometry change must still be liftable.
  assert.deepEqual(
    screenInputCommands({ type: 'screen-pointer', action: 'up', button: 'left', x: 5, y: 5 }, mapping, 4),
    [{ op: 'button', button: 'left', down: false }]
  );
  assert.equal(
    screenInputCommands({ type: 'screen-pointer', action: 'down', button: 'left', x: 5, y: 5 }, mapping, 4),
    null
  );
  assert.deepEqual(
    screenInputCommands({ type: 'screen-pointer', action: 'down', button: 'left', x: 5, y: 5 }, mapping, 5),
    [{ op: 'button', button: 'left', down: true, at: { x: 5, y: 5 } }]
  );
});
