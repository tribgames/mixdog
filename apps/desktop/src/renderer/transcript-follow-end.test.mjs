import assert from 'node:assert/strict';
import test from 'node:test';

import { tailHarness } from './test-support/transcript-follow-harness.mjs';

test('a pressed scrollbar at the end holds follow unwritten until released, and restores on release if not dragged away', async () => {
  const harness = await tailHarness('bar-hold-at-end');
  const { state } = harness;
  try {
    assert.equal(state.hook.following, true, 'starts following at the end');
    await harness.pressBar();
    assert.equal(state.hook.following, false, 'holding the scrollbar thumb pauses end-pinning');
    assert.equal(state.hook.followingRef.current, true, 'follow stays armed until the reader drags up');
    assert.equal(state.hook.hasScrollGesture(), true, 'a held scrollbar owns scroll gesture immediately');
    // Streaming grows the extent while the thumb stays held past the gesture window: no end-pin restore fires.
    const beforeRelease = state.restores;
    state.now += 1_000;
    assert.equal(state.hook.hasScrollGesture(), true, 'a held scrollbar keeps scroll gesture ownership past 250ms');
    state.content = 2900;
    await harness.frame();
    assert.equal(state.hook.following, false, 'still held unwritten while streaming grows content');
    // Another hold ending while the thumb is still pressed writes no end either.
    await harness.act(async () => state.hook.handleSelectionHold(true));
    await harness.act(async () => state.hook.handleSelectionHold(false));
    assert.equal(state.hook.following, false, 'the pressed thumb still holds the end');
    assert.equal(state.restores, beforeRelease, 'no end-pin write while thumb is held');
    // Releasing without dragging up takes the end back.
    await harness.act(async () => window.dispatchEvent(new window.Event('pointerup')));
    assert.equal(state.hook.following, true, 'releasing the thumb at the end resumes following');
    assert.equal(state.restores, beforeRelease + 1, 'and pins to the new streamed end');
    // Dragging up while held releases follow and stays unpinned on release.
    await harness.pressBar();
    assert.equal(state.hook.following, false);
    await harness.scroll(1600);
    assert.equal(state.hook.followingRef.current, false, 'dragging up releases follow');
    const afterDrag = state.restores;
    await harness.act(async () => window.dispatchEvent(new window.Event('pointerup')));
    assert.equal(state.hook.following, false, 'releasing above the end stays unpinned');
    assert.equal(state.restores, afterDrag, 'no end-pin write on release above the end');
  } finally {
    await harness.dispose();
  }
});
