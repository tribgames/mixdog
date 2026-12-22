import assert from 'node:assert/strict';
import test from 'node:test';
import React, { act } from 'react';
import { createRoot } from 'react-dom/client';
import { installTestDom } from './test-support/test-dom.mjs';

const { document } = installTestDom(null, {
  html: '<!doctype html><html><body></body></html>',
  jsdom: { pretendToBeVisual: true },
  expose: ['HTMLElement', 'MutationObserver', 'navigator'],
});
const { createStreamClock, STREAM_STEPS_PER_SECOND } = await import('./stream-clock.ts');
const { STREAM_FADE_DURATION_MS } = await import('./markdown-stream-fade.ts');
const { TranscriptRow } = await import('./transcript-row.tsx');
const { MarkdownSessionContext } = await import('./MarkdownLink.tsx');
const { preloadMarkdownBody } = await import('./markdown-body-loader.ts');
const { preloadSyncMarkdownParser } = await import('./markdown-worker-client.ts');
await preloadMarkdownBody();
await preloadSyncMarkdownParser();

/** The steps `clock` takes over a second of frames at `hz`, once it has seen the rate; `offsets`: how far off its time
 *  each frame of a repeating run comes. */
function stepsASecond(clock, hz, from = 10_000, offsets = [0]) {
  let taken = 0;
  for (let frame = 0; frame < hz * 2; frame += 1) {
    const due = clock.due(from + (frame * 1000) / hz + offsets[frame % offsets.length]);
    if (frame >= hz && due) taken += 1;
  }
  return taken;
}

test('a much faster screen steps at the given rate, any other with every frame', () => {
  for (const [rate, screens] of [
    [60, [120, 144, 165, 240]],
    [30, [60, 75, 165]],
  ]) {
    for (const hz of screens) {
      const taken = stepsASecond(createStreamClock(rate), hz);
      assert.ok(Math.abs(taken - rate) <= 1, `${rate} on ${hz} Hz: ${taken}`);
    }
  }
  for (const hz of [50, 60, 75, 90]) assert.equal(stepsASecond(createStreamClock(60), hz), hz);
  assert.equal(stepsASecond(createStreamClock(Number.POSITIVE_INFINITY), 165), 165);
});

test('the window moved to another screen takes that one, and a late frame changes nothing', () => {
  const clock = createStreamClock(60);
  assert.equal(stepsASecond(clock, 60), 60);
  assert.ok(stepsASecond(clock, 165, 20_000) <= 61);
  assert.equal(stepsASecond(clock, 60, 30_000), 60);
  assert.ok(stepsASecond(clock, 165, 40_000) <= 61);
  clock.due(50_000);
  clock.due(50_012);
  assert.equal(clock.due(50_015), false, 'still on the fast screen');
});

test('frames coming off their time do not change what the screen is: 100 Hz takes every frame, 120 Hz the steps', () => {
  // Alternating, drifting early two frames in three, one late frame in a run, and none in order.
  for (const offsets of [
    [2, -2],
    [2, 0, -2],
    [0, 0, 0, 3, 0, 0, 0, 0],
    [1.5, -2, 0.5, 2, -1, -0.5, 1, -1.5, 0, 2, -2],
  ]) {
    const clock = createStreamClock(60);
    assert.equal(stepsASecond(clock, 100, 10_000, offsets), 100, `100 Hz, ${offsets}`);
    const taken = stepsASecond(clock, 120, 20_000, offsets);
    assert.ok(taken >= 59 && taken <= 64, `120 Hz, ${offsets}: ${taken}`);
    assert.equal(stepsASecond(clock, 100, 30_000, offsets), 100, `back on 100 Hz, ${offsets}`);
  }
});

test('every reply asking in one frame gets the same answer', () => {
  const clock = createStreamClock(60);
  stepsASecond(clock, 165);
  const answers = Array.from({ length: 20 }, (_, frame) => {
    const at = 20_000 + (frame * 1000) / 165;
    return [clock.due(at), clock.due(at)];
  });
  assert.ok(answers.some(([due]) => due) && answers.some(([due]) => !due));
  for (const [first, second] of answers) assert.equal(first, second);
});

test('the stepped fade is the plain one, read once a step', (t) => {
  document.timeline = { currentTime: 0 };
  t.after(() => delete document.timeline);
  const clock = createStreamClock(60);
  assert.equal(clock.fade(0, STREAM_FADE_DURATION_MS), null, 'no fast screen seen');
  stepsASecond(clock, 165);
  const stops = /^linear\((.*)\)$/
    .exec(clock.fade(0, STREAM_FADE_DURATION_MS).easing)[1]
    .split(',')
    .map((stop) => {
      const [value, from, to] = stop.trim().split(/\s+/).map(Number.parseFloat);
      return { value, from, to };
    });
  // CSS ease-out: cubic-bezier(0, 0, 0.58, 1).
  const easeOut = (share) => {
    let low = 0;
    let high = 1;
    const curve = (t, first, second) => 3 * (1 - t) ** 2 * t * first + 3 * (1 - t) * t ** 2 * second + t ** 3;
    for (let round = 0; round < 40; round += 1) {
      const middle = (low + high) / 2;
      if (curve(middle, 0, 0.58) < share) low = middle;
      else high = middle;
    }
    return curve(low, 0, 1);
  };
  assert.equal(stops.length, Math.ceil(STREAM_FADE_DURATION_MS / (1000 / 60)));
  stops.forEach(({ value, from, to }, step) => {
    const share = (step * (1000 / 60)) / STREAM_FADE_DURATION_MS;
    assert.ok(Math.abs(from / 100 - share) < 1e-3, `step ${step} starts at ${from}%`);
    assert.equal(to, stops[step + 1]?.from ?? 100, `step ${step} holds`);
    assert.ok(Math.abs(value - easeOut(share)) < 1e-3, `step ${step}: ${value}`);
  });
});

test('a reply streaming on a 165 Hz screen changes at most once a step of the clock, its fades with it', async (t) => {
  const stepped = Number.isFinite(STREAM_STEPS_PER_SECOND);
  const stepMs = 1000 / (stepped ? STREAM_STEPS_PER_SECOND : 165);
  let now = 5_000;
  let ids = 0;
  let queue = new Map();
  t.mock.method(performance, 'now', () => now);
  t.mock.method(globalThis, 'requestAnimationFrame', (callback) => {
    queue.set(++ids, callback);
    return ids;
  });
  t.mock.method(globalThis, 'cancelAnimationFrame', (id) => queue.delete(id));
  document.timeline = {
    get currentTime() {
      return now;
    },
  };
  t.after(() => delete document.timeline);
  const host = document.createElement('div');
  document.body.append(host);
  const root = createRoot(host);
  t.after(() => act(async () => root.unmount()));
  const text = `Hi ${'word '.repeat(400)}`;
  const render = (length) =>
    act(async () =>
      root.render(
        React.createElement(
          MarkdownSessionContext.Provider,
          { value: 'fast' },
          React.createElement(TranscriptRow, {
            item: { id: 'f1', kind: 'assistant', text: text.slice(0, length), streaming: true },
            revealKey: 'fast:f1',
            paced: true,
          })
        )
      )
    );
  await render(3);
  const changedAt = [];
  let shown = '';
  for (let frame = 1; frame <= 165; frame += 1) {
    now = 5_000 + (frame * 1000) / 165;
    if (frame % 7 === 0) await render(3 + frame * 3);
    const running = queue;
    queue = new Map();
    await act(async () => {
      for (const callback of running.values()) callback(now);
    });
    const painted = host.querySelector('.markdown').textContent;
    if (painted !== shown) changedAt.push(now);
    shown = painted;
  }
  const steps = changedAt.filter((at) => at > 5_200).map((at) => Math.floor(at / stepMs + 1e-6));
  assert.ok(steps.length > 15, `it streams (${steps.length})`);
  assert.equal(new Set(steps).size, steps.length, `one change a step: ${steps}`);
  const fade = [...host.querySelectorAll('[data-stream-fade]')].at(-1).style;
  if (!stepped) {
    assert.equal(fade.getPropertyValue('--mx-fade-ease'), '', 'the plain fade');
    return;
  }
  assert.match(fade.getPropertyValue('--mx-fade-ease'), /^linear\(/);
  const start = changedAt.map((at) => (at + Number.parseFloat(fade.getPropertyValue('--mx-fade-delay'))) / stepMs);
  assert.ok(
    start.some((step) => Math.abs(step - Math.round(step)) < 1e-6),
    'its steps fall on the clock'
  );
});
