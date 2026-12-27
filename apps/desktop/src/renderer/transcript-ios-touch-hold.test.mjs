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
      writeScroll: (element, { target }) => {
        element.scrollTop = target;
        follow.markProgrammaticScroll(element.scrollTop, target);
      },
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
