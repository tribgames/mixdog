// Follow at the end of a running turn, in a real browser: it holds through everything the page does to the transcript
// (text streaming, tool rows growing and folding, rows leaving the top of the window, the pane's width and height
// changing, at fractional display scales too) and lets go only when the reader scrolls; a click on the text does not,
// and a selection holds it, writing no end under the selected text; a selection that collapses above the end leaves
// the view there with follow off. Off the end, a long paste the reader folds or unfolds stays under the pointer.
import assert from 'node:assert/strict';
import test from 'node:test';
import { fileURLToPath } from 'node:url';
import { build } from './test-support/cached-build.mjs';
import { pageAssets } from './test-support/page-assets.mjs';
import { pageHearsReplyStyle } from './test-support/reply-style.mjs';
import { installVirtualClock, VIRTUAL_CLOCK_ARGS, wheelUnderVirtualClock } from './test-support/virtual-clock.mjs';
import puppeteer from 'puppeteer-core';
import { openWarmPage } from './test-support/warm-pages.mjs';
import { launchPuppeteerBrowser } from '../../../../src/runtime/shared/browser-launch.mjs';

const HARNESS = `
  import { useRef, useSyncExternalStore } from 'react';
  import { createRoot } from 'react-dom/client';
  import { flushSync } from 'react-dom';
  import { TurnChangesContext } from './TurnChangesCard';
  import { TranscriptList } from './TranscriptList';
  import { resetTurnChangesCache } from './turn-changes-model';
  import { resetTurnPreviews, runningTurnKeyOf } from './turn-preview-model';
  import { trailingTurnRuns, useConversationLinkSurfaces } from './use-conversation-link-surfaces';
  import { useConversationRowRenderer } from './use-conversation-row-renderer';
  import { useTranscriptRows } from './use-conversation-rows';
  import { useTranscriptFollow } from './use-transcript-follow';
  import { SteerContext } from './steer-actions';
  import { registerSentAttachments } from './attachment-menu';
  import { ConversationFindQueryContext } from './conversation-find-hint';
  import { setScrollJumpLogEnabled } from './transcript-scroll-jump-log';

  const releases = [];
  const diagnostics = [];
  window.mixdogDesktop = {
    invokeCapability: async () => ({ value: null }),
    perfLog(line) { if (line.startsWith('transcript-follow-release')) releases.push(line); },
    rendererDiagnostic(record) { diagnostics.push(record); },
  };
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
    const { items, busy, liveItem = null, activityAt = 0, query = '' } = useSyncExternalStore(store.subscribe, store.get);
    const viewport = useRef(null), content = useRef(null);
    const scrollToEndRef = useRef(noop), setAnchorBottomRef = useRef(noop);
    const follow = useTranscriptFollow({ viewport, content, sessionKey: sessionId, scrollToEndRef, setAnchorBottomRef });
    pane.follow = follow;
    const { transcriptRows, settledTurnKeys, turnPastEnd, pastLastEnd } = useTranscriptRows({
      identity: sessionId, sessionKey: sessionId, settledItems: items, settledRowItems: items, failedTurnKeys: [],
      precomputedTurnKeys: null, pendingItems: [], steerItems: [], liveItem, busy, commandBusy: false,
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
      <ConversationFindQueryContext.Provider value={query}>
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
              onFollowYield={follow.pause} onFollowReturn={follow.resume}
              renderRow={renderTranscriptRow} />
          </div>
        </div>
      </div></section>
    </ConversationFindQueryContext.Provider></TurnChangesContext.Provider></SteerContext.Provider>;
  }

  const frame = () => new Promise((resolve) => requestAnimationFrame(() => requestAnimationFrame(resolve)));
  const sample = () => {
    const view = document.querySelector('.transcript');
    const selection = document.getSelection();
    const viewRect = view.getBoundingClientRect();
    let visibleRow = null;
    for (const row of view.querySelectorAll('.transcript-virtual-row')) {
      const box = row.getBoundingClientRect();
      if (box.bottom > viewRect.top + 4 && box.top < viewRect.bottom - 4) {
        visibleRow = { key: row.dataset.timelineKey, top: Math.round(box.top - viewRect.top) };
        break;
      }
    }
    return {
      following: pane.follow.following && pane.follow.followingRef.current,
      // Follow not let go of by the reader, though a held selection may keep the end unwritten meanwhile.
      armed: pane.follow.followingRef.current,
      jump: pane.follow.showJump,
      gap: Math.round(view.scrollHeight - view.clientHeight - view.scrollTop),
      scrollTop: Math.round(view.scrollTop),
      scrollHeight: Math.round(view.scrollHeight),
      visibleRow,
      releases: releases.slice(),
      // Where the selected text stands in the window, or null with nothing selected.
      selected: selection && !selection.isCollapsed ? selection.getRangeAt(0).getBoundingClientRect().top : null,
    };
  };
  // The last paste's "Show more"/"Show less" control: where it, its row and the row under it stand in the view.
  const pasteState = () => {
    const view = document.querySelector('.transcript');
    const control = [...view.querySelectorAll('.message-pasted-toggle')].at(-1);
    const row = control.closest('.transcript-virtual-row');
    const next = row.nextElementSibling?.matches('.transcript-virtual-row') ? row.nextElementSibling : null;
    const viewTop = view.getBoundingClientRect().top;
    const box = control.getBoundingClientRect();
    return {
      label: control.textContent,
      x: box.left + box.width / 2,
      y: box.top + box.height / 2,
      top: box.top - viewTop,
      bottom: box.bottom - viewTop,
      rowBottom: row.getBoundingClientRect().bottom - viewTop,
      next: next ? next.getBoundingClientRect().top - viewTop : null,
      pasted: control.previousElementSibling.getBoundingClientRect().height,
      viewHeight: view.clientHeight,
      exactTop: view.scrollTop,
      firstRow: view.querySelector('.transcript-virtual-row').getBoundingClientRect().top - viewTop,
      // A wheel or touch scroll in progress holds the list's corrections off the offset.
      holding: pane.follow.holdsScrollCorrections(),
      ...sample(),
    };
  };
  const nextFrame = () => new Promise((resolve) => requestAnimationFrame(resolve));
  let watchedClick;
  // Every frame of a change until it settles: follow, and how far the end is.
  const watch = async (count) => {
    const out = [];
    for (let at = 0; at < count; at += 1) { await frame(); out.push(sample()); }
    return out;
  };
  window.fixture = {
    mount(next) {
      resetTurnChangesCache();
      resetTurnPreviews();
      state = next;
      flushSync(() => root.render(<Shell sessionId="s1" />));
      return watch(30);
    },
    step(next, count = 20) {
      state = next;
      for (const listener of listeners) listener();
      return watch(count);
    },
    // The page around the transcript changes: the pane's width, the reserve beside the reading column, its height.
    layout({ width, reserve, height }, count = 20) {
      const host = document.getElementById('root');
      if (width !== undefined) host.style.width = width + 'px';
      if (height !== undefined) host.style.height = height + 'px';
      if (reserve !== undefined) document.querySelector('.transcript').style.paddingRight = reserve + 'px';
      return watch(count);
    },
    // The reader clicks the last header matching \`selector\`: where it stands in the view, before and every frame after.
    async toggle(selector, count = 40, which = -1) {
      const view = document.querySelector('.transcript');
      const header = [...view.querySelectorAll(selector)].at(which);
      const top = () => Math.round(header.getBoundingClientRect().top - view.getBoundingClientRect().top);
      const before = top();
      header.click();
      const frames = [];
      for (let at = 0; at < count; at += 1) {
        await frame();
        frames.push({ top: header.isConnected ? top() : null, ...sample() });
      }
      return { before, frames };
    },
    resume() {
      pane.follow.resume();
      return watch(20);
    },
    sample,
    // The text the message \`id\` sent for its paste \`token\`.
    paste(id, token, text) {
      registerSentAttachments(id, [{ token, kind: 'text', name: 'Pasted text', mimeType: 'text/plain', data: text, paste: true }]);
    },
    pasteState,
    // Whether \`done\` came to hold within \`count\` frames of the page's time.
    async until(done, count) {
      for (let at = 0; !done(); at += 1) {
        if (at === count) return false;
        await nextFrame();
      }
      return true;
    },
    clicked: () => watchedClick,
    // The scroll-jump log switched on or off (the settings switch), and the jump records it wrote since the last read.
    jumpLog(on) { setScrollJumpLogEnabled(on); return watch(2); },
  };
`;

async function buildAssets() {
  const resolveDir = fileURLToPath(new URL('.', import.meta.url));
  const loader = { '.woff': 'dataurl', '.woff2': 'dataurl', '.ttf': 'dataurl', '.svg': 'dataurl' };
  const [bundle, styles] = await Promise.all([
    build({
      stdin: { resolveDir, loader: 'tsx', contents: HARNESS },
      outfile: 'transcript-follow-hold.js',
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
      outfile: 'transcript-follow-hold.css',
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

let assets;
let launched;
/** Input that must land while a motion or a gesture runs is sent with the page's clock held. */
async function openPage(t, { scale = 1 } = {}) {
  assets ??= buildAssets();
  launched ??= launchPuppeteerBrowser(puppeteer, {
    ...(process.env.CHROME_PATH ? { executablePath: process.env.CHROME_PATH } : { channel: 'chrome' }),
    headless: true,
    args: VIRTUAL_CLOCK_ARGS,
  });
  const [installAssets, browser] = await Promise.all([assets, launched]);
  const { page, close } = await openWarmPage(browser);
  await pageHearsReplyStyle(page);
  t.after(close);
  const errors = [];
  page.on('pageerror', (error) => errors.push(error.message));
  await page.setViewport({ width: 1200, height: 800, deviceScaleFactor: scale });
  await page.setContent('<!doctype html><html><head></head><body><div id="root"></div></body></html>');
  await installVirtualClock(page);
  await installAssets(
    page,
    '#root { position: fixed; left: 0; top: 0; width: 1200px; height: 800px; display: flex; container-type: size; }'
  );
  return { page, errors };
}
test.after(async () => (await launched)?.close());

const body = (n) =>
  `Reply paragraph ${n} with enough words to wrap across a couple of lines, so the rows above have real, uneven heights.`;
const words = (count) => Array.from({ length: count }, (_, at) => `word${at}`).join(' ');
const history = Array.from({ length: 16 }, (_, index) =>
  index % 2
    ? { kind: 'assistant', id: `h${index}`, text: `${body(index)}\n\n${body(index + 100)}`, at: 100 + index }
    : { kind: 'user', id: `h${index}`, text: `Earlier prompt ${index}`, at: 100 + index }
);
const prompt = { kind: 'user', id: 'u1', text: 'Change the files', checkpointId: 'cp', at: 1_000 };
const reply = (id, count, at, streaming = false) => ({
  kind: 'assistant',
  id,
  text: words(count),
  at,
  ...(streaming ? { streaming } : {}),
});
const tool = (id, name, at, done = true) => ({
  kind: 'tool',
  id,
  callId: id,
  name,
  args: name === 'grep' ? { pattern: `p${id}` } : { path: `src/${id}.ts` },
  at,
  ...(done ? { result: 'ok' } : { status: 'running' }),
});
const tools = (prefix, count, at, runningLast = false) =>
  Array.from({ length: count }, (_, index) =>
    tool(`${prefix}${index}`, index % 2 ? 'read' : 'grep', at + index, !(runningLast && index === count - 1))
  );
const running = (head, items, extra = {}) => ({
  items: [...head, prompt, ...items],
  busy: true,
  activityAt: 1_000,
  ...extra,
});

/** The states of a long turn: text paragraphs between tool groups that grow and re-summarise, the window letting go of
 *  the oldest rows as the turn goes on. */
function turn() {
  const states = [];
  const done = [];
  let head = history;
  for (let round = 0; round < 4; round += 1) {
    const at = 2_000 + round * 100;
    for (const count of [10, 40, 90])
      states.push(running(head, done, { liveItem: reply(`r${round}`, count, at, true) }));
    done.push(reply(`r${round}`, 90, at));
    for (let count = 1; count <= 5; count += 1)
      states.push(running(head, [...done, ...tools(`t${round}-`, count, at + 10, true)]));
    done.push(...tools(`t${round}-`, 5, at + 10));
    states.push(running(head, done));
    // The window slides: the oldest exchange leaves its top.
    head = head.slice(2);
    states.push(running(head, done));
  }
  return states;
}

async function mountedAtEnd(t, options) {
  const { page, errors } = await openPage(t, options);
  const mounted = await page.evaluate((s) => window.fixture.mount(s), running(history, [reply('r', 20, 1_100, true)]));
  assert.ok(mounted.at(-1).following, 'mounted at the end, following');
  return { page, errors };
}

/** `released`: the releases traced before these samples. */
function assertHeld(samples, label, released = []) {
  for (const [at, sample] of samples.entries()) {
    assert.deepEqual(sample.releases, released, `${label} frame ${at}: follow was released`);
    assert.ok(sample.following, `${label} frame ${at}: not following`);
  }
  assert.ok(Math.abs(samples.at(-1).gap) <= 1, `${label}: the end is ${samples.at(-1).gap}px below the viewport`);
}

test('follow holds through a long turn: streaming, tool groups growing and folding, the window sliding', async (t) => {
  const { page, errors } = await mountedAtEnd(t);
  for (const [index, state] of turn().entries()) {
    assertHeld(await page.evaluate((s) => window.fixture.step(s), state), `state ${index}`);
  }
  assert.deepEqual(errors, []);
});

test('a selection inside the reply that is still streaming holds follow: the selected words stay put as more stream in, and the jump control says the end is not kept', async (t) => {
  const { page, errors } = await mountedAtEnd(t);
  // The reply streams a second paragraph under a first one it has written.
  const streaming = (count) =>
    running(history, [
      { kind: 'assistant', id: 'r', text: `${body(1)}\n\n${words(count)}`, at: 1_100, streaming: true },
    ]);
  await page.evaluate((s) => window.fixture.step(s), streaming(40));
  // What is sent is written out: all of it revealed. The row grows, and follow moves the text up, until then: a point
  // read earlier would no longer be on the first paragraph.
  await page.waitForFunction(
    (written, last) => {
      const row = [...document.querySelectorAll('.transcript-virtual-row-content[data-tag="AssistantPart"]')].at(-1);
      const first = row?.querySelector('[data-md-unit="p@0"]');
      return first?.textContent === written && row.textContent.endsWith(last);
    },
    { timeout: 10_000, polling: 100 },
    body(1),
    'word39'
  );
  await page.evaluate(() => window.fixture.layout({}, 4));
  // The first words of the streaming reply's first paragraph, in the last row.
  const text = await page.evaluate(() => {
    const row = [...document.querySelectorAll('.transcript-virtual-row-content[data-tag="AssistantPart"]')].at(-1);
    const walker = document.createTreeWalker(row, NodeFilter.SHOW_TEXT, {
      acceptNode: (node) =>
        /Reply paragraph/.test(node.textContent) ? NodeFilter.FILTER_ACCEPT : NodeFilter.FILTER_SKIP,
    });
    const range = document.createRange();
    range.selectNodeContents(walker.nextNode());
    const line = range.getClientRects()[0];
    return { x: line.left + 4, y: line.top + line.height / 2 };
  });
  await page.mouse.move(text.x, text.y);
  await page.mouse.down();
  await page.mouse.move(text.x + 160, text.y, { steps: 6 });
  await page.mouse.up();
  const selectedAt = (await page.evaluate(() => window.fixture.sample())).selected;
  assert.notEqual(selectedAt, null, 'the drag selected text of the streaming reply');
  for (const count of [60, 90, 120, 160, 200]) {
    for (const [at, sample] of (await page.evaluate((s) => window.fixture.step(s), streaming(count))).entries()) {
      assert.deepEqual(sample.releases, [], `${count} words, frame ${at}: a selection released follow`);
      assert.ok(sample.armed, `${count} words, frame ${at}: follow was let go of`);
      assert.ok(!sample.following, `${count} words, frame ${at}: follow claims the end is kept under the selection`);
      assert.equal(sample.selected, selectedAt, `${count} words, frame ${at}: the selected words moved`);
    }
  }
  const held = await page.evaluate(() => window.fixture.sample());
  assert.ok(held.gap > 1, 'the reply grew below the held view');
  assert.equal(held.jump, true, 'the jump control shows while the end is not kept');
  await page.evaluate(() => document.getSelection().removeAllRanges());
  // The collapse moves nothing: the view stays above the end with follow off, and the jump control stays.
  const after = await page.evaluate((s) => window.fixture.step(s), streaming(220));
  for (const [at, sample] of after.entries()) {
    assert.equal(sample.scrollTop, held.scrollTop, `after the collapse, frame ${at}: the view moved`);
    assert.ok(!sample.armed && !sample.following, `after the collapse, frame ${at}: follow is on above the end`);
  }
  assert.equal(after.at(-1).jump, true, 'the jump control stays');
  // The reader comes back to the end: follow is taken up again.
  await page.evaluate(() => {
    const view = document.querySelector('.transcript');
    view.scrollTop = view.scrollHeight;
  });
  assertHeld(
    await page.evaluate((s) => window.fixture.step(s), streaming(240)),
    'back at the end',
    after.at(-1).releases
  );
  assert.deepEqual(errors, []);
});

test('a wheel up by the reader still releases follow while the turn streams', async (t) => {
  const { page, errors } = await mountedAtEnd(t);
  await page.evaluate((s) => window.fixture.step(s), turn()[1]);
  await page.mouse.move(600, 300);
  await wheelUnderVirtualClock(page, -240);
  const after = await page.evaluate((s) => window.fixture.step(s), turn()[2]);
  assert.equal(after.at(-1).following, false, 'the wheel let go of the end');
  assert.ok(after.at(-1).gap > 100, 'and the end stays below the viewport');
  assert.deepEqual(errors, []);
});
