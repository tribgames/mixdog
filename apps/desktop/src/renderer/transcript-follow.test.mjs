import assert from 'node:assert/strict';
import test from 'node:test';
import { lift, mountFollowHook, mountFollowRig } from './test-support/transcript-follow-harness.mjs';

test('a finger on the glass holds the end pin off and its upward scroll releases follow', async () => {
  const clock = { now: 100_000 };
  const mount = await mountFollowHook({ sessionKey: 'finger-down', clock });
  const { React, viewport, leaf: row } = mount;
  let native = 2000;
  try {
    Object.defineProperty(viewport, 'scrollTop', { configurable: true, get: () => native, set: () => {} });
    const release = mount.registerGeometry(viewport, {
      viewportHeight: () => 400,
      contentHeight: () => 2400,
      scrollTop: () => native,
      deviation: () => 0,
    });
    await React.act(async () => mount.follow.handleScroll());
    clock.now += 1_000;
    assert.equal(mount.follow.followingRef.current, true, 'the reader starts at the tail');
    assert.equal(mount.follow.hasScrollGesture(), false, 'no reader owns the idle tail');
    const touch = (clientY) => ({
      target: row,
      currentTarget: viewport,
      touches: [{ clientY }],
      changedTouches: [{ identifier: 0, clientY }],
    });
    mount.follow.handleTouchStart(touch(100));
    assert.equal(mount.follow.hasScrollGesture(), true, 'a resting finger holds the end pin off');
    assert.equal(mount.follow.followingRef.current, true, 'resting is not a leave');
    mount.follow.handleTouchEnd(lift());
    assert.equal(mount.follow.hasScrollGesture(), false, 'a tap that never scrolled hands the tail back');
    mount.follow.handleTouchStart(touch(100));
    // A resting finger moved nothing: an upward move under it (a clamp) is not the reader's.
    native = 1990;
    await React.act(async () => mount.follow.handleScroll());
    assert.equal(mount.follow.followingRef.current, true, 'a resting finger does not vouch for a move it did not make');
    mount.follow.handleTouchMove(touch(140));
    native = 1950;
    await React.act(async () => mount.follow.handleScroll());
    assert.equal(mount.follow.followingRef.current, false, 'the upward move under the finger releases follow');
    release();
  } finally {
    await mount.dispose();
  }
});

test('streaming growth never writes scrollTop while the reader scrolls, and follow resumes at the bottom', async () => {
  const rig = await mountFollowRig({ sessionKey: 'stream-reader', startedAt: 200_000 });
  const { React, viewport, VIEWPORT, state, writes, flush, frame, grow, advance } = rig;
  try {
    await React.act(async () => rig.follow.handleScroll());
    advance(1_000);
    await grow(40);
    assert.equal(writes.length, 1, 'a following, idle tail is pinned on growth');
    assert.equal(state.native, state.content - VIEWPORT);
    writes.length = 0;

    // A downward wheel at the kept end moves nothing: growth meanwhile is pinned as it comes.
    await React.act(async () => rig.follow.handleWheel({ deltaY: 100, target: viewport, currentTarget: viewport }));
    await grow(40);
    await grow(40);
    assert.equal(writes.length, 2, 'a wheel down at the end holds nothing');
    assert.equal(rig.follow.followingRef.current, true);
    assert.equal(state.native, state.content - VIEWPORT);
    writes.length = 0;

    // Scrolling up releases follow: the tail keeps growing without a single write.
    await React.act(async () => rig.follow.handleWheel({ deltaY: -100, target: viewport, currentTarget: viewport }));
    state.native -= 300;
    await React.act(async () => rig.follow.handleScroll());
    assert.equal(rig.follow.followingRef.current, false, 'an upward wheel releases follow');
    const reading = state.native;
    for (let index = 0; index < 5; index += 1) {
      advance(50);
      await grow(40);
    }
    advance(1_000);
    await frame();
    await flush();
    assert.equal(writes.length, 0, 'no write while the reader reads above the tail');
    assert.equal(state.native, reading, 'the reading offset is never moved');

    // Back at the bottom, follow re-attaches and the next growth is pinned.
    state.native = state.content - VIEWPORT;
    advance(1_000);
    await React.act(async () => rig.follow.handleScroll());
    assert.equal(rig.follow.followingRef.current, true, 'the bottom re-attaches follow');
    advance(1_000);
    await grow(40);
    assert.equal(writes.length, 1, 'following resumes on the next growth');
    assert.equal(state.native, state.content - VIEWPORT);
  } finally {
    await rig.cleanup();
  }
});

/** The follow rig with the reader released, 600px up. */
async function mountReturningReader() {
  const rig = await mountFollowRig({ sessionKey: 'returning-reader', startedAt: 400_000 });
  const { React, viewport, VIEWPORT, state, writes, flush, frame, grow, advance } = rig;
  const scroll = (to) => {
    state.native = to;
    return React.act(async () => rig.follow.handleScroll());
  };
  const wheel = (deltaY) =>
    React.act(async () => rig.follow.handleWheel({ deltaY, target: viewport, currentTarget: viewport }));
  const touch = {
    start: (clientY) =>
      React.act(async () =>
        rig.follow.handleTouchStart({
          target: viewport,
          currentTarget: viewport,
          touches: [{ clientY }],
          changedTouches: [{ identifier: 0, clientY }],
        })
      ),
    move: (clientY) =>
      React.act(async () =>
        rig.follow.handleTouchMove({
          target: viewport,
          currentTarget: viewport,
          touches: [{ clientY }],
          changedTouches: [{ identifier: 0, clientY }],
        })
      ),
    end: () => React.act(async () => rig.follow.handleTouchEnd(lift())),
    scrollend: () => React.act(async () => viewport.dispatchEvent(new window.Event('scrollend'))),
  };
  /** Time passes with no input: the reader's scroll is over. */
  const idle = async (ms = 1_000) => {
    advance(ms);
    await frame();
    await frame();
    await flush();
  };
  // The reader scrolls 600px up from the end: released.
  await scroll(state.native);
  await wheel(-100);
  await scroll(state.native - 600);
  assert.equal(rig.follow.followingRef.current, false, 'an upward wheel releases follow');
  await idle();
  writes.length = 0;
  return {
    follow: rig.follow,
    writes,
    VIEWPORT,
    max: () => state.content - VIEWPORT,
    native: () => state.native,
    scroll,
    wheel,
    touch,
    idle,
    grow,
    cleanup: rig.cleanup,
  };
}

// Stopping 150px above the end keeps follow off (no early snap); reaching the bottom takes follow back.
test('a reader scrolling back down only follows again once reaching the bottom, not 150px above it', async () => {
  for (const input of ['wheel', 'touch']) {
    const reader = await mountReturningReader();
    try {
      const above = reader.max() - 150;
      const bottom = reader.max();
      if (input === 'wheel') {
        await reader.wheel(100);
        await reader.scroll(above);
        assert.equal(reader.follow.followingRef.current, false, `${input}: 150px above the end stays unpinned`);
        await reader.wheel(150);
        await reader.scroll(bottom);
        assert.equal(reader.follow.followingRef.current, true, `${input}: reaching the bottom takes follow back`);
      } else {
        await reader.touch.start(300);
        await reader.touch.move(200);
        await reader.scroll(above);
        await reader.touch.end();
        assert.equal(reader.follow.followingRef.current, false, `${input}: lifting 150px above the end stays unpinned`);
        await reader.touch.start(300);
        await reader.touch.move(100);
        await reader.scroll(bottom);
        assert.equal(reader.follow.followingRef.current, false, `${input}: not while the finger is down`);
        await reader.touch.end();
        assert.equal(reader.follow.followingRef.current, true, `${input}: lifting at the bottom takes follow back`);
      }
      await reader.grow(40);
      assert.deepEqual(reader.writes, [], `${input}: nothing is written under the reader's hand`);
      if (input === 'touch') await reader.touch.scrollend();
      await reader.idle();
      assert.equal(reader.native(), reader.max(), `${input}: the end is pinned once the reader is done`);
      await reader.grow(40);
      assert.equal(reader.native(), reader.max(), `${input}: and new output follows`);
    } finally {
      await reader.cleanup();
    }
  }
});
