// A dip a followed streaming row stood over on its floor is let go of from where the row stood, never from higher: the
// row is not drawn taller than it and the live band leaving with it stood, then eased back.
import assert from 'node:assert/strict';
import test from 'node:test';
import { installTestDom } from './test-support/test-dom.mjs';

installTestDom(null, { html: '<!doctype html><html><body></body></html>' });
globalThis.HTMLElement ??= window.HTMLElement;

const { default: React, act } = await import('react');
const { createRoot } = await import('react-dom/client');
const { useStreamingFloors } = await import('./transcript-list-streaming-floors.ts');

const KEY = 'a1';

/** A followed row whose content box lays out at `content.height`, streaming and waiting on a parse as told. */
async function floors() {
  const el = document.createElement('div');
  const inner = document.createElement('div');
  el.append(inner);
  document.body.append(el);
  const content = { height: 0 };
  inner.getBoundingClientRect = () => ({
    top: 0,
    bottom: content.height,
    height: content.height,
    left: 0,
    right: 400,
    width: 400,
  });
  const state = (streaming, pending) => {
    inner.innerHTML = `${streaming ? '<div class="message streaming"></div>' : ''}${pending ? '<div data-transcript-pending></div>' : ''}`;
  };
  let api;
  function Probe() {
    api = useStreamingFloors({
      rowsRef: { current: [{ key: KEY, _tag: 'AssistantPart', live: true }] },
      windowRef: { current: { start: 0, end: 0 } },
      rowElementsRef: { current: new Map([[KEY, el]]) },
      rowObserverRef: { current: { observe() {}, unobserve() {} } },
      followingRef: { current: true },
      heldEndRef: { current: false },
      motionHostRef: { current: null },
    });
    return null;
  }
  const host = document.createElement('main');
  document.body.append(host);
  const root = createRoot(host);
  await act(async () => root.render(React.createElement(Probe)));
  return {
    el,
    content,
    state,
    api: () => api,
    async end() {
      await act(async () => root.unmount());
      host.remove();
      el.remove();
    },
  };
}

/** The height the row is drawn at now: its inline height while it moves, else its floor or its content. */
const drawn = (row) =>
  Number.parseFloat(row.el.style.height) ||
  Math.max(Number.parseFloat(row.el.style.minHeight) || 0, row.content.height);

/** Frames that come only when `flush` says: one each call, each running the callbacks asked for before it. */
function heldFrames() {
  const saved = [window.requestAnimationFrame, window.cancelAnimationFrame];
  let queue = [];
  window.requestAnimationFrame = (callback) => queue.push(callback);
  window.cancelAnimationFrame = () => {};
  return {
    flush() {
      const due = queue;
      queue = [];
      for (const callback of due) callback(0);
    },
    restore() {
      [window.requestAnimationFrame, window.cancelAnimationFrame] = saved;
    },
  };
}

/** A row on its 300px floor at its tallest, a dip to 240px held on it while it streams. */
async function heldDip(pending = false) {
  const row = await floors();
  row.state(true, false);
  row.content.height = 300;
  row.api().syncStreamingShrinkHold(KEY, row.el, 300);
  assert.equal(drawn(row), 300, 'the row stands on its floor at its tallest');
  row.state(true, pending);
  row.content.height = 240;
  row.api().syncStreamingShrinkHold(KEY, row.el, 240);
  assert.equal(drawn(row), 300, 'the dip is held on the floor');
  return row;
}

for (const [label, run] of [
  [
    'a parse landing mid-stream, the content back over its floor, while the band stays',
    (row) => {
      row.api().armLeavingBand(0, null);
      row.state(true, false);
      row.content.height = 300;
      row.api().releaseEndedStreamingFloors();
      return 0;
    },
  ],
  [
    'the turn ending with its last text and footer, the band of 40px leaving',
    (row) => {
      row.api().armLeavingBand(40, null);
      row.state(false, false);
      row.content.height = 340;
      row.api().syncStreamingShrinkHold(KEY, row.el, 340);
      return 40;
    },
  ],
]) {
  test(`a held dip let go as ${label} starts no higher than the row and band stood`, async () => {
    // No frame comes: the height drawn is the motion's first.
    const frames = heldFrames();
    const row = await heldDip(label.startsWith('a parse'));
    try {
      const leaving = run(row);
      assert.ok(
        drawn(row) <= 300 + leaving + 0.5,
        `drawn at ${drawn(row)}px, over the ${300 + leaving}px the row and its band stood at`
      );
    } finally {
      await row.end();
      frames.restore();
    }
  });
}

// The band a change took away is that change's: a floor let go of later, the rows unchanged since (or changed with no
// band leaving), stands on none of it.
for (const [label, after] of [
  [
    'the frame after the change has gone',
    (_row, frames) => {
      frames.flush();
      frames.flush();
    },
  ],
  ['a change with no band leaving has come', (row) => row.api().armLeavingBand(0, window)],
]) {
  test(`a band that left is not stood on once ${label}`, async () => {
    const frames = heldFrames();
    const row = await heldDip();
    try {
      row.api().armLeavingBand(40, window);
      after(row, frames);
      // The reply ends later, its last text a little over the dip: no band leaves with it.
      row.state(false, false);
      row.content.height = 280;
      row.api().syncStreamingShrinkHold(KEY, row.el, 280);
      assert.ok(drawn(row) <= 300.5, `drawn at ${drawn(row)}px, over the 300px the row stood at`);
    } finally {
      await row.end();
      frames.restore();
    }
  });
}
