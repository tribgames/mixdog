import assert from 'node:assert/strict';
import { readFileSync } from 'node:fs';
import test from 'node:test';
import { installTestDom } from './test-support/test-dom.mjs';

installTestDom(null, { expose: ['navigator', 'Node', 'Element', 'HTMLElement'] });
window.matchMedia = () => ({ matches: false, addEventListener() {}, removeEventListener() {} });

const { default: React } = await import('react');
const { renderToStaticMarkup } = await import('react-dom/server');
const {
  ComposerUsageReadout,
  cacheHitShare,
  formatCompactTokens,
  fittingVariant,
  nextLiveSpeed,
  sameLiveSample,
  readoutVariants,
  usageReadoutParts,
  composerReadoutParts,
  sessionUsageTotals,
  outputTokensPerSecond,
  totalTokens,
  usageReadoutText,
  usageWithCostVariants,
  textWidths,
  FittedReadout,
  ReadoutLayoutContext,
} = await import('./composer-usage-readout.tsx');
const { SurfaceActiveContext } = await import('./surface-activity.ts');

// The readout measures through one canvas context for the whole module: it
// records its font sets and measured texts (7px per character).
const canvas = { sets: [], measured: [] };
{
  const context = {
    _font: '',
    get font() {
      return this._font;
    },
    set font(value) {
      canvas.sets.push(value);
      this._font = value;
    },
    measureText: (text) => {
      canvas.measured.push(text);
      return { width: text.length * 7 };
    },
  };
  const createElement = document.createElement.bind(document);
  document.createElement = (name) => (name === 'canvas' ? { getContext: () => context } : createElement(name));
}

// A fit pass measures every variant's items in one font, and every resize of
// the line runs one. Assigning the canvas `font` re-parses the shorthand each
// time, even to its current value.
test('a measurer measures each text once per font, setting the canvas font once per font', () => {
  canvas.sets.length = canvas.measured.length = 0;
  const font = 'normal 400 12px "Measure"';
  const textWidth = textWidths();
  const texts = ['42.1k tokens', '48 tok/s', 'Cache hit 92.0%', '·', '42.1k'];
  for (const pass of [1, 2]) {
    assert.deepEqual(
      texts.map((text) => textWidth(font, text)),
      texts.map((text) => text.length * 7),
      `pass ${pass}`
    );
  }
  assert.deepEqual(canvas.measured, texts, 'the second pass measures nothing again');
  assert.deepEqual(canvas.sets, [font]);
  // Another font is another width for the same text.
  assert.equal(textWidth('italic 400 12px "Measure"', '42.1k'), 35);
  assert.deepEqual(canvas.measured, [...texts, '42.1k']);
});

// A web font finishing its load changes every text's width, and nothing need
// resize: the widths measured in the fallback font must not be reused.
test('a fitted readout measures its texts again when a web font finishes loading', async (t) => {
  const { createRoot } = await import('react-dom/client');
  const { act } = React;
  const fonts = new window.EventTarget();
  Object.defineProperty(document, 'fonts', { configurable: true, value: fonts });
  const resizes = [];
  globalThis.ResizeObserver = class {
    constructor(callback) {
      resizes.push(callback);
    }
    observe() {}
    disconnect() {}
  };
  globalThis.MutationObserver = window.MutationObserver;
  globalThis.getComputedStyle = window.getComputedStyle.bind(window);
  globalThis.IS_REACT_ACT_ENVIRONMENT = true;
  const line = document.createElement('div');
  document.body.append(line);
  const root = createRoot(line);
  t.after(() => {
    line.remove();
    delete document.fonts;
    delete globalThis.MutationObserver;
    delete globalThis.ResizeObserver;
    delete globalThis.getComputedStyle;
    delete globalThis.IS_REACT_ACT_ENVIRONMENT;
  });
  canvas.measured.length = 0;
  const variants = [[{ text: 'Load 1' }, { text: 'Load 2', separator: true }], [{ text: 'Load 1' }]];
  await act(async () => {
    root.render(React.createElement(FittedReadout, { variants, onClick() {}, title: 'Usage' }));
  });
  const once = ['Load 1', 'Load 2', '·'];
  assert.deepEqual(canvas.measured, once);
  // A resize measures nothing again.
  act(() => resizes[0]());
  assert.deepEqual(canvas.measured, once);
  act(() => {
    fonts.dispatchEvent(new window.Event('loadingdone'));
  });
  assert.deepEqual(canvas.measured, [...once, ...once], 'measured afresh in the loaded font');
  // Unmounted, it no longer listens.
  act(() => root.unmount());
  fonts.dispatchEvent(new window.Event('loadingdone'));
  assert.deepEqual(canvas.measured, [...once, ...once]);
});

// The route label joins the readout's line after the readout mounted (its
// setting turned on, or the delegation mode arriving): nothing resizes yet,
// but the label takes room, so the readout must fit again and drop first.
test('a fitted readout hides when a sibling appears after mount and leaves no room', async (t) => {
  const { createRoot } = await import('react-dom/client');
  const { act } = React;
  const widths = new Map();
  const rect = Object.getOwnPropertyDescriptor(window.Element.prototype, 'getBoundingClientRect');
  window.Element.prototype.getBoundingClientRect = function () {
    return { width: widths.get(this) ?? 0, height: 0, top: 0, left: 0, right: 0, bottom: 0 };
  };
  globalThis.ResizeObserver = class {
    observe() {}
    disconnect() {}
  };
  globalThis.MutationObserver = window.MutationObserver;
  globalThis.getComputedStyle = window.getComputedStyle.bind(window);
  globalThis.IS_REACT_ACT_ENVIRONMENT = true;
  const style = document.createElement('style');
  style.textContent = '.after-mount-readout { padding: 0 4px; } .after-mount-line { padding: 0; }';
  document.head.append(style);
  const line = document.createElement('div');
  line.className = 'after-mount-line';
  Object.defineProperty(line, 'clientWidth', { configurable: true, value: 300 });
  document.body.append(line);
  const root = createRoot(line);
  t.after(() => {
    line.remove();
    style.remove();
    Object.defineProperty(window.Element.prototype, 'getBoundingClientRect', rect);
    delete globalThis.ResizeObserver;
    delete globalThis.MutationObserver;
    delete globalThis.getComputedStyle;
    delete globalThis.IS_REACT_ACT_ENVIRONMENT;
  });
  const variants = [[{ text: 'Load 1' }, { text: 'Load 2', separator: true }], [{ text: 'Load 1' }]];
  function View({ label }) {
    return React.createElement(
      React.Fragment,
      null,
      label && React.createElement('button', { ref: (node) => node && widths.set(node, 290) }, 'Review · Swarm'),
      React.createElement(FittedReadout, { variants, onClick() {}, title: 'Usage', className: 'after-mount-readout' })
    );
  }
  await act(async () => root.render(React.createElement(View, { label: false })));
  const readout = () => line.querySelector('.composer-usage-readout');
  assert.equal(readout().hidden, false, 'it fits alone');
  await act(async () => root.render(React.createElement(View, { label: true })));
  assert.equal(readout().hidden, true, 'the label that left no room hid it');
});

// Session-cumulative totals as the runtime persists them (the speed sums
// already hold only the calls with positive output and positive duration).
const totals = {
  input: 1200,
  cacheRead: 38000,
  cacheWrite: 2100,
  output: 800,
  speedOutputTokens: 720,
  speedMs: 15000,
};

// A turn starting swaps the session's "48 tok/s" for the live "413 tok/s" and
// back: at no width may that flip the line between the worded and icon form.
test('the usage line keeps its form when a call starts streaming and when it ends', async (t) => {
  const { createRoot } = await import('react-dom/client');
  const { act } = React;
  const resizes = [];
  globalThis.ResizeObserver = class {
    constructor(callback) {
      resizes.push(callback);
    }
    observe() {}
    disconnect() {}
  };
  globalThis.MutationObserver = window.MutationObserver;
  globalThis.getComputedStyle = window.getComputedStyle.bind(window);
  globalThis.IS_REACT_ACT_ENVIRONMENT = true;
  let width = 0;
  const style = document.createElement('style');
  style.textContent = '.form-readout { padding: 0 4px; } .form-line { padding: 0; }';
  document.head.append(style);
  const line = document.createElement('div');
  line.className = 'form-line';
  Object.defineProperty(line, 'clientWidth', { configurable: true, get: () => width });
  document.body.append(line);
  const root = createRoot(line);
  t.after(() => {
    act(() => root.unmount());
    line.remove();
    style.remove();
    delete globalThis.ResizeObserver;
    delete globalThis.MutationObserver;
    delete globalThis.getComputedStyle;
    delete globalThis.IS_REACT_ACT_ENVIRONMENT;
  });
  const usage = sessionUsageTotals({ usageReadout: totals });
  const render = (variants) =>
    act(() =>
      root.render(
        React.createElement(FittedReadout, { variants, onClick() {}, title: 'Usage', className: 'form-readout' })
      )
    );
  const form = () => {
    const readout = line.querySelector('.composer-usage-readout');
    if (readout.hidden) return 'hidden';
    const items = readout.querySelectorAll('.composer-readout-item').length;
    return `${readout.querySelector('.composer-readout-sep') ? 'worded' : 'icons'} ${items}`;
  };
  const seen = new Set();
  for (width = 60; width <= 420; width += 4) {
    render(readoutVariants(usageReadoutParts(usage)));
    act(() => resizes.at(-1)());
    const idle = form();
    render(readoutVariants(usageReadoutParts(usage, 412.6)));
    assert.equal(form(), idle, `${width}px: the live rate changed the form`);
    render(readoutVariants(usageReadoutParts(usage)));
    assert.equal(form(), idle, `${width}px: the call's end changed the form`);
    seen.add(idle);
  }
  assert.ok(seen.has('worded 3') && seen.has('icons 1'), `every form is reached: ${[...seen]}`);
});

// The PC composer takes its card once the readout's worded form outgrows the
// line (useOneLineOverflow): a total or share growing mid-turn must not be what
// tips it, so every form is chosen against the widest figure it can draw.
test('a token total or cache share growing keeps the width the composer line reserves for it', () => {
  const reserved = (usage) =>
    readoutVariants(composerReadoutParts(sessionUsageTotals({ usageReadout: { ...totals, ...usage } }))).map((items) =>
      items.map((item) => item.fit?.text ?? item.text)
    );
  const early = reserved({ input: 10, cacheRead: 5, cacheWrite: 0, output: 20 });
  const late = reserved({ input: 600_000, cacheRead: 9_000_000, output: 80_000 });
  assert.deepEqual(late, early);
  assert.equal(formatCompactTokens(999_949_999).length <= '000.0M'.length, true);
});

test('tok/s is timed output over request time; cache hit is read over the whole prompt', () => {
  const usage = sessionUsageTotals({ usageReadout: totals });
  assert.equal(outputTokensPerSecond(usage), 48);
  assert.equal(cacheHitShare(usage), 38000 / (1200 + 38000 + 2100));
  assert.equal(usageReadoutText(usage), '42.1k 48/s 92.0%');
  // Nothing timed: the others stand without it; no cache read: no cache part.
  assert.equal(usageReadoutText({ ...usage, speedMs: 0, speedOutputTokens: 0 }), '42.1k 92.0%');
  assert.equal(usageReadoutText({ ...usage, cacheRead: 0 }), '4.1k 48/s');
  assert.equal(usageReadoutText(sessionUsageTotals({})), null);
  assert.equal(outputTokensPerSecond(null), null);
  assert.equal(cacheHitShare(null), null);
});

test('tok/s is the generation-time rate (first-token wait left out); older records fall back to their sums', () => {
  const base = { input: 1200, cacheRead: 38000, cacheWrite: 2100, output: 800 };
  // Saved before the request-time sums: the first-token speed still reads.
  assert.equal(
    outputTokensPerSecond(sessionUsageTotals({ usageReadout: { ...base, speedOutputTokens: 720, speedMs: 4000 } })),
    180
  );
  // Saved before the generation sums: the request-time sums read, ignoring the older pair: 720 tokens over 8 s.
  const both = {
    ...base,
    speedOutputTokens: 720,
    speedMs: 4000,
    requestOutputTokens: 720,
    requestMs: 8000,
  };
  assert.equal(outputTokensPerSecond(sessionUsageTotals({ usageReadout: both })), 90);
  assert.equal(
    outputTokensPerSecond(sessionUsageTotals({ usageReadout: { ...base, requestOutputTokens: 500, requestMs: 5000 } })),
    100
  );
});

// Two calls that each waited 3 s for the first token and streamed 120 tokens in 2 s: the live figure read 60 tok/s while
// they streamed, and the figure after the turn reads the same, not 24 over request time.
test('the settled tok/s leaves out the first-token wait, matching the live figure of the turn', () => {
  const usageReadout = {
    input: 2000,
    output: 240,
    requestOutputTokens: 240,
    requestMs: 10_000,
    generationOutputTokens: 240,
    generationMs: 4000,
  };
  assert.equal(outputTokensPerSecond(sessionUsageTotals({ usageReadout })), 60);
});

test('total tokens sum input, cache read, cache write and output; compact like 12.3k / 1.2M', () => {
  assert.equal(totalTokens(sessionUsageTotals({ usageReadout: totals })), 42100);
  assert.equal(totalTokens(null), null);
  assert.equal(totalTokens(sessionUsageTotals({ usageReadout: { input: 0, output: 0 } })), null);
  // A record saved before the output sum existed shows no total, not a short one.
  const legacy = sessionUsageTotals({ usageReadout: { ...totals, output: undefined } });
  assert.equal(totalTokens(legacy), null);
  assert.equal(usageReadoutText(legacy), '48/s 92.0%');
  const cases = [
    [0, '0'],
    [842, '842'],
    [999, '999'],
    [1000, '1k'],
    [12_345, '12.3k'],
    [999_949, '999.9k'],
    [999_950, '1M'],
    [1_200_000, '1.2M'],
    [1_234_567_890, '1.2B'],
  ];
  for (const [value, text] of cases) assert.equal(formatCompactTokens(value), text, String(value));
  assert.equal(
    usageReadoutText(sessionUsageTotals({ usageReadout: { input: 700_000, cacheRead: 400_000, output: 100_000 } })),
    '1.2M 36.4%'
  );
});

test('the cache part stays hidden until the session has read from the cache', () => {
  const cold = sessionUsageTotals({ usageReadout: { ...totals, cacheRead: 0 } });
  assert.equal(cacheHitShare(cold), null);
  assert.equal(usageReadoutText(cold), '4.1k 48/s');
  assert.equal(
    usageReadoutText(sessionUsageTotals({ usageReadout: { input: 500, cacheWrite: 900 } })),
    null,
    'no output sum, no cache read, no timed call: nothing to say'
  );
});

test('the figures are the session sums, not a mean of per-turn rates', () => {
  // Two turns: 200 tokens in 4 s (50 tok/s) and 100 tokens in 4 s (25 tok/s)
  // read as 300 / 8 s, and a 50% then a 100% cache turn as 3000 / 4000.
  const sum = sessionUsageTotals({
    usageReadout: { input: 1000, cacheRead: 3000, cacheWrite: 0, output: 300, speedOutputTokens: 300, speedMs: 8000 },
  });
  assert.equal(outputTokensPerSecond(sum), 37.5);
  assert.equal(cacheHitShare(sum), 0.75);
  assert.equal(usageReadoutText(sum), '4.3k 38/s 75.0%');
});

/** A sample as the runtime publishes it: the call's streamed output, and its reply text after each segment's first chunk
 *  over the time those segments streamed. */
const liveSample = (startedAt, at, outputTokens, replyTokens = 0, replyMs = 0) => ({
  active: true,
  liveCall: { startedAt, at, outputTokens, replyTokens, replyMs },
});
const liveFigures = (spinners) => {
  let live = null;
  return spinners.map((spinner) => {
    live = nextLiveSpeed(live, spinner);
    return live?.speed ?? null;
  });
};

// A call asked at 0 whose first chunk lands at 3 s, then streams 100 tok/s in bursts: 50 tokens every other 250 ms sample.
const burstyCall = (startedAt = 0, first = 3000, samples = 24) =>
  Array.from({ length: samples + 1 }, (_, k) => {
    const reply = 50 * Math.floor((k + 1) / 2);
    return liveSample(startedAt, first + 250 * k, 10 + reply, reply, 250 * k);
  });

test('the live rate is timed from the first chunk and changes at most once a second, however bursty the chunks', () => {
  const call = burstyCall();
  const figures = liveFigures(call);
  // Nothing before 1.5 s and 50 tokens of streaming; the wait for the first token is no output.
  assert.deepEqual(figures.slice(0, 6), [null, null, null, null, null, null]);
  assert.deepEqual([...new Set(figures.slice(6))], [100], 'bursts do not move the figure');
  // A smooth call speeding up: each change of the figure stands for a second of samples.
  const steady = Array.from({ length: 40 }, (_, k) => {
    const reply = 20 * k + (k * k) / 2;
    return liveSample(0, 1000 + 250 * k, reply, reply, 250 * k);
  });
  const shown = liveFigures(steady);
  let changedAt = null;
  shown.forEach((figure, k) => {
    if (k === 0 || figure === shown[k - 1]) return;
    const at = steady[k].liveCall.at;
    if (changedAt !== null)
      assert.ok(at - changedAt >= 1000, `changed again ${at - changedAt} ms after the last change`);
    changedAt = at;
  });
  assert.ok(changedAt !== null);
});

test('between calls the last figure holds; the next call replaces it once it has one; the turn ending drops it', () => {
  const first = burstyCall();
  // The next call (asked at 20 s, first chunk at 21 s) streams 60 tok/s.
  const next = Array.from({ length: 9 }, (_, k) => liveSample(20_000, 21_000 + 250 * k, 5 + 15 * k, 15 * k, 250 * k));
  const figures = liveFigures([
    ...first,
    { active: true, liveCall: null },
    { active: true, mode: 'tool-approval' },
    ...next,
    { active: false, liveCall: null },
  ]);
  const after = figures.slice(first.length);
  assert.deepEqual(after.slice(0, 2), [100, 100], 'a tool call or approval holds the figure');
  assert.deepEqual(
    after.slice(2, 8),
    [100, 100, 100, 100, 100, 100],
    'the next call stands behind it until its floors'
  );
  assert.deepEqual(after.slice(8, 11), [60, 60, 60]);
  assert.equal(after.at(-1), null, 'the turn ended');
  assert.equal(nextLiveSpeed(null, null), null);
  assert.equal(nextLiveSpeed(null, { active: true }), null);
});

// A call with summarized thinking, as the runtime publishes it: asked at 0, a thinking summary at 2 s, another burst at 8 s
// (the hidden thinking between is no visible text), then the reply from 12 s at 60 tok/s. The reply alone times the rate.
test('the live rate is the reply text over its own streaming time, not over hidden thinking between summary bursts', () => {
  const summary = [liveSample(0, 2000, 10), liveSample(0, 8000, 40), liveSample(0, 8250, 60)];
  const reply = Array.from({ length: 25 }, (_, k) => liveSample(0, 12_000 + 250 * k, 65 + 15 * k, 15 * k, 250 * k));
  const figures = liveFigures([...summary, ...reply]).filter((figure) => figure !== null);
  assert.ok(figures.length > 0, 'the reply has a figure');
  assert.deepEqual([...new Set(figures)], [60]);
  // A reply that pauses mid-call (a tool's arguments, a reconnect) and goes on as a new segment keeps its rate.
  const resumed = [
    ...reply,
    ...Array.from({ length: 9 }, (_, k) => liveSample(0, 40_000 + 250 * k, 500 + 15 * k, 360 + 15 * k, 6000 + 250 * k)),
  ];
  assert.deepEqual([...new Set(liveFigures(resumed).filter((figure) => figure !== null))], [60]);
});

test('a spinner is a new live sample only when the call, its time or its output moves', () => {
  assert.equal(sameLiveSample(liveSample(0, 3000, 40), { ...liveSample(0, 3000, 40), label: 'Reading files' }), true);
  assert.equal(sameLiveSample(liveSample(0, 3000, 40), liveSample(0, 3250, 40)), false);
  assert.equal(sameLiveSample({ active: true, liveCall: null }, { active: true }), true);
  assert.equal(sameLiveSample({ active: true, liveCall: null }, { active: false }), false, 'the turn ending is heard');
  assert.equal(sameLiveSample(null, { active: false }), true);
});

test('the composer readout holds a calm live tok/s through a turn and returns to the session figure after it', async (t) => {
  const { createRoot } = await import('react-dom/client');
  const { act } = React;
  globalThis.ResizeObserver = class {
    observe() {}
    disconnect() {}
  };
  globalThis.MutationObserver = window.MutationObserver;
  globalThis.getComputedStyle = window.getComputedStyle.bind(window);
  globalThis.IS_REACT_ACT_ENVIRONMENT = true;
  const line = document.createElement('div');
  Object.defineProperty(line, 'clientWidth', { configurable: true, get: () => 2000 });
  document.body.append(line);
  const root = createRoot(line);
  t.after(() => {
    act(() => root.unmount());
    line.remove();
    delete globalThis.ResizeObserver;
    delete globalThis.MutationObserver;
    delete globalThis.getComputedStyle;
    delete globalThis.IS_REACT_ACT_ENVIRONMENT;
  });
  const speedShown = (spinner) => {
    act(() =>
      root.render(
        React.createElement(ComposerUsageReadout, {
          snapshot: { sessionId: 's1', stats: { usageReadout: totals }, spinner },
          onOpenUsage() {},
        })
      )
    );
    return [...line.querySelectorAll('.composer-readout-item')].map((item) => item.textContent)[1];
  };
  assert.equal(speedShown(undefined), '48 tok/s·');
  const shown = burstyCall().map(speedShown);
  assert.deepEqual([...new Set(shown)], ['48 tok/s·', '100 tok/s·']);
  assert.equal(speedShown({ active: true, liveCall: null }), '100 tok/s·', 'a tool call holds the live figure');
  assert.equal(speedShown({ active: false }), '48 tok/s·');
  // The live figure keeps to the room of three digits whatever it reads, so its neighbours never move.
  const reserved = [9, 64, 413].map((speed) =>
    readoutVariants(composerReadoutParts(sessionUsageTotals({ usageReadout: totals }), speed)).map(
      (items) =>
        renderToStaticMarkup(React.createElement(FittedReadout, { variants: [items], title: 'Usage' })).match(
          /class="composer-readout-steady" data-fit="([^"]+)"/
        )?.[1]
    )
  );
  assert.deepEqual(reserved[0], ['000 tok/s', '000/s', '000/s', '000/s']);
  assert.deepEqual(reserved[1], reserved[0]);
  assert.deepEqual(reserved[2], reserved[0]);
  const css = readFileSync(new URL('./desktop/15-composer.css', import.meta.url), 'utf8');
  assert.match(css, /\.composer-readout-steady::after \{[^}]*content: attr\(data-fit\);[^}]*visibility: hidden;/);
});

test('the readout hides until the session reported usage, then is one button with no hover card', () => {
  const render = (stats) =>
    renderToStaticMarkup(
      React.createElement(ComposerUsageReadout, { snapshot: { sessionId: 's1', stats }, onOpenUsage() {} })
    );
  assert.equal(render(undefined), '');
  assert.equal(render({ inputTokens: 10 }), '');
  // A session saved before the totals existed shows nothing, not a guess.
  assert.equal(render({ inputTokens: 10, promptTokens: 641000, cachedTokens: 610000 }), '');
  const html = render({
    usageReadout: totals,
    promptTokens: 641000,
    cachedTokens: 610000,
    cacheWriteTokens: 13000,
    outputTokens: 12000,
  });
  assert.match(
    html,
    /^<button type="button" class="composer-usage-readout"[^>]*>(<span class="composer-readout-item"[^>]*>.*<\/span>){3}<\/button>$/
  );
});

test('a narrowing line drops cache hit first, then the token total, tok/s last', () => {
  const parts = usageReadoutParts(sessionUsageTotals({ usageReadout: totals }));
  const variants = readoutVariants(parts);
  const texts = (list) =>
    list.map((items) => items.map((item) => (item.separator ? `${item.text} ·` : item.text)).join(' '));
  // Worded first (room to spare), then the icon form, then fewer parts.
  assert.deepEqual(texts(variants), [
    '42.1k tokens · 48 tok/s · Cache hit 92.0%',
    '42.1k 48/s 92.0%',
    '42.1k 48/s',
    '48/s',
  ]);
  assert.deepEqual(
    variants.map((items) => items.some((item) => item.icon)),
    [false, true, true, true]
  );
  assert.equal(usageReadoutText(sessionUsageTotals({ usageReadout: totals }), null, 2), '42.1k 48/s');
  // With no speed yet, the total outlasts the cache hit.
  const noSpeed = usageReadoutParts(sessionUsageTotals({ usageReadout: { ...totals, speedMs: 0 } }));
  assert.deepEqual(texts(readoutVariants(noSpeed)), ['42.1k tokens · Cache hit 92.0%', '42.1k 92.0%', '42.1k']);
  assert.deepEqual(readoutVariants(usageReadoutParts(null)), []);
  // The fullest variant that fits; none fits: the readout hides.
  assert.equal(fittingVariant([300, 200, 80], 400), 0);
  assert.equal(fittingVariant([300, 200, 80], 250), 1);
  assert.equal(fittingVariant([300, 200, 80], 80), 2);
  assert.equal(fittingVariant([300, 200, 80], 79), -1);
});

test("the session panel's usage row: its worded line always carries the cache hit; the cost goes first, the words after it", () => {
  const texts = (list) =>
    list.map((items) => items.map((item) => (item.separator ? `${item.text} ·` : item.text)).join(' '));
  // Before any cache read the hit reads 0.0%, so the worded line has its three parts; no cost, no cost variants.
  const cold = { stats: { usageReadout: { ...totals, cacheRead: 0 } } };
  assert.deepEqual(texts(usageWithCostVariants(cold)), [
    '4.1k tokens · 48 tok/s · Cache hit 0.0%',
    '4.1k 48/s 0.0%',
    '4.1k 48/s',
    '48/s',
  ]);
  // With a cost: worded with it, worded without it, the icon form with it, then the icon forms without it.
  const priced = usageWithCostVariants({ stats: { usageReadout: totals, costUsd: 1.25 } });
  assert.deepEqual(texts(priced), [
    '42.1k tokens · 48 tok/s · Cache hit 92.0% · $1.25',
    '42.1k tokens · 48 tok/s · Cache hit 92.0%',
    '42.1k 48/s 92.0% $1.25',
    '42.1k 48/s 92.0%',
    '42.1k 48/s',
    '48/s',
  ]);
  assert.deepEqual(
    priced.map((items) => items.some((item) => item.icon)),
    [false, false, true, true, true, true]
  );
});

test('each coding item carries its full words as tooltip and accessible name', () => {
  const parts = usageReadoutParts(sessionUsageTotals({ usageReadout: totals }), 75);
  assert.equal(parts.total.label, 'Total tokens 42.1k');
  assert.equal(parts.speed.label, 'Output speed 75 tok/s');
  assert.equal(parts.hit.label, 'Cache hit 92.0%');
  const html = renderToStaticMarkup(
    React.createElement(ComposerUsageReadout, {
      snapshot: { sessionId: 's1', stats: { usageReadout: totals } },
      onOpenUsage() {},
    })
  );
  assert.match(html, /title="Total tokens 42\.1k" aria-label="Total tokens 42\.1k"/);
  // Room to spare: the worded form, no icons; the icon form is the next variant.
  assert.doesNotMatch(html, /<svg/);
  assert.match(html, /42\.1k tokens<span class="composer-readout-sep" aria-hidden="true">·<\/span>/);
  assert.ok(readoutVariants(parts)[1].every((item) => item.icon));
});

test('a fitted readout re-evaluates synchronously on card placement and surface reveal without waiting for observers', async (t) => {
  const { createRoot } = await import('react-dom/client');
  const { act } = React;
  const widths = new Map();
  const rect = Object.getOwnPropertyDescriptor(window.Element.prototype, 'getBoundingClientRect');
  window.Element.prototype.getBoundingClientRect = function () {
    return { width: widths.get(this) ?? 0, height: 0, top: 0, left: 0, right: 0, bottom: 0 };
  };
  // No-op ResizeObserver and MutationObserver prove fitting settles synchronously in useLayoutEffect.
  globalThis.ResizeObserver = class {
    observe() {}
    disconnect() {}
  };
  globalThis.MutationObserver = class {
    observe() {}
    disconnect() {}
  };
  globalThis.getComputedStyle = window.getComputedStyle.bind(window);
  globalThis.IS_REACT_ACT_ENVIRONMENT = true;
  const style = document.createElement('style');
  style.textContent = '.sync-fit-readout { padding: 0 4px; } .sync-fit-line { padding: 0; }';
  document.head.append(style);
  let lineWidth = 0;
  const line = document.createElement('div');
  line.className = 'sync-fit-line';
  Object.defineProperty(line, 'clientWidth', { configurable: true, get: () => lineWidth });
  document.body.append(line);
  const root = createRoot(line);
  t.after(() => {
    act(() => root.unmount());
    line.remove();
    style.remove();
    Object.defineProperty(window.Element.prototype, 'getBoundingClientRect', rect);
    delete globalThis.ResizeObserver;
    delete globalThis.MutationObserver;
    delete globalThis.getComputedStyle;
    delete globalThis.IS_REACT_ACT_ENVIRONMENT;
  });
  const variants = [[{ text: '42.1k tokens', separator: true }, { text: '48 tok/s' }], [{ text: '42.1k' }]];
  function View({ surfaceActive, placement, siblingWidth }) {
    return React.createElement(
      SurfaceActiveContext.Provider,
      { value: surfaceActive },
      React.createElement(
        ReadoutLayoutContext.Provider,
        { value: placement },
        React.createElement(FittedReadout, {
          variants,
          onClick() {},
          title: 'Usage',
          className: 'sync-fit-readout',
        }),
        siblingWidth > 0 &&
          React.createElement('span', { ref: (node) => node && widths.set(node, siblingWidth) }, 'Controls')
      )
    );
  }
  const readout = () => line.querySelector('.composer-usage-readout');
  // Hidden panel (0px): readout hides while recording data-full-width.
  lineWidth = 0;
  await act(async () =>
    root.render(React.createElement(View, { surfaceActive: false, placement: 'line:0:0', siblingWidth: 200 }))
  );
  assert.equal(readout().hidden, true);
  assert.ok(Number(readout().dataset.fullWidth) > 0);
  // Revealed at 320px with 200px model controls beside it: fits only the compact variant.
  lineWidth = 320;
  await act(async () =>
    root.render(React.createElement(View, { surfaceActive: true, placement: 'line:0:0', siblingWidth: 200 }))
  );
  assert.equal(readout().hidden, false);
  assert.equal(readout().textContent, '42.1k', 'fits compact variant synchronously on reveal');
  // Card layout moves model controls out of the line (placement flips to detail card): worded form fits synchronously.
  canvas.measured.length = 0;
  await act(async () =>
    root.render(React.createElement(View, { surfaceActive: true, placement: 'detail:0:0', siblingWidth: 0 }))
  );
  assert.equal(readout().hidden, false);
  assert.equal(readout().textContent, '42.1k tokens·48 tok/s', 'expands to worded form synchronously on card switch');
  assert.deepEqual(canvas.measured, [], 'reuses cached text widths across placement re-fits for unchanged variants');
});

test('a fitted readout drops obsolete cached text widths when its variant texts change', async (t) => {
  const { createRoot } = await import('react-dom/client');
  const { act } = React;
  globalThis.ResizeObserver = class {
    observe() {}
    disconnect() {}
  };
  globalThis.MutationObserver = class {
    observe() {}
    disconnect() {}
  };
  globalThis.getComputedStyle = window.getComputedStyle.bind(window);
  globalThis.IS_REACT_ACT_ENVIRONMENT = true;
  const line = document.createElement('div');
  Object.defineProperty(line, 'clientWidth', { configurable: true, value: 400 });
  document.body.append(line);
  const root = createRoot(line);
  t.after(() => {
    act(() => root.unmount());
    line.remove();
    delete globalThis.ResizeObserver;
    delete globalThis.MutationObserver;
    delete globalThis.getComputedStyle;
    delete globalThis.IS_REACT_ACT_ENVIRONMENT;
  });
  const first = [[{ text: '10.0k tokens' }]];
  const second = [[{ text: '10.1k tokens' }]];
  canvas.measured.length = 0;
  await act(async () =>
    root.render(React.createElement(FittedReadout, { variants: first, onClick() {}, title: 'Usage', layoutKey: 'a' }))
  );
  assert.deepEqual(canvas.measured, ['10.0k tokens']);
  // Layout-only re-fit with the same variant text reuses the cache.
  canvas.measured.length = 0;
  await act(async () =>
    root.render(React.createElement(FittedReadout, { variants: first, onClick() {}, title: 'Usage', layoutKey: 'b' }))
  );
  assert.deepEqual(canvas.measured, []);
  // Variant text changes: cache is replaced with the new text.
  await act(async () =>
    root.render(React.createElement(FittedReadout, { variants: second, onClick() {}, title: 'Usage', layoutKey: 'b' }))
  );
  assert.deepEqual(canvas.measured, ['10.1k tokens']);
  // Returning to the earlier string measures it again, proving it was not retained.
  canvas.measured.length = 0;
  await act(async () =>
    root.render(React.createElement(FittedReadout, { variants: first, onClick() {}, title: 'Usage', layoutKey: 'b' }))
  );
  assert.deepEqual(canvas.measured, ['10.0k tokens']);
});

test('a fitted readout re-measures fresh widths if fonts finish loading while variants are empty', async (t) => {
  const { createRoot } = await import('react-dom/client');
  const { act } = React;
  const fonts = new window.EventTarget();
  Object.defineProperty(document, 'fonts', { configurable: true, value: fonts });
  globalThis.ResizeObserver = class {
    observe() {}
    disconnect() {}
  };
  globalThis.MutationObserver = class {
    observe() {}
    disconnect() {}
  };
  globalThis.getComputedStyle = window.getComputedStyle.bind(window);
  globalThis.IS_REACT_ACT_ENVIRONMENT = true;
  const line = document.createElement('div');
  Object.defineProperty(line, 'clientWidth', { configurable: true, value: 400 });
  document.body.append(line);
  const root = createRoot(line);
  t.after(() => {
    act(() => root.unmount());
    line.remove();
    delete document.fonts;
    delete globalThis.ResizeObserver;
    delete globalThis.MutationObserver;
    delete globalThis.getComputedStyle;
    delete globalThis.IS_REACT_ACT_ENVIRONMENT;
  });
  const variants = [[{ text: '42.1k tokens' }]];
  canvas.measured.length = 0;
  await act(async () => root.render(React.createElement(FittedReadout, { variants, onClick() {}, title: 'Usage' })));
  assert.deepEqual(canvas.measured, ['42.1k tokens']);
  // Variants empty -> component renders null and disconnects its font-load listener.
  await act(async () =>
    root.render(React.createElement(FittedReadout, { variants: [], onClick() {}, title: 'Usage' }))
  );
  // Font finishes loading while the readout is absent.
  fonts.dispatchEvent(new window.Event('loadingdone'));
  // Returning with the same variants must re-measure in the loaded font instead of reusing stale pre-load widths.
  canvas.measured.length = 0;
  await act(async () => root.render(React.createElement(FittedReadout, { variants, onClick() {}, title: 'Usage' })));
  assert.deepEqual(canvas.measured, ['42.1k tokens']);
});
