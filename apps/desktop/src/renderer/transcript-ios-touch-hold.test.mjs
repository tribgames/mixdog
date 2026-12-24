import assert from 'node:assert/strict';
import test from 'node:test';
import { installTestDom } from './test-support/test-dom.mjs';

/** The end of the touch the helpers below start (contact 0). */
const lift = () => ({ touches: [], changedTouches: [{ identifier: 0 }] });

const IPHONE = {
  userAgent:
    'Mozilla/5.0 (iPhone; CPU iPhone OS 18_0 like Mac OS X) AppleWebKit/605.1.15 (KHTML, like Gecko) Version/18.0 Mobile/15E148 Safari/604.1',
  platform: 'iPhone',
  maxTouchPoints: 5,
};

const dom = (globals) =>
  installTestDom(null, {
    html: "<div id='root'></div>",
    jsdom: { url: 'http://localhost/', pretendToBeVisual: true },
    expose: ['Element'],
    ...(globals ? { globals } : {}),
  });

function fakeViewport(native, height, scrollHeight) {
  const viewport = {
    native,
    writes: [],
    clientHeight: height,
    scrollHeight,
    get scrollTop() {
      return viewport.native;
    },
    set scrollTop(value) {
      viewport.writes.push(value);
      viewport.native = Math.max(0, value);
    },
  };
  return viewport;
}

test('a held correction lands early only once the logical offset reaches the top', async () => {
  const { restore } = dom();
  try {
    const { createTouchScrollDeviation } = await import('./transcript-list-touch-deviation.ts');
    const viewport = fakeViewport(3_000, 400);
    const space = { style: {} };
    const marks = [];
    const deviation = createTouchScrollDeviation({
      getViewport: () => viewport,
      getSpacer: () => space,
      hasTouchScroll: () => true,
      clampAtEdge: () => true,
      markProgrammaticScroll: (top, intended) => marks.push([top, intended]),
    });
    assert.equal(deviation.hold(8_000), true, 'a page landing mid-fling is held');
    assert.equal(space.style.transform, 'translateY(-5000px)');
    viewport.native = 380;
    deviation.landAtEdge();
    assert.deepEqual(viewport.writes, [], 'short of the top it stays held, even within a screen of it');
    viewport.native = 0;
    deviation.landAtEdge();
    assert.deepEqual(viewport.writes, [], 'native 0 with the page held above it is the momentum’s, not the top');
    assert.equal(space.style.transform, 'translateY(-5000px)');
    assert.equal(deviation.hold(2_000), true, 'a page landing there is held too');
    deviation.drop();
    // A held shrink whose logical offset reaches the top lands at once.
    viewport.native = 1_500;
    assert.equal(deviation.hold(300), true);
    viewport.native = 1_100;
    deviation.landAtEdge();
    assert.deepEqual(viewport.writes, [0], 'a logical offset at or above 0 lands at the top');
    assert.equal(deviation.amount(), 0);
    assert.equal(space.style.transform, '');
    assert.deepEqual(marks, [[0, 0]], 'and is reported as the timeline’s own write');
    // At the real top a landing is never held: the caller writes it natively.
    viewport.native = 400;
    assert.equal(deviation.hold(-20), false, 'a landing at the real top is not held');
    deviation.cancel();
  } finally {
    restore();
  }
});

test('a shrink that clamps a wheel up to the new end is held under the ramp, and lands early only once the wheel turns down to that end', async () => {
  const { restore } = dom();
  try {
    const { createTouchScrollDeviation } = await import('./transcript-list-touch-deviation.ts');
    const viewport = fakeViewport(1_600, 400, 2_000);
    const deviation = createTouchScrollDeviation({
      getViewport: () => viewport,
      getSpacer: () => ({ style: {} }),
      hasTouchScroll: () => true,
      clampAtEdge: () => false,
      markProgrammaticScroll: () => {},
    });
    assert.equal(deviation.hold(1_599), true, 'the ramp had gone 1 px up');
    deviation.landAtEdge();
    assert.deepEqual(viewport.writes, [], 'nothing is written under the ramp');
    viewport.native = 1_590;
    deviation.landAtEdge();
    assert.deepEqual(viewport.writes, []);
    deviation.hold(1_589);
    viewport.native = 1_600;
    deviation.landAtEdge();
    assert.deepEqual(viewport.writes, [1_599], 'a wheel down with no travel left lands it');
    deviation.cancel();
  } finally {
    restore();
  }
});

test('a wheel ramp hold has no edge: it lands only once the ramp is over', async () => {
  const { restore } = dom();
  try {
    const { createTouchScrollDeviation } = await import('./transcript-list-touch-deviation.ts');
    const viewport = fakeViewport(200, 400);
    const deviation = createTouchScrollDeviation({
      getViewport: () => viewport,
      getSpacer: () => ({ style: {} }),
      hasTouchScroll: () => true,
      clampAtEdge: () => false,
      markProgrammaticScroll: () => {},
    });
    assert.equal(deviation.hold(2_200), true);
    deviation.landAtEdge();
    assert.deepEqual(viewport.writes, []);
    deviation.cancel();
  } finally {
    restore();
  }
});

test('on iOS WebKit a touch scroll holds corrections through its fling and lands them 150 ms after it goes quiet', async () => {
  const { restore } = dom({ navigator: IPHONE });
  const [
    React,
    { createRoot },
    { useTranscriptFollow, registerTranscriptScrollGeometry },
    { createTouchScrollDeviation },
  ] = await Promise.all([
    import('react'),
    import('react-dom/client'),
    import('./use-transcript-follow.ts'),
    import('./transcript-list-touch-deviation.ts'),
  ]);
  const realNow = Date.now;
  let now = 500_000;
  Date.now = () => now;
  let native = 3_000;
  const writes = [];
  let follow = null;
  const root = createRoot(document.getElementById('root'));
  function Harness() {
    const viewport = React.useRef(null);
    const content = React.useRef(null);
    follow = useTranscriptFollow({ viewport, content, sessionKey: 'ios-touch' });
    return React.createElement(
      'div',
      { ref: viewport },
      React.createElement('div', { ref: content }, React.createElement('div', { id: 'space' }, 'rows'))
    );
  }
  const frame = () => React.act(() => new Promise((resolve) => window.requestAnimationFrame(() => resolve())));
  try {
    await React.act(async () => root.render(React.createElement(Harness)));
    const space = document.getElementById('space');
    const viewport = space.parentElement.parentElement;
    Object.defineProperty(viewport, 'clientHeight', { configurable: true, get: () => 400 });
    Object.defineProperty(viewport, 'scrollHeight', { configurable: true, get: () => 20_000 });
    Object.defineProperty(viewport, 'scrollTop', {
      configurable: true,
      get: () => native,
      set: (value) => {
        writes.push(value);
        native = value;
      },
    });
    const release = registerTranscriptScrollGeometry(viewport, {
      viewportHeight: () => 400,
      contentHeight: () => 20_000,
      scrollTop: () => native,
    });
    const deviation = createTouchScrollDeviation({
      getViewport: () => viewport,
      getSpacer: () => space,
      hasTouchScroll: () => follow.holdsScrollCorrections(),
      clampAtEdge: () => follow.touchHoldsCorrections(),
      markProgrammaticScroll: (top, intended) => follow.markProgrammaticScroll(top, intended),
    });
    await React.act(async () => follow.handleScroll());
    const touch = (clientY) => ({
      target: space,
      currentTarget: viewport,
      touches: [{ clientY }],
      changedTouches: [{ identifier: 0, clientY }],
    });
    follow.handleTouchStart(touch(100));
    follow.handleTouchMove(touch(160));
    assert.equal(follow.holdsScrollCorrections(), true, 'the drag holds corrections off the native offset');
    assert.equal(deviation.hold(native + 30), true);
    follow.handleTouchEnd(lift());
    // Momentum: scroll events keep arriving after the finger lifts.
    for (let step = 0; step < 5; step += 1) {
      now += 100;
      native -= 80;
      await React.act(async () => follow.handleScroll());
      await frame();
      assert.equal(follow.holdsScrollCorrections(), true, 'the fling keeps the hold');
    }
    assert.deepEqual(writes, [], 'no scrollTop write under the fling');
    now += 160;
    assert.equal(follow.holdsScrollCorrections(), false, '150 ms of quiet ends the hold');
    const settledAt = native + 30;
    await frame();
    assert.deepEqual(writes, [settledAt], 'the held correction lands as one write');
    release();
    deviation.cancel();
  } finally {
    Date.now = realNow;
    await React.act(async () => root.unmount());
    restore();
  }
});

test('on iOS WebKit a held page is not landed under the momentum that reaches the top edge', async () => {
  const { restore } = dom({ navigator: IPHONE });
  const [
    React,
    { createRoot },
    { useTranscriptFollow, registerTranscriptScrollGeometry },
    { createTouchScrollDeviation },
  ] = await Promise.all([
    import('react'),
    import('react-dom/client'),
    import('./use-transcript-follow.ts'),
    import('./transcript-list-touch-deviation.ts'),
  ]);
  const realNow = Date.now;
  let now = 900_000;
  Date.now = () => now;
  let native = 1_400;
  const writes = [];
  let follow = null;
  const root = createRoot(document.getElementById('root'));
  function Harness() {
    const viewport = React.useRef(null);
    const content = React.useRef(null);
    follow = useTranscriptFollow({ viewport, content, sessionKey: 'ios-edge' });
    return React.createElement(
      'div',
      { ref: viewport },
      React.createElement('div', { ref: content }, React.createElement('div', { id: 'space' }, 'rows'))
    );
  }
  const frame = () => React.act(() => new Promise((resolve) => window.requestAnimationFrame(() => resolve())));
  try {
    await React.act(async () => root.render(React.createElement(Harness)));
    const space = document.getElementById('space');
    const viewport = space.parentElement.parentElement;
    Object.defineProperty(viewport, 'clientHeight', { configurable: true, get: () => 400 });
    Object.defineProperty(viewport, 'scrollHeight', { configurable: true, get: () => 20_000 });
    Object.defineProperty(viewport, 'scrollTop', {
      configurable: true,
      get: () => native,
      set: (value) => {
        writes.push(value);
        native = Math.max(0, value);
      },
    });
    const deviation = createTouchScrollDeviation({
      getViewport: () => viewport,
      getSpacer: () => space,
      hasTouchScroll: () => follow.holdsScrollCorrections(),
      clampAtEdge: () => follow.touchHoldsCorrections(),
      markProgrammaticScroll: (top, intended) => follow.markProgrammaticScroll(top, intended),
    });
    const release = registerTranscriptScrollGeometry(viewport, {
      viewportHeight: () => 400,
      contentHeight: () => 20_000,
      scrollTop: () => native,
      deviation: () => deviation.amount(),
    });
    // One momentum frame as the list delivers it: its offset observer runs the
    // edge check, then the follow hook sees the scroll.
    const momentum = async (delta) => {
      now += 16;
      native = Math.max(0, native + delta);
      deviation.landAtEdge();
      await React.act(async () => follow.handleScroll());
      await frame();
    };
    await React.act(async () => follow.handleScroll());
    const touch = (clientY) => ({
      target: space,
      currentTarget: viewport,
      touches: [{ clientY }],
      changedTouches: [{ identifier: 0, clientY }],
    });
    follow.handleTouchStart(touch(100));
    follow.handleTouchMove(touch(160));
    await momentum(-60);
    follow.handleTouchEnd(lift());
    assert.equal(deviation.hold(native + 5_000), true, 'the page landing mid-fling is held');
    while (native > 0) await momentum(-80);
    // The momentum is still delivering at the edge (the bounce it starts).
    for (let step = 0; step < 4; step += 1) await momentum(0);
    assert.deepEqual(writes, [], 'no scrollTop write under the momentum, at the top edge either');
    assert.equal(space.style.transform, 'translateY(-5000px)', 'the page stays held above the old first row');
    now += 160;
    await frame();
    assert.deepEqual(writes, [5_000], 'once the touch scroll is quiet the hold lands as one write');
    assert.equal(space.style.transform, '');
    release();
    deviation.cancel();
  } finally {
    Date.now = realNow;
    await React.act(async () => root.unmount());
    restore();
  }
});
