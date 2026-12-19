import assert from 'node:assert/strict';
import test from 'node:test';

import { nextTranscriptHistoryLimit } from './transcript-history.ts';
import { shouldDeferTranscriptScrollAdjustment } from './TranscriptList.tsx';
import {
  clampTranscriptSelectionPoint,
  nearestTranscriptSelectionRow,
  transcriptSelectionPrimaryButtonDown,
  transcriptSelectionPointerRegion,
} from './transcript-selection-drag.ts';
import { lift, mountFollowHook, mountFollowRig } from './test-support/transcript-follow-harness.mjs';
import { boundaryGestureReached, touchScrollLatchOpen } from './use-transcript-follow.ts';

test('transcript history grows in bounded pages only at a full window', () => {
  assert.equal(nextTranscriptHistoryLimit(120, 512), null);
  assert.equal(nextTranscriptHistoryLimit(512, 512), 1024);
  assert.equal(nextTranscriptHistoryLimit(1300, 1024), 1812);
  // No item ceiling: a full window pages on to the first message.
  assert.equal(nextTranscriptHistoryLimit(8192, 8192), 8704);
});

test('every active reader gesture defers corrective transcript scroll writes', () => {
  assert.equal(shouldDeferTranscriptScrollAdjustment(true), true);
  // The core sets isScrolling for its own corrective writes, so treating that
  // as ownership left an untouched transcript bouncing on the deferred flush.
  assert.equal(shouldDeferTranscriptScrollAdjustment(false), false);
});

test('a touch scroll owns the viewport through the finger and its whole fling', () => {
  // A slow phone frame must never hand the viewport back mid-gesture.
  assert.equal(touchScrollLatchOpen({ latched: true, touchDown: true, sinceScrollMs: 5_000 }), true);
  assert.equal(touchScrollLatchOpen({ latched: true, touchDown: false, sinceScrollMs: 400 }), true);
  assert.equal(touchScrollLatchOpen({ latched: true, touchDown: false, sinceScrollMs: 900 }), false);
  // A tap that never scrolled the transcript is not ownership.
  assert.equal(touchScrollLatchOpen({ latched: false, touchDown: true, sinceScrollMs: 0 }), false);
});

test('an unscrollable nested target hands the gesture straight to the transcript', () => {
  assert.equal(boundaryGestureReached({ scrollTop: 0, scrollHeight: 300, clientHeight: 300 }, -50), true);
  assert.equal(boundaryGestureReached({ scrollTop: 0, scrollHeight: 900, clientHeight: 300 }, 0), false);
});

test('selection remains active outside the viewport only while the primary button is held', () => {
  assert.equal(transcriptSelectionPrimaryButtonDown(1), true);
  assert.equal(transcriptSelectionPrimaryButtonDown(3), true);
  assert.equal(transcriptSelectionPrimaryButtonDown(0), false);
  assert.equal(transcriptSelectionPrimaryButtonDown(2), false);
});

test('selection outside the transcript stays on one stable boundary', () => {
  const region = (x, y) => transcriptSelectionPointerRegion(x, y, 100, 100, 500, 500);
  assert.equal(region(300, 99), 'above');
  assert.equal(region(101, -900), 'above');
  assert.equal(region(300, 501), 'below');
  assert.equal(region(499, 1_400), 'below');
  assert.equal(region(99, 300), 'side');
  assert.equal(region(501, 300), 'side');
  assert.equal(region(300, 300), 'inside');
});

test('a pointer outside the transcript extends to the caret at the nearest edge', () => {
  const clamp = (x, y) => clampTranscriptSelectionPoint(x, y, 100, 100, 500, 500);
  // Below (through the composer): keep the column, land on the last visible line.
  assert.deepEqual(clamp(300, 900), { x: 300, y: 498 });
  // Above the window: keep the column, land on the first visible line.
  assert.deepEqual(clamp(300, -160), { x: 300, y: 102 });
  // Beside the window: keep the line, land on the row's near edge — the
  // range must not flip to the first mounted row (user: 드래그가 뒤집힘).
  assert.deepEqual(clamp(-160, 300), { x: 102, y: 300 });
  assert.deepEqual(clamp(2_000, 300), { x: 498, y: 300 });
  // Inside stays where it is.
  assert.deepEqual(clamp(300, 300), { x: 300, y: 300 });
});

test('a pointer off any row extends into the nearest row, never a boundary row', () => {
  const rows = [
    { id: 'first', top: 100, bottom: 140 },
    { id: 'middle', top: 156, bottom: 300 },
    { id: 'last', top: 316, bottom: 360 },
  ];
  const nearest = (y) => nearestTranscriptSelectionRow(rows, y)?.id;
  // Over a row: that row.
  assert.equal(nearest(200), 'middle');
  // In the gap between rows: the closer one on either side.
  assert.equal(nearest(146), 'first');
  assert.equal(nearest(152), 'middle');
  // In the scroller's padding past the last row, or clamped above the first.
  assert.equal(nearest(420), 'last');
  assert.equal(nearest(90), 'first');
  assert.equal(nearestTranscriptSelectionRow([], 200), null);
});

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

test('a touch whose row is virtualized away stops owning the transcript once its fling idles', async () => {
  const clock = { now: 100_000 };
  const mount = await mountFollowHook({ sessionKey: 'touch', clock });
  const { viewport, leaf: row } = mount;
  try {
    const touch = (clientY) => ({
      target: row,
      currentTarget: viewport,
      touches: [{ clientY }],
      changedTouches: [{ identifier: 0, clientY }],
    });
    mount.follow.handleTouchStart(touch(100));
    mount.follow.handleTouchMove(touch(160));
    clock.now += 5_000;
    assert.equal(mount.follow.hasScrollGesture(), true, 'a finger resting on the glass keeps ownership');
    row.remove();
    assert.equal(mount.follow.hasScrollGesture(), false, 'its lost touchend cannot hold ownership forever');
  } finally {
    await mount.dispose();
  }
});

test('a drag whose pressed word left the document still releases follow and owns the scroll', async () => {
  const mount = await mountFollowHook({ sessionKey: 'touch-detached', leafTag: 'mx-fade', leafId: 'word' });
  const { React, viewport, leaf: word } = mount;
  const touchEvent = (type, clientY) => {
    const event = new window.Event(type, { bubbles: true });
    Object.defineProperty(event, 'touches', { value: clientY === undefined ? [] : [{ clientY }] });
    Object.defineProperty(event, 'changedTouches', { value: [{ identifier: 0, clientY }] });
    return event;
  };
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
    assert.equal(mount.follow.followingRef.current, true, 'the reader starts at the followed tail');
    mount.follow.handleTouchStart({
      target: word,
      currentTarget: viewport,
      touches: [{ clientY: 100 }],
      changedTouches: [{ identifier: 0, clientY: 100 }],
    });
    word.remove();
    await React.act(async () => word.dispatchEvent(touchEvent('touchmove', 140)));
    assert.equal(mount.follow.hasTouchScroll(), true, 'the drag owns the transcript');
    native = 1960;
    await React.act(async () => mount.follow.handleScroll());
    assert.equal(mount.follow.followingRef.current, false, 'the scroll under the finger releases follow');
    word.dispatchEvent(touchEvent('touchend'));
    viewport.dispatchEvent(new window.Event('scrollend'));
    assert.equal(mount.follow.hasTouchScroll(), false, 'its lift and scrollend end the touch scroll');
    release();
  } finally {
    await mount.dispose();
  }
});

test('a held touch correction growing between scroll events is not read as a return to the tail', async () => {
  const mount = await mountFollowHook({ sessionKey: 'touch-hold' });
  const { React, viewport, leaf: row } = mount;
  let native = 2000;
  let held = 0;
  let content = 2400;
  try {
    Object.defineProperty(viewport, 'scrollTop', { configurable: true, get: () => native, set: () => {} });
    const release = mount.registerGeometry(viewport, {
      viewportHeight: () => 400,
      contentHeight: () => content,
      scrollTop: () => native + held,
      deviation: () => held,
    });
    await React.act(async () => mount.follow.handleScroll());
    assert.equal(mount.follow.followingRef.current, true, 'the reader starts at the tail');
    const touch = (clientY) => ({
      target: row,
      currentTarget: viewport,
      touches: [{ clientY }],
      changedTouches: [{ identifier: 0, clientY }],
    });
    mount.follow.handleTouchStart(touch(100));
    await React.act(async () => mount.follow.handleTouchMove(touch(140)));
    native = 1960;
    await React.act(async () => mount.follow.handleScroll());
    assert.equal(mount.follow.followingRef.current, false, 'the upward drag releases follow');
    native = 1950;
    held = 400;
    content = 2800;
    await React.act(async () => mount.follow.handleScroll());
    assert.equal(mount.follow.followingRef.current, false, 'a growing hold is not the reader arriving at the tail');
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

test("an arrival at the end made in one session is not the next session's: its place stands", async () => {
  const rig = await mountFollowRig({ sessionKey: 'arrival-a', startedAt: 450_000 });
  const { React, viewport, state, writes, flush, frame, advance } = rig;
  const scroll = (to) => {
    state.native = to;
    return React.act(async () => rig.follow.handleScroll());
  };
  const touch = (type, clientY) =>
    React.act(async () =>
      rig.follow[type]({
        target: viewport,
        currentTarget: viewport,
        touches: [{ clientY }],
        changedTouches: [{ identifier: 0, clientY }],
      })
    );
  try {
    await scroll(state.native);
    advance(1_000);
    await React.act(async () => rig.follow.handleWheel({ deltaY: -100, target: viewport, currentTarget: viewport }));
    await scroll(1400);
    assert.equal(rig.follow.followingRef.current, false, 'the reader left the end of A');
    advance(1_000);
    // A finger drags A back down to its end: follow waits for the lift.
    await touch('handleTouchStart', 300);
    await touch('handleTouchMove', 200);
    await scroll(state.content - rig.VIEWPORT);
    await frame();
    await flush();
    assert.equal(rig.follow.followingRef.current, false, 'not while the finger is down');
    // The pane goes on to B, whose reader is far above its end.
    writes.length = 0;
    state.content = 5000;
    state.native = 3000;
    await rig.enter('arrival-b');
    await React.act(async () => rig.follow.handleScroll());
    for (let step = 0; step < 3; step += 1) {
      await frame();
      await flush();
    }
    assert.equal(rig.follow.followingRef.current, false, "A's arrival does not take follow back in B");
    assert.deepEqual(writes, [], "B's place is not overwritten with its end");
    assert.equal(state.native, 3000);
  } finally {
    await rig.cleanup();
  }
});

test('a scroll up into the band, or one resting there, does not take follow back', async () => {
  const rig = await mountFollowRig({ sessionKey: 'band-upward', startedAt: 500_000 });
  const { React, viewport, state, writes, flush, frame, grow, advance } = rig;
  const scroll = (to) => {
    state.native = to;
    return React.act(async () => rig.follow.handleScroll());
  };
  try {
    await scroll(state.native);
    advance(1_000);
    // One notch up from the end: the reader leaves, 100px above it.
    await React.act(async () => rig.follow.handleWheel({ deltaY: -100, target: viewport, currentTarget: viewport }));
    await scroll(state.native - 100);
    assert.equal(rig.follow.followingRef.current, false, 'a single upward notch at the end releases follow');
    const reading = state.native;
    advance(1_000);
    await frame();
    await flush();
    // A scroll event with no move (a layout pass) while the view rests in the band.
    await scroll(reading);
    await grow(40);
    advance(1_000);
    await frame();
    await flush();
    assert.equal(rig.follow.followingRef.current, false, 'resting in the band without moving down keeps it released');
    assert.deepEqual(writes, [], 'nothing is written');
    assert.equal(state.native, reading, "the reader's offset is untouched");
  } finally {
    await rig.cleanup();
  }
});

test('arriving at the true bottom re-engages follow at once (a wheel) or at the lift (a finger)', async () => {
  for (const input of ['wheel', 'touch']) {
    const reader = await mountReturningReader();
    try {
      if (input === 'wheel') {
        await reader.wheel(100);
        await reader.scroll(reader.max());
        assert.equal(reader.follow.followingRef.current, true, `${input}: the arrival itself re-engages`);
      } else {
        await reader.touch.start(300);
        await reader.touch.move(200);
        await reader.scroll(reader.max());
        assert.equal(reader.follow.followingRef.current, false, `${input}: not while the finger is down`);
        await reader.touch.end();
        assert.equal(reader.follow.followingRef.current, true, `${input}: the lift at the end re-engages`);
        await reader.touch.scrollend();
      }
      // The timeline still waits out the reader's gesture before it writes.
      await reader.grow(40);
      assert.deepEqual(reader.writes, [], `${input}: nothing pushes the content under the reader's hand`);
      await reader.idle();
      await reader.grow(40);
      assert.equal(reader.native(), reader.max(), `${input}: growth is pinned once the reader is done`);
      await reader.grow(40);
      assert.equal(reader.native(), reader.max(), `${input}: and stays there`);
    } finally {
      await reader.cleanup();
    }
  }
});

test('a wheel ramp holds measured-size corrections off scrollTop until its scrolls go quiet', async () => {
  const { createTouchScrollDeviation } = await import('./transcript-list-touch-deviation.ts');
  const VIEWPORT = 400;
  const content = 4000;
  const clock = { now: 300_000 };
  let native = 2000;
  const writes = [];
  const mount = await mountFollowHook({ sessionKey: 'wheel-hold', leafTag: 'div', leafId: 'space', clock });
  const { React, viewport, leaf: space, frame } = mount;
  let deviation = null;
  let release = null;
  try {
    Object.defineProperty(viewport, 'clientHeight', { configurable: true, get: () => VIEWPORT });
    Object.defineProperty(viewport, 'scrollHeight', { configurable: true, get: () => content });
    Object.defineProperty(viewport, 'scrollTop', {
      configurable: true,
      get: () => native,
      set: (value) => {
        writes.push(value);
        native = value;
      },
    });
    deviation = createTouchScrollDeviation({
      getViewport: () => viewport,
      getSpacer: () => space,
      hasTouchScroll: () => mount.follow.holdsScrollCorrections(),
      clampAtEdge: () => mount.follow.touchHoldsCorrections(),
      markProgrammaticScroll: (top, intended) => mount.follow.markProgrammaticScroll(top, intended),
    });
    release = mount.registerGeometry(viewport, {
      viewportHeight: () => VIEWPORT,
      contentHeight: () => content,
      scrollTop: () => native,
      deviation: () => deviation.amount(),
    });
    await React.act(async () => mount.follow.handleScroll());
    // The reader wheels up; a row measured into view above grows by 30px.
    clock.now += 1_000;
    await React.act(async () => mount.follow.handleWheel({ deltaY: -100, target: viewport, currentTarget: viewport }));
    assert.equal(mount.follow.holdsScrollCorrections(), true, 'the wheel owns the viewport');
    native -= 60;
    await React.act(async () => mount.follow.handleScroll());
    assert.equal(deviation.hold(native + 30), true, 'its correction is held');
    assert.equal(space.style.transform, 'translateY(-30px)', 'as a row offset');
    assert.equal(space.style.marginBottom, '-30px', 'and the native end moves up with the lifted rows');
    // The ramp keeps scrolling past the wheel window; it still owns the viewport.
    for (let step = 0; step < 4; step += 1) {
      clock.now += 120;
      native -= 20;
      await React.act(async () => mount.follow.handleScroll());
      await frame();
    }
    assert.equal(mount.follow.holdsScrollCorrections(), true, 'scrolls of the ramp extend the hold');
    assert.deepEqual(writes, [], 'no scrollTop write during the wheel scroll');
    // Quiet: the held correction lands as one write.
    const settledAt = native + 30;
    clock.now += 300;
    assert.equal(mount.follow.holdsScrollCorrections(), false, 'the hold ends once the ramp is quiet');
    await frame();
    assert.deepEqual(writes, [settledAt], 'one write lands the held correction');
    assert.equal(space.style.transform, '');
    assert.equal(space.style.marginBottom, '');
    // A later scroll that is no wheel (scrollbar, keyboard) holds nothing.
    clock.now += 50;
    native -= 40;
    await React.act(async () => mount.follow.handleScroll());
    assert.equal(mount.follow.holdsScrollCorrections(), false, 'a later non-wheel scroll does not revive the hold');
  } finally {
    release?.();
    deviation?.cancel();
    await mount.dispose();
  }
});

test('a wheel that keeps turning at the top lands the history held above it', async () => {
  const { createTouchScrollDeviation } = await import('./transcript-list-touch-deviation.ts');
  const clock = { now: 300_000 };
  let native = 40;
  const writes = [];
  const mount = await mountFollowHook({ sessionKey: 'wheel-top', leafTag: 'div', leafId: 'space', clock });
  const { React, viewport, leaf: space, frame } = mount;
  let deviation = null;
  try {
    Object.defineProperty(viewport, 'clientHeight', { configurable: true, get: () => 400 });
    Object.defineProperty(viewport, 'scrollHeight', { configurable: true, get: () => 4000 });
    Object.defineProperty(viewport, 'scrollTop', {
      configurable: true,
      get: () => native,
      set: (value) => {
        writes.push(value);
        native = value;
      },
    });
    deviation = createTouchScrollDeviation({
      getViewport: () => viewport,
      getSpacer: () => space,
      hasTouchScroll: () => mount.follow.holdsScrollCorrections(),
      clampAtEdge: () => mount.follow.touchHoldsCorrections(),
      markProgrammaticScroll: (top, intended) => mount.follow.markProgrammaticScroll(top, intended),
    });
    const wheelUp = () =>
      React.act(async () => mount.follow.handleWheel({ deltaY: -100, target: viewport, currentTarget: viewport }));
    await React.act(async () => mount.follow.handleScroll());
    clock.now += 1_000;
    await wheelUp();
    // A page of history arrives above the reader while the wheel scrolls: its 900px are held as a row offset.
    assert.equal(deviation.hold(native + 900), true);
    await frame();
    assert.deepEqual(writes, [], 'held while the wheel still has room to scroll');
    // The wheel reaches native 0 and keeps turning there: no scroll event comes any more.
    native = 0;
    for (let notch = 0; notch < 3; notch += 1) {
      clock.now += 40;
      await wheelUp();
    }
    assert.equal(mount.follow.holdsScrollCorrections(), true, 'the wheel still owns the viewport');
    await frame();
    assert.deepEqual(writes, [900], 'the held history lands, so the wheel can scroll into it');
    assert.equal(space.style.transform, '');
  } finally {
    deviation?.cancel();
    await mount.dispose();
  }
});

test('a touch scroll owns the transcript from its drag until scrollend ends the fling, and off iOS holds no corrections', async () => {
  const mount = await mountFollowHook({ sessionKey: 'touch-latch' });
  const { viewport, leaf: row } = mount;
  try {
    const touch = (clientY) => ({
      target: row,
      currentTarget: viewport,
      touches: [{ clientY }],
      changedTouches: [{ identifier: 0, clientY }],
    });
    mount.follow.handleTouchStart(touch(100));
    assert.equal(mount.follow.hasTouchScroll(), false, 'a tap alone owns nothing');
    mount.follow.handleTouchMove(touch(160));
    assert.equal(mount.follow.hasTouchScroll(), true, 'the drag owns the transcript');
    // Off iOS WebKit (Android, a desktop touchscreen) a touch fling keeps its
    // momentum through a scrollTop write: nothing is held off the native
    // offset, so the scroll range always includes history landed above.
    assert.equal(mount.follow.holdsScrollCorrections(), false, 'the drag holds no corrections');
    assert.equal(mount.follow.touchHoldsCorrections(), false, 'no touch hold');
    mount.follow.handleTouchEnd(lift());
    assert.equal(mount.follow.hasTouchScroll(), true, 'the fling keeps it after the finger lifts');
    assert.equal(mount.follow.holdsScrollCorrections(), false, 'and its fling holds nothing either');
    viewport.dispatchEvent(new window.Event('scrollend'));
    assert.equal(mount.follow.hasTouchScroll(), false, 'scrollend ends it');
  } finally {
    await mount.dispose();
  }
});

test('a tap after a drag that got no scrollend owns the transcript only while the finger is down', async () => {
  const clock = { now: 100_000 };
  const mount = await mountFollowHook({ sessionKey: 'touch-edge-drag', clock });
  const { viewport, leaf: row } = mount;
  try {
    const touch = (clientY) => ({
      target: row,
      currentTarget: viewport,
      touches: [{ clientY }],
      changedTouches: [{ identifier: 0, clientY }],
    });
    // A drag against the tail: nothing scrolls, so no scrollend ever closes it.
    mount.follow.handleTouchStart(touch(300));
    mount.follow.handleTouchMove(touch(200));
    mount.follow.handleTouchEnd(lift());
    clock.now += 2_000;
    assert.equal(mount.follow.hasScrollGesture(), false, 'the drag has idled out');
    // A tap on an expander: the fold it starts must reach the end pin at once.
    mount.follow.handleTouchStart(touch(300));
    assert.equal(mount.follow.hasScrollGesture(), true, 'the finger on the glass owns the transcript');
    mount.follow.handleTouchEnd(lift());
    clock.now += 16;
    assert.equal(mount.follow.hasScrollGesture(), false, 'the lift hands the tail back');
  } finally {
    await mount.dispose();
  }
});

/** A touch event on the transcript: `touches` lists every contact on the page,
 *  `changedTouches` the ones this event started or ended. */
const contactEvent = (target, viewport, touches, changed) => ({
  target,
  currentTarget: viewport,
  touches: touches.map(([identifier, clientY]) => ({ identifier, clientY })),
  changedTouches: changed.map(([identifier, clientY]) => ({ identifier, clientY })),
});

test('a transcript finger lifted while a composer finger stays down ends the reader gesture', async () => {
  const clock = { now: 100_000 };
  const mount = await mountFollowHook({ sessionKey: 'touch-composer-finger', clock });
  const { viewport, leaf: row } = mount;
  try {
    mount.follow.handleTouchStart(contactEvent(row, viewport, [[0, 300]], [[0, 300]]));
    // The composer finger (1) lands outside the transcript: none of its events reach it.
    assert.equal(mount.follow.hasScrollGesture(), true, 'the transcript finger owns the transcript');
    mount.follow.handleTouchEnd(contactEvent(row, viewport, [[1, 800]], [[0, 300]]));
    clock.now += 16;
    assert.equal(mount.follow.hasScrollGesture(), false, "the transcript's own last lift ends it");
  } finally {
    await mount.dispose();
  }
});

test('two transcript fingers on different rows: one lifted keeps the reader gesture, the second ends it', async () => {
  const clock = { now: 100_000 };
  const mount = await mountFollowHook({ sessionKey: 'touch-two-rows', clock });
  const { viewport, leaf: row } = mount;
  const other = row.ownerDocument.createElement('p');
  row.parentElement.append(other);
  try {
    mount.follow.handleTouchStart(contactEvent(row, viewport, [[0, 300]], [[0, 300]]));
    mount.follow.handleTouchStart(
      contactEvent(
        other,
        viewport,
        [
          [0, 300],
          [1, 400],
        ],
        [[1, 400]]
      )
    );
    mount.follow.handleTouchEnd(contactEvent(row, viewport, [[1, 400]], [[0, 300]]));
    clock.now += 2_000;
    assert.equal(mount.follow.hasScrollGesture(), true, 'the finger still on the transcript owns it');
    mount.follow.handleTouchEnd(contactEvent(other, viewport, [], [[1, 400]]));
    clock.now += 16;
    assert.equal(mount.follow.hasScrollGesture(), false, 'the second lift ends it');
  } finally {
    await mount.dispose();
  }
});

const IPHONE = {
  userAgent:
    'Mozilla/5.0 (iPhone; CPU iPhone OS 18_0 like Mac OS X) AppleWebKit/605.1.15 (KHTML, like Gecko) Version/18.0 Mobile/15E148 Safari/604.1',
  platform: 'iPhone',
  maxTouchPoints: 5,
};

/** The follow hook over a 400 px viewport whose native offset the test owns,
 *  with the list's correction hold wired to it as TranscriptList wires it.
 *  `navigator` sets the engine (a touch hold exists on iOS WebKit only). */
async function touchHoldHarness(sessionKey, startTop, navigator) {
  const { createTouchScrollDeviation } = await import('./transcript-list-touch-deviation.ts');
  const state = {
    now: 700_000,
    native: startTop,
    writes: [],
    get follow() {
      return mount.follow;
    },
  };
  const mount = await mountFollowHook({ sessionKey, leafTag: 'div', leafId: 'space', clock: state, navigator });
  const { React, leaf: space, viewport, frame } = mount;
  Object.defineProperty(viewport, 'clientHeight', { configurable: true, get: () => 400 });
  Object.defineProperty(viewport, 'scrollHeight', { configurable: true, get: () => 40_400 });
  Object.defineProperty(viewport, 'scrollTop', {
    configurable: true,
    get: () => state.native,
    set: (value) => {
      state.writes.push(value);
      state.native = Math.max(0, value);
    },
  });
  const deviation = createTouchScrollDeviation({
    getViewport: () => viewport,
    getSpacer: () => space,
    hasTouchScroll: () => state.follow.holdsScrollCorrections(),
    clampAtEdge: () => state.follow.touchHoldsCorrections(),
    markProgrammaticScroll: (top, intended) => state.follow.markProgrammaticScroll(top, intended),
  });
  const release = mount.registerGeometry(viewport, {
    viewportHeight: () => 400,
    contentHeight: () => 40_000,
    scrollTop: () => state.native,
    deviation: () => deviation.amount(),
  });
  const touch = (clientY) => ({
    target: space,
    currentTarget: viewport,
    touches: [{ clientY }],
    changedTouches: [{ identifier: 0, clientY }],
  });
  /** One momentum frame: the native offset moves, its scroll event runs
   *  (the list's offset observer lands an edge hold first), a frame passes. */
  const scroll = async (delta) => {
    state.now += 16;
    state.native += delta;
    deviation.landAtEdge();
    await React.act(async () => state.follow.handleScroll());
    await frame();
  };
  await React.act(async () => state.follow.handleScroll());
  return {
    state,
    space,
    viewport,
    deviation,
    frame,
    scroll,
    drag: async () => {
      await React.act(async () => {
        state.follow.handleTouchStart(touch(100));
        state.follow.handleTouchMove(touch(160));
      });
      await scroll(-60);
      state.follow.handleTouchEnd(lift());
    },
    touchStart: () => React.act(async () => state.follow.handleTouchStart(touch(300))),
    async dispose() {
      release();
      deviation.cancel();
      await mount.dispose();
    },
  };
}

// Chromium keeps a touch fling's momentum through a scrollTop write, so off iOS WebKit a landing page is written
// at once and the fling carries on into it.
test('an Android touch fling writes a page landed above it at once and flings on into the page', async () => {
  const harness = await touchHoldHarness('android-edge', 1_400);
  const { state, space, deviation } = harness;
  try {
    await harness.drag();
    // Older history (5,000 px) lands above the reader mid-fling.
    assert.equal(deviation.hold(state.native + 5_000), false, 'the landing is not held under the fling');
    // The list's scroll writer lands it natively (transcriptScrollTo).
    harness.viewport.scrollTop = state.native + 5_000;
    assert.equal(space.style.transform, '', 'no row offset');
    // The same momentum keeps going: it passes the old first row (5,000).
    for (let step = 0; step < 30; step += 1) await harness.scroll(-80);
    assert.equal(state.native, 3_940, 'the fling carries on past the old top into the page');
    assert.equal(deviation.amount(), 0);
    // A row measured into view mid-fling is written at once too.
    assert.equal(deviation.hold(state.native + 30), false, 'a measured-size correction is not held either');
  } finally {
    await harness.dispose();
  }
});

// iOS WebKit: a touch while a hold is pending keeps holding (away from native
// 0), and so does the finger's release for a moment — a lifted finger may
// still start a fling.
test('a touch after the fling stopped keeps a pending hold until the finger has been off for a moment', async () => {
  const harness = await touchHoldHarness('ios-retouch', 8_000, IPHONE);
  const { state, space, viewport, deviation } = harness;
  try {
    await harness.drag();
    for (let step = 0; step < 12; step += 1) await harness.scroll(-80);
    assert.equal(deviation.hold(state.native + 30), true);
    const settledAt = state.native + 30;
    viewport.dispatchEvent(new window.Event('scrollend'));
    await harness.touchStart();
    for (let step = 0; step < 3; step += 1) await harness.frame();
    assert.deepEqual(state.writes, [], 'the new touch postpones the landing');
    state.now += 2_000;
    await harness.frame();
    assert.deepEqual(state.writes, [], 'a resting finger keeps holding');
    state.follow.handleTouchEnd(lift());
    await harness.frame();
    assert.deepEqual(state.writes, [], 'a finger lifted a moment ago keeps holding');
    assert.equal(space.style.transform, 'translateY(-30px)');
    state.now += 160;
    await harness.frame();
    assert.deepEqual(state.writes, [settledAt], 'then the hold lands as one write');
  } finally {
    await harness.dispose();
  }
});

test('a hold waits out a rubber-band overscroll before it lands', async () => {
  const harness = await touchHoldHarness('touch-bounce', 39_600, IPHONE);
  const { state, viewport, deviation } = harness;
  try {
    await harness.drag();
    for (let step = 0; step < 12; step += 1) await harness.scroll(-10);
    // A row above shrinks mid-fling, then the fling bounces past the end.
    assert.equal(deviation.hold(state.native - 30), true);
    state.native = 40_060;
    state.now += 1_000;
    viewport.dispatchEvent(new window.Event('scrollend'));
    for (let step = 0; step < 3; step += 1) await harness.frame();
    assert.deepEqual(state.writes, [], 'nothing lands while the offset is past the end');
    state.native = 40_000;
    await harness.frame();
    assert.deepEqual(state.writes, [39_970], 'the bounce settled: the hold lands');
  } finally {
    await harness.dispose();
  }
});
