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
import { installVirtualClock, VIRTUAL_CLOCK_ARGS } from './test-support/virtual-clock.mjs';
import { pageHearsReplyStyle } from './test-support/reply-style.mjs';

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
    const { items, busy, activityAt = 0, agentMode = false, asking = false } = useSyncExternalStore(store.subscribe, store.get);
    const viewport = useRef(null), content = useRef(null);
    const scrollToEndRef = useRef(noop), setAnchorBottomRef = useRef(noop);
    const follow = useTranscriptFollow({ viewport, content, sessionKey: sessionId, scrollToEndRef, setAnchorBottomRef });
    pane.follow = follow;
    const { transcriptRows, settledTurnKeys, turnPastEnd, pastLastEnd } = useTranscriptRows({
      identity: sessionId, sessionKey: sessionId, settledItems: items, settledRowItems: items, failedTurnKeys: [],
      precomputedTurnKeys: null, pendingItems: [], steerItems: state.steerItems ?? [], liveItem: state.liveItem ?? null, busy, commandBusy: false,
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
      submit: async () => true, questionCard: asking ? <div style={{ height: 180 }}>Choose</div> : null, agentMode,
    });
    return <SteerContext.Provider value={steer}><TurnChangesContext.Provider value={links.turnChangesSurface}>
      <section className="conversation" data-chat-mode={agentMode ? 'agent' : undefined}><div className="transcript-shell">
        <div className="transcript" ref={viewport} role="log" tabIndex={0} onScroll={follow.handleScroll}
          onWheel={follow.handleWheel} onPointerDown={follow.handlePointerDown}
          onPointerUp={follow.handlePointerUp} onPointerCancel={follow.handlePointerUp}
          onKeyDown={follow.handleKeyDown}>
          <div className="thread">
            <TranscriptList sessionKey={sessionId} rows={transcriptRows} viewport={viewport} content={content}
              surface={agentMode ? 'agent' : 'coding'}
              shouldAnchorBottom={follow.following}
              scrollToEndRef={scrollToEndRef} setAnchorBottomRef={setAnchorBottomRef}
              markProgrammaticScroll={follow.markProgrammaticScroll} hasScrollGesture={follow.hasScrollGesture}
              hasTouchScroll={follow.holdsScrollCorrections} touchHoldsCorrections={follow.touchHoldsCorrections}
              onSelectionAutoScroll={follow.handleSelectionAutoScroll} onSelectionHold={follow.handleSelectionHold}
              onFollowYield={follow.pause} onFollowReturn={follow.resume}
              renderRow={(row, index, rows) => state.parsing && row.live
                ? <div className="transcript-live-part" data-streaming-tail="true"><span hidden data-transcript-pending /></div>
                : renderTranscriptRow(row, index, rows)} />
          </div>
        </div>
      </div></section>
    </TurnChangesContext.Provider></SteerContext.Provider>;
  }

  // Resolves once the frame's own callbacks have all run and it is laid out: what the reader sees of it.
  const frame = () => new Promise((resolve) => requestAnimationFrame(() => {
    const { port1, port2 } = new MessageChannel();
    port1.onmessage = resolve;
    port2.postMessage(0);
  }));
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
    /** The reader clicks the last element matching \`selector\`: where it (or \`watched\`) stands under the view's top, and
     *  how far the view is from its end and whether it follows, every frame after. */
    async press(selector, count = 30, watched = selector) {
      const top = () => {
        const el = [...view().querySelectorAll(watched)].at(-1);
        return el ? el.getBoundingClientRect().top - view().getBoundingClientRect().top : null;
      };
      const before = top();
      [...view().querySelectorAll(selector)].at(-1).click();
      const frames = [];
      for (let at = 0; at < count; at += 1) {
        await frame();
        frames.push({ top: top(), ...sample(null, []) });
      }
      return { before, frames };
    },
    /** The reader clicks round \`key\`'s header, then in frame \`at\` turns the wheel up a notch: every frame after the click. */
    async toggleThenWheel(key, at, count = 30) {
      header(key).click();
      const frames = [];
      for (let n = 1; n <= count; n += 1) {
        await frame();
        if (n === at) {
          view().dispatchEvent(new WheelEvent('wheel', { deltaY: -120, bubbles: true, cancelable: true }));
          view().scrollTop -= 120;
        }
        frames.push(sample(null, []));
      }
      return frames;
    },
    async mount(next, expansion = 'collapsed') {
      if (expansion === 'all') toggleToolActivityExpandAll();
      else if (expansion) setToolActivityExpansion(expansion);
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
      const top = () => {
        const at = header(key);
        return at ? at.getBoundingClientRect().top - view().getBoundingClientRect().top : null;
      };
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
    /** \`first\` comes in, then \`second\` \`apart\` frames on, and the session is left \`after\` frames later. */
    async stepsThenLeave(first, second, apart, after) {
      const show = (next) => {
        flushSync(() => {
          state = next;
          for (const listener of listeners) listener();
        });
      };
      show(first);
      for (let at = 0; at < apart; at += 1) await frame();
      show(second);
      for (let at = 0; at < after; at += 1) await frame();
      const moving = view().querySelectorAll('[data-disclosure-animating="true"]').length;
      flushSync(() => root.render(null));
      return moving;
    },
    async arrival(next) {
      const space = () => view().querySelector('.transcript-virtual-space');
      const measure = () => ({
        ...sample(space(), []),
        // The working line's mark, in a row of its own or in the header of the group it stands in.
        line: [...view().querySelectorAll('.live-activity-icon')].at(-1)?.getBoundingClientRect().top,
      });
      const before = measure();
      const startedAt = performance.now();
      flushSync(() => {
        state = next;
        for (const listener of listeners) listener();
      });
      const frames = [measure()];
      while (view().querySelector('[data-disclosure-animating="true"]')) {
        await frame();
        frames.push(measure());
      }
      return { before, startedAt, frames };
    },
    /** A prompt is sent: every frame after, where its bubble stands under the view's top and how far the view is
     *  from its end. */
    async send(next, count = 20) {
      flushSync(() => {
        state = next;
        for (const listener of listeners) listener();
      });
      const top = () => {
        const bubble = [...view().querySelectorAll('.message.user')].at(-1);
        return bubble.getBoundingClientRect().top - view().getBoundingClientRect().top;
      };
      const frames = [];
      for (let at = 0; at < count; at += 1) {
        await frame();
        frames.push({ top: top(), offEnd: view().scrollHeight - view().clientHeight - view().scrollTop });
      }
      return frames;
    },
    /** The next state comes in: every frame after, the new round's row and how far the view is from its end. */
    async step(next, key, count = 30) {
      const startedAt = performance.now();
      state = next;
      for (const listener of listeners) listener();
      const frames = await watch(() => rowOf(key), [key], count);
      return { startedAt, frames };
    },
    setEntering(entering) {
      const section = document.querySelector('.conversation');
      if (entering) {
        section.setAttribute('data-transcript-entering', 'true');
        view().style.visibility = 'hidden';
      } else {
        section.removeAttribute('data-transcript-entering');
        view().style.visibility = '';
      }
    },
    /** Re-enters behind the reveal cover while a motion is already in flight and commits a render pass. */
    async reenterWhileMoving(key, after) {
      header(key).click();
      for (let at = 0; at < after; at += 1) await frame();
      const midHeight = rowOf(key)?.querySelector('.tool-activity-reveal')?.getBoundingClientRect().height ?? null;
      this.setEntering(true);
      flushSync(() => {
        state = { ...state };
        for (const listener of listeners) listener();
      });
      const settledHeight = rowOf(key)?.querySelector('.tool-activity-reveal')?.getBoundingClientRect().height ?? null;
      const animating = Boolean(rowOf(key)?.querySelector('[data-disclosure-animating="true"]'));
      this.setEntering(false);
      await frame();
      const finalHeight = rowOf(key)?.querySelector('.tool-activity-reveal')?.getBoundingClientRect().height ?? null;
      return { midHeight, settledHeight, animating, finalHeight };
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
      args: VIRTUAL_CLOCK_ARGS,
    });
    return { assets, browser };
  })();
  const { assets, browser } = await shared;
  const page = await browser.newPage();
  await pageHearsReplyStyle(page);
  t.after(() => page.close());
  await page.bringToFront();
  const errors = [];
  page.on('pageerror', (error) => errors.push(error.message));
  await page.setViewport(VIEWPORT);
  if (reduced) await page.emulateMediaFeatures([{ name: 'prefers-reduced-motion', value: 'reduce' }]);
  await page.setContent('<!doctype html><html><head></head><body><div id="root"></div></body></html>');
  await installVirtualClock(page);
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

/** Every frame of a motion from `from`: the box where the curve puts it until it rests at `to`. Each seat that moves is
 *  a whole number of device pixels tall, at most half a one off the curve, and up to two move at once. */
function assertEased(run, from, to, label) {
  assert.ok(
    run.frames.some((frame) => frame.box > Math.min(from, to) + 1 && frame.box < Math.max(from, to) - 1),
    `${label}: frames between the two heights are painted`
  );
  for (const [at, frame] of run.frames.entries()) {
    const expected = easedAt(from, to, frame.at - run.startedAt);
    assert.ok(Math.abs(frame.box - expected) <= 1, `${label}: frame ${at} box ${frame.box}, curve ${expected}`);
  }
}
const assertJudged = (run, label) => {
  for (const [at, frame] of run.frames.entries()) {
    assert.deepEqual(frame.misjudged, [], `${label}: frame ${at}, rows the list places elsewhere than they paint`);
  }
};

test('live rows take their leading space with them, a call takes the working line in, and the line stays pinned', async (t) => {
  const { page, errors } = await openPage(t);
  const items = [...history(6, 3), { kind: 'user', id: 'u9', text: 'Build it', at: 9_000 }];
  await page.evaluate((s) => window.fixture.mount(s), { items, busy: true, activityAt: 9_000 });
  for (const item of [
    call('first', 9_001),
    { kind: 'assistant', id: 'a9', text: 'Starting', at: 9_002 },
    call('second', 9_003),
    { kind: 'statusdone', id: 'divider', status: 'compacted', label: 'Conversation compacted', at: 9_004 },
    call('after-divider', 9_005),
  ]) {
    items.push(item);
    const run = await page.evaluate((s) => window.fixture.arrival(s), { items, busy: true, activityAt: 9_000 });
    const rest = run.frames.at(-1).box;
    if (item.kind === 'tool') assert.equal(run.frames.length, 1, `${item.id}: lands at once`);
    else {
      assert.equal(run.frames[0].box, run.before.box, `${item.id}: no leading space before the row starts`);
      assert.ok(rest > run.before.box, `${item.id}: row appeared`);
      assertEased(run, run.before.box, rest, item.id);
    }
    for (const frame of run.frames) {
      assert.ok(Math.abs(frame.line - run.before.line) <= 1, `${item.id}: working line stays in place`);
      assert.ok(Math.abs(frame.offEnd) <= 1, `${item.id}: followed end stays pinned`);
    }
  }
  const liveItem = { kind: 'assistant', id: 'a10', text: 'First words', streaming: true, at: 9_006 };
  const streaming = await page.evaluate((s) => window.fixture.arrival(s), {
    items,
    busy: true,
    activityAt: 9_000,
    liveItem,
  });
  assertEased(streaming, streaming.before.box, streaming.frames.at(-1).box, 'the first streaming line');
  const continued = await page.evaluate((s) => window.fixture.arrival(s), {
    items,
    busy: true,
    activityAt: 9_000,
    liveItem: { ...liveItem, text: 'First words continued' },
  });
  assert.equal(continued.frames.length, 1, 'another chunk does not restart the row');
  assert.deepEqual(errors, []);
});

test('a pre-send compaction inserts its divider and both gaps without moving the previous reply first', async (t) => {
  const { page, errors } = await openPage(t);
  const previous = history(6, 3);
  const prompt = { kind: 'user', id: 'u9', text: 'Continue', at: 9_000 };
  const divider = {
    kind: 'statusdone',
    id: 'divider',
    status: 'compacted',
    label: 'Conversation compacted',
    at: 8_999,
  };
  const base = { busy: true, activityAt: 9_000 };
  await page.evaluate((s) => window.fixture.mount(s), { ...base, items: [...previous, prompt] });
  const run = await page.evaluate((s) => window.fixture.arrival(s), {
    ...base,
    items: [...previous.map((item) => ({ ...item, archived: true })), divider, prompt],
  });
  assert.equal(run.frames[0].box, run.before.box, 'no instant gap above the already visible prompt');
  assert.ok(run.frames.at(-1).box > run.before.box, 'the divider and spacing landed');
  for (const frame of run.frames) assert.ok(Math.abs(frame.line - run.before.line) <= 1);
  assert.deepEqual(errors, []);
});

test('a first reply awaiting markdown does not push the prompt up by its estimate before it starts growing', async (t) => {
  const { page, errors } = await openPage(t);
  const items = [...history(6, 3), { kind: 'user', id: 'u9', text: 'Continue', at: 9_000 }];
  const base = { items, busy: true, activityAt: 9_000 };
  await page.evaluate((s) => window.fixture.mount(s), base);
  const liveItem = { kind: 'assistant', id: 'first', text: paragraph(9), streaming: true, at: 9_001 };
  const run = await page.evaluate((s) => window.fixture.arrival(s), { ...base, liveItem, parsing: true });
  assert.equal(run.frames[0].box, run.before.box, 'a pending first line starts at the height already shown');
  assert.ok(run.frames.at(-1).box > run.before.box);
  assert.deepEqual(errors, []);
});

test('a prompt sent at the followed end paints where it rests from its first frame', async (t) => {
  const { page, errors } = await openPage(t);
  const items = history(6, 3);
  await page.evaluate((s) => window.fixture.mount(s), { items, busy: false });
  const frames = await page.evaluate((s) => window.fixture.send(s), {
    items: [...items, { kind: 'user', id: 'u9', text: 'Build it', at: 9_000 }],
    busy: true,
    activityAt: 9_000,
  });
  const rest = frames.at(-1).top;
  for (const [at, frame] of frames.entries()) {
    assert.ok(Math.abs(frame.top - rest) <= 0.5, `frame ${at}: bubble at ${frame.top}, rests at ${rest}`);
    assert.ok(Math.abs(frame.offEnd) <= 1, `frame ${at}: followed end stays pinned`);
  }
  assert.deepEqual(errors, []);
});

test('a prompt sent while a reply streams paints where it rests from its first frame', async (t) => {
  const { page, errors } = await openPage(t);
  const items = [...history(6, 3), { kind: 'user', id: 'u9', text: 'Build it', at: 9_000 }];
  const liveItem = { kind: 'assistant', id: 'a9', text: paragraph(9), streaming: true, at: 9_001 };
  const base = { busy: true, activityAt: 9_000, liveItem };
  await page.evaluate((s) => window.fixture.mount(s), { ...base, items });
  // Sent while the turn runs, the prompt waits after the live reply until the model reads it.
  const frames = await page.evaluate((s) => window.fixture.send(s), {
    ...base,
    items,
    steerItems: [{ kind: 'user', id: 'u10', text: 'And test it', at: 9_002, pending: true }],
  });
  const rest = frames.at(-1).top;
  for (const [at, frame] of frames.entries()) {
    assert.ok(Math.abs(frame.top - rest) <= 0.5, `frame ${at}: bubble at ${frame.top}, rests at ${rest}`);
    assert.ok(Math.abs(frame.offEnd) <= 1, `frame ${at}: followed end stays pinned`);
  }
  assert.deepEqual(errors, []);
});

test('a tool and the working line in its header arrive together in one step', async (t) => {
  const { page, errors } = await openPage(t);
  const items = [...history(6, 3), { kind: 'user', id: 'u9', text: 'Build it', at: 9_000 }];
  for (const reduced of [false, true]) {
    if (reduced) await page.emulateMediaFeatures([{ name: 'prefers-reduced-motion', value: 'reduce' }]);
    await page.evaluate((s) => window.fixture.mount(s), { items, busy: false });
    const run = await page.evaluate((s) => window.fixture.arrival(s), {
      items: [...items, call('first', 9_001)],
      busy: true,
      activityAt: 9_000,
    });
    const rest = run.frames.at(-1);
    assert.ok(rest.box > run.before.box && rest.line != null, 'both have appeared');
    assert.equal(run.frames.length, 1, 'no intermediate frame');
    await page.evaluate(() => window.fixture.leave());
  }
  assert.deepEqual(errors, []);
});

test('a live question replaces the typing bubble without briefly losing its space', async (t) => {
  const { page, errors } = await openPage(t);
  const items = [...history(6, 3), { kind: 'user', id: 'u9', text: 'Build it', at: 9_000 }];
  const base = { items, busy: true, activityAt: 9_000, agentMode: true };
  await page.evaluate((s) => window.fixture.mount(s), base);
  assert.ok(await page.$('.mx-chat-typing'));
  const question = { ...call('ask', 9_001, false), name: 'ask_user', args: { questions: [] } };
  const run = await page.evaluate((s) => window.fixture.arrival(s), {
    ...base,
    items: [...items, question],
    asking: true,
  });
  assert.equal(run.frames[0].box, run.before.box, 'the typing space is still reserved');
  const rest = run.frames.at(-1).box;
  assert.ok(rest > run.before.box, 'the question is taller than the bubble');
  assertEased(run, run.before.box, rest, 'question');
  assert.deepEqual(errors, []);
});

test('a round a live call brings to the followed end stands whole at once, the end pinned every frame', async (t) => {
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
  for (const [at, frame] of run.frames.entries()) {
    assert.equal(frame.box, rest, `frame ${at}: the round's height`);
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
  assert.ok(
    frames.slice(2).every((frame) => frame.above),
    'its row stays above the view'
  );
  // The motion's next step sees the row above: within a frame of the scroll, whichever runs first in that frame.
  assert.deepEqual(
    frames.slice(4).map((frame) => frame.box),
    frames.slice(4).map(() => rest),
    'from then on it is at its height'
  );
  assert.deepEqual(errors, []);
});

// Opened by the reader at the followed end, a round keeps follow while what it opens fits under its header: the end stays
// in view every frame and the header rises with the room the round takes (eased; at once under reduced motion).
for (const reduced of [false, true]) {
  test(`a short round opened at the followed end keeps follow and the end in view${reduced ? ', with reduced motion' : ''}`, async (t) => {
    const { page, errors } = await openPage(t, { reduced });
    const items = [...history(5, 2), ...turn(9, 3)];
    const mounted = await page.evaluate((s) => window.fixture.mount(s), { items, busy: false });
    assert.equal(mounted.following, true, 'the view follows its end');
    const key = 's1:c9-0:tool-activity';
    const run = await page.evaluate((k) => window.fixture.toggle(k, []), key);
    const rest = run.frames.at(-1).box;
    assert.ok(rest > 40, `the list opens (${rest}px)`);
    if (reduced) assert.equal(run.frames[0].box, rest, 'open in the first frame');
    else assertEased(run, 0, rest, 'opening');
    for (const [at, frame] of run.frames.entries()) {
      assert.ok(Math.abs(frame.offEnd) <= 1, `frame ${at}: ${frame.offEnd}px off the end`);
      assert.equal(frame.following, true, `frame ${at}: still following`);
      assert.ok(frame.header > 0, `frame ${at}: the header stays in view (${frame.header})`);
    }
    assert.deepEqual(errors, []);
  });

  // One that opens taller than the room above its header rises with it only until the header reaches the view's top:
  // the header stays there and follow lets go, the rest opening below.
  test(`a long round opened at the followed end stops with its header at the top${reduced ? ', with reduced motion' : ''}`, async (t) => {
    const { page, errors } = await openPage(t, { reduced });
    const items = [...history(5, 2), ...turn(9, 30)];
    const mounted = await page.evaluate((s) => window.fixture.mount(s), { items, busy: false });
    assert.equal(mounted.following, true, 'the view follows its end');
    const key = 's1:c9-0:tool-activity';
    const run = await page.evaluate((k) => window.fixture.toggle(k, []), key);
    const rest = run.frames.at(-1).box;
    assert.ok(run.headerBefore > 0, `the header starts in view (${run.headerBefore})`);
    assert.ok(rest > VIEWPORT.height, `the list opens taller than the view (${rest}px)`);
    if (reduced) assert.equal(run.frames[0].box, rest, 'open in the first frame');
    else assertEased(run, 0, rest, 'opening');
    for (const [at, frame] of run.frames.entries()) {
      assert.ok(frame.header >= -1, `frame ${at}: the header is never pushed above the view (${frame.header})`);
      if (frame.following) assert.ok(Math.abs(frame.offEnd) <= 1, `frame ${at}: ${frame.offEnd}px off the end`);
    }
    const last = run.frames.at(-1);
    // The row's top is kept at the view's top; its header sits in the row's own padding.
    assert.ok(last.header >= 0 && last.header <= 4, `the header rests at the view's top (${last.header})`);
    assert.equal(last.following, false, 'follow let go at the header');
    if (!reduced) assert.equal(run.frames[0].following, true, 'it follows while the header has room to rise');
    assert.deepEqual(errors, []);
  });
}

// A disclosure that lands in the commit that opens it (a notice's details) is kept as a round is: its control never
// leaves the view, and follow lets go there.
test("a notice's long details opened at the followed end keep their control in view", async (t) => {
  const { page, errors } = await openPage(t);
  // A short window: the details (drawn at most their own capped height) open taller than the room above the control.
  await page.evaluate(() => {
    document.getElementById('root').style.height = '240px';
  });
  const detail = Array.from({ length: 120 }, (_, index) => `detail line ${index}`).join('\n');
  const items = [...history(5, 2), { kind: 'notice', id: 'n9', text: 'The run stopped.', detail, at: 9_000 }];
  const mounted = await page.evaluate((s) => window.fixture.mount(s), { items, busy: false });
  assert.equal(mounted.following, true, 'the view follows its end');
  const run = await page.evaluate(() => window.fixture.press('.notice-detail-disclosure button'));
  assert.ok(run.before > 0, `the control starts in view (${run.before})`);
  assert.ok(run.frames.at(-1).top < run.before, 'the opened details took their room above the end');
  for (const [at, frame] of run.frames.entries()) {
    assert.ok(frame.top >= -1, `frame ${at}: the control is never pushed above the view (${frame.top})`);
  }
  assert.equal(
    run.frames.at(-1).following,
    false,
    `follow let go at the control ${JSON.stringify(run.frames.map((f) => [Math.round(f.top), Math.round(f.offEnd), f.following]))}`
  );
  assert.deepEqual(errors, []);
});

// Closed again where the view stopped at its opening, a round takes the view back to the end, however much came below.
test('a long round closed where the view stopped at its opening goes back to the end after more came below', async (t) => {
  const { page, errors } = await openPage(t);
  const items = [...history(5, 2), ...turn(9, 30)];
  await page.evaluate((s) => window.fixture.mount(s), { items, busy: false });
  const key = 's1:c9-0:tool-activity';
  const opened = await page.evaluate((k) => window.fixture.toggle(k, []), key);
  assert.equal(opened.frames.at(-1).following, false, 'the opening stopped at its header');
  // More than a view's height comes below while the view stands at the round: closing it leaves the view off the end.
  const below = [10, 11, 12, 13, 14, 15].flatMap((n) => turn(n, 2));
  await page.evaluate((s) => window.fixture.step(s, 's1:u10'), { items: [...items, ...below], busy: false });
  const closed = await page.evaluate((k) => window.fixture.toggle(k, []), key);
  const last = closed.frames.at(-1);
  assert.equal(last.following, true, 'follow took the end back');
  assert.ok(Math.abs(last.offEnd) <= 1, `the end in view (${last.offEnd}px off)`);
  assert.deepEqual(errors, []);
});

// The reader turning the wheel while that close eases keeps the place they scrolled to: the close does not take the end back.
test('a long round closed where the view stopped stays off the end when the reader scrolls during the close', async (t) => {
  const { page, errors } = await openPage(t);
  const items = [...history(5, 2), ...turn(9, 30)];
  await page.evaluate((s) => window.fixture.mount(s), { items, busy: false });
  const key = 's1:c9-0:tool-activity';
  const opened = await page.evaluate((k) => window.fixture.toggle(k, []), key);
  assert.equal(opened.frames.at(-1).following, false, 'the opening stopped at its header');
  const below = [10, 11, 12, 13, 14, 15].flatMap((n) => turn(n, 2));
  await page.evaluate((s) => window.fixture.step(s, 's1:u10'), { items: [...items, ...below], busy: false });
  const frames = await page.evaluate((k) => window.fixture.toggleThenWheel(k, 3), key);
  assert.ok(
    frames.every((frame) => !frame.following),
    'follow never took the end back'
  );
  assert.ok(
    frames.at(-1).offEnd > 100,
    `the view stays where the reader scrolled (${frames.at(-1).offEnd}px off the end)`
  );
  assert.deepEqual(errors, []);
});

test('showing the rest of a command preview at the followed end keeps follow and the end in view', async (t) => {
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
  const output = () => document.querySelector('.tool-terminal-output').textContent.split('\n').length;
  assert.equal(await page.evaluate(output), 5);
  await page.evaluate(() => document.querySelector('.tool-activity-preview-more').click());
  await page.waitForFunction(() => !document.querySelector('[data-disclosure-animating]'));
  assert.equal(await page.evaluate(output), 40);
  const after = await page.evaluate(() => {
    const view = document.querySelector('.transcript');
    return { offEnd: view.scrollHeight - view.clientHeight - view.scrollTop, following: window.fixture.following() };
  });
  assert.ok(Math.abs(after.offEnd) <= 1, `the end stays in view (${after.offEnd}px off)`);
  assert.equal(after.following, true, 'still following');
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

test('a session left while a call comes into an open round and its body opens keeps the size the round lands at', async (t) => {
  const { page, errors } = await openPage(t);
  const prompt = { kind: 'user', id: 'u9', text: 'Prompt 9', at: 900 };
  const printed = Array.from({ length: 12 }, (_, index) => `line ${index}`).join('\n');
  const running = [...history(5, 2), prompt, call('c9-0', 901)];
  const arrived = [...running, call('c9-1', 902, false)];
  const opened = [...running, { ...call('c9-1', 902), result: printed }];
  const key = 's1:c9-0:tool-activity';
  await page.evaluate((s) => window.fixture.mount(s, 'all'), { items: running, busy: true });
  const moving = await page.evaluate(
    (first, second) => window.fixture.stepsThenLeave(first, second, 3, 4),
    { items: arrived, busy: true },
    { items: opened, busy: true }
  );
  assert.equal(moving, 2, 'the body eases inside the round that eases');
  const kept = await page.evaluate(() => window.fixture.kept());
  await page.evaluate((s) => window.fixture.mount(s, null), { items: opened, busy: true });
  const landed = await page.evaluate((k) => window.fixture.rowHeight(k), key);
  assert.ok(Math.abs(kept[key] - landed) < 1, `the list kept ${kept[key]}px for a row that lands at ${landed}px`);
  assert.deepEqual(errors, []);
});

test('entering transcript lands arriving seats immediately while live arrivals after reveal still ease', async (t) => {
  const { page, errors } = await openPage(t);
  const base = history(5, 2);
  await page.evaluate((s) => window.fixture.mount(s), { items: base, busy: true });

  // Preview -> authoritative replacement while hidden behind the entry cover: must land at final height in frame 0.
  await page.evaluate(() => window.fixture.setEntering(true));
  const enteringItems = [...base, ...turn(9, 4).slice(0, 5)];
  const enteringKey = 's1:c9-0:tool-activity';
  const entered = await page.evaluate(
    (next, key) => window.fixture.step(next, key, 10),
    { items: enteringItems, busy: true },
    enteringKey
  );
  const enteredFinal = entered.frames.at(-1).box;
  assert.ok(enteredFinal > 20, `entering tool row has final height (${enteredFinal}px)`);
  for (const [at, frame] of entered.frames.entries()) {
    assert.ok(
      Math.abs(frame.box - enteredFinal) < 0.5,
      `entering frame ${at}: box ${frame.box}px must already equal final ${enteredFinal}px`
    );
  }

  // Once revealed, a real live arrival still eases on the row-height clock.
  await page.evaluate(() => window.fixture.setEntering(false));
  const liveItems = [...enteringItems, ...turn(10, 4).slice(0, 6)];
  const liveKey = 's1:a10';
  const live = await page.evaluate(
    (next, key) => window.fixture.step(next, key, 30),
    { items: liveItems, busy: true },
    liveKey
  );
  const liveFinal = live.frames.at(-1).box;
  assert.ok(liveFinal > 20, `the live reply rests at ${liveFinal}px`);
  assertEased(live, 0, liveFinal, 'live arrival after reveal');
  assert.deepEqual(errors, []);
});

test('re-entering a retained session settles an in-flight height motion synchronously before reveal', async (t) => {
  const { page, errors } = await openPage(t);
  const items = [...history(5, 2), ...turn(9, 10)];
  await page.evaluate((s) => window.fixture.mount(s), { items, busy: false });
  const key = 's1:c9-0:tool-activity';
  const result = await page.evaluate((k) => window.fixture.reenterWhileMoving(k, 3), key);
  assert.ok(result.finalHeight > 100, `round settles open (${result.finalHeight}px)`);
  assert.ok(
    result.midHeight > 0 && result.midHeight < result.finalHeight - 1,
    `motion was mid-flight (${result.midHeight} < ${result.finalHeight})`
  );
  assert.equal(result.animating, false, 'no residual active animation on re-entry');
  assert.ok(
    Math.abs(result.settledHeight - result.finalHeight) < 0.5,
    `settled immediately to final height (${result.settledHeight} vs ${result.finalHeight})`
  );
  assert.deepEqual(errors, []);
});
