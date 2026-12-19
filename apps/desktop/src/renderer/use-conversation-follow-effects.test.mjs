// A reader scrolled up while rows commit (a phone catching up after resume):
// the no-overflow re-arm must not read the viewport's layout inside the
// commit, where the freshly mounted rows force a full layout.
import assert from 'node:assert/strict';
import test from 'node:test';
import { installTestDom } from './test-support/test-dom.mjs';

installTestDom(null, {
  html: '<!doctype html><html><body><div id="root"></div><div id="viewport"></div></body></html>',
  jsdom: { url: 'https://mixdog.test/', pretendToBeVisual: true },
  expose: ['navigator', 'Node', 'Element', 'HTMLElement'],
});

const { default: React, act } = await import('react');
const { createRoot } = await import('react-dom/client');
const { useConversationFollowEffects } = await import('./use-conversation-follow-effects.ts');

// Frames run only when the test advances them: jsdom's visual mode fires
// requestAnimationFrame on a real 16ms timer, so a slow runner ran a frame
// between commits this test holds inside one frame.
const frames = new Map();
let lastFrameId = 0;
window.requestAnimationFrame = (callback) => {
  lastFrameId += 1;
  frames.set(lastFrameId, callback);
  return lastFrameId;
};
window.cancelAnimationFrame = (id) => {
  frames.delete(id);
};
const nextFrame = async () => {
  const due = [...frames.values()];
  frames.clear();
  for (const callback of due) callback(window.performance.now());
};

function mount(geometry) {
  const element = document.getElementById('viewport');
  let reads = 0;
  Object.defineProperties(element, {
    scrollHeight: {
      configurable: true,
      get: () => {
        reads += 1;
        return geometry.content;
      },
    },
    clientHeight: {
      configurable: true,
      get: () => {
        reads += 1;
        return geometry.viewport;
      },
    },
  });
  let armed = 0;
  let scrolled = 0;
  const viewport = { current: element };
  const scrollToEndRef = {
    current: () => {
      scrolled += 1;
    },
  };
  const armFollow = () => {
    armed += 1;
  };
  const Probe = ({ rows, windowGeneration, hasNewer = false }) => {
    useConversationFollowEffects({
      armFollow,
      following: false,
      hasNewer,
      scrollToEndRef,
      transcriptRows: rows,
      transcriptSessionKey: 's1',
      viewport,
      windowGeneration,
    });
    return null;
  };
  const root = createRoot(document.getElementById('root'));
  return {
    render: (rows, options = {}) => act(async () => root.render(React.createElement(Probe, { rows, ...options }))),
    reads: () => reads,
    armed: () => armed,
    scrolled: () => scrolled,
    unmount: () => act(async () => root.unmount()),
  };
}

test('a rows commit reads no viewport layout; the next frame re-arms follow once the content fits', async () => {
  const geometry = { content: 2_000, viewport: 800 };
  const view = mount(geometry);
  await view.render([1]);
  await act(nextFrame);
  const base = view.armed();
  const readsBefore = view.reads();
  // Three commits in one frame: none reads layout, one check follows them.
  await view.render([1, 2]);
  await view.render([1, 2, 3]);
  geometry.content = 600;
  await view.render([1]);
  assert.equal(view.reads(), readsBefore, 'no layout read inside the commits');
  await act(nextFrame);
  assert.equal(view.armed(), base + 1, 'the shrunk transcript that fits re-arms follow');
  assert.equal(view.reads() - readsBefore, 2, 'one viewport read for the three commits');
  // Content that overflows keeps the reader's position.
  geometry.content = 3_000;
  await view.render([1, 2, 3, 4]);
  await act(nextFrame);
  assert.equal(view.armed(), base + 1);
  await view.unmount();
});

test('row count drops never re-arm follow while overflowing; only a known generation change does, and hasNewer blocks no-overflow re-arm', async () => {
  const geometry = { content: 2_000, viewport: 800 };
  const view = mount(geometry);
  await view.render(Array.from({ length: 16 }, (_, i) => i));
  await act(nextFrame);
  const baseArmed = view.armed();
  const baseScrolled = view.scrolled();

  // Unknown generation: count drops while still overflowing do not re-arm or scroll.
  await view.render(Array.from({ length: 15 }, (_, i) => i));
  await act(nextFrame);
  assert.equal(view.armed(), baseArmed);
  assert.equal(view.scrolled(), baseScrolled);

  // First known generation arriving after an unknown preview does not count as a reset.
  await view.render(
    Array.from({ length: 12 }, (_, i) => i),
    { windowGeneration: 0 }
  );
  await view.render(
    Array.from({ length: 10 }, (_, i) => i),
    { windowGeneration: 0 }
  );
  await act(nextFrame);
  assert.equal(view.armed(), baseArmed);
  assert.equal(view.scrolled(), baseScrolled);

  // A transient unknown generation preserves the last known generation; an actual bump resets to the end.
  await view.render(
    Array.from({ length: 9 }, (_, i) => i),
    { windowGeneration: undefined }
  );
  assert.equal(view.armed(), baseArmed);
  await view.render(
    Array.from({ length: 5 }, (_, i) => i),
    { windowGeneration: 1 }
  );
  assert.equal(view.armed(), baseArmed + 1);
  assert.equal(view.scrolled(), baseScrolled + 1);

  // A short past history stretch with newer rows below must not re-arm follow just because it fits.
  geometry.content = 400;
  await view.render([1, 2], { windowGeneration: 1, hasNewer: true });
  await act(nextFrame);
  assert.equal(view.armed(), baseArmed + 1);

  // Once newer rows are no longer below, the next frame re-arms on the non-overflowing live tail.
  await view.render([1, 2], { windowGeneration: 1, hasNewer: false });
  await act(nextFrame);
  assert.equal(view.armed(), baseArmed + 2);
  await view.unmount();
});
