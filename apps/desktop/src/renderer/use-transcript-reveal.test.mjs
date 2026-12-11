import test from 'node:test';
import assert from 'node:assert/strict';
import React, { act } from 'react';
import { installTestDom } from './test-support/test-dom.mjs';
import { useTranscriptReveal } from './use-transcript-reveal';

// Longer than any wait the reveal once gave up after: no elapsed time presents a view.
const LONG_MS = 60_000;

// A visit is shown once its rows are mounted and its reader is where the visit puts it (on the end, or on its place's
// row): in its commit when its position is applied there, else in the frame it lands. What only changes sizes after
// that (a body parsed, the dock, a font, a row's measured height) is the list's anchor's to keep, never a hold.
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
  // The pane's count of the times it put the conversation up (pane-presentation.ts), handed to the hook as the
  // conversation once did: a timeline shown before does not answer to it.
  let visit = 0;
  let placed = true;
  let provisional = false;
  function Harness() {
    revealed = useTranscriptReveal({
      identity,
      visit,
      pinned,
      placed: () => placed,
      provisional,
      enabled: true,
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

test('what only changes sizes holds nothing: a pending body, dock chrome undecided, a relearn, a row of another size', async (t) => {
  const entry = mount(t);
  const { document } = entry;
  const marker = document.createElement('span');
  marker.hidden = true;
  marker.setAttribute('data-transcript-pending', '');
  document.querySelector('[data-index="0"]').append(marker);
  document.getElementById('viewport').setAttribute('data-transcript-relearn', '');
  document.querySelector('[data-index="0"]').getBoundingClientRect = () => ({ height: 140, top: 0, bottom: 140 });
  entry.visit('other');
  await entry.settleCommit();
  assert.ok(document.querySelector('[data-entry-pending]'), 'the dock chrome is still undecided');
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

test('the same timeline put up again by its pane is drawn at once from what it holds: never hidden for the visit', async (t) => {
  const entry = mount(t);
  await entry.settleCommit();
  // Whatever its list does with the place as it is shown again is the list's: the visit waits on nothing.
  entry.place(false);
  entry.again();
  assert.equal(entry.revealed(), true, 'shown in the render that puts it up again');
  entry.tick(16);
  assert.equal(entry.revealed(), true);
  assert.equal(entry.framesAsked(), 0, 'and it asks no frame');
});

test('a visit that follows its end is not revealed before its end pin lands, however long that takes', async (t) => {
  const entry = mount(t, { pinned: true, scrollHeight: 300 });
  await entry.settleCommit();
  entry.tick(16);
  entry.tick(LONG_MS);
  assert.equal(entry.revealed(), false, 'the end pin has not placed the tail');
  assert.deepEqual(entry.waits.current, ['reader'], 'its diagnostic names the reader');
  entry.scrollToEnd();
  entry.tick(LONG_MS + 16);
  assert.equal(entry.revealed(), true, 'revealed in the frame the end is reached');
});

test('a visit handed a place is not revealed before its reader is on its row, however long that takes', async (t) => {
  const entry = mount(t);
  await entry.settleCommit();
  entry.place(false);
  entry.visit('other');
  await entry.settleCommit();
  entry.tick(16);
  entry.tick(LONG_MS);
  assert.equal(entry.revealed(), false);
  entry.place(true);
  entry.tick(LONG_MS + 16);
  assert.equal(entry.revealed(), true);
});

test("a reader's scroll owns the position: a visit off its end is revealed", async (t) => {
  const entry = mount(t, { pinned: true, scrollHeight: 300, hasScrollGesture: () => true });
  await entry.settleCommit();
  assert.equal(entry.revealed(), true);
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
