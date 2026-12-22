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
const { REVEAL_END_MS, REVEAL_LAG_MAX_MS, REVEAL_LAG_MS, revealLag, useTranscriptTextReveal } = await import(
  './use-transcript-text-reveal.ts'
);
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

test('while text waits every animation frame reveals some, picking up speed gradually, all of it within the lag', async (t) => {
  const view = await mount(t);
  await view.render({ text: 'Hi ' });
  await view.advance(40);
  assert.equal(view.shown(), 3);
  await view.render({ text: `Hi ${words(40)}` });
  assert.equal(view.shown(), 3, 'nothing before the next frame');
  const grew = await view.frames(Math.ceil(REVEAL_LAG_MS / FRAME_MS) + 1);
  assert.equal(view.shown(), 203, `all of it within ${REVEAL_LAG_MS} ms: ${grew}`);
  const revealing = grew.filter((chars) => chars > 0);
  assert.ok(
    revealing.every((chars) => chars >= 1),
    `every frame reveals some until it is all shown: ${grew}`
  );
  assert.ok(grew[0] <= 6, `it starts slow: ${grew}`);
  const jumps = revealing.slice(1, -1).map((chars, index) => chars - revealing[index]);
  assert.ok(Math.max(...jumps) <= 10, `no frame takes more than two words over the one before: ${grew}`);
});

test('the lag: 300 ms, growing a tenth of the time streamed, stretched to span the gap between deliveries, at most 1.2 s', () => {
  assert.equal(revealLag(0, 0), 300);
  assert.equal(revealLag(2000, 0), 500, 'a tenth of the 2 s streamed');
  assert.equal(revealLag(0, 20), 300, 'deliveries close together keep it');
  assert.equal(revealLag(0, 400), 720, 'a relayed stream: one and a half gaps, and the ease');
  assert.equal(revealLag(60_000, 0), REVEAL_LAG_MAX_MS);
  assert.equal(revealLag(0, 5000), REVEAL_LAG_MAX_MS);
});

test('a first text of any length shows its first character, then reveals over frames within the lag', async (t) => {
  const short = await mount(t);
  await short.render({ text: `  ${words(79)}` });
  assert.equal(short.host.textContent, '  w', 'leading space and the first character');
  const long = await mount(t);
  await long.render({ text: words(200) });
  assert.equal(long.shown(), 1, 'not at once: its first character');
  const grew = await long.frames(Math.ceil(REVEAL_LAG_MS / FRAME_MS) + 1);
  assert.equal(long.shown(), 1000, `all of it within ${REVEAL_LAG_MS} ms: ${grew}`);
  assert.ok(grew.filter((chars) => chars > 0).length >= 12, `spread over frames: ${grew}`);
  assert.ok(Math.max(...grew) < 1000 / 6, `no frame takes most of it: ${grew}`);
});

test('one large delivery over a backlog reveals over frames, picking up speed, within the lag', async (t) => {
  const view = await mount(t);
  await view.render({ text: 'Hi ' });
  await view.advance(5);
  await view.render({ text: `Hi ${words(100)}` });
  await view.advance(30);
  const before = view.shown();
  assert.ok(before > 3 && 503 - before > 400, `a backlog waits (${503 - before})`);
  // 1,000 more in one delivery.
  await view.render({ text: `Hi ${words(300)}` });
  assert.equal(view.shown(), before, 'nothing shows at once');
  const grew = await view.frames(Math.ceil(revealLag(60, 0) / FRAME_MS) + 1);
  assert.equal(view.shown(), 1503, `all of it within the lag: ${grew}`);
  assert.ok(grew.filter((chars) => chars > 0).length >= 12, `spread over frames: ${grew}`);
  assert.ok(Math.max(...grew) < (1503 - before) / 6, `no frame takes most of it: ${grew}`);
});

test('a steady stream with a burst: every frame shows all that arrived a lag ago, and the burst lands on no frame', async (t) => {
  const view = await mount(t);
  let text = 'Hi ';
  await view.render({ text });
  // What had arrived by each time.
  const arrived = [[performance.now(), text.length]];
  const lagging = [];
  const grew = [];
  for (let delivery = 0; delivery < 120; delivery += 1) {
    text += delivery === 60 ? words(200) : words(2);
    await view.render({ text });
    arrived.push([performance.now(), text.length]);
    for (let frame = 0; frame < 2; frame += 1) {
      const before = view.shown();
      await view.advance(FRAME_MS);
      grew.push(view.shown() - before);
      const now = performance.now();
      const due = arrived.findLast(([at]) => at <= now - REVEAL_LAG_MAX_MS)?.[1] ?? 0;
      if (view.shown() < due) lagging.push(`${now}: ${view.shown()} < ${due}`);
    }
  }
  assert.deepEqual(lagging, [], `the lag stays within ${REVEAL_LAG_MAX_MS} ms`);
  assert.ok(Math.max(...grew) < 1000 / 6, `the burst of 1,000 lands on no frame: ${Math.max(...grew)}`);
  const drops = grew.slice(1).map((chars, index) => grew[index] - chars);
  assert.ok(Math.max(...drops) <= 30, `no frame halves the pace after the burst: ${grew}`);
});

test('deliveries a round trip apart (a relayed stream) each reveal over the gap to the next, with no stall', async (t) => {
  const view = await mount(t);
  let text = 'Hi ';
  await view.render({ text });
  const grew = [];
  for (let delivery = 0; delivery < 10; delivery += 1) {
    text += words(30);
    await view.render({ text });
    // 450 ms to the next delivery.
    grew.push(await view.frames(28));
    await view.advance(2);
  }
  // The lag spans the gap from the second gap on.
  const settled = grew.slice(2);
  for (const frames of settled) {
    assert.ok(
      frames.every((chars) => chars >= 1),
      `every frame between deliveries reveals some: ${frames}`
    );
    assert.ok(Math.max(...frames) <= 150 / 6, `no delivery lands whole: ${frames}`);
  }
});

test('a reply sent to a phone in batches of 90 ms reveals as evenly as one delivered every 30 ms', async (t) => {
  /** The frames of a steady reply of `rate` words every 30 ms, delivered every `period` ms, once its pace settled. */
  const pace = async (rate, period) => {
    const view = await mount(t);
    let text = 'Hi ';
    await view.render({ text });
    const grew = [];
    let before = view.shown();
    for (let at = 1; at <= 2_880; at += 1) {
      await view.advance(1);
      if (at % period === 0) {
        text += words((rate * period) / 30, text.length / 5);
        await view.render({ text });
      }
      if (at % FRAME_MS === 0) {
        grew.push(view.shown() - before);
        before = view.shown();
      }
    }
    const settled = grew.slice(60);
    const still = Math.max(
      ...settled.map((chars, at) => (chars > 0 ? 0 : settled.slice(at).findIndex((next) => next > 0)))
    );
    return { most: Math.max(...settled), still, settled, waiting: text.length - view.shown() };
  };
  for (const rate of [1, 2, 6]) {
    const steady = await pace(rate, 30);
    const batched = await pace(rate, 90);
    const frames = `${rate}: ${batched.settled} against ${steady.settled}`;
    assert.ok(batched.still <= steady.still, `no longer pause between two frames that reveal: ${frames}`);
    assert.ok(batched.most <= steady.most + 5, `no frame takes more than a word over the steady pace: ${frames}`);
    assert.ok(batched.waiting <= steady.waiting + rate * 3 * 5, `no more than a batch further behind: ${frames}`);
  }
});

test('deliveries speeding up after a slow stretch: the lag shrinks gradually, no frame catches up in one jump', async (t) => {
  const view = await mount(t);
  let text = 'Hi ';
  await view.render({ text });
  // A relayed stretch: 150 characters every 700 ms stretches the lag to about a second.
  for (let delivery = 0; delivery < 6; delivery += 1) {
    text += words(30);
    await view.render({ text });
    await view.frames(43);
    await view.advance(12);
  }
  // Then a local stream: 10 characters every 32 ms (about 5 a frame).
  const grew = [];
  for (let delivery = 0; delivery < 60; delivery += 1) {
    text += words(2);
    await view.render({ text });
    grew.push(...(await view.frames(2)));
  }
  assert.ok(Math.max(...grew) <= 20, `no frame takes more than a few frames' pace: ${grew}`);
});

test('each frame ends on a word boundary: no word shows part of itself once all of it arrived', async (t) => {
  for (const [name, body] of [
    ['latin', words(40)],
    ['korean', '안녕하세요 오늘은 스트리밍 텍스트가 어절 단위로 자연스럽게 나타나는지 확인합니다 '.repeat(4)],
  ]) {
    const view = await mount(t);
    await view.render({ text: 'Hi ' });
    await view.advance(40);
    const text = `Hi ${body}`;
    await view.render({ text });
    const inside = [];
    for (let frame = 0; frame < 30 && view.shown() < text.length; frame += 1) {
      await view.advance(FRAME_MS);
      const at = view.shown();
      if (at < text.length && text[at] !== ' ' && text[at - 1] !== ' ') inside.push(text.slice(at - 6, at + 6));
    }
    assert.deepEqual(inside, [], `${name}: frames cut inside a word`);
  }
});

test('a row in a pane out of view reveals every 100 ms, not every frame; back in view, every frame again', async (t) => {
  const { EntryOnScreenContext } = await import('./use-session-entry-trace.ts');
  clock(t);
  const id = `pacer-offscreen-${probes++}`;
  const host = document.createElement('div');
  document.body.append(host);
  const root = createRoot(host);
  t.after(() => act(async () => root.unmount()));
  const render = (text, onScreen) =>
    act(async () =>
      root.render(
        React.createElement(
          EntryOnScreenContext.Provider,
          { value: onScreen },
          React.createElement(Probe, { id, text })
        )
      )
    );
  const frames = async (count) => {
    const grew = [];
    for (let frame = 0; frame < count; frame += 1) {
      const before = host.textContent.length;
      await advanceClock(t, FRAME_MS);
      grew.push(host.textContent.length - before);
    }
    return grew;
  };
  await render('Hi ', false);
  await advanceClock(t, 40);
  const text = `Hi ${words(100)}`;
  await render(text, false);
  const away = await frames(19);
  assert.ok(away.filter((chars) => chars > 0).length <= 4, `out of view, a reveal every 100 ms: ${away}`);
  await render(`${text}${words(100, 100)}`, true);
  const back = await frames(6);
  assert.ok(
    back.every((chars) => chars > 0),
    `in view, every frame: ${back}`
  );
});

/** `count` animation frames of the test's clock: what each revealed in `host`. */
async function revealedBy(t, host, count) {
  const grew = [];
  for (let frame = 0; frame < count; frame += 1) {
    const before = host.textContent.length;
    await advanceClock(t, FRAME_MS);
    grew.push(host.textContent.length - before);
  }
  return grew;
}

test('a row on a surface kept behind another reveals every 100 ms; a row of the same part in view keeps every frame', async (t) => {
  const { SurfaceActiveContext } = await import('./surface-activity.ts');
  clock(t);
  const id = `pacer-kept-${probes++}`;
  const [shown, kept] = [0, 1].map(() => {
    const host = document.createElement('div');
    document.body.append(host);
    const root = createRoot(host);
    return { host, root };
  });
  t.after(() => act(async () => kept.root.unmount()));
  const render = (text) =>
    act(async () => {
      for (const { root } of [shown, kept])
        root.render(
          React.createElement(
            SurfaceActiveContext.Provider,
            { value: root === shown.root },
            React.createElement(Probe, { id, text })
          )
        );
    });
  await render('Hi ');
  await advanceClock(t, 40);
  await render(`Hi ${words(100)}`);
  const together = await revealedBy(t, shown.host, 6);
  assert.ok(
    together.every((chars) => chars > 0),
    `one of its rows in view, every frame: ${together}`
  );
  await act(async () => shown.root.unmount());
  const alone = await revealedBy(t, kept.host, 8);
  assert.ok(kept.host.textContent.length < 503, 'text still waits');
  assert.ok(alone.filter((chars) => chars > 0).length <= 2, `only the kept row left, a reveal every 100 ms: ${alone}`);
});

test('a kept row shown again goes on from where a row in view all along is', async (t) => {
  const { SurfaceActiveContext } = await import('./surface-activity.ts');
  clock(t);
  const id = `pacer-back-${probes++}`;
  const rows = ['seen', 'kept'].map((name) => {
    const host = document.createElement('div');
    document.body.append(host);
    const root = createRoot(host);
    t.after(() => act(async () => root.unmount()));
    const render = (text, active = true) =>
      act(async () =>
        root.render(
          React.createElement(
            SurfaceActiveContext.Provider,
            { value: active },
            React.createElement(Probe, { id: `${id}-${name}`, text })
          )
        )
      );
    return { render, shown: () => host.textContent.length };
  });
  const [seen, kept] = rows;
  const text = `Hi ${words(100)}`;
  for (const row of rows) await row.render('Hi ', row === seen);
  await advanceClock(t, 40);
  for (const row of rows) await row.render(text, row === seen);
  // Its next reveal would be 100 ms after its last frame.
  await advanceClock(t, 7 * FRAME_MS);
  await kept.render(text);
  await advanceClock(t, FRAME_MS);
  const before = seen.shown();
  await advanceClock(t, FRAME_MS);
  const back = kept.shown();
  await advanceClock(t, FRAME_MS);
  assert.ok(before <= back && back <= seen.shown(), `within a frame: ${back} between ${before} and ${seen.shown()}`);
  assert.ok(back < text.length, 'text still waits');
});

test('a settled row is not rendered again as its conversation enters, is kept behind another or hands over', async () => {
  const { SurfaceActiveContext } = await import('./surface-activity.ts');
  const { PaneHandOverContext } = await import('./session-rail-layout.ts');
  const { EntryOnScreenContext } = await import('./use-session-entry-trace.ts');
  const { TranscriptEnteringContext } = await import('./use-transcript-text-reveal.ts');
  const rendered = { settled: 0, live: 0 };
  const Row = ({ state }) => {
    rendered[state] += 1;
    const streaming = state === 'live';
    return useTranscriptTextReveal({ key: `pacer-context-${state}`, text: 'Hi', streaming, paced: true }).text;
  };
  const rows = Object.keys(rendered).map((state) => React.createElement(Row, { key: state, state }));
  for (const [context, first, then] of [
    [TranscriptEnteringContext, true, false],
    [SurfaceActiveContext, true, false],
    [EntryOnScreenContext, true, false],
    [PaneHandOverContext, null, 'outgoing'],
  ]) {
    const root = createRoot(document.createElement('div'));
    const render = (value) => act(async () => root.render(React.createElement(context.Provider, { value }, rows)));
    await render(first);
    const before = { ...rendered };
    await render(then);
    assert.equal(rendered.settled, before.settled, 'the settled row');
    assert.ok(rendered.live > before.live, 'a streaming row follows it');
    await act(async () => root.unmount());
  }
});

test('a held line that reveals whole is paid back from the frames after it', async (t) => {
  const view = await mount(t);
  await view.render({ text: 'Intro words here.\n' });
  await view.advance(400);
  const row = `\n| ${'cell '.repeat(14)}|\n`;
  let text = 'Intro words here.\n';
  const grew = [];
  for (let delivery = 0; delivery < 31; delivery += 1) {
    text += delivery % 6 === 5 ? row : 'plain words ';
    await view.render({ text });
    grew.push(...(await view.frames(2)));
  }
  grew.push(...(await view.frames(60)));
  const total = grew.reduce((sum, chars) => sum + chars, 0);
  const jumps = grew.filter((chars) => chars >= row.length - 2).length;
  // Each row shows whole; the frames after it reveal less, so the reveal keeps its pace instead of running ahead.
  const after = grew.flatMap((chars, index) => (chars >= row.length - 2 ? grew.slice(index + 1, index + 4) : []));
  assert.ok(jumps >= 3, `the rows showed whole: ${grew}`);
  assert.ok(after.filter((chars) => chars === 0).length >= jumps, `paid back after each row: ${grew}`);
  assert.equal(total, text.length - 'Intro words here.\n'.length + 0, 'all of it showed');
});

test('drained, the reveal idles; the next arrival reveals from the next frame, timed from its arrival', async (t) => {
  const view = await mount(t);
  await view.render({ text: 'Hi ' });
  await view.advance(1000);
  await view.render({ text: `Hi ${words(4)}` });
  assert.equal(view.shown(), 3);
  const grew = await view.frames(1);
  assert.ok(grew[0] >= 1 && grew[0] <= 5, `a word, not the second idle (${grew})`);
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

test('the part ending with 700 more over a backlog past 220 reveals it over frames, all of it within 250 ms', async (t) => {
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

test('unpaced (a row of an entering conversation): what arrived shows whole, at most one paint per 33 ms', async (t) => {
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
  assert.ok(
    before.length > 0 && before.length <= intro.length,
    `only the intro shows so far (${JSON.stringify(before)})`
  );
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
