import assert from 'node:assert/strict';
import test from 'node:test';
import React, { act } from 'react';
import { createRoot } from 'react-dom/client';
import { installTestDom } from './test-support/test-dom.mjs';

installTestDom(null, {
  html: '<!doctype html><html><body></body></html>',
  jsdom: { pretendToBeVisual: true },
  expose: ['HTMLElement', 'navigator'],
});
const { REVEAL_END_MS, revealRate, useTranscriptTextReveal } = await import('./use-transcript-text-reveal.ts');
const { countCharacterWork } = await import('./test-support/character-work.mjs');

/** Words of five characters ("w000 "), `count` of them. */
const words = (count, from = 0) =>
  Array.from({ length: count }, (_, index) => `w${String(from + index).padStart(3, '0')} `).join('');

function Probe({ text, streaming = true, paced = true, id = 'r', source }) {
  return React.createElement('p', null, useTranscriptTextReveal({ key: id, text, streaming, paced, source }).text);
}

let probes = 0;
const clocks = new WeakMap();
/** The animation frame period of test-dom's requestAnimationFrame. */
const FRAME_MS = 16;

/** A manual clock per test: timers, animation frames and performance.now move together. */
function clock(t) {
  let known = clocks.get(t);
  if (!known) {
    known = { now: 10_000 };
    t.mock.method(performance, 'now', () => known.now);
    t.mock.timers.enable({ apis: ['setTimeout'] });
    clocks.set(t, known);
  }
  return known;
}

/** A probe on the test's manual clock. */
async function mount(t) {
  const time = clock(t);
  const id = `pacer-${probes++}`;
  const host = document.createElement('div');
  document.body.append(host);
  const root = createRoot(host);
  t.after(() => act(async () => root.unmount()));
  const render = (props) => act(async () => root.render(React.createElement(Probe, { id, ...props })));
  const advance = async (ms) => {
    for (let at = 0; at < ms; at += 1) {
      time.now += 1;
      await act(async () => t.mock.timers.tick(1));
    }
  };
  const shown = () => host.textContent.length;
  /** What each of `count` animation frames revealed. */
  const frames = async (count) => {
    const grew = [];
    for (let frame = 0; frame < count; frame += 1) {
      const before = shown();
      await advance(FRAME_MS);
      grew.push(shown() - before);
    }
    return grew;
  };
  return { render, advance, frames, shown, host };
}

test('while text waits every animation frame reveals some, a few characters at a time', async (t) => {
  const view = await mount(t);
  await view.render({ text: 'Hi ' });
  await view.advance(40);
  assert.equal(view.shown(), 3);
  await view.render({ text: `Hi ${words(40)}` });
  assert.equal(view.shown(), 3, 'nothing before the next frame');
  const grew = await view.frames(20);
  assert.ok(
    grew.every((chars) => chars >= 1 && chars <= 6),
    `one to six characters every frame: ${grew}`
  );
  assert.ok(grew[0] > grew.at(-1), `faster while more waits: ${grew}`);
});

test('the rate follows the backlog: backlog / 550 ms, at least 22 per 150 ms; ended, even to its deadline', () => {
  assert.equal(revealRate(550), 1);
  assert.equal(revealRate(1100), 2);
  assert.equal(revealRate(20), 22 / 150, 'a short backlog at the floor');
  assert.equal(revealRate(100, 50), 2, 'ended: 100 waiting, 50 ms left');
  assert.equal(revealRate(1100, 1000), 2, 'the lag is faster than the deadline needs');
});

test('a first text up to 400 characters shows its first character; a longer one shows at once', async (t) => {
  const short = await mount(t);
  await short.render({ text: `  ${words(79)}` });
  assert.equal(short.host.textContent, '  w', 'leading space and the first character');
  const long = await mount(t);
  await long.render({ text: words(81) });
  assert.equal(long.shown(), 405, 'whole');
});

test('a growing backlog reveals more each frame, in proportion, with no jump', async (t) => {
  const view = await mount(t);
  await view.render({ text: 'Hi ' });
  await view.advance(40);
  await view.render({ text: `Hi ${words(40)}` });
  const before = await view.frames(3);
  // 500 more: a burst, not a rejoin (that takes over 600).
  await view.render({ text: `Hi ${words(140)}` });
  const after = await view.frames(3);
  const waiting = 703 - view.shown();
  assert.ok(Math.min(...after) > Math.max(...before), `faster: ${before} then ${after}`);
  assert.ok(Math.max(...after) <= Math.ceil((720 * FRAME_MS) / 550), `in proportion: ${after}`);
  assert.ok(waiting > 600, `most of it still waits (${waiting})`);
});

test('one delivery of more than 600 over a backlog of more than 600 shows at once', async (t) => {
  const view = await mount(t);
  await view.render({ text: 'Hi ' });
  await view.advance(5);
  await view.render({ text: `Hi ${words(130)}` });
  assert.equal(view.shown(), 653, '650 in one delivery: rejoined');
  const paced = await mount(t);
  await paced.render({ text: 'Hi ' });
  await paced.advance(5);
  await paced.render({ text: `Hi ${words(100)}` });
  await paced.advance(30);
  const before = paced.shown();
  assert.ok(before > 3);
  await paced.render({ text: `Hi ${words(150)}` });
  assert.equal(paced.shown(), before, 'a delivery of 250 over a backlog past 600 keeps pacing');
});

test('drained, the reveal idles; the next arrival reveals from the next frame, timed from its arrival', async (t) => {
  const view = await mount(t);
  await view.render({ text: 'Hi ' });
  await view.advance(1000);
  await view.render({ text: `Hi ${words(4)}` });
  assert.equal(view.shown(), 3);
  const grew = await view.frames(1);
  assert.ok(grew[0] >= 1 && grew[0] <= 3, `a frame's worth, not the second idle (${grew})`);
});

test('the part ending reveals the rest over frames, all of it within 250 ms; a remount before that continues where it was', async (t) => {
  const view = await mount(t);
  await view.render({ text: 'Hi ' });
  await view.advance(5);
  await view.render({ text: `Hi ${words(40)}` });
  await view.advance(70);
  const shown = view.shown();
  assert.ok(shown > 3 && shown < 203);
  const again = document.createElement('div');
  document.body.append(again);
  const root = createRoot(again);
  const id = `pacer-${probes - 1}`;
  await act(async () => root.render(React.createElement(Probe, { id, text: `Hi ${words(40)}` })));
  assert.equal(again.textContent.length, shown, 'a second mount of the row shows the same');
  await act(async () => root.unmount());
  await view.render({ text: `Hi ${words(40)}`, streaming: false });
  assert.equal(view.shown(), shown, 'ended: nothing shows at once');
  const grew = await view.frames(Math.ceil(REVEAL_END_MS / FRAME_MS) + 1);
  assert.equal(view.shown(), 203, `all of it by ${REVEAL_END_MS} ms`);
  const revealing = grew.filter((chars) => chars > 0);
  assert.ok(revealing.length >= 10, `spread over frames: ${grew}`);
  // The last frame takes what is left.
  const steady = revealing.slice(0, -1);
  assert.ok(Math.max(...steady) <= Math.min(...steady) + 2, `at an even rate: ${grew}`);
  await view.advance(200);
  assert.equal(view.shown(), 203, 'and stays whole');
  // Streaming again after it settled goes on from what shows; nothing starts
  // over.
  await view.render({ text: `Hi ${words(41)}` });
  assert.equal(view.shown(), 203);
  await view.advance(200);
  assert.equal(view.shown(), 208);
});

test('an end delivering more than 600 over a backlog past 600 still reveals over frames, all of it within 250 ms', async (t) => {
  const view = await mount(t);
  await view.render({ text: 'Hi ' });
  await view.advance(5);
  await view.render({ text: `Hi ${words(60)}` });
  await view.advance(30);
  const shown = view.shown();
  assert.ok(shown > 3 && 303 - shown > 220, `a backlog past 220 waits (${303 - shown})`);
  // The final snapshot, with no live update between: 700 more in one delivery.
  await view.render({ text: `Hi ${words(200)}`, streaming: false });
  assert.equal(view.shown(), shown, 'ended: nothing shows at once');
  const grew = await view.frames(Math.ceil(REVEAL_END_MS / FRAME_MS) + 1);
  assert.equal(view.shown(), 1003, `all of it by ${REVEAL_END_MS} ms`);
  const revealing = grew.filter((chars) => chars > 0);
  assert.ok(revealing.length >= 10, `spread over frames: ${grew}`);
  assert.ok(Math.max(...grew) < (1003 - shown) / 3, `no frame takes most of it: ${grew}`);
});

test('a hidden document runs no animation frames: what arrives shows at once, and hiding shows what waits', async (t) => {
  let hidden = true;
  Object.defineProperty(document, 'hidden', { configurable: true, get: () => hidden });
  t.after(() => delete document.hidden);
  const view = await mount(t);
  await view.render({ text: `Hi ${words(4)}` });
  assert.equal(view.shown(), 23, 'a first text');
  await view.render({ text: `Hi ${words(40)}` });
  assert.equal(view.shown(), 203, 'what arrives');
  hidden = false;
  const visible = await mount(t);
  await visible.render({ text: 'Hi ' });
  await visible.advance(40);
  await visible.render({ text: `Hi ${words(40)}` });
  await visible.frames(2);
  assert.ok(visible.shown() < 203, 'shown, it paces');
  hidden = true;
  await act(async () => document.dispatchEvent(new window.Event('visibilitychange')));
  assert.equal(visible.shown(), 203, 'hidden, what waited shows');
  hidden = false;
  await visible.render({ text: `Hi ${words(41)}` });
  await visible.render({ text: `Hi ${words(41)}`, streaming: false });
  assert.ok(visible.shown() < 208, 'ending, it paces the rest');
  hidden = true;
  await act(async () => document.dispatchEvent(new window.Event('visibilitychange')));
  assert.equal(visible.shown(), 208, 'hidden while ending, the rest shows');
});

/** Reduced motion on or off for the rest of test `t`. */
const motionRestored = new WeakSet();
function reducedMotion(t, on) {
  if (!motionRestored.has(t)) {
    motionRestored.add(t);
    const original = globalThis.matchMedia;
    t.after(() => {
      globalThis.matchMedia = original;
    });
  }
  globalThis.matchMedia = (query) => ({
    matches: on && /reduce/.test(query),
    addEventListener() {},
    removeEventListener() {},
  });
}

/** A probe of row `id` that mounts and unmounts on the test's clock. */
function row(t, id) {
  clock(t);
  let root = null;
  let host = null;
  return {
    async mount(props) {
      host = document.createElement('div');
      document.body.append(host);
      root = createRoot(host);
      await act(async () => root.render(React.createElement(Probe, { id, ...props })));
    },
    render: (props) => act(async () => root.render(React.createElement(Probe, { id, ...props }))),
    unmount: () => act(async () => root.unmount()),
    shown: () => host.textContent.length,
    text: () => host.textContent,
  };
}

async function advanceClock(t, ms) {
  const time = clock(t);
  for (let at = 0; at < ms; at += 1) {
    time.now += 1;
    await act(async () => t.mock.timers.tick(1));
  }
}

test('a motion change keeps the reveal and its row: it goes on from what shows', async (t) => {
  const view = row(t, `pacer-motion-${probes++}`);
  reducedMotion(t, true);
  await view.mount({ text: words(60) });
  assert.equal(view.shown(), 300, 'reduced motion: shown at once');
  reducedMotion(t, false);
  await view.render({ text: words(70) });
  assert.equal(view.shown(), 300, 'what showed stays shown');
  await advanceClock(t, 1800);
  assert.equal(view.shown(), 350, 'the mounted row keeps revealing');
  await view.unmount();
});

test('an unmounted row reveals nothing; its remount continues where it stopped', async (t) => {
  const view = row(t, `pacer-pause-${probes++}`);
  await view.mount({ text: 'Hi ' });
  await advanceClock(t, 5);
  await view.render({ text: `Hi ${words(40)}` });
  await advanceClock(t, 70);
  const shown = view.shown();
  assert.ok(shown > 3 && shown < 203);
  await view.unmount();
  await advanceClock(t, 1000);
  await view.mount({ text: `Hi ${words(40)}` });
  assert.equal(view.shown(), shown, 'nothing revealed while unmounted');
  await advanceClock(t, 17);
  const resumed = view.shown();
  assert.ok(resumed > shown && resumed < shown + 10, `revealing again, timed from the remount (${resumed})`);
  await view.render({ text: `Hi ${words(40)}`, streaming: false });
  await advanceClock(t, REVEAL_END_MS + 16);
  assert.equal(view.shown(), 203, 'ended, the rest showed');
  await view.unmount();
});

test("deleting a session drops its rows' reveals and fade timelines", async (t) => {
  const { deleteSessionImagePreviews } = await import('./image-preview-store.ts');
  const { streamFadeTimeline } = await import('./markdown-stream-fade.ts');
  const { rememberTranscriptRowNamespace } = await import('./transcript-virtual-cache.ts');
  const view = row(t, 'gone-s:r1');
  await view.mount({ text: 'Hi ' });
  await advanceClock(t, 5);
  await view.render({ text: `Hi ${words(40)}` });
  await advanceClock(t, 300);
  const shown = view.shown();
  assert.ok(shown > 23);
  await view.unmount();
  assert.ok(streamFadeTimeline('gone-s:r1', true));
  rememberTranscriptRowNamespace('gone-ns', 'draft-gone');
  assert.ok(streamFadeTimeline('draft-gone:r1', true));
  assert.ok(streamFadeTimeline('kept-s:r1', true));
  deleteSessionImagePreviews('gone-s');
  deleteSessionImagePreviews('gone-ns');
  assert.equal(streamFadeTimeline('gone-s:r1', false), null);
  assert.equal(streamFadeTimeline('draft-gone:r1', false), null, 'its namespace too');
  assert.ok(streamFadeTimeline('kept-s:r1', false), 'other sessions keep theirs');
  await view.mount({ text: `Hi ${words(20)}` });
  assert.equal(view.shown(), 1, 'the reveal starts over: its first character');
  await view.unmount();
});

test('unpaced (chat): what arrived shows whole, at most one paint per 33 ms', async (t) => {
  const view = await mount(t);
  await view.render({ text: 'Hi', paced: false });
  assert.equal(view.shown(), 2);
  await view.advance(10);
  await view.render({ text: `Hi ${words(40)}`, paced: false });
  assert.equal(view.shown(), 2, 'within 33 ms of the last paint');
  await view.advance(25);
  assert.equal(view.shown(), 203, 'then everything at once');
});

/** The work one delivery of 40 characters and the animation frames after it do, on average, revealing a live part that
 *  starts `length` characters long (`opening`, then lines of 79 characters), its source's word for it kept (a text
 *  without one is compared with what showed to tell growth from a rewrite). */
async function revealWork(t, opening, length) {
  const view = row(t, `pacer-work-${probes++}`);
  const source = {};
  const line = (index) => `line ${String(index).padStart(6, '0')} ${'w'.repeat(66)}\n`;
  let text = opening;
  for (let index = 0; text.length < length; index += 1) text += line(index);
  await view.mount({ text, source });
  await advanceClock(t, 32);
  // A first delivery reads what the part had (once): the deliveries after it are counted.
  text += `${'x'.repeat(39)} `;
  await view.render({ text, source });
  await advanceClock(t, 32);
  const before = view.shown();
  const work = countCharacterWork();
  for (let index = 0; index < 20; index += 1) {
    text += `${'x'.repeat(39)}${index % 2 ? '\n' : ' '}`;
    await view.render({ text, source });
    await advanceClock(t, 32);
  }
  const read = work.stop() / 20;
  assert.ok(view.shown() > before, 'it revealed on');
  await view.unmount();
  return read;
}

test('a short reply that ended and was let go, its row gone, shows what it showed when it streams on in a new row', async (t) => {
  const view = row(t, `pacer-mark-${probes++}`);
  await view.mount({ text: 'Hi ' });
  await advanceClock(t, 5);
  await view.render({ text: `Hi ${words(10)}` });
  await advanceClock(t, 600);
  await view.render({ text: `Hi ${words(10)}`, streaming: false });
  assert.equal(view.shown(), 53, 'ended, all of it shows');
  await view.unmount();
  await view.mount({ text: `Hi ${words(11)}` });
  assert.ok(view.shown() >= 53, `nothing it showed is taken back (${view.shown()})`);
  await advanceClock(t, 600);
  assert.equal(view.shown(), 58, 'and the rest reveals');
  await view.unmount();
});

test('a live text replaced by one that does not go on from it, neither with a source word, is taken as rewritten', async (t) => {
  const view = row(t, `pacer-unsaid-${probes++}`);
  await view.mount({ text: `Hi ${words(10)}` });
  await advanceClock(t, 600);
  assert.equal(view.shown(), 53, 'all of it shows');
  const replaced = `Ho ${words(10, 50)}`;
  await view.render({ text: replaced });
  assert.ok(view.shown() < 53, `not shown whole as if it grew (${view.shown()})`);
  assert.ok(replaced.startsWith(view.text()), 'what shows is the new text’s');
  await view.unmount();
});

test('with no source word, a line not shown yet replaced by a fence opener reveals the code under it as code', async (t) => {
  const view = row(t, `pacer-unsaid-fence-${probes++}`);
  const intro = 'Intro.\n';
  await view.mount({ text: `${intro}A plain prose line follows here and goes on for a while.\n` });
  await advanceClock(t, 1);
  const before = view.text();
  assert.ok(before.length > 0 && before.length <= intro.length, `only the intro shows so far (${JSON.stringify(before)})`);
  // What showed reads the same: the text goes on from it, its unshown line now a fence.
  const replaced = `${intro}\`\`\`js\n| col | x`;
  await view.render({ text: replaced });
  assert.ok(view.text().startsWith(before), 'what showed stays');
  await advanceClock(t, 600);
  assert.equal(view.text(), replaced, 'the code line with its pipe reveals without waiting for its line break');
  await view.unmount();
});

test('each delivery to a long live part and the frames after it read about what it added, however long it is', async (t) => {
  const shorter = await revealWork(t, 'Intro.\n\n', 100_000);
  const longer = await revealWork(t, 'Intro.\n\n', 300_000);
  assert.ok(longer < 1.25 * shorter, `${Math.round(longer)} read per delivery at 300k, ${Math.round(shorter)} at 100k`);
});

test('each delivery ending inside a long code block and the frames after it read about what it added', async (t) => {
  const opening = 'Intro.\n\n```sh\necho one\n```\n\nThen:\n\n```js\n';
  const shorter = await revealWork(t, opening, 100_000);
  const longer = await revealWork(t, opening, 300_000);
  assert.ok(longer < 1.25 * shorter, `${Math.round(longer)} read per delivery at 300k, ${Math.round(shorter)} at 100k`);
});
