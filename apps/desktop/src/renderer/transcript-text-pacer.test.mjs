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
const { REVEAL_END_MS, REVEAL_LAG_MAX_MS, useTranscriptTextReveal } = await import('./use-transcript-text-reveal.ts');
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
  assert.ok(Math.max(...steady) <= Math.min(...steady) + 5, `at an even rate, a word either way: ${grew}`);
  await view.advance(200);
  assert.equal(view.shown(), 203, 'and stays whole');
  // Streaming again after it settled goes on from what shows; nothing starts
  // over.
  await view.render({ text: `Hi ${words(41)}` });
  assert.equal(view.shown(), 203);
  await view.advance(200);
  assert.equal(view.shown(), 208);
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
  // The first text reveals within the lag, and a first delivery reads what the part had (once): the deliveries after
  // them are counted.
  await advanceClock(t, REVEAL_LAG_MAX_MS);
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

test('each delivery to a long live part and the frames after it read about what it added, however long it is', async (t) => {
  const shorter = await revealWork(t, 'Intro.\n\n', 100_000);
  const longer = await revealWork(t, 'Intro.\n\n', 300_000);
  assert.ok(longer < 1.25 * shorter, `${Math.round(longer)} read per delivery at 300k, ${Math.round(shorter)} at 100k`);
});
