// A card changing height in the transcript, in a real browser with the app's stylesheet and the session pane's own rows,
// follow and list: a round the reader opens, or one a live call opens, eases on the approved clock; the list's model
// agrees with what the rows paint at every frame (the rows it counts as in view are the ones painted there, and a
// session left halfway keeps the size the row lands at); the end stays pinned while followed, and the clicked header,
// or the rows read, stay where they are.
import assert from 'node:assert/strict';
import test from 'node:test';
import { fileURLToPath } from 'node:url';
import { build } from './test-support/cached-build.mjs';
import puppeteer from 'puppeteer-core';
import { launchPuppeteerBrowser } from '../../../../src/runtime/shared/browser-launch.mjs';
import { easedAt } from './test-support/height-motion.mjs';
import { VIRTUAL_CLOCK } from './test-support/virtual-clock.mjs';

const VIEWPORT = { width: 1000, height: 700 };

const HARNESS = `
  import { useRef, useSyncExternalStore } from 'react';
  import { createRoot } from 'react-dom/client';
  import { flushSync } from 'react-dom';
  import { TurnChangesContext } from './TurnChangesCard';
  import { TranscriptList } from './TranscriptList';
  import { setToolActivityExpansion, toggleToolActivityExpandAll } from './tool-activity-expansion';
  import { resetTurnChangesCache } from './turn-changes-model';
  import { resetTurnPreviews, runningTurnKeyOf } from './turn-preview-model';
  import { trailingTurnRuns, useConversationLinkSurfaces } from './use-conversation-link-surfaces';
  import { useConversationRowRenderer } from './use-conversation-row-renderer';
  import { useTranscriptRows } from './use-conversation-rows';
  import { useTranscriptFollow } from './use-transcript-follow';
  import { readTranscriptVirtualSnapshot } from './transcript-virtual-cache';
  import { SteerContext } from './steer-actions';

  window.mixdogDesktop = { invokeCapability: async () => ({ value: null }) };
  const steer = { actions: { sendNow() {}, cancel() {}, retry() {} }, draft: { current: null }, canSendNow: true };
  const noop = () => {};
  let state = { items: [], busy: false };
  const listeners = new Set();
  const store = {
    subscribe(listener) { listeners.add(listener); return () => listeners.delete(listener); },
    get: () => state,
  };
  const root = createRoot(document.getElementById('root'));
  const pane = { follow: null };

  function Shell({ sessionId }) {
    const { items, busy, activityAt = 0 } = useSyncExternalStore(store.subscribe, store.get);
    const viewport = useRef(null), content = useRef(null);
    const scrollToEndRef = useRef(noop), setAnchorBottomRef = useRef(noop);
    const follow = useTranscriptFollow({ viewport, content, sessionKey: sessionId, scrollToEndRef, setAnchorBottomRef });
    pane.follow = follow;
    const { transcriptRows, settledTurnKeys, turnPastEnd, pastLastEnd } = useTranscriptRows({
      identity: sessionId, sessionKey: sessionId, settledItems: items, settledRowItems: items, failedTurnKeys: [],
      precomputedTurnKeys: null, pendingItems: [], steerItems: [], liveItem: null, busy, commandBusy: false,
      commandActivityVisible: activityAt > 0, commandActivityStartedAt: activityAt, optimisticActivityStartedAt: 0,
    });
    const links = useConversationLinkSurfaces({}, {
      turnChangesSessionId: sessionId, turnChangesBusy: busy,
      turnChangesRunning: trailingTurnRuns(busy, 0, pastLastEnd),
      runningTurnKey: trailingTurnRuns(busy, 0, turnPastEnd)
        ? runningTurnKeyOf(items, settledTurnKeys, settledTurnKeys.at(-1) ?? '') : '',
    });
    const { renderTranscriptRow } = useConversationRowRenderer({
      snapshot: { sessionId, busy }, disclosureScope: sessionId, readOnly: false,
      transitioning: false, onOpenSettings: noop, settledItems: items, settledTurnKeys, optimisticActivityStartedAt: 0,
      submit: async () => true, questionCard: null, agentMode: false,
    });
    return <SteerContext.Provider value={steer}><TurnChangesContext.Provider value={links.turnChangesSurface}>
      <section className="conversation"><div className="transcript-shell">
        <div className="transcript" ref={viewport} role="log" tabIndex={0} onScroll={follow.handleScroll}
          onWheel={follow.handleWheel} onPointerDown={follow.handlePointerDown}
          onPointerUp={follow.handlePointerUp} onPointerCancel={follow.handlePointerUp}
          onKeyDown={follow.handleKeyDown}>
          <div className="thread">
            <TranscriptList sessionKey={sessionId} rows={transcriptRows} viewport={viewport} content={content}
              shouldAnchorBottom={follow.following}
              scrollToEndRef={scrollToEndRef} setAnchorBottomRef={setAnchorBottomRef}
              markProgrammaticScroll={follow.markProgrammaticScroll} hasScrollGesture={follow.hasScrollGesture}
              hasTouchScroll={follow.holdsScrollCorrections} touchHoldsCorrections={follow.touchHoldsCorrections}
              onSelectionAutoScroll={follow.handleSelectionAutoScroll} onSelectionHold={follow.handleSelectionHold}
              renderRow={renderTranscriptRow} />
          </div>
        </div>
      </div></section>
    </TurnChangesContext.Provider></SteerContext.Provider>;
  }

  const frame = () => new Promise((resolve) => requestAnimationFrame(resolve));
  const view = () => document.querySelector('.transcript');
  const rowOf = (key) => document.querySelector('.transcript-virtual-row[data-timeline-key="' + key + '"]');
  /** The rows the list counts as in view (none marked offscreen) against the rows painted there, edges aside. */
  const misjudged = () => {
    const port = view().getBoundingClientRect();
    const out = [];
    for (const row of view().querySelectorAll('.transcript-virtual-row:not([data-pinned-outside])')) {
      const box = row.getBoundingClientRect();
      const inside = box.bottom > port.top + 2 && box.top < port.bottom - 2;
      const outside = box.bottom < port.top - 2 || box.top > port.bottom + 2;
      const counted = row.dataset.offscreen !== 'true';
      if ((inside && !counted) || (outside && counted)) out.push(row.dataset.timelineKey);
    }
    return out;
  };
  /** One frame as the reader sees it: the watched box's height, the watched rows' tops and heights, how far the view
   *  is from its end, whether it follows, and the rows the list misjudges as in or out of view. */
  const sample = (box, keys) => {
    const port = view().getBoundingClientRect();
    return {
      at: performance.now(),
      box: box?.isConnected ? box.getBoundingClientRect().height : null,
      rows: Object.fromEntries(keys.map((key) => {
        const row = rowOf(key);
        const rect = row?.getBoundingClientRect();
        return [key, rect ? { top: rect.top - port.top, height: rect.height } : null];
      })),
      offEnd: view().scrollHeight - view().clientHeight - view().scrollTop,
      following: Boolean(pane.follow.following && pane.follow.followingRef.current),
      misjudged: misjudged(),
    };
  };
  const watch = async (box, keys, count) => {
    const frames = [];
    for (let at = 0; at < count; at += 1) { await frame(); frames.push(sample(box(), keys)); }
    return frames;
  };
  const header = (key) => rowOf(key)?.querySelector('.tool-activity-header');

  window.fixture = {
    async mount(next, expansion = 'collapsed') {
      if (expansion === 'all') toggleToolActivityExpandAll();
      else setToolActivityExpansion(expansion);
      resetTurnChangesCache();
      resetTurnPreviews();
      state = next;
      flushSync(() => root.render(<Shell sessionId="s1" />));
      for (let at = 0; at < 30; at += 1) await frame();
      return sample(null, []);
    },
    leave() { flushSync(() => root.render(null)); },
    /** The sizes the list kept for the session's rows when it was left. */
    kept: () => Object.fromEntries((readTranscriptVirtualSnapshot('s1')?.measurements ?? []).map((m) => [m.key, m.size])),
    rowHeight: (key) => rowOf(key)?.getBoundingClientRect().height ?? null,
    keyOf: (selector) => [...view().querySelectorAll(selector)].at(-1)?.closest('.transcript-virtual-row')?.dataset.timelineKey,
    /** Where row \`key\` stands under the view's top, a notch's worth when it is not drawn. */
    offsetOf: (key) => {
      const row = rowOf(key);
      return row ? Math.round(row.getBoundingClientRect().top - view().getBoundingClientRect().top) : null;
    },
    following: () => Boolean(pane.follow.following && pane.follow.followingRef.current),
    /** The reader clicks round \`key\`'s header: every frame after, its call list, the watched rows and the header. */
    async toggle(key, keys, count = 30) {
      const before = sample(null, keys);
      const top = () => header(key).getBoundingClientRect().top - view().getBoundingClientRect().top;
      const headerBefore = top();
      const startedAt = performance.now();
      header(key).click();
      const frames = [];
      for (let at = 0; at < count; at += 1) {
        await frame();
        frames.push({ ...sample(rowOf(key)?.querySelector('.tool-activity-reveal'), keys), header: top() });
      }
      return { before, headerBefore, startedAt, frames };
    },
    /** The reader clicks round \`key\`'s header, then in frame \`at\` scrolls until the round's row lies wholly above the
     *  view: every frame after the click, the round's call list and whether its row is above the view. */
    async toggleThenScrollPast(key, at, count = 30) {
      header(key).click();
      const frames = [];
      for (let n = 1; n <= count; n += 1) {
        await frame();
        if (n === at) view().scrollTop += rowOf(key).getBoundingClientRect().bottom - view().getBoundingClientRect().top + 40;
        const row = rowOf(key)?.getBoundingClientRect();
        frames.push({
          box: rowOf(key)?.querySelector('.tool-activity-reveal')?.getBoundingClientRect().height ?? null,
          above: Boolean(row && row.bottom <= view().getBoundingClientRect().top),
        });
      }
      return frames;
    },
    /** Clicks round \`key\`'s header and leaves the session \`after\` frames on. */
    async toggleThenLeave(key, after) {
      header(key).click();
      for (let at = 0; at < after; at += 1) await frame();
      const moving = rowOf(key).getBoundingClientRect().height;
      flushSync(() => root.render(null));
      return moving;
    },
    /** The next state comes in: every frame after, the new round's row and how far the view is from its end. */
    async step(next, key, count = 30) {
      const startedAt = performance.now();
      state = next;
      for (const listener of listeners) listener();
      const frames = await watch(() => rowOf(key)?.querySelector('[data-height-seat]'), [key], count);
      return { startedAt, frames };
    },
  };
`;

async function buildAssets() {
  const resolveDir = fileURLToPath(new URL('.', import.meta.url));
  const loader = { '.woff': 'dataurl', '.woff2': 'dataurl', '.ttf': 'dataurl', '.svg': 'dataurl' };
  const [bundle, styles] = await Promise.all([
    build({
      stdin: { resolveDir, loader: 'tsx', contents: HARNESS },
      outfile: 'transcript-row-height-motion.js',
      bundle: true,
      write: false,
      format: 'iife',
      jsx: 'automatic',
      logLevel: 'error',
      define: { 'process.env.NODE_ENV': '"production"', 'import.meta.url': '"http://localhost/renderer/"' },
      loader,
      plugins: [
        {
          name: 'stubs',
          setup(builder) {
            builder.onResolve({ filter: /\?worker$/ }, (args) => ({ path: args.path, namespace: 'worker-stub' }));
            builder.onLoad({ filter: /.*/, namespace: 'worker-stub' }, () => ({
              contents: 'export default class {};',
              loader: 'js',
            }));
            builder.onResolve({ filter: /.*/ }, (args) =>
              args.kind === 'dynamic-import' && !/^\.\/(markdown-ast|MarkdownBody)$/.test(args.path)
                ? { path: args.path, external: true }
                : null
            );
          },
        },
      ],
    }),
    build({
      stdin: {
        resolveDir,
        loader: 'css',
        contents:
          '@import "./font-faces.css"; @import "./ui/tokens.css"; @import "./styles.css"; @import "./desktop.css";',
      },
      outfile: 'transcript-row-height-motion.css',
      bundle: true,
      write: false,
      loader,
    }),
  ]);
  const script = bundle.outputFiles.find((file) => file.path.endsWith('.js')).text;
  const css = [styles.outputFiles[0], ...bundle.outputFiles.filter((file) => file.path.endsWith('.css'))]
    .map((file) => file.text)
    .join('\n');
  return { script, css };
}

let shared;
async function openPage(t, { reduced = false } = {}) {
  shared ??= (async () => {
    const assets = await buildAssets();
    const browser = await launchPuppeteerBrowser(puppeteer, {
      ...(process.env.CHROME_PATH ? { executablePath: process.env.CHROME_PATH } : { channel: 'chrome' }),
      headless: true,
    });
    return { assets, browser };
  })();
  const { assets, browser } = await shared;
  const page = await browser.newPage();
  t.after(() => page.close());
  await page.bringToFront();
  const errors = [];
  page.on('pageerror', (error) => errors.push(error.message));
  await page.setViewport(VIEWPORT);
  if (reduced) await page.emulateMediaFeatures([{ name: 'prefers-reduced-motion', value: 'reduce' }]);
  await page.setContent('<!doctype html><html><head></head><body><div id="root"></div></body></html>');
  await page.evaluate(VIRTUAL_CLOCK);
  await page.addStyleTag({ content: assets.css });
  await page.addStyleTag({
    content: `#root { position: fixed; left: 0; top: 0; width: ${VIEWPORT.width}px; height: ${VIEWPORT.height}px; display: flex; container-type: size; }`,
  });
  await page.addScriptTag({ content: assets.script });
  return { page, errors };
}
test.after(async () => {
  if (shared) await (await shared).browser.close();
});

const paragraph = (n) =>
  `Reply paragraph ${n} with enough words to wrap across a couple of lines, so the rows have real, uneven heights.`;
const call = (id, at, done = true) => ({
  kind: 'tool',
  id,
  callId: id,
  name: 'read',
  args: { path: `src/${id}.ts` },
  at,
  ...(done ? { result: 'ok', status: 'done' } : { status: 'running' }),
});
/** Turn `n`: a prompt, a round of `calls` reads, a reply and its end. */
const turn = (n, calls) => [
  { kind: 'user', id: `u${n}`, text: `Prompt ${n}`, at: n * 100 },
  ...Array.from({ length: calls }, (_, index) => call(`c${n}-${index}`, n * 100 + 1 + index)),
  { kind: 'assistant', id: `a${n}`, text: `${paragraph(n)}\n\n${paragraph(n + 50)}`, at: n * 100 + 60 },
  { kind: 'turndone', id: `d${n}`, status: 'complete', verb: 'Completed', finalAssistantId: `a${n}`, at: n * 100 + 70 },
];
const history = (turns, calls) => Array.from({ length: turns }, (_, n) => turn(n + 1, calls)).flat();

/** Every frame of a motion from `from`: the box where the curve puts it until it rests at `to`. */
function assertEased(run, from, to, label) {
  assert.ok(
    run.frames.some((frame) => frame.box > Math.min(from, to) + 1 && frame.box < Math.max(from, to) - 1),
    `${label}: frames between the two heights are painted`
  );
  for (const [at, frame] of run.frames.entries()) {
    const expected = easedAt(from, to, frame.at - run.startedAt);
    assert.ok(Math.abs(frame.box - expected) < 0.5, `${label}: frame ${at} box ${frame.box}, curve ${expected}`);
  }
}
const assertJudged = (run, label) => {
  for (const [at, frame] of run.frames.entries()) {
    assert.deepEqual(frame.misjudged, [], `${label}: frame ${at}, rows the list places elsewhere than they paint`);
  }
};

test('a round a live call brings to the followed end eases in, the end pinned every frame', async (t) => {
  const { page, errors } = await openPage(t);
  const before = [...history(6, 3), { kind: 'user', id: 'u9', text: 'Build it', at: 9_000 }];
  const mounted = await page.evaluate((s) => window.fixture.mount(s), {
    items: before,
    busy: true,
    activityAt: 9_000,
  });
  assert.equal(mounted.following, true, 'the view follows its end');
  const live = { ...call('c9-0', 9_001, false), name: 'shell', args: { command: 'npm run build' } };
  const key = 's1:c9-0:tool-activity';
  const run = await page.evaluate(
    (s, k) => window.fixture.step(s, k),
    { items: [...before, live], busy: true, activityAt: 9_000 },
    key
  );
  const rest = run.frames.at(-1).box;
  assert.ok(rest >= 24, `the round rests drawn (${rest}px)`);
  assertEased(run, 0, rest, 'the live round');
  for (const [at, frame] of run.frames.entries()) {
    assert.ok(Math.abs(frame.offEnd) <= 1, `frame ${at}: ${frame.offEnd}px off the end`);
    assert.equal(frame.following, true, `frame ${at}: still following`);
  }
  assert.deepEqual(errors, []);
});

/** The reader scrolls up with the wheel until round `key` stands a third of the way down the view. */
async function scrollRoundIntoView(page, key) {
  await page.mouse.move(VIEWPORT.width / 2, VIEWPORT.height / 2);
  for (let notch = 0; notch < 40; notch += 1) {
    const offset = await page.evaluate((k) => window.fixture.offsetOf(k), key);
    const delta = offset === null ? -300 : offset - VIEWPORT.height / 3;
    if (Math.abs(delta) < VIEWPORT.height / 4) break;
    // A notch at a time: how far one carries differs by system (Windows scales wheel deltas), so a delta the size of
    // the distance can step over the view from one side to the other.
    await page.mouse.wheel({ deltaY: Math.sign(delta) * 100 });
    await page.evaluate(() => new Promise((resolve) => setTimeout(resolve, 300)));
  }
  const offset = await page.evaluate((k) => window.fixture.offsetOf(k), key);
  assert.ok(
    offset !== null && Math.abs(offset - VIEWPORT.height / 3) < VIEWPORT.height / 4,
    `the round stands in view (${offset})`
  );
  assert.equal(await page.evaluate(() => window.fixture.following()), false, 'the reader left the end');
}

test('a round the reader opens in view eases open: rows above stay, the header stays, rows below move with it', async (t) => {
  const { page, errors } = await openPage(t);
  await page.evaluate((s) => window.fixture.mount(s), { items: history(8, 6), busy: false });
  const key = 's1:c4-0:tool-activity';
  await scrollRoundIntoView(page, key);
  const above = 's1:u4';
  const below = 's1:a4';
  const run = await page.evaluate((k, keys) => window.fixture.toggle(k, keys), key, [above, key, below]);
  const rest = run.frames.at(-1).box;
  assert.ok(rest > 100, `the call list rests open (${rest}px)`);
  assertEased(run, 0, rest, 'opening');
  assertJudged(run, 'opening');
  const start = run.before.rows;
  for (const [at, frame] of run.frames.entries()) {
    assert.ok(Math.abs(frame.header - run.headerBefore) < 1, `frame ${at}: the header stays (${frame.header})`);
    assert.ok(Math.abs(frame.rows[above].top - start[above].top) < 1, `frame ${at}: the row above stays`);
    const grown = frame.rows[key].height - start[key].height;
    assert.ok(
      Math.abs(frame.rows[below].top - (start[below].top + grown)) < 1,
      `frame ${at}: the row below moves with the round (${frame.rows[below].top})`
    );
  }
  assert.deepEqual(errors, []);
});

test('a round easing open whose row the reader scrolls wholly above the view lands at once', async (t) => {
  const { page, errors } = await openPage(t);
  await page.evaluate((s) => window.fixture.mount(s), { items: history(8, 6), busy: false });
  const key = 's1:c4-0:tool-activity';
  await scrollRoundIntoView(page, key);
  const frames = await page.evaluate((k) => window.fixture.toggleThenScrollPast(k, 3), key);
  const rest = frames.at(-1).box;
  assert.ok(rest > 100, `the call list rests open (${rest}px)`);
  assert.ok(frames[1].box < rest - 1, `it was still easing when the reader scrolled (${frames[1].box}px)`);
  assert.ok(frames.slice(2).every((frame) => frame.above), 'its row stays above the view');
  // The motion's next step sees the row above: within a frame of the scroll, whichever runs first in that frame.
  assert.deepEqual(
    frames.slice(4).map((frame) => frame.box),
    frames.slice(4).map(() => rest),
    'from then on it is at its height'
  );
  assert.deepEqual(errors, []);
});

for (const reduced of [false, true]) {
  test(`a long round opened at the followed end keeps its header in place${reduced ? ', with reduced motion' : ''}`, async (t) => {
    const { page, errors } = await openPage(t, { reduced });
    const items = [...history(5, 2), ...turn(9, 30)];
    const mounted = await page.evaluate((s) => window.fixture.mount(s), { items, busy: false });
    assert.equal(mounted.following, true, 'the view follows its end');
    const key = 's1:c9-0:tool-activity';
    const run = await page.evaluate((k) => window.fixture.toggle(k, []), key);
    const rest = run.frames.at(-1).box;
    assert.ok(rest > VIEWPORT.height, `the list opens taller than the view (${rest}px)`);
    if (reduced) assert.equal(run.frames[0].box, rest, 'open in the first frame');
    else assertEased(run, 0, rest, 'opening');
    for (const [at, frame] of run.frames.entries()) {
      assert.ok(Math.abs(frame.header - run.headerBefore) < 1, `frame ${at}: the header stays (${frame.header})`);
    }
    assert.deepEqual(errors, []);
  });
}

test('showing the rest of a command preview keeps the first output line in view', async (t) => {
  const { page, errors } = await openPage(t);
  const items = [...history(5, 2), ...turn(9, 1)];
  const command = items.find((item) => item.id === 'c9-0');
  Object.assign(command, {
    name: 'shell',
    args: { command: 'npm test' },
    result: Array.from({ length: 40 }, (_, index) => `line ${index}`).join('\n'),
  });
  const mounted = await page.evaluate((s) => window.fixture.mount(s, 'all'), { items, busy: false });
  assert.equal(mounted.following, true);
  const output = () => {
    const element = document.querySelector('.tool-terminal-output');
    return { top: element.getBoundingClientRect().top, lines: element.textContent.split('\n').length };
  };
  const before = await page.evaluate(output);
  assert.equal(before.lines, 5);
  await page.evaluate(() => document.querySelector('.tool-activity-preview-more').click());
  await page.waitForFunction(() => !document.querySelector('[data-disclosure-animating]'));
  const after = await page.evaluate(output);
  assert.equal(after.lines, 40);
  assert.equal(after.top, before.top, 'showing more does not scroll the existing lines away');
  assert.deepEqual(errors, []);
});

test('a session left while a round eases keeps the size the round lands at', async (t) => {
  const { page, errors } = await openPage(t);
  const state = { items: [...history(5, 2), ...turn(9, 12)], busy: false };
  await page.evaluate((s) => window.fixture.mount(s), state);
  const key = 's1:c9-0:tool-activity';
  const before = await page.evaluate((k) => window.fixture.rowHeight(k), key);
  const moving = await page.evaluate((k) => window.fixture.toggleThenLeave(k, 4), key);
  const kept = await page.evaluate(() => window.fixture.kept());
  // Back in the session: the round is open, at the height it lands at.
  await page.evaluate((s) => window.fixture.mount(s), state);
  const landed = await page.evaluate((k) => window.fixture.rowHeight(k), key);
  assert.ok(moving > before + 1 && moving < landed - 1, `left halfway (${before} < ${moving} < ${landed})`);
  assert.ok(Math.abs(kept[key] - landed) < 1, `the list kept ${kept[key]}px for a row that lands at ${landed}px`);
  assert.deepEqual(errors, []);
});
