import assert from 'node:assert/strict';
import test from 'node:test';

import { remoteBrowserImagePoint } from '../shared/remote-browser.ts';
import { createCompositionFinisher } from './remote-composition.ts';
import { createRemoteTouchController } from './remote-browser-touch.ts';
import { remoteVideoInputFrame } from './remote-view-zoom.ts';

const geometry = {
  generation: 4,
  cssWidth: 640,
  cssHeight: 360,
  deviceScaleFactor: 2,
  pixelWidth: 1280,
  pixelHeight: 720,
};
/** Client point → page CSS pixel through the (transformed) picture box. */
const pagePoint = (bounds, frame, x, y) => {
  const pixel = remoteBrowserImagePoint(bounds, frame, { x, y });
  return (
    pixel && { x: (pixel.x * frame.viewportWidth) / frame.width, y: (pixel.y * frame.viewportHeight) / frame.height }
  );
};

test('video input maps through the acknowledged geometry, and only at its locked pixel size', () => {
  const frame = remoteVideoInputFrame('p1:0', geometry, { width: 1280, height: 720 });
  assert.deepEqual(frame, { documentId: 'p1:0', width: 1280, height: 720, viewportWidth: 640, viewportHeight: 360 });
  const fitted = { left: 0, top: 0, width: 640, height: 360 };
  assert.deepEqual(pagePoint(fitted, frame, 160, 90), { x: 160, y: 90 });
  // A frame of another size (a resize not yet decoded) refuses input.
  const stale = remoteVideoInputFrame('p1:0', geometry, { width: 640, height: 360 });
  assert.equal(pagePoint(fitted, stale, 160, 90), null);
  assert.equal(pagePoint(fitted, remoteVideoInputFrame('p1:0', null, null), 160, 90), null);
});

function controller(overrides = {}) {
  const sent = [];
  const pinches = [];
  const calls = [];
  let zoom = 1;
  let clock = 0;
  const touch = createRemoteTouchController({
    page: (x, y) => ({ x, y }),
    pageDelta: (dx, dy) => ({ x: dx, y: dy }),
    send: (action) => sent.push(action),
    panning: () => zoom > 1,
    pan: () => calls.push('pan'),
    pinch: (scale, x, y, dx, dy) => pinches.push({ scale, x, y, dx, dy }),
    fitted: () => zoom === 1,
    fit: () => {
      calls.push('fit');
      zoom = 1;
    },
    press: () => calls.push('press'),
    now: () => clock,
    longPressMs: 1_000_000,
    ...overrides,
  });
  return {
    touch,
    sent,
    pinches,
    calls,
    setZoom: (value) => {
      zoom = value;
    },
    advance: (ms) => {
      clock += ms;
    },
  };
}

/** The touchstart's touch list (every contact, [x, y]): this gesture's touch lists arrive. */
function touchStart(c, ...points) {
  c.touch.contacts(points.map(([x, y]) => ({ x, y })));
}

/** One input frame: the pointer reports `a` and `b` ([id, x, y]; null: none),
 *  then the touch list with every contact (by default the two reported). */
function frame(c, a, b, snapshot) {
  for (const move of [a, b]) if (move) c.touch.move(...move);
  c.touch.contacts(
    snapshot ??
      [a, b]
        .filter(Boolean)
        .sort((p, q) => p[0] - q[0])
        .map(([, x, y]) => ({ x, y }))
  );
}

test('two fingers spreading pinch-zoom locally; moving together they scroll the page', () => {
  const c = controller();
  c.touch.down(1, 100, 100);
  c.touch.down(2, 200, 100);
  touchStart(c, [100, 100], [200, 100]);
  frame(c, [1, 50, 100], [2, 250, 100]);
  frame(c, [2, 350, 100], null, [
    { x: 50, y: 100 },
    { x: 350, y: 100 },
  ]);
  c.touch.up(1, 50, 100);
  c.touch.up(2, 350, 100);
  assert.equal(c.sent.length, 0, 'a pinch sends nothing to the page');
  assert.ok(c.pinches.length >= 1);
  assert.ok(c.pinches.every((pinch) => pinch.scale >= 1));
  assert.ok(Math.abs(c.pinches.reduce((product, pinch) => product * pinch.scale, 1) - 3) < 1e-9, '100 → 300 px apart');

  const s = controller();
  s.touch.down(1, 50, 50);
  s.touch.down(2, 150, 50);
  touchStart(s, [50, 50], [150, 50]);
  frame(s, [1, 50, 30], [2, 150, 30]);
  s.touch.up(1, 50, 30);
  s.touch.up(2, 150, 30);
  assert.equal(s.pinches.length, 0);
  const wheels = s.sent.filter((action) => action.type === 'wheel');
  assert.equal(
    wheels.reduce((sum, wheel) => sum + wheel.deltaY, 0),
    20,
    'scrolled from where the fingers began'
  );
});

/** The textarea and the page input hook's composition end, recorded. */
function composition() {
  const field = { value: '', blurred: 0, focused: 0 };
  field.blur = () => {
    field.blurred += 1;
    globalThis.document.activeElement = null;
  };
  field.focus = () => {
    field.focused += 1;
    globalThis.document.activeElement = field;
  };
  globalThis.document = { activeElement: field };
  const fired = [];
  const base = {
    onKeyDown: () => fired.push('key'),
    onInput: (event) => fired.push(`text:${event.currentTarget.value}`),
    onCompositionStart: () => fired.push('start'),
    onCompositionUpdate: (event) => fired.push(`update:${event.data}`),
    onCompositionEnd: (event) => fired.push(`end:${event.data}`),
  };
  const finisher = createCompositionFinisher(() => field);
  const handlers = finisher.wrap(base);
  const event = (data, value = data) => {
    field.value = value;
    return { data, currentTarget: field, nativeEvent: { keyCode: 229 } };
  };
  return { field, fired, handlers, finish: () => finisher.finish(base), event };
}

test('a press mid-composition commits the syllable to its own field first and swallows the IME’s late commit', () => {
  const c = composition();
  c.handlers.onCompositionStart(c.event(''));
  c.handlers.onCompositionUpdate(c.event('ㅎ'));
  c.handlers.onCompositionUpdate(c.event('하'));
  // The tap on another field: before its click goes out.
  c.finish();
  assert.deepEqual(c.fired, ['start', 'update:ㅎ', 'update:하', 'end:하']);
  assert.equal(c.field.blurred, 1, 'the IME composition is ended too');
  assert.equal(c.field.focused, 1, 'and the keyboard kept');
  // The IME's own commit of the same syllable (focus left the textarea).
  c.handlers.onInput(c.event('하'));
  c.handlers.onCompositionEnd(c.event('하'));
  assert.deepEqual(c.fired, ['start', 'update:ㅎ', 'update:하', 'end:하'], 'never sent into the next field');
  assert.equal(c.field.value, '');
  // Typing goes on normally after it.
  c.handlers.onCompositionStart(c.event(''));
  c.handlers.onCompositionUpdate(c.event('ㄱ'));
  c.handlers.onCompositionEnd(c.event('가'));
  assert.deepEqual(c.fired.slice(-3), ['start', 'update:ㄱ', 'end:가']);
});
