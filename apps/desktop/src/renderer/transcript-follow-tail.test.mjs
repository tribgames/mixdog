import assert from 'node:assert/strict';
import test from 'node:test';

import { installTestDom } from './test-support/test-dom.mjs';
import { lift, mountFollowRig, tailHarness } from './test-support/transcript-follow-harness.mjs';

test('small upward moves of the reader keep a followed view, and scrolling on past a line of text leaves it', async () => {
  const harness = await tailHarness('resting-gap');
  const { state } = harness;
  try {
    // The followed view rests 2px short of the end, as a zoomed or freshly grown list leaves it.
    state.content = 2402;
    await harness.scroll(2000);
    assert.equal(state.hook.followingRef.current, true);
    harness.wheel({ deltaY: -1 });
    await harness.scroll(1999);
    assert.equal(state.hook.followingRef.current, true, 'one pixel from where follow held the view is not a leave');
    harness.wheel({ deltaY: -10 });
    await harness.scroll(1989);
    assert.equal(state.hook.followingRef.current, true, 'nor is a nudge shorter than a line of text');
    harness.wheel({ deltaY: -20 });
    await harness.scroll(1969);
    assert.equal(state.hook.followingRef.current, false, 'scrolling on past a line of text is');
    // The reply grows and follow pins the new end; the reader's notch lands before the pin's scroll event.
    await harness.rearm();
    await harness.scroll(2000);
    state.content = 2500;
    await harness.act(async () => state.hook.markProgrammaticScroll(2100, 2100));
    harness.wheel({ deltaY: -100 });
    await harness.scroll(2060);
    assert.equal(state.hook.followingRef.current, false, 'a notch that undid part of a pin is still a notch');
  } finally {
    await harness.dispose();
  }
});

test('a wheel releases follow only through the scroll its vertical upward notch makes the transcript itself take, not one a scroller inside it with room takes', async () => {
  const harness = await tailHarness('wheel-intent');
  const { state } = harness;
  try {
    // Pinch-zoom and a mostly-sideways swipe are not a scroll toward older rows: a move after them is put back.
    harness.wheel({ deltaY: -3, ctrlKey: true });
    harness.wheel({ deltaY: -3, deltaX: 12 });
    await harness.scroll(1900);
    assert.equal(state.hook.followingRef.current, true, 'neither a zoom nor a sideways swipe leaves the tail');
    await harness.scroll(2000);
    // A notch alone moves nothing: only the scroll it makes leaves.
    harness.wheel({ deltaY: -3 });
    assert.equal(state.hook.followingRef.current, true, 'a notch that scrolled nothing is not a leave');
    // A tick that moves the view no further than the end tolerance keeps the end.
    await harness.scroll(1999);
    assert.equal(state.hook.followingRef.current, true, 'a one-pixel tick keeps the end');
    await harness.scroll(2000);
    state.now += 1_000;
    // A diff frame that scrolls on its own (overflow auto, no marker) with room above takes the notch: the transcript
    // does not move. The notch lands on a field inside it that scrolls too but has nothing to scroll.
    let blockTop = 400;
    const block = document.createElement('div');
    block.className = 'tool-diff-frame';
    block.style.overflowY = 'auto';
    Object.defineProperty(block, 'scrollHeight', { value: 900 });
    Object.defineProperty(block, 'clientHeight', { value: 300 });
    Object.defineProperty(block, 'scrollTop', { get: () => blockTop });
    const field = document.createElement('dd');
    field.style.overflowY = 'auto';
    Object.defineProperty(field, 'scrollHeight', { value: 96 });
    Object.defineProperty(field, 'clientHeight', { value: 96 });
    block.appendChild(field);
    harness.viewport.appendChild(block);
    harness.wheel({ deltaY: -120, target: field });
    assert.equal(state.hook.followingRef.current, true, 'the diff frame scrolls; follow is kept');
    // Nor does that notch vouch for a move of the transcript the page makes right after it.
    await harness.mutate();
    state.now += 50;
    await harness.scroll(1990);
    assert.equal(state.hook.followingRef.current, true, "a layout move after the block's notch is put back");
    await harness.scroll(2000);
    state.now += 1_000;
    // At its top the block hands the notch to the transcript, which moves up: that leaves.
    blockTop = 0;
    harness.wheel({ deltaY: -120, target: block });
    await harness.scroll(1880);
    assert.equal(state.hook.followingRef.current, false, 'a notch the block cannot take leaves');
    // A box that overflows without scrolling takes nothing.
    await harness.rearm();
    await harness.scroll(2000);
    state.now += 1_000;
    const clipped = document.createElement('div');
    clipped.style.overflowY = 'hidden';
    Object.defineProperty(clipped, 'scrollHeight', { value: 900 });
    Object.defineProperty(clipped, 'clientHeight', { value: 300 });
    Object.defineProperty(clipped, 'scrollTop', { value: 400 });
    harness.viewport.appendChild(clipped);
    harness.wheel({ deltaY: -120, target: clipped });
    await harness.scroll(1880);
    assert.equal(state.hook.followingRef.current, false, 'a notch over a clipped box leaves');
    // A single upward notch on the text at the end leaves too.
    await harness.rearm();
    await harness.scroll(2000);
    state.now += 1_000;
    harness.wheel({ deltaY: -100 });
    await harness.scroll(1900);
    assert.equal(state.hook.followingRef.current, false, 'a single upward notch at the end leaves');
  } finally {
    await harness.dispose();
  }
});

test('a release is recorded where the scroll that let go took the view, with the input behind it', async () => {
  const harness = await tailHarness('release-record');
  const lines = [];
  window.mixdogDesktop = { perfLog: (line) => lines.push(line) };
  try {
    harness.wheel({ deltaY: -100 });
    await harness.scroll(1900);
    assert.equal(harness.state.hook.followingRef.current, false);
    assert.deepEqual(
      lines.filter((line) => line.startsWith('transcript-follow-release')),
      ['transcript-follow-release reason=scroll input=wheel top=1900 delta=-100 distance=100']
    );
  } finally {
    delete window.mixdogDesktop;
    await harness.dispose();
  }
});

test('a selection dragged out on a row holds follow: no end is written under it while output streams, and its collapse moves nothing', async () => {
  const rig = await mountFollowRig({ sessionKey: 'selection-hold', startedAt: 600_000 });
  const { React, viewport, VIEWPORT, state, writes, flush, grow, advance } = rig;
  const hold = (held) => React.act(async () => rig.follow.handleSelectionHold(held));
  try {
    await React.act(async () => rig.follow.handleScroll());
    advance(1_000);
    await grow(40);
    assert.deepEqual(writes, [state.content - VIEWPORT], 'a following tail is pinned on growth');
    writes.length = 0;
    // The press on the reply's text and the selection it drags out (TranscriptList reports the selection's rows).
    const prose = document.createElement('p');
    prose.className = 'transcript-virtual-row-content';
    prose.textContent = 'A streamed reply the reader selects.';
    viewport.appendChild(prose);
    await React.act(async () =>
      rig.follow.handlePointerDown({ target: prose, currentTarget: viewport, button: 0, pointerType: 'mouse' })
    );
    await hold(true);
    const selectedAt = state.native;
    for (let token = 0; token < 4; token += 1) {
      advance(50);
      await grow(40);
    }
    assert.equal(rig.follow.followingRef.current, true, 'the selection never releases follow');
    assert.deepEqual(writes, [], 'no end is written under the selected text');
    assert.equal(state.native, selectedAt, 'the selected text does not move');
    // The selection collapses with output streamed under it: the click moves nothing, and follow is off from there.
    await hold(false);
    await flush();
    assert.deepEqual(writes, [], 'its collapse writes no end');
    assert.equal(state.native, selectedAt, 'the view stays where the selection held it');
    assert.equal(rig.follow.followingRef.current, false, 'follow is off above the end');
    advance(1_000);
    await grow(40);
    assert.deepEqual(writes, [], 'and new output does not move it');
    // A selection made after the reader left holds nothing to take back.
    await hold(true);
    await hold(false);
    advance(1_000);
    await grow(40);
    assert.deepEqual(writes, [], 'a released transcript is not pinned when its selection collapses');
  } finally {
    await rig.cleanup();
  }
});

test('a thumb dragged to the end and back up in one press holds corrections through the re-arm, until the press ends', async () => {
  const harness = await tailHarness('thumb-drag-rearm');
  const { state } = harness;
  try {
    await harness.pressBar();
    assert.equal(state.hook.holdsScrollCorrections(), true, 'held while the thumb is');
    // The thumb reaches the end: following re-arms under the press.
    await harness.act(async () => state.hook.arm());
    state.now += 5_000;
    assert.equal(
      state.hook.holdsScrollCorrections(),
      true,
      'the press is still down: no offset is written under the thumb'
    );
    // Dragged back up in the same press.
    await harness.scroll(1700);
    assert.equal(state.hook.holdsScrollCorrections(), true);
    await harness.act(async () => window.dispatchEvent(new window.Event('pointerup')));
    state.now += 1_100;
    assert.equal(state.hook.holdsScrollCorrections(), false, 'the hold ends with its press');
  } finally {
    await harness.dispose();
  }
});

test('a thumb dragged up lets go of the end whatever the content did before the press', async () => {
  const harness = await tailHarness('thumb-after-shrink');
  const { state, viewport } = harness;
  Object.defineProperty(viewport, 'clientHeight', { configurable: true, value: 400 });
  Object.defineProperty(viewport, 'scrollHeight', { configurable: true, get: () => state.content });
  try {
    // The reader reads above the end, at the full extent.
    harness.wheel({ deltaY: -100 });
    await harness.scroll(1500);
    assert.equal(state.hook.followingRef.current, false);
    // A card closes meanwhile, far from the view: the content shrinks with no scroll event.
    state.content = 2200;
    await harness.rearm();
    await harness.scroll(1800);
    assert.equal(state.hook.followingRef.current, true, 'back at the end');
    // The thumb is pressed and dragged up: the move is the press's own.
    await harness.pressBar();
    await harness.scroll(1600);
    assert.equal(state.hook.followingRef.current, false, 'the drag lets go of the end');
    await harness.act(async () => window.dispatchEvent(new window.Event('pointerup')));
    // Under a held press, a shrink still clamps the offset up by itself: that move is not the press's.
    await harness.rearm();
    await harness.scroll(1800);
    await harness.pressBar();
    state.content = 2100;
    await harness.scroll(1700);
    assert.equal(state.hook.followingRef.current, true, 'a clamp under the press keeps the end');
  } finally {
    await harness.dispose();
  }
});

test('a scroll key and a pressed scrollbar hold corrections off the native offset until their scrolls go quiet', async () => {
  const harness = await tailHarness('native-gesture-hold');
  const { state, row } = harness;
  try {
    assert.equal(state.hook.holdsScrollCorrections(), false);
    harness.key({ key: 'PageUp', target: row });
    assert.equal(state.hook.holdsScrollCorrections(), true, 'the key owns the scroll it causes');
    state.now += 100;
    await harness.scroll(1700);
    state.now += 100;
    assert.equal(state.hook.holdsScrollCorrections(), true, 'its scrolls extend the hold');
    state.now += 1_100;
    assert.equal(state.hook.holdsScrollCorrections(), false, 'quiet ends it');
    // The scrollbar: its track is pressed, and held however long the thumb rests.
    await harness.pressBar();
    state.now += 5_000;
    assert.equal(state.hook.holdsScrollCorrections(), true, 'held while the thumb is');
    await harness.act(async () => state.hook.handlePointerUp());
    assert.equal(state.hook.holdsScrollCorrections(), true, 'and through the scroll it leaves');
    state.now += 1_100;
    assert.equal(state.hook.holdsScrollCorrections(), false);
  } finally {
    await harness.dispose();
  }
});

test('an up key opens a window: the scroll it causes leaves, a key that scrolls nothing does not', async () => {
  const harness = await tailHarness('key-window');
  const { state, row, viewport } = harness;
  try {
    const field = document.createElement('input');
    viewport.appendChild(field);
    harness.key({ key: 'PageUp', ctrlKey: true });
    harness.key({ key: 'ArrowUp', target: field });
    assert.equal(state.hook.hasScrollGesture(), false, 'a shortcut and a field caret open no window');
    // The timeline just wrote: without a vouching key the move is its own.
    state.hook.markProgrammaticScroll(2000);
    state.now += 50;
    await harness.scroll(1900);
    assert.equal(state.hook.followingRef.current, true, 'inside the write window an unvouched move is put back');
    await harness.rearm();
    harness.key({ key: 'ArrowUp', target: row });
    assert.equal(state.hook.followingRef.current, true, 'the key alone does not leave');
    assert.equal(state.hook.hasScrollGesture(), true, 'but it keeps the end pin off while the scroll lands');
    state.hook.markProgrammaticScroll(2000);
    state.now += 50;
    await harness.scroll(1800);
    assert.equal(state.hook.followingRef.current, false, 'the scroll it caused leaves, write window or not');
    await harness.rearm();
    harness.key({ key: ' ', shiftKey: true, target: row });
    state.now += 1_100;
    assert.equal(state.hook.hasScrollGesture(), false, 'the window passes');
    state.hook.markProgrammaticScroll(2000);
    state.now += 50;
    await harness.scroll(1700);
    assert.equal(state.hook.followingRef.current, true, 'a Shift+Space that scrolled nothing never left');
  } finally {
    await harness.dispose();
  }
});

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

test('a delayed upward event on the exact written offset stays pinned', async () => {
  const harness = await tailHarness('exact-write-unpin');
  const { state } = harness;
  try {
    state.hook.markProgrammaticScroll(1500);
    state.now += 5_000;
    await harness.scroll(1500);
    assert.equal(state.hook.followingRef.current, true, "no reader input: the timeline's own landing");
    harness.wheel({ deltaY: -100 });
    await harness.scroll(1400);
    assert.equal(state.hook.followingRef.current, false, "a spent value excuses nothing the reader's notch moved");
  } finally {
    await harness.dispose();
  }
});

test('focusCardWhenIdle focuses the card without scrolling the transcript while following or scrolled up', async () => {
  const { focusCardWhenIdle } = await import('./question-card-keys.ts');
  const harness = await tailHarness('card-into-view');
  const { state, row: card } = harness;
  try {
    card.tabIndex = -1;
    let scrolledIntoView = 0;
    const focusCalls = [];
    const realFocus = card.focus.bind(card);
    card.scrollIntoView = () => {
      scrolledIntoView += 1;
      state.native = 1700;
    };
    card.focus = (options) => {
      focusCalls.push(options);
      realFocus(options);
    };
    const before = state.restores;
    await harness.act(async () => {
      focusCardWhenIdle(card);
      state.hook.handleScroll();
    });
    assert.equal(scrolledIntoView, 0, 'the card leaves scrolling to the transcript owner');
    assert.deepEqual(focusCalls, [{ preventScroll: true }]);
    assert.equal(state.hook.followingRef.current, true);
    assert.equal(state.restores, before);

    await harness.pauseAt(1600);
    card.blur();
    await harness.act(async () => {
      focusCardWhenIdle(card);
      state.hook.handleScroll();
    });
    assert.equal(scrolledIntoView, 0, 'a scrolled-up reader is never pulled to the card');
    assert.equal(state.native, 1600);
    assert.equal(state.hook.followingRef.current, false);
  } finally {
    await harness.dispose();
  }
});

test('a focus that scrolls a row of a followed transcript into view is the app, not its reader', async () => {
  const { ownedFocus } = await import('./own-scroll-writes.ts');
  const harness = await tailHarness('focus-scrolls');
  const { state, row } = harness;
  try {
    row.focus = () => (state.native = 1700);
    const before = state.restores;
    await harness.act(async () => {
      ownedFocus(row);
      state.hook.handleScroll();
    });
    assert.equal(state.hook.followingRef.current, true, 'the focused row scrolled into view keeps follow');
    assert.equal(state.restores, before + 1, 'and the end is put back');
  } finally {
    await harness.dispose();
  }
});

test('an arrow key in a question card that moves the focus to an option above the view scrolls as the reader: the option stays in view and follow lets go', async () => {
  const state = { native: 2000, now: 400_000, restores: 0 };
  const { restore, window } = installTestDom(null, {
    html: "<div id='root'></div>",
    jsdom: { url: 'http://localhost/', pretendToBeVisual: true },
    expose: [
      'Element',
      'HTMLElement',
      'HTMLInputElement',
      'HTMLTextAreaElement',
      'HTMLButtonElement',
      'Node',
      'navigator',
    ],
  });
  window.matchMedia = () => ({ matches: false, addEventListener() {}, removeEventListener() {} });
  window.Element.prototype.scrollIntoView = () => {};
  const realNow = Date.now;
  Date.now = () => state.now;
  const [React, { createRoot }, { useTranscriptFollow, registerTranscriptScrollGeometry }, { QuestionCard }] =
    await Promise.all([
      import('react'),
      import('react-dom/client'),
      import('./use-transcript-follow.ts'),
      import('./QuestionCard.tsx'),
    ]);
  const scrollToEndRef = { current: () => (state.restores += 1) };
  const questions = [
    { question: 'Which?', header: 'W', options: ['A', 'B', 'C'].map((label) => ({ label, description: '' })) },
  ];
  let follow = null;
  function Harness() {
    const viewport = React.useRef(null);
    const content = React.useRef(null);
    follow = useTranscriptFollow({ viewport, content, sessionKey: 'card-keys', scrollToEndRef });
    return React.createElement(
      'div',
      { ref: viewport, className: 'conversation' },
      React.createElement(
        'div',
        { ref: content },
        React.createElement(QuestionCard, { questions, resolve: async () => true })
      )
    );
  }
  const root = createRoot(document.getElementById('root'));
  await React.act(async () => root.render(React.createElement(Harness)));
  const viewport = document.querySelector('.conversation');
  Object.defineProperty(viewport, 'scrollTop', { configurable: true, get: () => state.native, set: () => {} });
  const release = registerTranscriptScrollGeometry(viewport, {
    viewportHeight: () => 400,
    contentHeight: () => 2400,
    scrollTop: () => state.native,
    deviation: () => 0,
  });
  try {
    await React.act(async () => follow.handleScroll());
    state.now += 1_000;
    const card = document.activeElement;
    assert.ok(card?.matches('.question-card'), `the card took focus when it appeared (${card?.className})`);
    // The card is taller than the pane: its first option sits above the view, and focusing it scrolls up to it.
    const first = document.querySelector('.question-option');
    const focus = first.focus.bind(first);
    first.focus = () => {
      focus();
      state.native = 1700;
    };
    const before = state.restores;
    await React.act(async () => {
      card.dispatchEvent(new window.KeyboardEvent('keydown', { key: 'ArrowDown', bubbles: true, cancelable: true }));
      follow.handleScroll();
    });
    assert.equal(document.activeElement, first, 'the key moved the focus to the first option');
    assert.equal(follow.followingRef.current, false, "the reader's key scroll lets go of the end");
    assert.equal(state.restores, before, 'the view is not put back at the end');
    assert.equal(state.native, 1700, 'the focused option stays in view');
  } finally {
    release();
    Date.now = realNow;
    await React.act(async () => root.unmount());
    restore();
  }
});

test('a stationary press on prose does not vouch for a streaming correction; scrollbar and selection autoscroll do', async () => {
  const harness = await tailHarness('prose-press');
  const { state, row } = harness;
  try {
    await harness.pointerDown(row);
    state.hook.markProgrammaticScroll(2000);
    state.now += 50;
    await harness.scroll(1900);
    assert.equal(state.hook.followingRef.current, true, 'a click on prose keeps follow through a correction');
    await harness.rearm();
    await harness.pointerDown(row);
    await harness.act(async () => state.hook.handleSelectionAutoScroll(-8));
    state.hook.markProgrammaticScroll(2000);
    state.now += 50;
    await harness.scroll(1800);
    assert.equal(state.hook.followingRef.current, false, 'a selection drag that autoscrolls up leaves');
    await harness.rearm();
    // A press on the scroller's padding is no scrollbar: it vouches for nothing.
    await harness.pointerDown(harness.viewport, { pointerType: 'mouse', clientX: 20 });
    await harness.scroll(1750);
    assert.equal(state.hook.followingRef.current, true, 'a press on the padding keeps follow through a clamp');
    await harness.act(async () => state.hook.handlePointerUp());
    await harness.rearm();
    await harness.pressBar();
    state.hook.markProgrammaticScroll(2000);
    state.now += 50;
    await harness.scroll(1700);
    assert.equal(state.hook.followingRef.current, false, 'a scrollbar press leaves');
  } finally {
    await harness.dispose();
  }
});

test('updating an existing text node is a layout change that explains an upward scroll', async () => {
  const harness = await tailHarness('text-update');
  const { state, viewport } = harness;
  try {
    const text = document.createTextNode('a');
    viewport.appendChild(text);
    await harness.mutate();
    state.now += 1_000;
    await harness.act(async () => {
      text.data = 'ab';
      await Promise.resolve();
    });
    state.now += 100;
    await harness.scroll(1930);
    assert.equal(state.hook.followingRef.current, true, 'the streamed text edit explains the move');
  } finally {
    await harness.dispose();
  }
});

test('a move off the offset the timeline wrote is put back; its landing at the end never re-engages', async () => {
  const harness = await tailHarness('write-window');
  const { state } = harness;
  try {
    state.hook.markProgrammaticScroll(2000);
    state.now += 100;
    await harness.scroll(1700);
    assert.equal(state.hook.followingRef.current, true, 'a move after the write keeps follow');
    state.now += 100;
    await harness.scroll(1650);
    assert.equal(state.hook.followingRef.current, true, 'and so does the next one: no time makes it the reader');
    harness.wheel({ deltaY: -100 });
    await harness.scroll(1600);
    assert.equal(state.hook.followingRef.current, false, "the reader's notch leaves");
    // Released and parked 400px up. The timeline lands exactly on the end while the reader's notch is still in flight:
    // once it is not, a view standing at the end takes follow back on its next frame, whoever brought it there.
    state.hook.markProgrammaticScroll(2000);
    state.now += 100;
    await harness.scroll(2000);
    assert.equal(state.hook.followingRef.current, false, 'its own landing at the end is not the reader arriving');
    state.now += 5_000;
    await harness.scroll(1900);
    await harness.scroll(2000);
    assert.equal(state.hook.followingRef.current, true, 'the reader scrolling down onto the end is');
  } finally {
    await harness.dispose();
  }
});

test('a held press, a lift from above the end, and a finger down each vouch for an upward scroll', async () => {
  const harness = await tailHarness('corroboration');
  const { state, viewport } = harness;
  try {
    await harness.mutate();
    await harness.pressBar();
    state.now += 50;
    await harness.scroll(1900);
    assert.equal(state.hook.followingRef.current, false, 'a held press beats a layout change');
    await harness.rearm();
    // The press ended (mouseup), so it vouches for nothing.
    await harness.pressBar();
    await harness.act(async () => document.dispatchEvent(new window.Event('mouseup')));
    await harness.mutate();
    state.now += 50;
    await harness.scroll(1800);
    assert.equal(state.hook.followingRef.current, true, 'a released press is only a layout change');
    await harness.rearm();
    // A press inside a nested scroller is that scroller's: it vouches for nothing.
    const block = document.createElement('div');
    block.style.overflowY = 'auto';
    Object.defineProperty(block, 'scrollHeight', { value: 900 });
    Object.defineProperty(block, 'clientHeight', { value: 300 });
    viewport.appendChild(block);
    state.hook.markProgrammaticScroll(2000);
    await harness.pointerDown(block);
    state.now += 50;
    await harness.scroll(1700);
    assert.equal(state.hook.followingRef.current, true, 'inside the write window the move is put back');
    await harness.rearm();
    state.hook.markProgrammaticScroll(2000);
    await harness.pressBar();
    state.now += 50;
    await harness.scroll(1600);
    assert.equal(state.hook.followingRef.current, false, "a held press on the transcript's scrollbar leaves");
  } finally {
    await harness.dispose();
  }
});

test('a finger lifted above the end vouches for the momentum scrolls after it', async () => {
  const harness = await tailHarness('touch-momentum');
  const { state, row, viewport } = harness;
  try {
    const touch = (clientY) => ({
      target: row,
      currentTarget: viewport,
      touches: [{ clientY }],
      changedTouches: [{ identifier: 0, clientY }],
    });
    state.hook.handleTouchStart(touch(100));
    // The timeline wrote while the finger was down, and the finger travelled
    // less than a tap: the lift has no scroll of its own to judge.
    state.hook.markProgrammaticScroll(1700);
    state.native = 1700;
    await harness.act(async () => state.hook.handleTouchEnd(lift()));
    assert.equal(state.hook.followingRef.current, true, 'the lift alone leaves nothing');
    state.now += 300;
    await harness.mutate();
    await harness.scroll(1650);
    assert.equal(state.hook.followingRef.current, false, 'the momentum scroll after a lift from above the end leaves');
  } finally {
    await harness.dispose();
  }
});

test('a press, Enter or Space on a control in the followed transcript keeps following, as prose and code do', async () => {
  const harness = await tailHarness('press-control');
  const { state, row, viewport } = harness;
  try {
    const button = document.createElement('button');
    const label = document.createElement('span');
    button.appendChild(label);
    const code = document.createElement('pre');
    viewport.append(button, code);
    for (const target of [row, code, viewport, label, button]) {
      await harness.pointerDown(target);
      await harness.act(async () => window.dispatchEvent(new window.Event('pointerup')));
    }
    for (const target of [row, button]) {
      harness.key({ key: 'Enter', target });
      harness.key({ key: ' ', target });
      harness.key({ key: ' ', shiftKey: true, target });
    }
    assert.equal(state.hook.followingRef.current, true, 'no press or activation lets go of the end');
    assert.equal(state.hook.following, true, 'and the end is still kept');
    // The reply grows under the clicked control: an unvouched move up is put back.
    state.now += 1_100;
    const before = state.restores;
    await harness.scroll(1900);
    assert.equal(state.hook.followingRef.current, true);
    assert.equal(state.restores, before + 1, 'the end is asked for again');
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

test("pressing a reply's copy control at the followed end keeps following", async () => {
  const harness = await tailHarness('copy-control');
  const { state, viewport } = harness;
  const [React, { createRoot }, { CopyControl }] = await Promise.all([
    import('react'),
    import('react-dom/client'),
    import('./transcript-primitives.tsx'),
  ]);
  const host = document.createElement('div');
  viewport.appendChild(host);
  const copy = createRoot(host);
  try {
    await harness.act(async () => copy.render(React.createElement(CopyControl, { label: 'Copy', value: 'the reply' })));
    const button = host.querySelector('button');
    assert.ok(button, 'the control renders its button');
    await harness.pointerDown(button.firstElementChild ?? button);
    harness.key({ key: 'Enter', target: button });
    assert.equal(state.hook.followingRef.current, true, 'copying changes nothing under the reader');
  } finally {
    await harness.act(async () => copy.unmount());
    await harness.dispose();
  }
});

test('answering the question card at the followed end keeps following the reply after it', async () => {
  const harness = await tailHarness('question-card-answer');
  const { state, viewport } = harness;
  const [React, { createRoot }, { QuestionCard }] = await Promise.all([
    import('react'),
    import('react-dom/client'),
    import('./QuestionCard.tsx'),
  ]);
  window.Element.prototype.scrollIntoView = () => {};
  const host = document.createElement('div');
  viewport.appendChild(host);
  const card = createRoot(host);
  try {
    const questions = [
      { question: 'Which topic next?', header: 'Topic', options: [{ label: 'Cats' }, { label: 'Birds' }] },
    ];
    await harness.act(async () =>
      card.render(React.createElement(QuestionCard, { questions, resolve: () => new Promise(() => {}) }))
    );
    // The live press lands on the option's label text, inside its button.
    const label = host.querySelector('.question-option .question-option-label');
    assert.ok(label, 'the card renders its options');
    await harness.pointerDown(label);
    assert.equal(state.hook.followingRef.current, true, 'picking an option keeps the tail followed');
    for (const target of [
      host.querySelector('.question-close'),
      host.querySelector('.question-other input'),
      host.querySelector('[data-primary]'),
    ]) {
      await harness.pointerDown(target);
      harness.key({ key: 'Enter', target });
    }
    assert.equal(state.hook.followingRef.current, true, "none of the card's controls lets go of the tail");
  } finally {
    await harness.act(async () => card.unmount());
    await harness.dispose();
  }
});

test('the jump control shows only while follow is off and the end is more than 200px away', async () => {
  const harness = await tailHarness('jump-state');
  const { state } = harness;
  try {
    const frame = harness.frame;
    state.hook.markProgrammaticScroll(1700);
    await harness.scroll(1700);
    await frame();
    assert.equal(state.hook.followingRef.current, true);
    assert.equal(state.hook.showJump, false, 'following hides it, however far the end is');
    state.now += 1_000;
    harness.wheel({ deltaY: -100 });
    await harness.scroll(1650);
    await frame();
    await frame();
    assert.equal(state.hook.followingRef.current, false);
    assert.equal(state.hook.showJump, true, 'released and 350px from the end');
    state.now += 1_000;
    await harness.scroll(1850);
    await frame();
    assert.equal(state.hook.followingRef.current, false, '150px above the end stays unpinned');
    assert.equal(state.hook.showJump, true, 'jump control stays visible while unpinned above the bottom');
    state.now += 100;
    await harness.scroll(2000);
    await frame();
    assert.equal(state.hook.followingRef.current, true, 'reaching the bottom follows again');
    assert.equal(state.hook.showJump, false, 'reaching the bottom hides the jump control');
  } finally {
    await harness.dispose();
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

test('a scrollbar press whose release was lost outside the window stops vouching when focus leaves or the pointer returns unpressed', async () => {
  const harness = await tailHarness('scrollbar-hold');
  const { state } = harness;
  try {
    await harness.pressBar();
    state.now += 1_000;
    await harness.scroll(1940);
    assert.equal(state.hook.followingRef.current, false, 'a drag on the scrollbar leaves the tail');
    await harness.rearm();
    // The release of the press was lost outside the window: a returning move with no primary button ends it.
    await harness.pressBar();
    await harness.mutate();
    state.now += 16_000;
    await harness.act(async () => window.dispatchEvent(new window.MouseEvent('pointermove', { buttons: 0 })));
    await harness.mutate();
    state.now += 100;
    await harness.scroll(1880);
    assert.equal(
      state.hook.followingRef.current,
      true,
      'after the lost release is observed, a scroll up is only a layout change'
    );
  } finally {
    await harness.dispose();
  }
});

test('a zoom change rounding the offset by a device pixel is put back, not a leave', async () => {
  const harness = await tailHarness('zoom');
  const { state } = harness;
  const realRatio = Object.getOwnPropertyDescriptor(window, 'devicePixelRatio');
  try {
    state.hook.markProgrammaticScroll(1990);
    await harness.scroll(1990);
    state.now += 1_000;
    Object.defineProperty(window, 'devicePixelRatio', { configurable: true, value: 2 });
    const before = state.restores;
    await harness.scroll(1989.7);
    assert.equal(state.hook.followingRef.current, true);
    assert.equal(state.restores, before + 1);
    harness.wheel({ deltaY: -100 });
    await harness.scroll(1950);
    assert.equal(state.hook.followingRef.current, false, "the reader's move at the same zoom still leaves");
  } finally {
    if (realRatio) Object.defineProperty(window, 'devicePixelRatio', realRatio);
    else delete window.devicePixelRatio;
    await harness.dispose();
  }
});

/** The follow hook over a 400px viewport whose offset (`state.native`) and content height (`state.content`) the test
 *  owns. `resize` changes the content as a folding row, a closing dock or a growing window does: no scroll event, only
 *  the content observer. The end pin is a counter (`restores`); anchor flips are recorded (`anchors`). */
