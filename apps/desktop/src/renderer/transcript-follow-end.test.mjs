import assert from 'node:assert/strict';
import test from 'node:test';

import { lift, mountFollowHook, tailHarness } from './test-support/transcript-follow-harness.mjs';

async function endHarness(sessionKey, { pane = '' } = {}) {
  const observers = new Set();
  class ContentObserver {
    constructor(callback) {
      this.callback = callback;
      observers.add(this);
    }
    observe() {}
    unobserve() {}
    disconnect() {
      observers.delete(this);
    }
  }
  const state = { native: 2000, content: 2400, now: 900_000, restores: 0, anchors: [] };
  const mount = await mountFollowHook({
    sessionKey,
    clock: state,
    pane,
    globals: { ResizeObserver: ContentObserver },
    hookOptions: {
      scrollToEndRef: { current: () => (state.restores += 1) },
      setAnchorBottomRef: { current: (bottom) => state.anchors.push(bottom) },
    },
  });
  const { React, viewport } = mount;
  Object.defineProperty(viewport, 'scrollTop', { configurable: true, get: () => state.native, set: () => {} });
  const release = mount.registerGeometry(viewport, {
    viewportHeight: () => 400,
    contentHeight: () => state.content,
    scrollTop: () => state.native,
    deviation: () => 0,
  });
  await React.act(async () => mount.follow.handleScroll());
  await mount.frame();
  state.now += 1_000;
  return {
    state,
    viewport,
    get follow() {
      return mount.follow;
    },
    enter: mount.enter,
    frame: mount.frame,
    act: (callback) => React.act(callback),
    /** A scroll event at `top`, then a frame. */
    scroll: async (top) => {
      state.native = top;
      await React.act(async () => mount.follow.handleScroll());
      await mount.frame();
    },
    resize: async (content) => {
      state.content = content;
      await React.act(async () => {
        for (const observer of [...observers]) observer.callback([]);
      });
      await mount.frame();
    },
    /** The jump control and follow as the reader sees them. */
    shown: () => ({ following: mount.follow.following, jump: mount.follow.showJump }),
    dispose: async () => {
      release();
      await mount.dispose();
    },
  };
}

test('the jump control shows exactly when the end is not kept: 0, 1, 100 and 300px from it, with follow on, off and held', async () => {
  const h = await endHarness('jump-control');
  try {
    const seen = {};
    for (const distance of [0, 1, 100, 300]) {
      await h.resize(2400 + distance);
      await h.act(async () => h.follow.arm());
      await h.frame();
      seen[`on ${distance}`] = h.shown();
      await h.act(async () => h.follow.handleSelectionHold(true));
      await h.frame();
      seen[`held ${distance}`] = h.shown();
      await h.act(async () => h.follow.handleSelectionHold(false));
      await h.act(async () => h.follow.pause());
      await h.frame();
      seen[`off ${distance}`] = h.shown();
    }
    const kept = { following: true, jump: false };
    // A held selection keeps the end unwritten: follow says so as the jump control does, never one without the other.
    const held = { following: false, jump: false };
    assert.deepEqual(seen, {
      'on 0': kept,
      'held 0': held,
      // Standing at the end is following: let go there, the view takes follow back.
      'off 0': kept,
      'on 1': kept,
      'held 1': held,
      'off 1': kept,
      'on 100': kept,
      'held 100': { following: false, jump: true },
      'off 100': { following: false, jump: true },
      'on 300': kept,
      'held 300': { following: false, jump: true },
      'off 300': { following: false, jump: true },
    });
  } finally {
    await h.dispose();
  }
});

test('the distance changing with no scroll event: into the band shows the jump control, onto the end follows again', async () => {
  const h = await endHarness('resize-band');
  const { state } = h;
  try {
    // The reader scrolls 600px up, then back down to 400px above the end: outside the band, so still let go.
    await h.act(async () => h.follow.handleWheel({ deltaY: -100, target: h.viewport, currentTarget: h.viewport }));
    await h.scroll(1400);
    state.now += 1_000;
    await h.act(async () => h.follow.handleWheel({ deltaY: 100, target: h.viewport, currentTarget: h.viewport }));
    await h.scroll(1600);
    state.now += 1_000;
    await h.frame();
    assert.deepEqual(h.shown(), { following: false, jump: true });
    // A row below folds: the end comes 100px below the view, though the reader did not scroll there.
    await h.resize(2100);
    assert.deepEqual(
      h.shown(),
      { following: false, jump: true },
      'in the band: the jump control says the end is not kept'
    );
    // A scroll event that moves nothing (a layout pass) does not count as the reader coming back.
    await h.scroll(1600);
    assert.deepEqual(h.shown(), { following: false, jump: true }, 'resting in the band is not coming back');
    // The timeline writes the view down into the band: not the reader either.
    await h.resize(2400);
    h.follow.markProgrammaticScroll(1850);
    await h.scroll(1850);
    state.now += 1_000;
    await h.scroll(1850);
    assert.deepEqual(
      h.shown(),
      { following: false, jump: true },
      "the timeline's own write is not the reader coming back"
    );
    // The dock closes and the window grows: the view stands at the end. It follows, and nothing is shown.
    await h.resize(2250);
    assert.deepEqual(h.shown(), { following: true, jump: false }, 'standing at the end is following');
  } finally {
    await h.dispose();
  }
});

test('a search hit opened from the end: follow waits while the place is opened, then the view at the end follows and one in the band shows the jump control', async () => {
  const { openReaderPlace, voidReaderPlace } = await import('./transcript-list-reader-place.ts');
  const h = await endHarness('hit-session', { pane: 'hit-pane' });
  const { state } = h;
  try {
    // useTranscriptJump: the pane leaves the tail and the list is handed the hit's place.
    await h.act(async () => {
      h.follow.pause();
      openReaderPlace('hit-pane', 'hit-session', { position: 'p1', top: 'center' });
    });
    for (let frame = 0; frame < 3; frame += 1) await h.frame();
    assert.deepEqual(
      h.shown(),
      { following: false, jump: false },
      'the place being opened is the reader’s, still in flight'
    );
    // The hit's row lies at the end: the list puts the reader there (the place is taken).
    await h.act(async () => voidReaderPlace('hit-pane', 'hit-session'));
    await h.scroll(2000);
    assert.deepEqual(h.shown(), { following: true, jump: false }, 'a hit at the end follows');
    // A hit centred 100px above the end.
    await h.act(async () => {
      h.follow.pause();
      openReaderPlace('hit-pane', 'hit-session', { position: 'p2', top: 'center' });
    });
    h.follow.markProgrammaticScroll(1900);
    await h.scroll(1900);
    await h.act(async () => voidReaderPlace('hit-pane', 'hit-session'));
    state.now += 1_000;
    await h.scroll(1900);
    assert.deepEqual(h.shown(), { following: false, jump: true }, 'a hit in the band shows the jump control');
  } finally {
    await h.dispose();
  }
});

test('entering another session starts with no selection hold: its end is anchored from the entry', async () => {
  const h = await endHarness('held-before');
  const { state } = h;
  try {
    await h.act(async () => h.follow.handleSelectionHold(true));
    assert.equal(state.anchors.at(-1), false, 'the selection holds the end');
    // The pane enters another session; its arm runs before the old list lets go of its selection.
    await h.enter('entered');
    await h.act(async () => h.follow.arm());
    assert.equal(state.anchors.at(-1), true, 'the entered session is anchored at its end');
    // The old list's late report of its selection ending changes nothing.
    await h.act(async () => h.follow.handleSelectionHold(false));
    assert.equal(state.anchors.at(-1), true);
    assert.deepEqual(h.shown(), { following: true, jump: false });
  } finally {
    await h.dispose();
  }
});

test('a pressed scrollbar stays held past 15s and ends when its lost release is observed: corrections land, and a view at the end follows', async () => {
  const harness = await tailHarness('lost-thumb');
  const { state } = harness;
  try {
    await harness.pressBar();
    // Let go at the end under the held thumb: the press is the reader's, in flight.
    await harness.act(async () => state.hook.pause());
    state.now += 16_000;
    await harness.frame();
    assert.equal(state.hook.holdsScrollCorrections(), true, 'a thumb held past 15s is still held');
    assert.equal(state.hook.followingRef.current, false, 'the view at the end waits for the thumb');
    // The release happened outside the window; the returning pointer arrives without the primary button.
    await harness.act(async () => window.dispatchEvent(new window.MouseEvent('pointermove', { buttons: 0 })));
    state.now += 1_000;
    await harness.frame();
    assert.equal(state.hook.holdsScrollCorrections(), false, 'the press ends when the unpressed pointer returns');
    assert.equal(state.hook.followingRef.current, true, 'and the view at the end follows again');
  } finally {
    await harness.dispose();
  }
});

test('a thumb dragged down to the bottom takes follow back when let go, not while held and not 150px above', async () => {
  const harness = await tailHarness('thumb-into-band');
  const { state } = harness;
  try {
    await harness.pauseAt(1400);
    state.now += 1_000;
    await harness.pressBar();
    state.now += 50;
    await harness.scroll(1850);
    await harness.act(async () => window.dispatchEvent(new window.Event('pointerup')));
    assert.equal(state.hook.followingRef.current, false, 'let go 150px above the end: stays unpinned');
    state.now += 100;
    await harness.pressBar();
    state.now += 50;
    await harness.scroll(1998);
    assert.equal(state.hook.followingRef.current, false, 'held at the bottom: not yet');
    const before = state.restores;
    await harness.act(async () => window.dispatchEvent(new window.Event('pointerup')));
    assert.equal(state.hook.followingRef.current, true, 'let go at the bottom: follow is taken back');
    assert.equal(state.restores, before + 1, 'and the end is asked for');
  } finally {
    await harness.dispose();
  }
});

test('a selection autoscroll released over the composer ends its press there: scrolling back to the bottom follows again', async () => {
  const harness = await tailHarness('selection-release-outside');
  const { state, row } = harness;
  const composer = document.createElement('div');
  document.body.appendChild(composer);
  try {
    await harness.pauseAt(1400);
    state.now += 1_000;
    await harness.pointerDown(row);
    await harness.act(async () => state.hook.handleSelectionAutoScroll(8));
    state.now += 50;
    await harness.act(async () => composer.dispatchEvent(new window.Event('pointerup', { bubbles: true })));
    state.now += 1_000;
    await harness.scroll(1850);
    assert.equal(state.hook.followingRef.current, false, '150px above bottom does not snap follow back');
    await harness.scroll(2000);
    assert.equal(
      state.hook.followingRef.current,
      true,
      'the press ended at its release: reaching bottom takes follow back'
    );
  } finally {
    composer.remove();
    await harness.dispose();
  }
});

test('returning to bottom during streaming clears stale upward wheel input so a layout clamp stays pinned', async () => {
  const harness = await tailHarness('streaming-bottom-return');
  const { state } = harness;
  try {
    harness.wheel({ deltaY: -120 });
    await harness.scroll(1400);
    assert.equal(state.hook.followingRef.current, false, 'scrolled up');
    // Immediately return to bottom within the wheelUpRecent window via resume/jump.
    state.now += 50;
    await harness.act(async () => state.hook.resume());
    assert.equal(state.hook.followingRef.current, true, 're-pinned at bottom');
    // Streaming layout clamp moves scrollTop up by 3px right after re-pinning without any new upward input.
    state.now += 20;
    await harness.scroll(1997);
    assert.equal(
      state.hook.followingRef.current,
      true,
      'stale upward input was cleared, so clamp restores instead of unpinning'
    );
  } finally {
    await harness.dispose();
  }
});

test('holding thumb at the bottom while streaming appends height before pointer release still pins cleanly', async () => {
  const harness = await tailHarness('thumb-held-during-stream');
  const { state } = harness;
  try {
    await harness.pauseAt(1400);
    state.now += 1_000;
    await harness.pressBar();
    state.now += 50;
    // Reader drags thumb all the way to the current bottom (2000).
    await harness.scroll(2000);
    assert.equal(state.hook.followingRef.current, false, 'held at bottom: waits for pointer release');
    // Before rAF or pointerup, a streamed row appends 120px to the transcript.
    state.content += 120;
    const before = state.restores;
    await harness.act(async () => window.dispatchEvent(new window.Event('pointerup')));
    assert.equal(state.hook.followingRef.current, true, 'releasing preserves recorded bottom arrival and pins');
    assert.equal(state.restores, before + 1, 'pin restores to the newly grown bottom');
  } finally {
    await harness.dispose();
  }
});

test('reversing a held drag after streaming growth does not snap back to bottom on release', async () => {
  const harness = await tailHarness('thumb-reverse-after-growth');
  const { state } = harness;
  try {
    await harness.pauseAt(1400);
    await harness.frame();
    state.now += 1_000;
    await harness.pressBar();
    state.now += 50;
    // Thumb reaches the bottom (2000).
    await harness.scroll(2000);
    // Streaming appends 120px (new bottom 2120) before the first rAF runs.
    state.content += 120;
    await harness.frame();
    // Reader drags further down to 2080, then deliberately reverses up to 2050.
    state.now += 50;
    await harness.scroll(2080);
    state.now += 50;
    await harness.scroll(2050);
    const before = state.restores;
    // Reader releases the thumb and waits past the gesture window so idle settle runs.
    await harness.act(async () => window.dispatchEvent(new window.Event('pointerup')));
    state.now += 1_000;
    await harness.frame();
    await harness.frame();
    assert.equal(state.hook.followingRef.current, false, 'deliberate reversal from 2080 to 2050 does not rearm follow');
    assert.equal(state.restores, before, 'idle callback does not snap back to 2120');
    assert.equal(state.hook.showJump, true, 'jump control stays visible at 2050');
  } finally {
    await harness.dispose();
  }
});

test('a touch drag and a run of wheel notches each resolve their scroller once, where they begin', async () => {
  const harness = await tailHarness('gesture-scroller');
  const { state, viewport } = harness;
  const realStyle = window.getComputedStyle;
  let styleReads = 0;
  window.getComputedStyle = (...args) => {
    styleReads += 1;
    return realStyle.apply(window, args);
  };
  try {
    let blockTop = 400;
    let blockReads = 0;
    const block = document.createElement('div');
    block.style.overflowY = 'auto';
    Object.defineProperty(block, 'scrollHeight', { value: 900 });
    Object.defineProperty(block, 'clientHeight', { value: 300 });
    Object.defineProperty(block, 'scrollTop', {
      get: () => {
        blockReads += 1;
        return blockTop;
      },
    });
    const line = document.createElement('span');
    block.appendChild(line);
    viewport.appendChild(block);
    const touch = (clientY) => ({
      target: line,
      currentTarget: viewport,
      touches: [{ clientY }],
      changedTouches: [{ identifier: 0, clientY }],
    });
    await harness.act(async () => state.hook.handleTouchStart(touch(100)));
    const atStart = styleReads;
    assert.ok(atStart > 0, 'the touch start resolves its scroller');
    blockReads = 0;
    for (const y of [110, 120, 130, 140]) await harness.act(async () => state.hook.handleTouchMove(touch(y)));
    assert.equal(styleReads, atStart, 'no move of the drag reads style again');
    assert.equal(blockReads, 4, 'each move reads only the block’s offset');
    assert.equal(state.hook.hasTouchScroll(), false, 'the block takes the drag');
    blockTop = 0;
    await harness.act(async () => state.hook.handleTouchMove(touch(150)));
    assert.equal(state.hook.hasTouchScroll(), true, 'at its top the drag reaches the transcript');
    await harness.act(async () => state.hook.handleTouchEnd(lift()));
    await harness.rearm();
    blockTop = 400;
    const beforeWheel = styleReads;
    harness.wheel({ deltaY: -120, target: line });
    const firstNotch = styleReads;
    assert.ok(firstNotch > beforeWheel, 'the first notch resolves its scroller');
    for (let notch = 0; notch < 3; notch += 1) {
      state.now += 16;
      harness.wheel({ deltaY: -120, target: line });
    }
    assert.equal(styleReads, firstNotch, 'the later notches of the run read no style');
    assert.equal(state.hook.followingRef.current, true, 'the block takes the run');
    // A run that begins over no scroller reads nothing on its later notches.
    state.now += 1_000;
    harness.wheel({ deltaY: 120, target: harness.row });
    const overText = styleReads;
    for (let notch = 0; notch < 3; notch += 1) {
      state.now += 16;
      harness.wheel({ deltaY: 120, target: harness.row });
    }
    assert.equal(styleReads, overText, 'its later notches read no style');
  } finally {
    window.getComputedStyle = realStyle;
    await harness.dispose();
  }
});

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

test('a scrollbar thumb held at the end past 15s stays held unwritten and restores follow on release', async () => {
  const harness = await tailHarness('bar-hold-long');
  const { state, viewport } = harness;
  Object.defineProperty(viewport, 'clientHeight', { configurable: true, value: 400 });
  Object.defineProperty(viewport, 'scrollHeight', { configurable: true, get: () => state.content });
  try {
    await harness.pressBar();
    const beforeRelease = state.restores;
    // Hold for 16s (and longer) while streaming grows the transcript: no cap expires the hold and no write fires.
    state.now += 16_000;
    state.content = 3200;
    await harness.frame();
    assert.equal(state.hook.following, false, 'still held unwritten past 15s');
    assert.equal(state.hook.holdsScrollCorrections(), true, 'still holds scroll corrections past 15s');
    assert.equal(state.hook.hasScrollGesture(), true, 'still owns scroll gesture past 15s');
    // Even if another hold source collapses while the thumb is still pressed past 15s, end writes stay suppressed.
    await harness.act(async () => state.hook.handleSelectionHold(true));
    await harness.act(async () => state.hook.handleSelectionHold(false));
    state.now += 45_000;
    state.content = 3600;
    await harness.frame();
    assert.equal(state.hook.following, false, 'still held unwritten after a minute');
    assert.equal(state.restores, beforeRelease, 'no end-pin write during hold however long it lasts');
    // Releasing the thumb restores follow and writes the new end.
    await harness.act(async () => window.dispatchEvent(new window.Event('pointerup')));
    assert.equal(state.hook.following, true, 'releasing after >15s restores following');
    assert.equal(state.hook.followingRef.current, true, 'follow stays armed');
    assert.equal(state.restores, beforeRelease + 1, 'the new streamed end is written on release');
    // Holding past 15s and then dragging up still unpins cleanly instead of snapping back.
    await harness.scroll(3200);
    await harness.pressBar();
    state.now += 16_000;
    state.content = 4000;
    const beforeUp = state.restores;
    await harness.scroll(2800);
    assert.equal(state.hook.followingRef.current, false, 'dragging up after >15s hold still releases follow');
    await harness.act(async () => window.dispatchEvent(new window.Event('pointerup')));
    assert.equal(state.hook.following, false, 'stays unpinned on release');
    assert.equal(state.restores, beforeUp, 'no snap-back write');
  } finally {
    await harness.dispose();
  }
});

test('a quick scrollbar drag away released before its scroll event turns follow off without snapping back', async () => {
  const harness = await tailHarness('bar-quick-drag-pending-scroll');
  const { state, viewport } = harness;
  Object.defineProperty(viewport, 'clientHeight', { configurable: true, value: 400 });
  Object.defineProperty(viewport, 'scrollHeight', { configurable: true, get: () => state.content });
  try {
    for (const release of [
      () => window.dispatchEvent(new window.Event('pointerup')),
      () => state.hook.handlePointerUp(),
      () => window.dispatchEvent(new window.Event('blur')),
    ]) {
      await harness.rearm();
      await harness.scroll(2000);
      assert.equal(state.hook.following, true);
      await harness.pressBar();
      const before = state.restores;
      // Native scrollTop moved up, but the async scroll event has not been delivered yet.
      state.native = 1600;
      await harness.act(async () => release());
      assert.equal(state.hook.followingRef.current, false, 'pending upward displacement turns follow off on release');
      assert.equal(state.hook.following, false, 'rendered following stays off');
      assert.equal(state.restores, before, 'nothing snaps back to the end on release');
      // The delayed scroll event arrives after release: still unpinned, no snap-back.
      await harness.scroll(1600);
      assert.equal(state.hook.followingRef.current, false, 'delayed scroll event keeps follow off');
      assert.equal(state.restores, before, 'no snap-back after delayed scroll event');
    }
  } finally {
    await harness.dispose();
  }
});
