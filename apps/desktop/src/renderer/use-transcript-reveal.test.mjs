import test from 'node:test';
import assert from 'node:assert/strict';
import React, { act } from 'react';
import { installTestDom } from './test-support/test-dom.mjs';
import {
  TRANSCRIPT_REVEAL_READER_BOUND_MS,
  TRANSCRIPT_REVEAL_SETTLE_BOUND_MS,
  useTranscriptReveal,
} from './use-transcript-reveal';

// Longer than any settle bound: elapsed time never puts a visit up before its reader is placed.
const LONG_MS = 60_000;

// A visit is shown once its rows are mounted where they rest: its reader where the visit puts it (on the end, or on its
// place's row) and the rows in view at their final boxes. In its commit when that holds there, else in the frame it
// does. What changes out of view, or arrives later, is the list's anchor's to keep, never a hold.
function mount(t, { scrollHeight = 100, pinned = false, draft = false, hasScrollGesture = () => false } = {}) {
  let now = 0;
  let frameId = 0;
  const frames = new Map();
  const { root, document } = installTestDom(t, {
    html: '<!doctype html><div id="root"></div><section id="scope"><span hidden data-entry-pending></span><div id="viewport"><div id="content" style="height:100px"><div class="transcript-virtual-row" data-index="0" data-timeline-key="r0" style="top:0px"></div></div></div></section>',
    rootId: 'root',
    globals: {
      requestAnimationFrame(callback) {
        frames.set(++frameId, callback);
        return frameId;
      },
      cancelAnimationFrame(id) {
        frames.delete(id);
      },
    },
  });
  t.mock.method(performance, 'now', () => now);
  const viewport = { current: document.getElementById('viewport') };
  const content = { current: document.getElementById('content') };
  // The viewport rests at scrollTop 0: a taller content is read off its end.
  Object.defineProperties(viewport.current, {
    clientHeight: { value: 100 },
    scrollHeight: { get: () => scrollHeight },
  });
  const waits = { current: null };
  let revealed = false;
  let identity = 'entry';
  // The pane's count of the times it put the conversation up (pane-presentation.ts): each is a visit of its own.
  let visit = 0;
  let placed = true;
  let provisional = false;
  let enabled = true;
  function Harness() {
    revealed = useTranscriptReveal({
      identity,
      visit,
      pinned,
      placed: () => placed,
      provisional,
      enabled,
      draft,
      viewport,
      content,
      hasScrollGesture,
      waits,
    });
    return null;
  }
  const render = () => act(() => root.render(React.createElement(Harness)));
  render();
  const tick = (time) => {
    now = time;
    act(() => {
      const scheduled = [...frames.values()];
      frames.clear();
      scheduled.forEach((callback) => {
        callback(time);
      });
    });
  };
  return {
    document,
    tick,
    waits,
    revealed: () => revealed,
    /** The commit's microtasks run: where the commit's own position is read. */
    settleCommit: () => act(async () => {}),
    visit: (next) => {
      identity = next;
      render();
    },
    /** The pane puts the same timeline up again. */
    again: () => {
      visit += 1;
      render();
    },
    authoritative: () => {
      provisional = false;
      render();
    },
    preview: () => {
      provisional = true;
      render();
    },
    /** The list's rows are in hand (`enabled`), or not yet. */
    rows: (next) => {
      enabled = next;
      render();
    },
    scrollOffEnd: () => {
      scrollHeight = 300;
    },
    scrollToEnd: () => {
      scrollHeight = 100;
    },
    place: (next) => {
      placed = next;
    },
    framesAsked: () => frames.size,
  };
}

test('a visit whose reader is placed is revealed in its commit, before any frame callback, and asks no frame after', async (t) => {
  const entry = mount(t);
  assert.equal(entry.revealed(), false, 'never painted before its microtasks ran');
  await entry.settleCommit();
  assert.equal(entry.revealed(), true);
  assert.equal(entry.framesAsked(), 0);
});

/** The row of `entry` (its only one) is `box` high from the top of a view 100 px high, still to parse its body. */
function pendingRow(entry, box) {
  const { document } = entry;
  document.getElementById('viewport').getBoundingClientRect = () => ({ top: 0, bottom: 100, height: 100 });
  const row = document.querySelector('[data-index="0"]');
  row.getBoundingClientRect = () => box;
  const marker = document.createElement('span');
  marker.hidden = true;
  marker.setAttribute('data-transcript-pending', '');
  row.append(marker);
  return marker;
}

test('the rows in view rest at their final boxes: a body in view still to parse, or sizes to relearn, hold the visit until they settle', async (t) => {
  const entry = mount(t);
  const marker = pendingRow(entry, { height: 140, top: 0, bottom: 140 });
  const view = entry.document.getElementById('viewport');
  view.setAttribute('data-transcript-relearn', '');
  entry.visit('other');
  await entry.settleCommit();
  assert.equal(entry.revealed(), false, 'a body in view is still to parse');
  marker.remove();
  entry.tick(16);
  assert.equal(entry.revealed(), false, 'sizes are still to relearn');
  view.removeAttribute('data-transcript-relearn');
  entry.tick(32);
  assert.equal(entry.revealed(), true, 'shown in the frame they settle');
});

test('a body covered by the composer does not delay entry, but a partially visible one does', async (t) => {
  const entry = mount(t);
  const view = entry.document.getElementById('viewport');
  view.style.setProperty('--transcript-dock-inset', '30px');
  const box = { height: 25, top: 70, bottom: 95 };
  const marker = pendingRow(entry, box);
  await entry.settleCommit();
  assert.equal(entry.revealed(), true, 'entire body below the visible edge');
  box.top = 69;
  box.bottom = 94;
  entry.again();
  await entry.settleCommit();
  assert.equal(entry.revealed(), false, 'one pixel of the pending row visible');
  marker.remove();
  entry.tick(16);
  assert.equal(entry.revealed(), true);
});

test('what lies out of view or arrives later holds nothing: a body above the view, dock chrome undecided', async (t) => {
  const entry = mount(t);
  pendingRow(entry, { height: 140, top: -200, bottom: -60 });
  entry.visit('other');
  await entry.settleCommit();
  assert.ok(entry.document.querySelector('[data-entry-pending]'), 'the dock chrome is still undecided');
  assert.equal(entry.revealed(), true);
});

test('returning to a session after an interrupted entry waits for its own reveal again', async (t) => {
  const entry = mount(t);
  await entry.settleCommit();
  assert.equal(entry.revealed(), true);
  entry.place(false);
  entry.visit('other');
  entry.tick(16);
  assert.equal(entry.revealed(), false, 'the incoming entry is not placed yet');
  entry.visit('entry');
  assert.equal(entry.revealed(), false, 'an earlier reveal never carries over to a new visit');
  entry.place(true);
  entry.tick(32);
  assert.equal(entry.revealed(), true);
});

test('the same timeline put up again by its pane is shown in that commit, before it paints, when its rows kept their boxes', async (t) => {
  const entry = mount(t);
  await entry.settleCommit();
  entry.again();
  assert.equal(entry.revealed(), false, 'the visit is looked at before it is shown');
  await entry.settleCommit();
  assert.equal(entry.revealed(), true, 'shown in the commit that puts it up again');
  assert.equal(entry.framesAsked(), 0, 'and it asks no frame');
});

test('the same timeline put up again after its rows must lay out anew is shown once they have', async (t) => {
  const entry = mount(t);
  await entry.settleCommit();
  const view = entry.document.getElementById('viewport');
  view.setAttribute('data-transcript-relearn', '');
  entry.again();
  await entry.settleCommit();
  assert.equal(entry.revealed(), false, 'its rows relearn their sizes');
  view.removeAttribute('data-transcript-relearn');
  entry.tick(16);
  assert.equal(entry.revealed(), true);
});

test('a visit that follows its end waits for its end pin inside the reader bound, then snaps to end and reveals', async (t) => {
  const entry = mount(t, { pinned: true, scrollHeight: 300 });
  await entry.settleCommit();
  entry.tick(16);
  entry.tick(TRANSCRIPT_REVEAL_READER_BOUND_MS - 1);
  assert.equal(entry.revealed(), false, 'the end pin has not placed the tail');
  assert.deepEqual(entry.waits.current, ['reader'], 'its diagnostic names the reader');
  entry.tick(TRANSCRIPT_REVEAL_READER_BOUND_MS);
  assert.equal(entry.revealed(), true, 'revealed once the reader bound passes');
  const view = entry.document.getElementById('viewport');
  assert.equal(view.scrollTop, 200, 'snapped to the end before revealing');
});

test('a visit handed a place waits inside the reader bound, then reveals if placement never completes', async (t) => {
  const entry = mount(t);
  await entry.settleCommit();
  entry.place(false);
  entry.visit('other');
  await entry.settleCommit();
  entry.tick(16);
  entry.tick(TRANSCRIPT_REVEAL_READER_BOUND_MS - 1);
  assert.equal(entry.revealed(), false);
  entry.place(true);
  entry.tick(TRANSCRIPT_REVEAL_READER_BOUND_MS - 1 + 16);
  assert.equal(entry.revealed(), true);
});

test("a reader's scroll in this visit owns the position: a visit off its end is revealed", async (t) => {
  let gesture = false;
  const entry = mount(t, { pinned: true, scrollHeight: 300, hasScrollGesture: () => gesture });
  await entry.settleCommit();
  entry.tick(16);
  assert.equal(entry.revealed(), false, 'the end pin has not placed the tail');
  gesture = true;
  entry.tick(32);
  assert.equal(entry.revealed(), true);
});

test("a reader's scroll from an earlier visit owns nothing of this one", async (t) => {
  let gesture = false;
  const entry = mount(t, { hasScrollGesture: () => gesture });
  await entry.settleCommit();
  entry.place(false);
  gesture = true;
  entry.visit('other');
  await entry.settleCommit();
  entry.tick(16);
  entry.tick(TRANSCRIPT_REVEAL_READER_BOUND_MS - 100);
  assert.equal(entry.revealed(), false, 'the gesture under way when the visit began is not its reader');
  assert.deepEqual(entry.waits.current, ['reader']);
  gesture = false;
  entry.tick(TRANSCRIPT_REVEAL_READER_BOUND_MS - 84);
  gesture = true;
  entry.tick(TRANSCRIPT_REVEAL_READER_BOUND_MS - 68);
  assert.equal(entry.revealed(), true, 'a gesture made in this visit owns it');
});

test('a stored preview is not revealed until the live frame arrives', async (t) => {
  const entry = mount(t);
  await entry.settleCommit();
  entry.preview();
  entry.again();
  await entry.settleCommit();
  entry.tick(LONG_MS);
  assert.equal(entry.revealed(), false);
  entry.authoritative();
  await entry.settleCommit();
  assert.equal(entry.revealed(), true);
});

test('a draft is revealed at once', (t) => {
  const entry = mount(t, { draft: true, pinned: true, scrollHeight: 300 });
  assert.equal(entry.revealed(), true);
});

test('a pending visible entry layout holds reveal through microtask and frames until TranscriptList commits ready', async (t) => {
  const entry = mount(t, { pinned: true, scrollHeight: 100 });
  const space = entry.document.getElementById('content');
  space.setAttribute('data-entry-layout', 'pending');
  entry.visit('uncommitted-window');
  await entry.settleCommit();
  assert.equal(entry.revealed(), false, 'held while visible list geometry is pending');
  assert.deepEqual(entry.waits.current, ['layout']);
  entry.tick(16);
  assert.equal(entry.revealed(), false, 'still held across rAF while pending');
  space.setAttribute('data-entry-layout', 'ready');
  entry.tick(32);
  assert.equal(entry.revealed(), true, 'revealed immediately once entry layout commits ready');
});

test('clearing relearn before a requested window commits stays held via data-entry-layout', async (t) => {
  const entry = mount(t, { pinned: true, scrollHeight: 100 });
  const view = entry.document.getElementById('viewport');
  const space = entry.document.getElementById('content');
  view.setAttribute('data-transcript-relearn', '');
  space.setAttribute('data-entry-layout', 'pending');
  entry.visit('relearn-window');
  await entry.settleCommit();
  assert.equal(entry.revealed(), false);
  assert.deepEqual(entry.waits.current, ['relearn']);
  view.removeAttribute('data-transcript-relearn');
  entry.tick(16);
  assert.equal(entry.revealed(), false, 'removing relearn marker cannot reveal before the new window commits');
  assert.deepEqual(entry.waits.current, ['layout']);
  space.setAttribute('data-entry-layout', 'ready');
  entry.tick(32);
  assert.equal(entry.revealed(), true);
});

test('rows that never settle in view are shown at the settle bound, not before', async (t) => {
  const entry = mount(t);
  pendingRow(entry, { height: 140, top: 0, bottom: 140 });
  const view = entry.document.getElementById('viewport');
  view.setAttribute('data-transcript-relearn', '');
  entry.visit('other');
  await entry.settleCommit();
  entry.tick(TRANSCRIPT_REVEAL_SETTLE_BOUND_MS - 1);
  assert.equal(entry.revealed(), false, 'still settling inside the bound');
  assert.deepEqual(entry.waits.current, ['relearn']);
  entry.tick(TRANSCRIPT_REVEAL_SETTLE_BOUND_MS);
  assert.equal(entry.revealed(), true, 'shown as it stands once the bound passes');
});

test('the settle bound counts from the first look at the rows, not from the visit', async (t) => {
  const entry = mount(t);
  await entry.settleCommit();
  entry.document.getElementById('viewport').setAttribute('data-transcript-relearn', '');
  entry.rows(false);
  entry.visit('late-rows');
  entry.tick(LONG_MS);
  entry.rows(true);
  await entry.settleCommit();
  entry.tick(LONG_MS + 16);
  assert.equal(entry.revealed(), false, 'rows that arrive late still get the whole bound to settle');
  entry.tick(LONG_MS + TRANSCRIPT_REVEAL_SETTLE_BOUND_MS);
  assert.equal(entry.revealed(), true);
});

test('a visit stuck on reader past the reader bound reveals even when rows are still settling', async (t) => {
  const entry = mount(t);
  await entry.settleCommit();
  entry.place(false);
  entry.document.getElementById('viewport').setAttribute('data-transcript-relearn', '');
  entry.visit('other');
  await entry.settleCommit();
  entry.tick(TRANSCRIPT_REVEAL_READER_BOUND_MS - 1);
  assert.equal(entry.revealed(), false);
  assert.deepEqual(entry.waits.current, ['reader']);
  entry.tick(TRANSCRIPT_REVEAL_READER_BOUND_MS);
  assert.equal(entry.revealed(), true, 'past the reader bound, the visit is no longer stuck behind a spinner');
});
