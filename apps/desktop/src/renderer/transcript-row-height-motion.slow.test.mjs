// A card changing height in the transcript, in a real browser with the app's stylesheet and the session pane's own rows,
// follow and list: a call the reader opens in a turn's work eases on the approved clock; the list's model
// agrees with what the rows paint at every frame (the rows it counts as in view are the ones painted there, and a
// session left halfway keeps the size the row lands at); the end stays pinned while followed, and the clicked header,
// or the rows read, stay where they are.
import assert from 'node:assert/strict';
import test from 'node:test';
import { fileURLToPath } from 'node:url';
import { build } from './test-support/cached-build.mjs';
import puppeteer from 'puppeteer-core';
import { launchPuppeteerBrowser } from './test-support/browser-launch.mjs';
import { easedAt, emphasized, MOTION_MS } from './test-support/height-motion.mjs';
import { installVirtualClock, VIRTUAL_CLOCK_ARGS } from './test-support/virtual-clock.mjs';
import { pageHearsReplyStyle } from './test-support/reply-style.mjs';

const VIEWPORT = { width: 1000, height: 700 };

const HARNESS = `
  import { useRef, useSyncExternalStore } from 'react';
  import { createRoot } from 'react-dom/client';
  import { flushSync } from 'react-dom';
  import { TurnChangesContext } from './TurnChangesCard';
  import { TranscriptList } from './TranscriptList';
  import { setToolActivityExpansion } from './tool-activity-expansion';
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
              onFollowYield={follow.pause}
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
  /** The header of the first call in row \`key\`. */
  const header = (key) => rowOf(key)?.querySelector('.tool-activity-item-header');

  window.fixture = {
    async mount(next) {
      setToolActivityExpansion('all');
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
    keyOf: (selector) => [...view().querySelectorAll(selector)].at(-1)?.closest('.transcript-virtual-row')?.dataset.timelineKey,
    /** Where row \`key\` stands under the view's top, a notch's worth when it is not drawn. */
    offsetOf: (key) => {
      const row = rowOf(key);
      return row ? Math.round(row.getBoundingClientRect().top - view().getBoundingClientRect().top) : null;
    },
    following: () => Boolean(pane.follow.following && pane.follow.followingRef.current),
    /** The reader clicks the header of the first call in row \`key\`, and again after \`againAt\` frames, or before the first
     *  (\`twice\`): every frame after, what it shows with its ink, the watched rows, and the header with how far its arrow
     *  has turned, of a quarter; \`held\`: the turn the arrow is left with of its own. */
    async toggle(key, keys, { count = 30, againAt = 0, twice = false } = {}) {
      const before = sample(null, keys);
      const top = () => {
        const at = header(key);
        return at ? at.getBoundingClientRect().top - view().getBoundingClientRect().top : null;
      };
      const headerBefore = top();
      if (twice) flushSync(() => header(key).click());
      header(key).click();
      const frames = [];
      // A motion's clock starts in its first frame, which draws it as it began.
      let startedAt = 0;
      let pressedAt = 0;
      for (let at = 0; at < count; at += 1) {
        await frame();
        if (at === 0) startedAt = performance.now();
        if (againAt > 0 && at === againAt) pressedAt = performance.now();
        const body = rowOf(key)?.querySelector('.tool-activity-item-body');
        const { a, b } = new DOMMatrix(getComputedStyle(header(key).querySelector('.tool-chevron svg')).transform);
        frames.push({
          ...sample(body, keys), header: top(),
          ink: body ? Number(getComputedStyle(body).opacity) : null, turned: Math.atan2(b, a) / (Math.PI / 2),
        });
        if (at + 1 === againAt) header(key).click();
      }
      const held = header(key).querySelector('.tool-chevron svg').style.transform;
      return { before, headerBefore, startedAt, pressedAt, frames, held };
    },
    sample: (keys) => sample(null, keys),
    /** The next state comes in: every frame after, the watched rows and how far the view is from its end. */
    async step(next, keys, count = 30) {
      const startedAt = performance.now();
      state = next;
      for (const listener of listeners) listener();
      const frames = await watch(() => null, keys, count);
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
const PRINTED = Array.from({ length: 12 }, (_, line) => `line ${line + 1} of the file`).join('\n');
const call = (id, at) => ({
  kind: 'tool',
  id,
  callId: id,
  name: 'read',
  args: { path: `src/${id}.ts` },
  at,
  result: PRINTED,
  status: 'done',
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

test('a call the reader opens in view eases open: rows above stay, the header stays, rows below move with it', async (t) => {
  const { page, errors } = await openPage(t);
  await page.evaluate((s) => window.fixture.mount(s), { items: history(8, 6), busy: false });
  const key = 's1:c4-0:tool-activity';
  await scrollRoundIntoView(page, key);
  const above = `${key}:work`;
  const below = 's1:a4';
  const run = await page.evaluate((k, keys) => window.fixture.toggle(k, keys), key, [above, key, below]);
  const rest = run.frames.at(-1).box;
  assert.ok(rest > 100, `what the call shows rests open (${rest}px)`);
  assertEased(run, 0, rest, 'opening');
  assertJudged(run, 'opening');
  const start = run.before.rows;
  for (const [at, frame] of run.frames.entries()) {
    assert.ok(Math.abs(frame.header - run.headerBefore) < 1, `frame ${at}: the header stays (${frame.header})`);
    assert.ok(Math.abs(frame.rows[above].top - start[above].top) < 1, `frame ${at}: the row above stays`);
    const grown = frame.rows[key].height - start[key].height;
    assert.ok(
      Math.abs(frame.rows[below].top - (start[below].top + grown)) < 1,
      `frame ${at}: the row below moves with it (${frame.rows[below].top})`
    );
  }
  for (const [at, { at: now, ink, turned }] of run.frames.entries()) {
    const share = emphasized(Math.min(1, (now - run.startedAt) / MOTION_MS));
    assert.ok(Math.abs(ink - share) < 0.01, `frame ${at}: it is as clear as it is open (${ink}, ${share})`);
    assert.ok(Math.abs(turned - share) < 0.01, `frame ${at}: the arrow turns with it (${turned}, ${share})`);
  }

  const back = await page.evaluate((k) => window.fixture.toggle(k, [], { againAt: 3 }), key);
  const pressed = back.frames[2];
  assert.ok(pressed.ink > 0.05 && pressed.ink < 0.95, `pressed again on its way shut (${pressed.ink})`);
  for (const [at, frame] of back.frames.slice(3).entries()) {
    const share = emphasized(Math.min(1, (frame.at - back.pressedAt) / MOTION_MS));
    const ink = pressed.ink + (1 - pressed.ink) * share;
    assert.ok(Math.abs(frame.ink - ink) < 0.01, `frame ${at} after: from where it stood (${frame.ink}, ${ink})`);
    assert.ok(Math.abs(frame.turned - ink) < 0.01, `frame ${at} after: the arrow with it (${frame.turned}, ${ink})`);
    const box = easedAt(pressed.box, rest, frame.at - back.pressedAt);
    assert.ok(Math.abs(frame.box - box) <= 1, `frame ${at} after: and its height (${frame.box}, ${box})`);
    assert.ok(Math.abs(frame.header - run.headerBefore) < 1, `frame ${at} after: the header stays`);
  }
  assert.equal(back.frames.at(-1).box, rest);

  const pressTwice = () => page.evaluate((k) => window.fixture.toggle(k, [], { twice: true }), key);
  const stood = await pressTwice();
  assert.deepEqual(
    [stood.frames.at(-1).box, stood.held],
    [rest, ''],
    'pressed twice at once, it stands open as it did'
  );
  const shut = await page.evaluate((k) => window.fixture.toggle(k, []), key);
  assert.deepEqual([shut.frames.at(-1).turned, shut.held], [0, '']);
  const still = await pressTwice();
  assert.deepEqual([still.frames.at(-1).turned, still.held], [0, ''], 'and shut as it did');
  assert.deepEqual(errors, []);
});

test("a chat's first row, of any kind, gives up its day and name at once as older rows come over it: what it shows stays", async (t) => {
  const { page, errors } = await openPage(t);
  const words = (paragraphs) => Array.from({ length: paragraphs }, (_, n) => paragraph(n)).join('\n\n');
  const routine = { kind: 'schedule', name: 'Report', status: 'completed', summary: words(1) };
  const kinds = {
    reply: { kind: 'assistant', text: words(1) },
    prompt: { kind: 'user', text: words(1) },
    'message of another bot': { kind: 'user', text: words(1), fromAgent: 'scout' },
    'message of another session': { kind: 'user', text: words(1), sender: 'lead', fromSession: 's2', fromName: 'Site' },
    'routine card': { kind: 'notice', text: '', routine },
  };
  for (const [kind, row] of Object.entries(kinds)) {
    const items = [
      // The page begins with the end of a turn, of which a chat draws nothing: a prompt under it has the gap over it.
      { kind: 'turndone', id: 'd1', status: 'complete', verb: 'Completed', finalAssistantId: 'a1' },
      { ...row, id: 'first', at: 200 },
      { kind: 'user', id: 'u2', text: 'Prompt', at: 300 },
      { kind: 'assistant', id: 'a2', text: words(7), at: 400 },
    ];
    const older = [
      { kind: 'user', id: 'u1', text: 'Prompt', at: 50 },
      { kind: 'assistant', id: 'a1', text: words(1), at: 100 },
    ];
    const keys = ['s1:first', 's1:a1'];
    await page.evaluate((s) => window.fixture.mount(s), { items, busy: false, agentMode: true });
    const { before, run } = await page.evaluate(
      async (next, watched) => {
        const { rows } = window.fixture.sample(watched);
        return { before: rows[watched[0]], run: await window.fixture.step(next, watched) };
      },
      { items: [...older, ...items], busy: false, agentMode: true },
      keys
    );
    const rest = run.frames.at(-1).rows;
    const [first] = keys;
    assert.ok(before.height - rest[first].height > 30, `${kind}: it stood with its head (${before.height}px)`);
    assert.equal(rest[first].top + rest[first].height, before.top + before.height, `${kind}: its foot stays`);
    for (const [at, { rows }] of run.frames.entries())
      assert.deepEqual(rows, rest, `${kind}, frame ${at}: it and the row over it stand where they rest`);
    await page.evaluate(() => window.fixture.leave());
  }
  assert.deepEqual(errors, []);
});
