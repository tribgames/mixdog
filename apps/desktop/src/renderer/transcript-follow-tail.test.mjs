import assert from 'node:assert/strict';
import test from 'node:test';
import { mountFollowRig, tailHarness } from './test-support/transcript-follow-harness.mjs';

test('an upward move no input of the reader explains is put back, however long the page was quiet', async () => {
  const harness = await tailHarness('streaming-mutation');
  const { state } = harness;
  try {
    // Streaming: nodes land and the page shifts under the reader (typing during
    // parallel work). The move is not intent.
    await harness.mutate();
    state.now += 100;
    const before = state.restores;
    await harness.scroll(1990);
    assert.equal(state.hook.followingRef.current, true, 'a layout-driven move up keeps follow');
    assert.equal(state.restores, before + 1, 'and puts the viewport back at the end');
    // The same move with the page quiet for long: a clamp to a shrunken extent is no input either.
    state.now += 5_000;
    await harness.scroll(1930);
    assert.equal(state.hook.followingRef.current, true, 'nothing of the reader explains it: it is put back');
    assert.equal(state.restores, before + 2);
  } finally {
    await harness.dispose();
  }
});

test('a reader who pages up and straight back down to the end with the keys follows again', async () => {
  const rig = await mountFollowRig({ sessionKey: 'key-return', startedAt: 600_000 });
  const { React, viewport, VIEWPORT, state, frame, flush, grow, advance } = rig;
  const scroll = (to) => {
    state.native = to;
    return React.act(async () => rig.follow.handleScroll());
  };
  const key = (name) => React.act(async () => rig.follow.handleKeyDown({ key: name, target: viewport }));
  try {
    await scroll(state.native);
    advance(1_000);
    await key('PageUp');
    await scroll(state.native - 350);
    assert.equal(rig.follow.followingRef.current, false, 'the page up lets go');
    advance(300);
    await key('End');
    await scroll(state.content - VIEWPORT);
    assert.equal(rig.follow.followingRef.current, true, "back at the end inside the up key's window: following again");
    advance(1_000);
    await frame();
    await flush();
    await grow(40);
    assert.equal(state.native, state.content - VIEWPORT, 'and the reply streaming on is followed');
  } finally {
    await rig.cleanup();
  }
});

test('reaching the bottom of a past history stretch with newer rows keeps follow off and the jump control visible', async () => {
  const harness = await tailHarness('past-stretch-bottom');
  const { state } = harness;
  try {
    await harness.pauseAt(1600);
    await harness.act(async () => state.hook.setHasNewer(true));
    await harness.frame();
    assert.equal(state.hook.followingRef.current, false);
    assert.equal(state.hook.showJump, true);

    // Wheel all the way to the physical bottom of the detached stretch.
    state.now += 1_000;
    harness.wheel({ deltaY: 500 });
    await harness.scroll(2000);
    await harness.frame();
    await harness.frame();
    assert.equal(state.hook.followingRef.current, false, 'physical bottom of a past stretch is not the live end');
    assert.equal(state.hook.showJump, true, 'jump control remains visible while newer history lies below');

    // A held arrival at the past stretch bottom must not re-arm once newer rows extend the viewport.
    await harness.pressBar();
    await harness.scroll(1990);
    await harness.scroll(2000);
    state.content = 4000;
    await harness.act(async () => state.hook.setHasNewer(false));
    await harness.act(async () => state.hook.handlePointerUp());
    await harness.frame();
    assert.equal(state.hook.followingRef.current, false, 'extending rows below leaves the reader above the live end');

    // Standing at the bottom when hasNewer clears back to the live tail resumes follow.
    await harness.act(async () => state.hook.setHasNewer(true));
    await harness.scroll(3600);
    state.now += 1_000;
    await harness.frame();
    assert.equal(state.hook.followingRef.current, false);
    assert.equal(state.hook.showJump, true);
    await harness.act(async () => state.hook.setHasNewer(false));
    await harness.frame();
    assert.equal(state.hook.followingRef.current, true, 'standing at the bottom with no newer rows follows again');
    assert.equal(state.hook.showJump, false);

    // Explicit jump-to-latest (resume) still re-arms even before hasNewer flips back.
    await harness.pauseAt(1200);
    await harness.act(async () => state.hook.setHasNewer(true));
    await harness.act(async () => state.hook.resume());
    await harness.frame();
    assert.equal(state.hook.followingRef.current, true);
    assert.equal(state.hook.showJump, false);
  } finally {
    await harness.dispose();
  }
});
