import assert from 'node:assert/strict';
import test from 'node:test';
import { waitUntil } from '../main/bounded-wait.mjs';

import { createTouchGestures, FEEDBACK_RADIUS_PX, viewportGestureBindings } from './remote-touch-gestures.ts';
import { initialView } from './remote-viewport.ts';

function rig({
  strategy = 'direct',
  picture = { width: 1920, height: 1080 },
  stage = { width: 390, height: 700 },
} = {}) {
  const layout = { picture, stage };
  let view = initialView(layout);
  let cursor = null;
  let clock = 1_000;
  const frames = new Map();
  let nextFrame = 1;
  const actions = [];
  const views = [];
  const store = {
    layout: () => layout,
    view: () => view,
    setView: (next) => {
      view = next;
      views.push(next);
    },
    origin: () => ({ x: 10, y: 20 }),
  };
  const gestures = createTouchGestures({
    strategy,
    ...viewportGestureBindings(store, {
      get: () => cursor,
      set: (point) => {
        cursor = point;
      },
    }),
    emit: (action) => actions.push(action),
    screen: () => ({ width: 400, height: 800 }),
    now: () => clock,
    longPressMs: 1_000_000,
    requestFrame: (callback) => {
      const id = nextFrame++;
      frames.set(id, callback);
      return id;
    },
    cancelFrame: (id) => frames.delete(id),
  });
  return {
    gestures,
    actions,
    views,
    layout,
    get view() {
      return view;
    },
    set view(next) {
      view = next;
    },
    get cursor() {
      return cursor;
    },
    set cursor(next) {
      cursor = next;
    },
    advance(ms) {
      clock += ms;
    },
    /** Run animation frames, 16 ms apart, until none is pending (or `limit`). */
    runFrames(limit = 1_000) {
      let ran = 0;
      while (frames.size && ran < limit) {
        clock += 16;
        const [id, callback] = frames.entries().next().value;
        frames.delete(id);
        callback();
        ran += 1;
      }
      return ran;
    },
    pending: () => frames.size,
    of: (type) => actions.filter((action) => action.type === type),
  };
}

test('the gesture map: one, two and three finger taps click left, right and middle where the first finger landed', () => {
  const r = rig();
  const target = (x, y) => ({ x: (x - 10) / r.view.scale, y: (y - 20) / r.view.scale });
  r.gestures.down(1, 100, 200);
  r.gestures.up(1, 100, 200);
  r.advance(1_000);
  r.gestures.down(1, 150, 300);
  r.gestures.down(2, 250, 300);
  r.gestures.up(2, 250, 300);
  r.gestures.up(1, 150, 300);
  r.advance(1_000);
  r.gestures.down(1, 120, 400);
  r.gestures.down(2, 200, 400);
  r.gestures.down(3, 280, 400);
  r.gestures.up(1, 120, 400);
  r.gestures.up(2, 200, 400);
  r.gestures.up(3, 280, 400);
  assert.deepEqual(r.of('click'), [
    { type: 'click', button: 'left', at: target(100, 200), count: 1 },
    { type: 'click', button: 'right', at: target(150, 300), count: 1 },
    { type: 'click', button: 'middle', at: target(120, 400), count: 1 },
  ]);
  assert.deepEqual(r.views, [], 'a tap never moves the view');
});

test('a tap held past the long-press time is no click; a long-press holds the left button, drags, releases', async () => {
  const r = rig();
  const g = createTouchGestures({
    toTarget: (x, y) => ({ x, y }),
    toTargetDelta: (dx, dy) => ({ x: dx, y: dy }),
    pan: () => r.actions.push({ type: 'pan' }),
    emit: (action) => r.actions.push(action),
    longPressMs: 5,
  });
  g.down(1, 50, 60);
  await waitUntil(() => r.actions.length > 0, 'the long press');
  g.move(1, 52, 61);
  g.move(1, 90, 61);
  g.up(1, 95, 70);
  assert.deepEqual(r.actions, [
    { type: 'press', at: { x: 50, y: 60 } },
    { type: 'feedback', x: 50, y: 60, radius: FEEDBACK_RADIUS_PX.direct.press },
    { type: 'drag', at: { x: 52, y: 61 } },
    { type: 'drag', at: { x: 90, y: 61 } },
    { type: 'drag', at: { x: 95, y: 70 } },
    { type: 'release', at: { x: 95, y: 70 } },
  ]);
  // Two fingers held as long: no right click.
  r.actions.length = 0;
  g.down(1, 50, 60);
  g.down(2, 150, 60);
  await new Promise((resolve) => setTimeout(resolve, 20));
  g.up(1, 50, 60);
  g.up(2, 150, 60);
  assert.deepEqual(r.actions, []);
});

test('two fingers swiping wheel in picture units with the fraction carried, then fling the wheel', () => {
  const r = rig();
  // Zoomed to 2 stage px per picture pixel: 3 px of finger is 1.5 picture px.
  r.view = { scale: 2, x: -1_000, y: -500 };
  const both = (y) =>
    r.gestures.contacts([
      { x: 100, y },
      { x: 200, y },
    ]);
  r.gestures.down(1, 100, 400);
  r.gestures.down(2, 200, 400);
  both(400);
  r.advance(16);
  // 12 px together: past the slop, a swipe of 6 picture px.
  both(388);
  for (let step = 1; step <= 4; step += 1) {
    r.advance(16);
    both(388 - 3 * step);
  }
  const wheels = r.of('wheel');
  assert.deepEqual(
    wheels.map((wheel) => wheel.deltaY),
    [6, 1, 2, 1, 2],
    '1.5 per step, in whole units, nothing lost'
  );
  assert.ok(wheels.every((wheel) => wheel.deltaX === 0));
  assert.deepEqual(wheels[0].at, { x: (140 + 1_000) / 2, y: (368 + 500) / 2 }, 'under the fingers');
  assert.equal(r.of('click').length, 0);
  r.gestures.up(1, 100, 376);
  r.gestures.up(2, 200, 376);
  const before = r.of('wheel').length;
  r.runFrames();
  const coasting = r.of('wheel').slice(before);
  assert.ok(coasting.length > 0, 'the scroll coasts');
  assert.ok(
    coasting.every((wheel) => wheel.deltaY > 0),
    'on in the same direction'
  );
});

/** A direct layer on an identity mapping with the phone browser's options. */
function phoneRig({ zoomed = false } = {}) {
  const actions = [];
  const frames = [];
  const toggles = [];
  let clock = 1_000;
  const g = createTouchGestures({
    toTarget: (x, y) => ({ x, y }),
    toTargetDelta: (dx, dy) => ({ x: dx, y: dy }),
    pan: (dx, dy) => actions.push({ type: 'pan', dx, dy }),
    emit: (action) => actions.push(action),
    dragScrolls: () => !zoomed,
    longPress: 'context',
    doubleTap: (x, y) => toggles.push([x, y]),
    longPressMs: 5,
    now: () => clock,
    requestFrame: (callback) => frames.push(callback),
  });
  return {
    g,
    actions,
    frames,
    toggles,
    advance: (ms) => {
      clock += ms;
    },
    of: (type) => actions.filter((action) => action.type === type),
  };
}

test('dragScrolls: one finger wheels the target, finger up scrolls down, and a fast lift-off coasts on as wheel', () => {
  const r = phoneRig();
  r.g.down(1, 100, 300);
  for (let step = 1; step <= 5; step += 1) {
    r.advance(16);
    r.g.move(1, 100, 300 - step * 20);
  }
  r.g.up(1, 100, 200);
  assert.deepEqual(r.of('pan'), [], 'the view never moves');
  assert.equal(
    r.of('wheel').reduce((sum, wheel) => sum + wheel.deltaY, 0),
    100,
    'the target scrolled with the finger'
  );
  assert.ok(r.of('wheel').every((wheel) => wheel.deltaX === 0 && wheel.deltaY > 0));
  assert.ok(r.frames.length > 0, 'a fling was started');
  const before = r.of('wheel').length;
  for (let ran = 0; ran < 200 && r.frames.length; ran += 1) {
    r.advance(16);
    r.frames.shift()();
  }
  assert.ok(r.of('wheel').length > before, 'the fling wheels on');
  assert.ok(r.of('wheel').every((wheel) => wheel.deltaY >= 0));
  assert.deepEqual(r.of('click'), []);
});
