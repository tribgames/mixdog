import assert from 'node:assert/strict';
import test from 'node:test';
import { act } from 'react';
import { installPhonePaneDom, laneSnapshot } from './test-support/phone-pane-dom.mjs';

// The real PaneConversation, Conversation, transcript and composer dock on a
// phone. Only the stored-session read and the host callbacks are stubbed;
// animation frames and lane delivery are driven by the test.
async function phone(t, { strict = false } = {}) {
  const { dom, root, element, defaultSessionLaneStore, frames, origins, sampling } = await installPhonePaneDom(t);
  const { rememberTranscriptVirtualMeasurements } = await import('./transcript-virtual-cache.ts');
  const doc = dom.window.document;
  const api = {
    dom,
    root,
    frames,
    // Queued frames requested by the pane itself (the list handoff).
    // Queued reveal sample frames: they read the list, so none may wait on an unmounted one.
    revealFrames: () => [...frames.keys()].filter((id) => sampling.get(id)).length,
    paneFrames: () => [...frames.keys()].filter((id) => origins.get(id)).length,
    show: (sessionId) => act(async () => root.render(element(sessionId, strict))),
    // One animation frame: every callback queued before it, in order.
    frame: () =>
      act(async () => {
        const due = [...frames.values()];
        frames.clear();
        for (const callback of due) callback(0);
      }),
    deliver: (sessionId) =>
      act(async () => {
        defaultSessionLaneStore.apply(laneSnapshot(sessionId));
      }),
    remember: rememberTranscriptVirtualMeasurements,
    // Frames until the loading cover is gone (the reveal bound runs on a clock the test advances).
    uncover: async (clock = 500) => {
      const now = performance.now.bind(performance);
      let skew = 0;
      performance.now = () => now() + skew;
      try {
        for (let step = 0; step < 40 && doc.querySelector('.pane-surface-cover'); step++) {
          skew += clock;
          await api.frame();
          await act(async () => new Promise((resolve) => dom.window.setTimeout(resolve, 5)));
        }
      } finally {
        performance.now = now;
      }
    },
    clearLanes: () => defaultSessionLaneStore.clear(),
    state: () => {
      const shell = doc.querySelector('.transcript-shell');
      const composer = doc.querySelector('.composer');
      const list = doc.querySelector('.transcript-virtual-space');
      const covers = doc.querySelectorAll('.pane-surface-cover');
      // The cover never uncovers a transcript with no list mounted.
      if (!list) assert.equal(covers.length, 1, 'an unmounted list is always behind the cover');
      assert.equal(doc.querySelectorAll('.composer').length, 1, 'exactly one real composer');
      assert.equal(doc.querySelector('.transcript-skeleton-composer'), null, 'no fake composer bar');
      return { shell, composer, list, covers };
    },
  };
  return api;
}

test('rapid A to B to A switches follow the incoming session and never open a stale gate', async (t) => {
  const p = await phone(t);
  await p.show('a');
  const composer = p.state().composer;
  await p.show('b');
  await p.show('a');
  assert.equal(p.state().list, null, 'A re-enters cold, so its list is held again');
  await p.deliver('a');
  assert.equal(p.state().list, null, 'its lane landing mid-switch does not open the gate early');
  await p.frame();
  const settled = p.state();
  assert.ok(settled.list, 'the frame opens the gate for A');
  assert.equal(settled.composer, composer, 'one composer node through the whole sequence');
  // B is cold and A is warm: A -> B holds the list, B -> A (warm) does not.
  await p.show('b');
  assert.equal(p.state().covers.length, 1, 'cold B is covered while A stays painted');
  await p.show('a');
  assert.ok(p.state().list, 'warm A mounts at once');
});
