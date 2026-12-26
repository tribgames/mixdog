// The followed end of a streaming reply, in a real browser: content that grows or shrinks under a view at the end is
// followed in the frame it lands in, exactly, never caught up with over later frames; the reader's own scroll lets go at
// once; a view off the end stays where the reader left it; and a small wheel up that keeps follow holds the view where
// the reader put it while their gesture lasts, then lands it on the end in one step.
import assert from 'node:assert/strict';
import test from 'node:test';
import { fileURLToPath } from 'node:url';
import { build } from './test-support/cached-build.mjs';
import { pageAssets } from './test-support/page-assets.mjs';
import { installVirtualClock, VIRTUAL_CLOCK_ARGS } from './test-support/virtual-clock.mjs';
import { pageHearsReplyStyle } from './test-support/reply-style.mjs';
import puppeteer from 'puppeteer-core';
import { launchPuppeteerBrowser } from '../../../../src/runtime/shared/browser-launch.mjs';

const HARNESS = `
  import { useRef, useSyncExternalStore } from 'react';
  import { createRoot } from 'react-dom/client';
  import { flushSync } from 'react-dom';
  import { TurnChangesContext } from './TurnChangesCard';
  import { TranscriptList } from './TranscriptList';
  import { resetTurnChangesCache } from './turn-changes-model';
  import { resetTurnPreviews } from './turn-preview-model';
  import { useConversationLinkSurfaces } from './use-conversation-link-surfaces';
  import { useConversationRowRenderer } from './use-conversation-row-renderer';
  import { useTranscriptRows } from './use-conversation-rows';
  import { useTranscriptFollow } from './use-transcript-follow';
  import { SteerContext } from './steer-actions';

  window.mixdogDesktop = { invokeCapability: async () => ({ value: null }), perfLog() {} };
  // Every element a resize observer of the page watches, by observer: a row's content watched after the row is gone keeps
  // its detached subtree alive.
  const watched = new Set();
  window.ResizeObserver = class extends window.ResizeObserver {
    constructor(callback) {
      super(callback);
      this.elements = new Set();
      watched.add(this.elements);
    }
    observe(element, options) {
      this.elements.add(element);
      super.observe(element, options);
    }
    unobserve(element) {
      this.elements.delete(element);
      super.unobserve(element);
    }
    disconnect() {
      this.elements.clear();
      super.disconnect();
    }
  };
  let streamingContent = null;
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
    const { items, busy, liveItem = null } = useSyncExternalStore(store.subscribe, store.get);
    const viewport = useRef(null), content = useRef(null);
    const scrollToEndRef = useRef(noop), setAnchorBottomRef = useRef(noop);
    const follow = useTranscriptFollow({ viewport, content, sessionKey: sessionId, scrollToEndRef, setAnchorBottomRef });
    pane.follow = follow;
    const { transcriptRows, settledTurnKeys } = useTranscriptRows({
      identity: sessionId, sessionKey: sessionId, settledItems: items, settledRowItems: items, failedTurnKeys: [],
      precomputedTurnKeys: null, pendingItems: [], steerItems: [], liveItem, busy, commandBusy: false,
      commandActivityVisible: false, commandActivityStartedAt: 0, optimisticActivityStartedAt: 0,
    });
    const links = useConversationLinkSurfaces({}, {
      turnChangesSessionId: sessionId, turnChangesBusy: busy, turnChangesRunning: false, runningTurnKey: '',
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
          onTouchStart={follow.handleTouchStart} onTouchMove={follow.handleTouchMove} onTouchEnd={follow.handleTouchEnd}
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

  const view = () => document.querySelector('.transcript');
  const nextFrame = () => new Promise((resolve) => requestAnimationFrame(resolve));
  const sample = () => {
    const element = view();
    return {
      at: performance.now(),
      top: element.scrollTop,
      end: element.scrollHeight - element.clientHeight,
      gap: element.scrollHeight - element.clientHeight - element.scrollTop,
      following: pane.follow.followingRef.current,
      streaming: Boolean(element.querySelector('.message.streaming')),
    };
  };
  // A block the test grows (or, by a negative \`px\`, shrinks) at the foot of the streaming reply, as a revealed line
  // grows it.
  let grown = 0;
  let block = null;
  const grow = (px) => {
    if (!block?.isConnected) {
      block = document.createElement('div');
      block.setAttribute('data-end-growth', '');
      grown = 0;
      [...view().querySelectorAll('.message.streaming')].at(-1).append(block);
    }
    grown += px;
    block.style.height = grown + 'px';
  };
  const actions = {
    grow,
    // The block grows by \`px\` \`ms\` from now, whatever the frame rate.
    growAfter([ms, px]) { setTimeout(() => grow(px), ms); },
    // The reader's wheel notch up, and the scroll it makes.
    wheelUp(px) {
      view().dispatchEvent(new WheelEvent('wheel', { deltaY: -px, bubbles: true, cancelable: true }));
      view().scrollTop -= px;
    },
    resume() { pane.follow.resume(); },
    // A finger comes to rest on the transcript, or lifts from it, without moving.
    touch(type) {
      const box = view().getBoundingClientRect();
      const finger = new Touch({
        identifier: 1,
        target: view(),
        clientX: box.left + box.width / 2,
        clientY: box.top + box.height / 2,
      });
      const touches = type === 'touchstart' ? [finger] : [];
      view().dispatchEvent(
        new TouchEvent(type, { touches, targetTouches: touches, changedTouches: [finger], bubbles: true, cancelable: true })
      );
    },
    // The pane's height, as the dock under it gives up or takes room.
    paneHeight(px) { document.getElementById('root').style.height = px + 'px'; },
    step(next) {
      state = next;
      for (const listener of listeners) listener();
    },
    // The streaming reply's text so far, as the core delivers it: the list reveals it paced, as Markdown.
    say(text) {
      state = { ...state, liveItem: { ...state.liveItem, text } };
      for (const listener of listeners) listener();
    },
    // The reader's hand on the trackpad nudges the view up a pixel in the first frame the content has grown in from now;
    // \`then\` ([action, arg]) runs right after the nudge, in that frame.
    nudgeOnGrowth(then) {
      nudgeArmed = true;
      nudgeThen = then ?? null;
    },
  };
  let nudgeArmed = false;
  let nudgeThen = null;
  /** Frames until the view has stood still for a while, fonts loaded and laid out. */
  const settle = async () => {
    await document.fonts.ready;
    let still = 0;
    let last = null;
    for (let at = 0; at < 600 && still < 12; at += 1) {
      await nextFrame();
      const now = sample();
      still = last && now.top === last.top && now.end === last.end ? still + 1 : 0;
      last = now;
    }
    return sample();
  };
  window.fixture = {
    async mount(next, sessionId) {
      resetTurnChangesCache();
      resetTurnPreviews();
      state = next;
      flushSync(() => root.render(<Shell key={sessionId} sessionId={sessionId} />));
      return settle();
    },
    /** Opens \`sessionId\` showing \`next\`: a sample each frame from the first. */
    async open(next, sessionId, count) {
      state = next;
      flushSync(() => root.render(<Shell key={sessionId} sessionId={sessionId} />));
      const out = [];
      for (let frame = 0; frame < count; frame += 1) {
        await nextFrame();
        out.push(sample());
      }
      return out;
    },
    /** \`count\` frames; each sample is what the frame before painted (read after its layout and the list's own resize
     *  handling, by an observer made after the list's), then \`plan[frame]\` ([action, arg]) runs. A sample marks the
     *  frame an armed nudge ran in (\`nudged\`). */
    async play(plan, count) {
      const out = [];
      nudgeArmed = false;
      nudgeThen = null;
      let painted = sample();
      const probe = document.createElement('div');
      probe.style.cssText = 'position:fixed;left:-20px;top:0;width:1px;height:1px';
      document.body.append(probe);
      const observer = new ResizeObserver(() => {
        painted = sample();
      });
      observer.observe(probe);
      for (let frame = 0; frame < count; frame += 1) {
        await nextFrame();
        const now = { ...painted };
        out.push(now);
        if (nudgeArmed && frame > 0 && now.end > out[frame - 1].end) {
          nudgeArmed = false;
          now.nudged = true;
          actions.wheelUp(1);
          if (nudgeThen) actions[nudgeThen[0]](nudgeThen[1]);
        }
        const act = plan[frame];
        if (act) actions[act[0]](act[1]);
        probe.style.width = (frame % 2) + 2 + 'px';
      }
      observer.disconnect();
      probe.remove();
      return out;
    },
    settle,
    sample,
    /** Holds on to the streaming reply's row content as it stands now. */
    noteStreamingContent() {
      streamingContent = view().querySelector('.message.streaming')?.closest('[data-timeline-key]')?.firstElementChild ?? null;
      return Boolean(streamingContent?.isConnected);
    },
    /** Whether the content noted is out of the document, and how many observers still watch it. */
    noted() {
      return {
        connected: Boolean(streamingContent?.isConnected),
        watchers: [...watched].filter((elements) => elements.has(streamingContent)).length,
      };
    },
  };
`;

async function buildAssets() {
  const resolveDir = fileURLToPath(new URL('.', import.meta.url));
  const loader = { '.woff': 'dataurl', '.woff2': 'dataurl', '.ttf': 'dataurl', '.svg': 'dataurl' };
  const [bundle, styles] = await Promise.all([
    build({
      stdin: { resolveDir, loader: 'tsx', contents: HARNESS },
      outfile: 'transcript-follow-pin.js',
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
      outfile: 'transcript-follow-pin.css',
      bundle: true,
      write: false,
      loader,
    }),
  ]);
  const script = bundle.outputFiles.find((file) => file.path.endsWith('.js')).text;
  const css = [styles.outputFiles[0], ...bundle.outputFiles.filter((file) => file.path.endsWith('.css'))]
    .map((file) => file.text)
    .join('\n');
  return pageAssets(script, css);
}

let shared;
async function openPage(t) {
  shared ??= (async () => {
    const installAssets = await buildAssets();
    const browser = await launchPuppeteerBrowser(puppeteer, {
      ...(process.env.CHROME_PATH ? { executablePath: process.env.CHROME_PATH } : { channel: 'chrome' }),
      headless: true,
      args: VIRTUAL_CLOCK_ARGS,
    });
    return { installAssets, browser };
  })();
  const { installAssets, browser } = await shared;
  const page = await browser.newPage();
  await pageHearsReplyStyle(page);
  t.after(() => page.close());
  // A page behind another is hidden, and a hidden document has no animation frames.
  await page.bringToFront();
  const errors = [];
  page.on('pageerror', (error) => errors.push(error.message));
  await page.setViewport({ width: 1100, height: 700 });
  await page.setContent('<!doctype html><html><head></head><body><div id="root"></div></body></html>');
  await installVirtualClock(page);
  await installAssets(
    page,
    '#root { position: fixed; left: 0; top: 0; width: 1100px; height: 700px; display: flex; container-type: size; }'
  );
  return { page, errors };
}
test.after(async () => {
  if (shared) await (await shared).browser.close();
});

const body = (n) =>
  `Reply paragraph ${n} with enough words to wrap across a couple of lines, so the rows above have real, uneven heights.`;
const history = Array.from({ length: 30 }, (_, index) =>
  index % 2
    ? { kind: 'assistant', id: `h${index}`, text: `${body(index)}\n\n${body(index + 100)}`, at: 100 + index }
    : { kind: 'user', id: `h${index}`, text: `Earlier prompt ${index}`, at: 100 + index }
);
const prompt = { kind: 'user', id: 'u1', text: 'Write the reply', at: 1_000 };
const replyText = 'The reply streams in with a first paragraph of words that wraps across the reading column.';
const streaming = {
  items: [...history, prompt],
  busy: true,
  liveItem: { kind: 'assistant', id: 'r1', text: replyText, at: 1_100, streaming: true },
};
const settled = {
  items: [...history, prompt, { kind: 'assistant', id: 'r1', text: replyText, at: 1_100 }],
  busy: false,
};

/** A page following a streaming reply, at rest at the end. */
async function followingStream(t, session = 's1') {
  const { page, errors } = await openPage(t);
  const rest = await page.evaluate((s, id) => window.fixture.mount(s, id), streaming, session);
  assert.ok(rest.following, 'mounted following');
  assert.ok(rest.streaming, 'the reply streams');
  assert.ok(rest.end > 0, 'the transcript overflows the view');
  assert.ok(Math.abs(rest.gap) <= 0.5, `mounted at the end (${rest.gap}px short)`);
  return { page, errors, rest };
}

const play = (page, plan, count) => page.evaluate((p, c) => window.fixture.play(p, c), plan, count);
const atEnd = (sample) => Math.abs(sample.gap) <= 0.5;
const close = (a, b) => Math.abs(a - b) <= 0.5;

/** Every frame of `frames` from `from` on stands exactly at the end, following. */
function assertAtEndThroughout(frames, label, from = 0) {
  for (let at = from; at < frames.length; at += 1) {
    assert.ok(atEnd(frames[at]), `${label} frame ${at}: ${frames[at].gap}px short of the end`);
    assert.ok(frames[at].following, `${label} frame ${at}: follow was let go`);
  }
}

// A shrink of a streaming reply stands on the row's floor for a while (TranscriptList's streaming shrink hold): the
// frames run until it is let go.
test('growth under the followed end is at the exact end in the frame it lands, and so is a shrink', async (t) => {
  const { page, errors, rest } = await followingStream(t);
  const frames = await play(page, { 0: ['grow', 120], 6: ['grow', 120], 12: ['grow', -160] }, 120);
  t.diagnostic(JSON.stringify(frames.map((frame) => [frame.end, frame.gap])));
  assert.ok(frames[7].end >= rest.end + 200, 'the content grew');
  assert.ok(frames.at(-1).end < frames[12].end - 100, 'the content shrank');
  assertAtEndThroughout(frames, 'grown and shrunk');
  assert.deepEqual(errors, []);
});

// A finger resting on the transcript is the reader's gesture, but the browser clamping the offset to a lower end (the
// pane grew taller) is no move of theirs: the view at the new end is at the end, and the next growth is followed.
test('a view clamped to a lower end under a resting finger is at the end, and growth after it is followed in its frame', async (t) => {
  const { page, errors } = await followingStream(t);
  const frames = await play(
    page,
    { 0: ['touch', 'touchstart'], 2: ['paneHeight', 760], 8: ['grow', 22], 16: ['touch', 'touchend'] },
    20
  );
  t.diagnostic(JSON.stringify(frames.map((frame) => [frame.end, frame.top, frame.following])));
  assert.ok(frames[3].end < frames[2].end - 50, 'the taller pane clamped the view to a lower end');
  assert.ok(frames[9].end > frames[8].end + 20, 'the content grew under the resting finger');
  assertAtEndThroughout(frames, 'clamped under a finger');
  assert.deepEqual(errors, []);
});

test("the reader's wheel right after growth lets go of follow; nothing moves the view after", async (t) => {
  const { page, errors, rest } = await followingStream(t);
  const frames = await play(page, { 0: ['grow', 300], 3: ['wheelUp', 160] }, 30);
  t.diagnostic(JSON.stringify(frames.map((frame) => Math.round(frame.top * 10) / 10)));
  assert.ok(frames[3].end > rest.end + 200 && atEnd(frames[3]), 'the wheel turns at the end the growth went to');
  const left = frames[4];
  assert.ok(left.top < frames[3].top - 100, 'the wheel moved the view up');
  for (const [at, frame] of frames.slice(5).entries()) {
    assert.equal(frame.following, false, `frame ${at + 5}: follow was let go`);
    assert.ok(close(frame.top, left.top), `frame ${at + 5}: the view stays where the reader put it (${frame.top})`);
  }
  assert.deepEqual(errors, []);
});

test('a session opened, a send and the jump control land at the end at once', async (t) => {
  const { page, errors } = await followingStream(t, 's0');

  // Another session opened: its end from the first frame.
  const opened = await page.evaluate((s) => window.fixture.open(s, 's2', 10), settled);
  for (const [at, frame] of opened.entries()) {
    assert.ok(atEnd(frame) && frame.following, `opened frame ${at}: ${frame.gap}px short of the end`);
  }
  await page.evaluate(() => window.fixture.settle());

  // A send: the prompt row comes into view at once.
  const sent = await play(
    page,
    {
      0: [
        'step',
        { items: [...settled.items, { kind: 'user', id: 'u2', text: 'And one more thing', at: 2_000 }], busy: true },
      ],
    },
    8
  );
  assert.ok(sent.at(-1).end > sent[0].end, 'the send grew the transcript');
  assertAtEndThroughout(sent, 'send', 1);

  // The jump control after the reader left: at the end at once.
  await page.evaluate((s) => window.fixture.mount(s, 's3'), streaming);
  const jumped = await play(page, { 0: ['wheelUp', 200], 3: ['grow', 200], 6: ['resume'] }, 14);
  assert.equal(jumped[5].following, false, 'the reader left the end');
  assertAtEndThroughout(jumped, 'jump', 7);
  assert.deepEqual(errors, []);
});

test('a view the reader left above the end stays where it is as the reply grows', async (t) => {
  const { page, errors } = await followingStream(t);
  const frames = await play(page, { 0: ['wheelUp', 240], 4: ['grow', 200] }, 24);
  const left = frames[4];
  assert.equal(left.following, false, 'the reader left the end');
  assert.ok(frames.at(-1).end > left.end + 150, 'the content grew');
  for (const [at, frame] of frames.slice(5).entries()) {
    assert.ok(close(frame.top, left.top), `frame ${at + 5}: the view moved to ${frame.top} from ${left.top}`);
  }
  assert.deepEqual(errors, []);
});

test('growth every frame is at the exact end in every frame', async (t) => {
  const { page, errors, rest } = await followingStream(t);
  const GROWING = 90;
  const plan = Object.fromEntries(Array.from({ length: GROWING }, (_, frame) => [frame, ['grow', 4]]));
  const frames = await play(page, plan, GROWING + 10);
  t.diagnostic(JSON.stringify(frames.map((frame) => Math.round(frame.gap * 10) / 10)));
  assert.ok(frames.at(-1).end >= rest.end + 4 * GROWING - 1, 'the content grew every frame');
  assertAtEndThroughout(frames, 'growing');
  assert.deepEqual(errors, []);
});

/** The Markdown a reply streams, chunk by chunk: sentences that wrap, list items and a heading, each block its own height
 *  when it opens. */
function markdownChunks(count) {
  const chunks = [];
  let text = replyText;
  for (let n = 0; n < count; n += 1) {
    if (n % 6 === 3) text += `\n\n- List item ${n}, which says a little more than one word\n- And a second item ${n}`;
    else if (n % 9 === 7) text += `\n\n## A heading ${n}\n\nA new paragraph under it`;
    else text += ` and a few more words that carry the paragraph on across the column ${n}`;
    chunks.push(text);
  }
  return chunks;
}

test('a reply streaming Markdown is at the exact end in every frame', async (t) => {
  const { page, errors } = await followingStream(t);
  const chunks = markdownChunks(30);
  const plan = Object.fromEntries(chunks.map((text, n) => [3 * n, ['say', text]]));
  const frames = await play(page, plan, 3 * chunks.length + 400);
  t.diagnostic(JSON.stringify(frames.map((frame) => [Math.round(frame.at - frames[0].at), frame.end, frame.gap])));
  assert.ok(frames.at(-1).end > frames[0].end + 200, 'the reply grew');
  assertAtEndThroughout(frames, 'streaming');
  assert.deepEqual(errors, []);
});

// The reader's gesture window (transcript-follow-rules.ts GESTURE_WINDOW_MS): while it runs, nothing is written under
// their hand.
const GESTURE_WINDOW_MS = 250;

/** The frames after a wheel up at frame `wheel` that keeps follow, the content growing after it: follow holds, the view
 *  stays where the wheel put it until it lands on the end in one step, within two frames of the gesture being over and
 *  of the first growth after the wheel, and stays there. */
function assertLandedAtOnce(frames, { wheel, label }) {
  const growth = frames.findIndex((frame, at) => at > wheel + 1 && frame.end > frames[at - 1].end);
  assert.ok(
    growth > wheel + 1 && frames.at(-1).end > frames[wheel].end + 20,
    `${label}: the content grew after the wheel`
  );
  assert.ok(frames[wheel + 1].top < frames[wheel].top, `${label}: the wheel moved the view up`);
  assert.ok(
    frames.every((frame) => frame.following),
    `${label}: follow held throughout`
  );
  const held = frames[wheel + 1].top;
  const reached = frames.findIndex((frame, at) => at > wheel && atEnd(frame));
  assert.ok(reached > wheel, `${label}: the end is reached`);
  for (let at = wheel + 1; at < reached; at += 1) {
    assert.ok(
      Math.abs(frames[at].top - held) <= 0.01,
      `${label} frame ${at}: the view moved to ${frames[at].top}, short of the end, from ${held}`
    );
  }
  assertAtEndThroughout(frames, label, reached);
  const over = frames.findIndex((frame) => frame.at - frames[wheel].at >= GESTURE_WINDOW_MS);
  assert.ok(
    reached <= Math.max(over, growth) + 2,
    `${label}: the end is reached ${reached - Math.max(over, growth)} frames after the gesture and the growth`
  );
}

const nextItem = `${replyText}\n\n- Done.\n`;

for (const [label, plan] of [
  // The nudge, then a block grows the reply in the gesture's window.
  ['a block', { 0: ['wheelUp', 1], 2: ['grow', 120] }],
  // The nudge, then a block grows the reply twice in the gesture's window.
  ['a block twice', { 0: ['wheelUp', 1], 2: ['grow', 120], 6: ['grow', 120] }],
  // A list item streams in, the nudge comes in the frame its line opens, and a second item streams in from that frame,
  // while the gesture's window still runs.
  ['streamed Markdown twice', { 0: ['say', nextItem], 1: ['nudgeOnGrowth', ['say', `${nextItem}- Checked.\n`]] }],
]) {
  test(`a one-pixel trackpad nudge up at the end as ${label} grows the reply its last: follow holds and the view lands on the end once the gesture is over`, async (t) => {
    const { page, errors } = await followingStream(t);
    const frames = await play(page, plan, 160);
    t.diagnostic(JSON.stringify(frames.map((frame) => [Math.round(frame.at - frames[0].at), frame.top, frame.end])));
    const nudged = plan[0][0] === 'wheelUp' ? 0 : frames.findIndex((frame) => frame.nudged);
    assert.ok(nudged >= 0, 'the nudge ran');
    assert.equal(frames[nudged + 1].top, frames[nudged].top - 1, 'the nudge moved the view up a pixel');
    assertLandedAtOnce(frames, { wheel: nudged, label });
    assert.deepEqual(errors, []);
  });
}

// A wheel up that leaves the reader within FOLLOW_LEAVE_PX (transcript-follow-rules.ts, 24px) of where follow held the
// view keeps follow: the view stays where the reader put it, and the next pin after the gesture lands it on the end in
// one step. Every whole pixel of that range.
const KEPT_PX = Array.from({ length: 24 }, (_, index) => index + 1);

for (const [label, plan, wheel] of [
  ['the reply growing during the gesture', (px) => ({ 0: ['wheelUp', px], 2: ['grow', 160] }), 0],
  [
    'the reply growing after the gesture',
    (px) => ({ 0: ['wheelUp', px], 1: ['growAfter', [GESTURE_WINDOW_MS + 50, 160]] }),
    0,
  ],
  ['right after the reply grew', (px) => ({ 0: ['grow', 300], 3: ['wheelUp', px], 5: ['grow', 160] }), 3],
]) {
  test(`a wheel up of every 1-24px that keeps follow, ${label}: the view lands on the end in one step`, async (t) => {
    const { page, errors } = await openPage(t);
    for (const px of KEPT_PX) {
      const rest = await page.evaluate((s, id) => window.fixture.mount(s, id), streaming, `kept-${px}`);
      assert.ok(rest.following && Math.abs(rest.gap) <= 0.5, `${px}px: mounted following at the end`);
      const frames = await play(page, plan(px), 60);
      try {
        assertLandedAtOnce(frames, { wheel, label: `${px}px` });
      } catch (error) {
        t.diagnostic(
          `${px}px: ${JSON.stringify(frames.map((frame) => [Math.round(frame.at - frames[0].at), frame.top, frame.end]))}`
        );
        throw error;
      }
    }
    assert.deepEqual(errors, []);
  });
}

test('a streaming reply removed from the rows leaves no observer watching its content', async (t) => {
  const { page, errors } = await followingStream(t);
  assert.ok(await page.evaluate(() => window.fixture.noteStreamingContent()), 'the streaming row is shown');
  assert.ok(
    (await page.evaluate(() => window.fixture.noted())).watchers >= 1,
    'its content is watched while it streams'
  );
  await play(page, { 0: ['step', { items: [...history, prompt], busy: false }] }, 12);
  assert.deepEqual(await page.evaluate(() => window.fixture.noted()), { connected: false, watchers: 0 });
  assert.deepEqual(errors, []);
});
