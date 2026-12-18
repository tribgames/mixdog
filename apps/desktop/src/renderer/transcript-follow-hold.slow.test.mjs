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
import puppeteer from 'puppeteer-core';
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

  const releases = [];
  window.mixdogDesktop = {
    invokeCapability: async () => ({ value: null }),
    perfLog(line) { if (line.startsWith('transcript-follow-release')) releases.push(line); },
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
    // The reader clicks the last header matching \`selector\` while \`states\` stream in, one a frame.
    async toggleStreaming(selector, states) {
      [...document.querySelectorAll('.transcript ' + selector)].at(-1).click();
      const frames = [];
      for (const next of states) {
        state = next;
        for (const listener of listeners) listener();
        await frame();
        frames.push(sample());
      }
      return frames.concat(await watch(20));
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
    // Where the paste's "Match in folded content" hint stands in the view, or null with none shown.
    hintState() {
      const hint = document.querySelector('.transcript .conversation-find-fold-hint');
      if (!hint) return null;
      const box = hint.getBoundingClientRect();
      const viewTop = document.querySelector('.transcript').getBoundingClientRect().top;
      return { x: box.left + box.width / 2, y: box.top + box.height / 2, top: box.top - viewTop, bottom: box.bottom - viewTop };
    },
    // The reader scrolls the paste's control \`top\` px under the view's top, its row's bottom \`rowBottom\` px under it,
    // or the view \`gap\` px above the end.
    async placePaste({ top, rowBottom, gap }) {
      const view = document.querySelector('.transcript');
      const state = pasteState();
      if (gap !== undefined) view.scrollTop = view.scrollHeight - view.clientHeight - gap;
      else view.scrollTop += top !== undefined ? state.top - top : state.rowBottom - rowBottom;
      await watch(6);
      return pasteState();
    },
    // Where the paste stands now, then every frame after.
    async watchPaste(count = 30) {
      const frames = [pasteState()];
      for (let at = 0; at < count; at += 1) { await nextFrame(); frames.push(pasteState()); }
      return frames;
    },
    // Where the paste stands as the next click's dispatch ends, before anything paints, then every frame after.
    // Armed in its own call, so the listener stands before the click is sent; clicked() then waits for the frames.
    watchClick(count = 30) {
      watchedClick = new Promise((resolve) => {
        document.addEventListener('click', async () => {
          const frames = [pasteState()];
          for (let at = 0; at < count; at += 1) { await nextFrame(); frames.push(pasteState()); }
          resolve(frames);
        }, { once: true });
      });
    },
    clicked: () => watchedClick,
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

let shared;
async function openPage(t, scale = 1) {
  shared ??= (async () => {
    const installAssets = await buildAssets();
    const browser = await launchPuppeteerBrowser(puppeteer, {
      ...(process.env.CHROME_PATH ? { executablePath: process.env.CHROME_PATH } : { channel: 'chrome' }),
      headless: true,
    });
    return { installAssets, browser };
  })();
  const { installAssets, browser } = await shared;
  const page = await browser.newPage();
  t.after(() => page.close());
  // A page behind another is hidden, and a hidden document holds the paced reveal of a streaming reply at its first step.
  await page.bringToFront();
  const errors = [];
  page.on('pageerror', (error) => errors.push(error.message));
  await page.setViewport({ width: 1200, height: 800, deviceScaleFactor: scale });
  await page.setContent('<!doctype html><html><head></head><body><div id="root"></div></body></html>');
  await installAssets(
    page,
    '#root { position: fixed; left: 0; top: 0; width: 1200px; height: 800px; display: flex; container-type: size; }'
  );
  return { page, errors };
}
test.after(async () => {
  if (shared) await (await shared).browser.close();
});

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

async function mountedAtEnd(t, scale = 1) {
  const { page, errors } = await openPage(t, scale);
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

test('a tool group or tool row the reader toggles at the followed end stays under the pointer; the end decides follow after', async (t) => {
  const { page, errors } = await openPage(t);
  const settled = { items: [...history, prompt, reply('r0', 90, 2_000), ...tools('t0-', 5, 2_010)], busy: false };
  const mounted = await page.evaluate((s) => window.fixture.mount(s), settled);
  assert.ok(mounted.at(-1).following, 'mounted at the end, following');
  const toggle = async (selector, label) => {
    const { before, frames } = await page.evaluate((s) => window.fixture.toggle(s), selector);
    for (const [at, frame] of frames.entries()) {
      // Within the end's own pixel: follow taken back lands the end exactly.
      assert.ok(
        frame.top !== null && Math.abs(frame.top - before) <= 1,
        `${label} frame ${at}: the toggled header moved from ${before} to ${frame.top}`
      );
    }
    return frames.at(-1);
  };
  const group = '.tool-activity-header';
  const opened = await toggle(group, 'group opened');
  assert.ok(opened.gap > 1, 'the opened group reaches below the view');
  assert.equal(opened.following, false, 'the view left at the opened group follows no more');
  const closed = await toggle(group, 'group closed');
  assert.ok(closed.following && Math.abs(closed.gap) <= 1, 'closed again, the view stands at the end and follows');

  await toggle(group, 'group opened again');
  assert.ok((await page.evaluate(() => window.fixture.resume())).at(-1).following, 'back at the end, following');
  const row = '.tool-activity-item-header[data-disclosure="true"]';
  const rowOpened = await toggle(row, 'row opened');
  assert.equal(rowOpened.following, false, 'the opened row reaches below the view');
  const rowClosed = await toggle(row, 'row closed');
  assert.ok(rowClosed.following && Math.abs(rowClosed.gap) <= 1, 'the row closed, the view follows at the end');
  assert.deepEqual(errors, []);
});

test('a tool row the reader opens in a group that runs past the top of the view stays under the pointer', async (t) => {
  const { page, errors } = await openPage(t);
  const settled = { items: [...history, prompt, ...tools('t0-', 5, 2_010), reply('r0', 900, 2_100)], busy: false };
  await page.evaluate((s) => window.fixture.mount(s), settled);
  await page.mouse.move(600, 300);
  await page.mouse.wheel({ deltaY: -1600 });
  await page.evaluate(() => window.fixture.toggle('.tool-activity-header'));
  // The reader scrolls the open group's head just past the top: its rows and the reply under it stay in view.
  const placed = await page.evaluate(async () => {
    const view = document.querySelector('.transcript');
    const row = view.querySelector('.tool-activity-header').closest('.transcript-virtual-row');
    view.scrollTop += row.getBoundingClientRect().top - view.getBoundingClientRect().top + 20;
    await new Promise((resolve) => requestAnimationFrame(() => requestAnimationFrame(resolve)));
    const box = row.getBoundingClientRect();
    const viewBox = view.getBoundingClientRect();
    return {
      top: box.top - viewBox.top,
      bottom: box.bottom - viewBox.top,
      height: viewBox.height,
      ...window.fixture.sample(),
    };
  });
  assert.equal(placed.following, false, 'the reader stands off the end');
  assert.ok(placed.top < 0, `the group starts ${placed.top}px above the view`);
  assert.ok(placed.bottom > 0 && placed.bottom < placed.height, 'the group ends inside the view, rows under it');
  const row = '.tool-activity-item-header[data-disclosure="true"]';
  const { before, frames } = await page.evaluate((s) => window.fixture.toggle(s), row);
  assert.ok(before > 0, 'the toggled row is in view');
  assert.ok(frames.at(-1).scrollHeight > placed.scrollHeight, 'the row opened');
  for (const [at, frame] of frames.entries()) {
    assert.ok(
      frame.top !== null && Math.abs(frame.top - before) <= 1,
      `frame ${at}: the toggled header moved from ${before} to ${frame.top}`
    );
  }
  assert.deepEqual(errors, []);
});

test('a tool group the reader closes at the followed end while a reply streams keeps follow and the end in view', async (t) => {
  const { page, errors } = await openPage(t);
  const done = [...history, prompt, reply('r0', 90, 2_000), ...tools('t0-', 5, 2_010)];
  const streaming = (count) =>
    running(history, done.slice(history.length + 1), { liveItem: reply('r1', count, 3_000, true) });
  assert.ok((await page.evaluate((s) => window.fixture.mount(s), streaming(10))).at(-1).following, 'mounted following');
  // Opened by the reader, then back at the end.
  await page.evaluate(() => window.fixture.toggle('.tool-activity-header'));
  const back = await page.evaluate(() => window.fixture.resume());
  assert.ok(back.at(-1).following, 'back at the end, following');
  const states = Array.from({ length: 12 }, (_, at) => streaming(20 + at * 30));
  const frames = await page.evaluate((s) => window.fixture.toggleStreaming('.tool-activity-header', s), states);
  assertHeld(frames, 'closed while streaming', back.at(-1).releases);
  assert.deepEqual(errors, []);
});

test('a tool group opened over the end and closed again while a reply streams gives follow back', async (t) => {
  const { page, errors } = await openPage(t);
  const done = [...history, prompt, reply('r0', 90, 2_000), ...tools('t0-', 5, 2_010)];
  const streaming = (count) =>
    running(history, done.slice(history.length + 1), { liveItem: reply('r1', count, 3_000, true) });
  assert.ok((await page.evaluate((s) => window.fixture.mount(s), streaming(10))).at(-1).following, 'mounted following');
  const opened = await page.evaluate(() => window.fixture.toggle('.tool-activity-header'));
  assert.equal(opened.frames.at(-1).following, false, 'the opened group took the end out of view');
  // The reply outruns the closing rows: the view never stands at the end on its own.
  const states = Array.from({ length: 12 }, (_, at) => streaming(20 + at * 30));
  const frames = await page.evaluate((s) => window.fixture.toggleStreaming('.tool-activity-header', s), states);
  const settled = await page.evaluate((s) => window.fixture.step(s, 4), streaming(400));
  assert.ok(frames.at(-1).following, 'closed again, the view follows');
  assert.ok(settled.at(-1).following && Math.abs(settled.at(-1).gap) <= 1, 'the reply stays in view as it grows');
  assert.deepEqual(errors, []);
});

test('a row closed while another the reader opened after it stays open does not take the view to the end', async (t) => {
  const { page, errors } = await openPage(t);
  const settled = { items: [...history, prompt, reply('r0', 90, 2_000), ...tools('t0-', 5, 2_010)], busy: false };
  assert.ok((await page.evaluate((s) => window.fixture.mount(s), settled)).at(-1).following, 'mounted following');
  await page.evaluate(() => window.fixture.toggle('.tool-activity-header'));
  assert.ok((await page.evaluate(() => window.fixture.resume())).at(-1).following, 'the group open, back at the end');
  const row = '.tool-activity-item-header[data-disclosure="true"]';
  const last = await page.evaluate((s) => window.fixture.toggle(s), row);
  assert.equal(last.frames.at(-1).following, false, 'the last row opened over the end');
  const other = await page.evaluate((s) => window.fixture.toggle(s, 40, 0), row);
  const closed = await page.evaluate((s) => window.fixture.toggle(s), row);
  assert.equal(closed.frames.at(-1).following, false, 'the other row is still open: the view stays with it');
  assert.ok(other.frames.at(-1).top !== null, 'the other row is on the page');
  assert.deepEqual(errors, []);
});

test('follow holds while the pane changes width and height as text streams', async (t) => {
  const { page, errors } = await mountedAtEnd(t);
  const states = turn();
  const layouts = [
    { width: 800 },
    { width: 1200 },
    { reserve: 344 },
    { reserve: 0 },
    { height: 560 },
    { height: 800 },
    { width: 760, reserve: 200 },
    { width: 1200, reserve: 0, height: 640 },
  ];
  for (const [index, layout] of layouts.entries()) {
    assertHeld(await page.evaluate((s) => window.fixture.step(s, 2), states[index * 3]), `stream ${index}`);
    assertHeld(await page.evaluate((l) => window.fixture.layout(l), layout), `layout ${JSON.stringify(layout)}`);
  }
  assert.deepEqual(errors, []);
});

for (const scale of [1.25, 1.5]) {
  test(`at a display scale of ${scale}: follow holds through the turn and fractional pane sizes`, async (t) => {
    const { page, errors } = await mountedAtEnd(t, scale);
    const states = turn();
    const layouts = [
      { height: 640.4 },
      { reserve: 120.6 },
      { width: 1033.3 },
      { height: 801.2 },
      { reserve: 0, width: 1200 },
    ];
    for (const [index, state] of states.entries()) {
      assertHeld(await page.evaluate((s) => window.fixture.step(s, 6), state), `${scale} state ${index}`);
      if (index % 6 === 5) {
        const layout = layouts[((index / 6) % layouts.length) | 0];
        assertHeld(
          await page.evaluate((l) => window.fixture.layout(l, 6), layout),
          `${scale} ${JSON.stringify(layout)}`
        );
      }
    }
    assert.deepEqual(errors, []);
  });
}

test("a click on a reply's text keeps follow while the turn streams; a selection dragged out of it holds follow and the selected text still, and its collapse leaves the view where it is", async (t) => {
  const { page, errors } = await mountedAtEnd(t);
  const states = turn();
  // A word of a reply in view above the streaming one: the first line of its text, read once the streaming reply
  // shows its last word `last`; a paced reveal still writing moves the followed text up under a point read earlier.
  const replyText = async (last) => {
    await page.waitForFunction(
      (word) => {
        const row = [...document.querySelectorAll('.transcript-virtual-row-content[data-tag="AssistantPart"]')].at(-1);
        return row?.textContent.endsWith(word);
      },
      { timeout: 10_000, polling: 'raf' },
      last
    );
    await page.evaluate(() => window.fixture.layout({}, 4));
    return page.evaluate(() => {
      const rows = [...document.querySelectorAll('.transcript-virtual-row-content[data-tag="AssistantPart"]')];
      const row = rows.filter((node) => node.getBoundingClientRect().top > 40).at(-2);
      const walker = document.createTreeWalker(row, NodeFilter.SHOW_TEXT, {
        acceptNode: (node) => (/word/.test(node.textContent) ? NodeFilter.FILTER_ACCEPT : NodeFilter.FILTER_SKIP),
      });
      const range = document.createRange();
      range.selectNodeContents(walker.nextNode());
      const line = range.getClientRects()[0];
      return { x: line.left + 4, y: line.top + line.height / 2 };
    });
  };
  await page.evaluate((s) => window.fixture.step(s), states[1]);
  const clickAt = await replyText('word39');
  await page.mouse.click(clickAt.x, clickAt.y);
  assertHeld(await page.evaluate((s) => window.fixture.step(s), states[2]), 'after a click on the text');
  const text = await replyText('word89');
  await page.mouse.move(text.x, text.y);
  await page.mouse.down();
  await page.mouse.move(text.x + 160, text.y, { steps: 6 });
  await page.mouse.up();
  const selectedAt = (await page.evaluate(() => window.fixture.sample())).selected;
  assert.notEqual(selectedAt, null, 'the drag selected text');
  for (const state of states.slice(2, 7)) {
    for (const [at, sample] of (await page.evaluate((s) => window.fixture.step(s), state)).entries()) {
      assert.deepEqual(sample.releases, [], `frame ${at}: a selection released follow`);
      assert.ok(sample.armed, `frame ${at}: follow was let go of`);
      // The end is not kept under the selection: follow says so in the same frame the jump control does.
      assert.ok(!sample.following, `frame ${at}: follow claims the end is kept under the selection`);
      assert.ok(!(sample.following && sample.jump), `frame ${at}: follow and the jump control disagree`);
      assert.equal(sample.selected, selectedAt, `frame ${at}: the selected text moved`);
    }
  }
  const held = await page.evaluate(() => window.fixture.sample());
  assert.ok(held.gap > 1, 'the turn grew below the held view');
  await page.evaluate(() => document.getSelection().removeAllRanges());
  // The collapse moves nothing: the view stays above the end with follow off, and the jump control shows.
  const after = await page.evaluate((s) => window.fixture.step(s), states[7]);
  for (const [at, sample] of after.entries()) {
    assert.equal(sample.scrollTop, held.scrollTop, `after the collapse, frame ${at}: the view moved`);
    assert.ok(!sample.armed && !sample.following, `after the collapse, frame ${at}: follow is on above the end`);
  }
  assert.equal(after.at(-1).jump, true, 'the jump control shows');
  // The reader comes back to the end: follow is taken up again.
  await page.evaluate(() => {
    const view = document.querySelector('.transcript');
    view.scrollTop = view.scrollHeight;
  });
  assertHeld(await page.evaluate((s) => window.fixture.step(s), states[8]), 'back at the end', after.at(-1).releases);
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

/** Waits until the trailing streaming reply has revealed through `last` and settled its layout. */
async function waitForReplyWord(page, last) {
  await page.waitForFunction(
    (word) => {
      const row = [...document.querySelectorAll('.transcript-virtual-row-content[data-tag="AssistantPart"]')].at(-1);
      return row?.textContent.endsWith(word);
    },
    { timeout: 10_000, polling: 'raf' },
    last
  );
  await page.evaluate(() => window.fixture.layout({}, 4));
}

/** The first line of the reply paragraphs' text in view, `below` px under the viewport's top or further. */
async function textInView(page, below) {
  return page.evaluate((below) => {
    const view = document.querySelector('.transcript').getBoundingClientRect();
    for (const row of document.querySelectorAll('.transcript-virtual-row-content[data-tag="AssistantPart"]')) {
      const walker = document.createTreeWalker(row, NodeFilter.SHOW_TEXT, {
        acceptNode: (node) =>
          /Reply paragraph/.test(node.textContent) ? NodeFilter.FILTER_ACCEPT : NodeFilter.FILTER_SKIP,
      });
      for (let node = walker.nextNode(); node; node = walker.nextNode()) {
        const range = document.createRange();
        range.selectNodeContents(node);
        const line = range.getClientRects()[0];
        if (line && line.top > view.top + below && line.bottom < view.bottom - 200 && line.width > 480)
          return { x: line.left + 4, y: line.top + line.height / 2 };
      }
    }
    return null;
  }, below);
}

test('a press on a held selection keeps the view where it is until the press resolves: a click leaves it there, a drag stays held throughout', async (t) => {
  const { page, errors } = await mountedAtEnd(t);
  const streaming = (count) =>
    running(history, [
      { kind: 'assistant', id: 'r', text: `${body(1)}\n\n${words(count)}`, at: 1_100, streaming: true },
    ]);
  await page.evaluate((s) => window.fixture.step(s), streaming(20));
  const select = async () => {
    const text = await textInView(page, 80);
    assert.ok(text, 'reply text in view');
    await page.mouse.move(text.x, text.y);
    await page.mouse.down();
    await page.mouse.move(text.x + 160, text.y, { steps: 6 });
    await page.mouse.up();
    assert.notEqual((await page.evaluate(() => window.fixture.sample())).selected, null, 'the drag selected text');
    return text;
  };
  const heldStill = (samples, before, label) => {
    for (const [at, sample] of samples.entries()) {
      assert.deepEqual(sample.releases, before.releases, `${label} frame ${at}: follow was released`);
      assert.ok(sample.armed, `${label} frame ${at}: follow was let go of`);
      assert.ok(!sample.following, `${label} frame ${at}: the end was written under the press`);
      assert.equal(sample.scrollTop, before.scrollTop, `${label} frame ${at}: the view moved under the press`);
      assert.deepEqual(sample.visibleRow, before.visibleRow, `${label} frame ${at}: the rows moved under the press`);
    }
  };

  // A click on the text beside the held selection: Chromium collapses it on the press, while the reply streams on below.
  await waitForReplyWord(page, 'word19');
  const text = await select();
  await page.evaluate((s) => window.fixture.step(s), streaming(60));
  await waitForReplyWord(page, 'word59');
  const before = await page.evaluate(() => window.fixture.sample());
  assert.ok(before.gap > 1, 'the reply grew below the held view');
  await page.mouse.move(text.x + 320, text.y);
  await page.mouse.down();
  assert.equal(
    (await page.evaluate(() => window.fixture.sample())).selected,
    null,
    'the press collapsed the selection'
  );
  heldStill(await page.evaluate((s) => window.fixture.step(s), streaming(90)), before, 'pressed');
  await page.mouse.up();
  const clicked = await page.evaluate((s) => window.fixture.step(s), streaming(100));
  assert.equal(clicked.at(-1).selected, null, 'the click collapsed the selection');
  for (const [at, sample] of clicked.entries()) {
    assert.equal(sample.scrollTop, before.scrollTop, `released as a click, frame ${at}: the view moved`);
    assert.ok(!sample.armed, `released as a click, frame ${at}: follow is on above the end`);
  }
  // The reader comes back to the end, and follow with them.
  await page.evaluate(() => {
    const view = document.querySelector('.transcript');
    view.scrollTop = view.scrollHeight;
  });
  assertHeld(
    await page.evaluate((s) => window.fixture.step(s), streaming(110)),
    'back at the end',
    clicked.at(-1).releases
  );

  // A new drag from a press on the held selection: held from the press through the release.
  await waitForReplyWord(page, 'word109');
  const again = await select();
  await page.evaluate((s) => window.fixture.step(s), streaming(130));
  const dragFrom = await page.evaluate(() => window.fixture.sample());
  await page.mouse.move(again.x + 280, again.y);
  await page.mouse.down();
  heldStill(await page.evaluate((s) => window.fixture.step(s, 6), streaming(150)), dragFrom, 'pressed again');
  await page.mouse.move(again.x + 440, again.y, { steps: 6 });
  heldStill(await page.evaluate((s) => window.fixture.step(s, 6), streaming(170)), dragFrom, 'dragging');
  await page.mouse.up();
  const dragged = await page.evaluate((s) => window.fixture.step(s), streaming(190));
  heldStill(dragged, dragFrom, 'released after the drag');
  assert.notEqual(dragged.at(-1).selected, null, 'the drag left a selection');
  assert.deepEqual(errors, []);
});

test('held at the end, a row that shrinks never drops the scroll extent under the view: nothing on screen moves until the hold ends', async (t) => {
  const { page, errors } = await mountedAtEnd(t);
  // The turn is over: nothing streams in below the view, so the end stands right at the view's bottom.
  const settled = {
    items: [
      ...history,
      prompt,
      { kind: 'assistant', id: 'r', text: `${body(1)}\n\n${words(60)}\n\n${body(2)}`, at: 1_100 },
    ],
    busy: false,
  };
  const rest = await page.evaluate((s) => window.fixture.step(s, 30), settled);
  assert.ok(Math.abs(rest.at(-1).gap) <= 1, 'at the end');
  // A selection above the reply that will shrink holds follow at the end.
  await page.evaluate(() => {
    const rows = [...document.querySelectorAll('.transcript-virtual-row-content[data-tag="AssistantPart"]')];
    const text = rows.at(-2).querySelector('[data-md-unit="p@0"]');
    document.getSelection().selectAllChildren(text);
  });
  const before = (await page.evaluate(() => window.fixture.layout({}, 4))).at(-1);
  assert.notEqual(before.selected, null, 'text selected above the reply');
  assert.ok(before.armed && !before.following, 'the selection holds follow at the end');
  assert.ok(Math.abs(before.gap) <= 1, 'still at the end');
  // The last reply loses its middle paragraph (a fold, a reparse): its row shrinks by more than the room below the view.
  const frames = await page.evaluate(() => {
    const reply = [...document.querySelectorAll('.transcript-virtual-row-content[data-tag="AssistantPart"]')].at(-1);
    reply.querySelectorAll('[data-md-unit^="p@"]')[1].style.display = 'none';
    return window.fixture.layout({}, 20);
  });
  for (const [at, sample] of frames.entries()) {
    assert.equal(sample.scrollTop, before.scrollTop, `frame ${at}: the view was clamped down`);
    assert.equal(sample.selected, before.selected, `frame ${at}: the selected text moved`);
    assert.ok(sample.armed, `frame ${at}: follow was let go of`);
  }
  await page.evaluate(() => document.getSelection().removeAllRanges());
  assertHeld(await page.evaluate(() => window.fixture.layout({}, 20)), 'after the selection collapsed');
  assert.deepEqual(errors, []);
});

test('a press on a word still fading in, held while its fade ends, drags a selection from that word', async (t) => {
  const { page, errors } = await mountedAtEnd(t);
  // The reply's last word arrives once the rest has shown and faded in, and then nothing more: once the reveal has
  // written it, only its fade changes the reply. Revealed on with the rest, it would join a phrase that opened before it
  // and show past the first half of that phrase's fade.
  const last = (count) => running(history, [reply('r', count, 1_100, true)]);
  await page.evaluate((s) => window.fixture.step(s, 2), last(49));
  await page.waitForFunction(
    () => {
      const row = [...document.querySelectorAll('.transcript-virtual-row-content[data-tag="AssistantPart"]')].at(-1);
      return row?.textContent.endsWith('word48') && row.querySelectorAll('mx-fade').length === 0;
    },
    { polling: 'raf', timeout: 10_000 }
  );
  // A word of the streaming reply still in the first half of its fade, and where it is: looked for from the change that
  // writes it (and every frame after), armed before the word is sent, as that half lasts a few frames at most.
  await page.evaluate(() => {
    window.__fading = new Promise((resolve) => {
      const find = () => {
        const row = [...document.querySelectorAll('.transcript-virtual-row-content[data-tag="AssistantPart"]')].at(-1);
        if (!row?.textContent.endsWith('word49')) return null;
        for (const wrapper of row.querySelectorAll('mx-fade')) {
          const [animation] = wrapper.getAnimations();
          const text = wrapper.firstChild;
          const at = text?.nodeType === Node.TEXT_NODE ? text.textContent.search(/word\d+/) : -1;
          if (animation?.playState !== 'running' || at < 0) continue;
          if (animation.effect.getComputedTiming().progress > 0.5) continue;
          const word = text.textContent.slice(at).match(/word\d+/)[0];
          const range = document.createRange();
          range.setStart(text, at);
          range.setEnd(text, at + word.length);
          const box = range.getClientRects()[0];
          if (!box || box.top < 0 || box.bottom > innerHeight) continue;
          window.__pressed = { wrapper, row, animations: wrapper.getAnimations() };
          return { word, x: box.left + box.width / 2, y: box.top + box.height / 2 };
        }
        return null;
      };
      let done = false;
      const settle = () => {
        if (done) return;
        const found = find();
        if (!found) return;
        done = true;
        mutations.disconnect();
        resolve(found);
      };
      const mutations = new MutationObserver(settle);
      mutations.observe(document.querySelector('.transcript'), { childList: true, subtree: true, characterData: true });
      const tick = () => {
        settle();
        if (!done) requestAnimationFrame(tick);
      };
      requestAnimationFrame(tick);
    });
    // What the press lands on, as it lands.
    document.addEventListener(
      'mousedown',
      (event) => {
        const pressed = window.__pressed;
        window.__press = {
          onWord: Boolean(pressed?.wrapper.isConnected && pressed.wrapper.contains(event.target)),
          fading: Boolean(pressed?.animations.some((animation) => animation.playState === 'running')),
        };
      },
      { capture: true, once: true }
    );
  });
  // The word is sent and found in one call, and pressed straight after: no frames are waited out in between.
  const { word, x, y } = await page.evaluate((s) => {
    window.fixture.step(s, 0);
    return window.__fading;
  }, last(50));
  await page.mouse.move(x, y);
  await page.mouse.down();
  assert.deepEqual(
    await page.evaluate(() => window.__press),
    { onWord: true, fading: true },
    'the press landed on the word while it faded in'
  );
  // The fades end under the press: the pressed word's and every later one of its reply finish, and the reply renders on
  // for two more frames.
  const fadedOut = await page.evaluate(async () => {
    const { row, animations: pressed } = window.__pressed;
    const animations = [...row.querySelectorAll('mx-fade')].flatMap((wrapper) => wrapper.getAnimations());
    await Promise.all(pressed.map((animation) => animation.finished.catch(() => undefined)));
    const finished = pressed.every((animation) => animation.playState === 'finished');
    await Promise.all(animations.map((animation) => animation.finished.catch(() => undefined)));
    for (let frame = 0; frame < 2; frame += 1)
      await new Promise((resolve) => requestAnimationFrame(() => requestAnimationFrame(resolve)));
    return finished;
  });
  assert.ok(fadedOut, 'the pressed word faded in fully before the drag');
  await page.mouse.move(x + 160, y, { steps: 6 });
  await page.mouse.up();
  const selected = await page.evaluate(() => document.getSelection().toString());
  assert.ok(
    selected.includes(word.slice(word.length / 2)),
    `the drag selected from the pressed word ${word}: ${JSON.stringify(selected)}`
  );
  assert.deepEqual(errors, []);
});

test('a wheel up by the reader still releases follow while the turn streams', async (t) => {
  const { page, errors } = await mountedAtEnd(t);
  await page.evaluate((s) => window.fixture.step(s), turn()[1]);
  await page.mouse.move(600, 300);
  await page.mouse.wheel({ deltaY: -240 });
  const after = await page.evaluate((s) => window.fixture.step(s), turn()[2]);
  assert.equal(after.at(-1).following, false, 'the wheel let go of the end');
  assert.ok(after.at(-1).gap > 100, 'and the end stays below the viewport');
  assert.deepEqual(errors, []);
});

test('holding the scrollbar thumb at the end while a turn streams keeps visible rows still until release', async (t) => {
  const { page, errors } = await mountedAtEnd(t);
  const states = turn();
  await page.evaluate((s) => window.fixture.step(s), states[0]);
  await waitForReplyWord(page, 'word9');
  const bar = await page.evaluate(() => {
    const view = document.querySelector('.transcript');
    const rect = view.getBoundingClientRect();
    const track = view.offsetWidth - view.clientWidth;
    return { x: Math.round(rect.right - track / 2), y: Math.round(rect.bottom - 12) };
  });
  const before = await page.evaluate(() => window.fixture.sample());
  await page.mouse.move(bar.x, bar.y);
  await page.mouse.down();
  const extraReply = running(history, [reply('r0', 90, 2_000), ...tools('t0-', 5, 2_010), reply('r1', 90, 2_050)]);
  for (const state of [...states.slice(1, 8), extraReply]) {
    for (const [at, sample] of (await page.evaluate((s) => window.fixture.step(s), state)).entries()) {
      assert.deepEqual(sample.releases, [], `frame ${at}: holding scrollbar released follow`);
      assert.ok(sample.armed, `frame ${at}: follow stayed armed while held at end`);
      assert.equal(sample.following, false, `frame ${at}: end-pinning paused under held scrollbar`);
      assert.equal(sample.scrollTop, before.scrollTop, `frame ${at}: scrollTop moved under held scrollbar`);
      assert.deepEqual(sample.visibleRow, before.visibleRow, `frame ${at}: visible row moved under held scrollbar`);
    }
  }
  const held = await page.evaluate(() => window.fixture.sample());
  assert.ok(held.gap > 100, `streamed rows grew below the held viewport (gap=${held.gap})`);
  await page.mouse.up();
  const afterRelease = running(history, [reply('r0', 90, 2_000), ...tools('t0-', 5, 2_010), reply('r1', 90, 2_050)], {
    liveItem: reply('r2', 40, 2_100, true),
  });
  const resumed = await page.evaluate((s) => window.fixture.step(s), afterRelease);
  assertHeld(resumed, 'after releasing scrollbar at end');
  assert.ok(
    resumed.every((sample) => Math.abs(sample.gap) <= 1),
    'the end stays pinned from release'
  );
  assert.deepEqual(errors, []);
});

const PASTE = '[Pasted text #1 +200 lines]';
const pasteText = Array.from({ length: 200 }, (_, at) => `pasted log line ${at}`).join('\n');
const pasteMessage = { kind: 'user', id: 'u-paste', text: `Read this log\n${PASTE}`, at: 1_000 };

/** Mounted with `items` settled and a paste sent, then scrolled off the end by the reader; `query`: the open find bar's. */
async function readingPaste(t, items, layout, query = '') {
  const { page, errors } = await openPage(t);
  await page.evaluate((token, text) => window.fixture.paste('u-paste', token, text), PASTE, pasteText);
  const mounted = await page.evaluate((s) => window.fixture.mount(s), { items, busy: false, query });
  assert.ok(mounted.at(-1).following, 'mounted at the end, following');
  if (layout) await page.evaluate((l) => window.fixture.layout(l), layout);
  await page.mouse.move(600, 150);
  await page.mouse.wheel({ deltaY: -240 });
  // The reader leaves the end, and the wheel's scroll goes quiet before they go on.
  await page.waitForFunction(
    () => {
      const state = window.fixture.pasteState();
      return !state.armed && !state.holding;
    },
    { polling: 'raf', timeout: 5_000 }
  );
  return { page, errors };
}

/** The reader clicks the paste's control while it reads `label`: where the paste stood, and every frame after. */
async function clickPaste(page, label) {
  const before = await page.evaluate(() => window.fixture.pasteState());
  assert.equal(before.label, label);
  assert.ok(before.top >= 0 && before.bottom <= before.viewHeight, `the control is in view at ${before.top}`);
  await page.evaluate(() => window.fixture.watchClick());
  await page.mouse.click(before.x, before.y);
  const frames = await page.evaluate(() => window.fixture.clicked());
  assert.notEqual(frames.at(-1).label, label, 'the click toggled the paste');
  return { before, frames, change: frames.at(-1).pasted - before.pasted };
}

function assertKept({ before, frames }, label) {
  for (const [at, frame] of frames.entries()) {
    assert.ok(
      Math.abs(frame.top - before.top) < 1,
      `${label} frame ${at}: the control moved from ${before.top} to ${frame.top}`
    );
    if (before.next !== null) {
      assert.ok(
        Math.abs(frame.next - before.next) < 1,
        `${label} frame ${at}: the row under the paste moved from ${before.next} to ${frame.next}`
      );
    }
    assert.ok(!frame.armed, `${label} frame ${at}: follow came back`);
  }
}

test('a long paste folded off the end by more than the room left below the view stays under the pointer, and unfolds again in place', async (t) => {
  const { page, errors } = await readingPaste(t, [...history, pasteMessage, reply('r0', 200, 1_100)]);
  await page.evaluate(() => window.fixture.placePaste({ gap: 120 }));
  assertKept(await clickPaste(page, 'Show more'), 'opened');
  const near = await page.evaluate(() => window.fixture.placePaste({ gap: 120 }));
  const folded = await clickPaste(page, 'Show less');
  assert.ok(
    -folded.change > near.gap,
    `the fold (${-folded.change}px) takes more than the ${near.gap}px below the view`
  );
  assertKept(folded, 'folded');
  assertKept(await clickPaste(page, 'Show more'), 'opened again');
  assert.deepEqual(errors, []);
});

test('a paste folded with more taken away than lies above the view ends the view at the top, with no space left to scroll into', async (t) => {
  const { page, errors } = await readingPaste(t, [pasteMessage, reply('r0', 400, 1_100)]);
  await page.evaluate(() => window.fixture.placePaste({ top: 300 }));
  await clickPaste(page, 'Show more');
  // The paste's row runs from above the view to just past its bottom, the control in view.
  const { viewHeight } = await page.evaluate(() => window.fixture.pasteState());
  await page.evaluate((rowBottom) => window.fixture.placePaste({ rowBottom }), viewHeight + 4);
  const { before, frames, change } = await clickPaste(page, 'Show less');
  const fold = -change;
  assert.ok(fold > before.exactTop, `the fold (${fold}px) takes more than the ${before.exactTop}px above the view`);
  assert.ok(fold > before.gap, `and more than the ${before.gap}px below it`);
  for (const [at, frame] of frames.entries()) {
    assert.equal(frame.exactTop, 0, `frame ${at}: the view stands at the top`);
    const kept = before.top + before.exactTop - fold;
    assert.ok(Math.abs(frame.top - kept) < 1, `frame ${at}: the control stands at ${frame.top}, not ${kept}`);
    assert.ok(
      Math.abs(frame.scrollHeight - (before.scrollHeight - fold)) <= 1,
      `frame ${at}: the scroll range is ${frame.scrollHeight}, not the ${before.scrollHeight - fold} the rows take`
    );
    assert.ok(!frame.armed, `frame ${at}: follow came back`);
  }
  assert.deepEqual(errors, []);
});

/** The reader wheels up and clicks "Show less" while that wheel still holds the list's corrections, then wheels on up
 *  to the top: the rows never stand below the list's top. `place` puts the open paste before the wheel starts. */
async function foldUnderWheel(t, place, checkFold, firstWheel = -40) {
  const { page, errors } = await readingPaste(t, [pasteMessage, reply('r0', 400, 1_100)]);
  await page.evaluate(() => window.fixture.placePaste({ top: 300 }));
  const opened = await clickPaste(page, 'Show more');
  await place(page, opened.change);
  await page.mouse.move(600, 150);
  await page.mouse.wheel({ deltaY: firstWheel });
  const before = await page.evaluate(() => window.fixture.pasteState());
  assert.equal(before.label, 'Show less');
  assert.ok(before.top >= 0 && before.bottom <= before.viewHeight, `the control is in view at ${before.top}`);
  await page.evaluate(() => window.fixture.watchClick(1));
  await page.mouse.click(before.x, before.y);
  const clicked = await page.evaluate(() => window.fixture.clicked());
  assert.ok(clicked[0].holding, 'the click came while the wheel held the corrections');
  assert.equal(clicked[0].label, 'Show more', 'the click folded the paste');
  checkFold(before.pasted - clicked[0].pasted, before.exactTop);
  // The wheel goes on up, then ends.
  const wheeling = page.evaluate(() => window.fixture.watchPaste(40));
  for (let at = 0; at < 4; at += 1) await page.mouse.wheel({ deltaY: -200 });
  const wheeled = await wheeling;
  const rest = await page.evaluate(() => window.fixture.watchPaste(30));
  const end = rest.at(-1);
  assert.ok(!end.holding && end.exactTop === 0, `the view ends at the top, not ${end.exactTop}`);
  for (const [at, frame] of [...clicked, ...wheeled, ...rest].entries()) {
    assert.ok(
      frame.firstRow <= end.firstRow + 0.5,
      `frame ${at}: the first row stands ${frame.firstRow - end.firstRow}px below the list's top`
    );
    assert.ok(!frame.armed, `frame ${at}: follow came back`);
  }
  assert.deepEqual(errors, []);
}

test('a paste folded under a wheel still scrolling up, by more than lies above the view, ends the view at the top: the rows never drop below the list top as the wheel goes on', async (t) => {
  await foldUnderWheel(
    t,
    async (page) => {
      const { viewHeight } = await page.evaluate(() => window.fixture.pasteState());
      await page.evaluate((rowBottom) => window.fixture.placePaste({ rowBottom }), viewHeight - 80);
    },
    (fold, above) => assert.ok(fold > above, `the fold (${fold}px) takes more than the ${above}px above the view`)
  );
});

test('a paste folded under a wheel still scrolling up, to a few pixels short of the top: the rows never drop below the list top as the wheel goes on', async (t) => {
  await foldUnderWheel(
    t,
    async (page, fold) => {
      await page.evaluate(async (top) => {
        document.querySelector('.transcript').scrollTop = top;
        await window.fixture.watchPaste(6);
      }, fold + 30);
    },
    (fold, above) =>
      assert.ok(
        above > fold && above - fold < 40,
        `the fold (${fold}px) leaves the view ${above - fold}px short of the top`
      ),
    // One pixel of travel: the wheel holds corrections, and the view is short of the top however far it has gone.
    -1
  );
});

test('a paste unfolded from a row that fills the view stays under the pointer', async (t) => {
  const { page, errors } = await readingPaste(t, [...history, pasteMessage, reply('r0', 40, 1_100)], { height: 400 });
  const { viewHeight } = await page.evaluate(() => window.fixture.pasteState());
  // The row runs from above the view to just past its bottom: no row starts inside the view.
  await page.evaluate((rowBottom) => window.fixture.placePaste({ rowBottom }), viewHeight + 4);
  const opened = await clickPaste(page, 'Show more');
  assert.ok(opened.before.top > 0 && opened.change > viewHeight, 'the control is in view and the paste opens past it');
  assertKept(opened, 'opened');
  assert.deepEqual(errors, []);
});

test('a paste opened from its find hint, which goes as it opens, keeps the reader’s place as Show more does', async (t) => {
  const { page, errors } = await readingPaste(
    t,
    [...history, pasteMessage, reply('r0', 200, 1_100)],
    undefined,
    'pasted log line 150'
  );
  await page.evaluate(() => window.fixture.placePaste({ gap: 120 }));
  const before = await page.evaluate(() => window.fixture.pasteState());
  const hint = await page.evaluate(() => window.fixture.hintState());
  assert.equal(before.label, 'Show more');
  assert.ok(hint && hint.top >= 0 && hint.bottom <= before.viewHeight, `the hint is in view at ${hint?.top}`);
  await page.evaluate(() => window.fixture.watchClick());
  await page.mouse.click(hint.x, hint.y);
  const frames = await page.evaluate(() => window.fixture.clicked());
  assert.equal(frames.at(-1).label, 'Show less', 'the hint opened the paste');
  assert.equal(await page.evaluate(() => window.fixture.hintState()), null, 'the hint went as the paste opened');
  assertKept({ before, frames }, 'opened from the hint');
  assert.deepEqual(errors, []);
});

test('reading above a shrinking tail keeps the reader’s visible rows in place instead of clamping upward', async (t) => {
  const { page, errors } = await openPage(t);
  const tallTail = {
    kind: 'assistant',
    id: 'tail-shrink',
    text: Array.from({ length: 60 }, (_, i) => `Tail paragraph ${i} with enough words to take height.`).join('\n\n'),
    at: 2_000,
  };
  await page.evaluate((s) => window.fixture.mount(s), {
    items: [...history, tallTail],
    busy: true,
    liveItem: null,
  });
  await page.mouse.move(600, 150);
  // Wheel up so the last history row sits at the top of the viewport while the tall tail extends well below.
  await page.mouse.wheel({ deltaY: -2_200 });
  await page.waitForFunction(() => !window.fixture.sample().armed);
  await new Promise((resolve) => setTimeout(resolve, 350));
  const before = await page.evaluate(() => {
    const root = document.querySelector('.transcript');
    const viewRect = root.getBoundingClientRect();
    const rows = [...root.querySelectorAll('.transcript-virtual-row')];
    const target = rows.find((el) => {
      const box = el.getBoundingClientRect();
      return (
        !String(el.dataset.timelineKey ?? '').endsWith('tail-shrink') &&
        box.top >= viewRect.top + 10 &&
        box.bottom <= viewRect.bottom
      );
    });
    const tailEl = root.querySelector('.transcript-virtual-row[data-timeline-key$="tail-shrink"]');
    return {
      scrollTop: root.scrollTop,
      gap: root.scrollHeight - root.clientHeight - root.scrollTop,
      tailHeight: tailEl ? tailEl.getBoundingClientRect().height : 0,
      key: target?.dataset.timelineKey ?? '',
      top: target ? target.getBoundingClientRect().top : 0,
    };
  });
  assert.ok(before.scrollTop > 200, 'scrolled partway above the end');
  assert.ok(before.key, 'found a visible history row above the shrinking tail');
  assert.ok(before.tailHeight > 1_000, `expected tall tail (>1000px), got ${before.tailHeight}px`);
  // Shrink the tail below the viewport drastically while the reader is reading above.
  const shortTail = { ...tallTail, text: 'Done.' };
  await page.evaluate((s) => window.fixture.step(s, 15), {
    items: [...history, shortTail],
    busy: false,
    liveItem: null,
  });
  const after = await page.evaluate((key) => {
    const root = document.querySelector('.transcript');
    const target = root.querySelector(`.transcript-virtual-row[data-timeline-key="${key}"]`);
    const tailEl = root.querySelector('.transcript-virtual-row[data-timeline-key$="tail-shrink"]');
    return {
      scrollTop: root.scrollTop,
      scrollHeight: root.scrollHeight,
      clientHeight: root.clientHeight,
      tailHeight: tailEl ? tailEl.getBoundingClientRect().height : 0,
      top: target ? target.getBoundingClientRect().top : null,
      following: window.fixture.sample().armed,
    };
  }, before.key);
  assert.ok(
    before.tailHeight - after.tailHeight > before.gap + 100,
    `tail shrink (${before.tailHeight - after.tailHeight}px) must exceed initial gap (${before.gap}px) to exercise clamp prevention`
  );
  assert.equal(after.following, false, 'follow stays off');
  assert.ok(
    Math.abs(after.scrollTop - before.scrollTop) < 1,
    `scrollTop clamped upward from ${before.scrollTop} to ${after.scrollTop}`
  );
  assert.ok(
    after.top !== null && Math.abs(after.top - before.top) < 1,
    `visible row shifted from ${before.top} to ${after.top}`
  );
  // Reducing viewport height while the reading floor is active trims the floor so no artificial whitespace remains below.
  await page.evaluate(() => window.fixture.layout({ height: 320 }, 15));
  const resized = await page.evaluate(() => {
    const root = document.querySelector('.transcript');
    const space = root.querySelector('.transcript-virtual-space');
    const minHeight = space?.style.minHeight ? Number.parseFloat(space.style.minHeight) : 0;
    return {
      scrollTop: root.scrollTop,
      clientHeight: root.clientHeight,
      minHeight,
    };
  });
  assert.ok(
    resized.minHeight <= resized.scrollTop + resized.clientHeight + 2,
    `shrinking viewport height must trim reading floor minHeight (${resized.minHeight}) to <= scrollTop+clientHeight (${resized.scrollTop + resized.clientHeight})`
  );
  assert.deepEqual(errors, []);
});

test('reading mid-way through a tall row keeps the visible paragraph steady when an earlier block in the same row changes height', async (t) => {
  const { page, errors } = await openPage(t);
  const paragraphs = Array.from(
    { length: 40 },
    (_, i) => `Paragraph ${i}: steady content line for inner block anchoring in a tall assistant reply.`
  ).join('\n\n');
  const tallReply = { kind: 'assistant', id: 'tall-inner', text: paragraphs, at: 2_000 };
  await page.evaluate((s) => window.fixture.mount(s), {
    items: [...history.slice(0, 2), tallReply],
    busy: false,
    liveItem: null,
  });
  await page.mouse.move(600, 150);
  await page.mouse.wheel({ deltaY: -360 });
  await page.waitForFunction(() => !window.fixture.sample().armed);
  await new Promise((resolve) => setTimeout(resolve, 350));
  const before = await page.evaluate(() => {
    const root = document.querySelector('.transcript');
    const viewRect = root.getBoundingClientRect();
    const row = root.querySelector('.transcript-virtual-row[data-timeline-key$="tall-inner"]');
    if (!row) return null;
    const ps = [...row.querySelectorAll('p')];
    const above = ps.find((el) => el.getBoundingClientRect().bottom < viewRect.top - 40);
    const visible = ps.find(
      (el) => el.getBoundingClientRect().top >= viewRect.top + 8 && el.getBoundingClientRect().top < viewRect.top + 180
    );
    if (!above || !visible) return null;
    above.dataset.testAbove = '1';
    visible.dataset.testVisible = '1';
    return {
      text: visible.textContent,
      visibleTop: visible.getBoundingClientRect().top,
      separation: visible.getBoundingClientRect().top - above.getBoundingClientRect().top,
      scrollTop: root.scrollTop,
    };
  });
  assert.ok(before, 'found both an off-screen paragraph above and a visible paragraph inside the same tall-inner row');
  // Grow the off-screen paragraph above the viewport inside the SAME tall row by 240px.
  await page.evaluate(async () => {
    const above = document.querySelector('[data-test-above="1"]');
    above.style.marginBottom = '240px';
    for (let i = 0; i < 10; i += 1) await new Promise((resolve) => requestAnimationFrame(resolve));
  });
  const after = await page.evaluate(() => {
    const above = document.querySelector('[data-test-above="1"]');
    const visible = document.querySelector('[data-test-visible="1"]');
    const root = document.querySelector('.transcript');
    return {
      visibleTop: visible ? visible.getBoundingClientRect().top : null,
      separation: above && visible ? visible.getBoundingClientRect().top - above.getBoundingClientRect().top : 0,
      scrollTop: root.scrollTop,
    };
  });
  assert.ok(
    after.separation - before.separation >= 200,
    `paragraph separation inside tall-inner must grow by ~226px (got ${after.separation - before.separation}px)`
  );
  assert.ok(
    after.visibleTop !== null && Math.abs(after.visibleTop - before.visibleTop) <= 1.5,
    `visible paragraph drifted from ${before.visibleTop} to ${after.visibleTop} (scrollTop ${before.scrollTop} -> ${after.scrollTop})`
  );
  assert.deepEqual(errors, []);
});

test('collapsing a tall final row completely past the reader’s offset drops the reading floor so the viewport never stays blank', async (t) => {
  const { page, errors } = await openPage(t);
  const giantFinal = {
    kind: 'assistant',
    id: 'giant-final',
    text: Array.from({ length: 80 }, (_, i) => `Giant line ${i}: long final assistant content.`).join('\n\n'),
    at: 2_000,
  };
  await page.evaluate((s) => window.fixture.mount(s), {
    items: [...history.slice(0, 2), giantFinal],
    busy: true,
    liveItem: null,
  });
  await page.mouse.move(600, 150);
  await page.mouse.wheel({ deltaY: -220 });
  await page.waitForFunction(() => !window.fixture.sample().armed);
  await new Promise((resolve) => setTimeout(resolve, 350));
  // Replace the giant final row with a 1-line reply so natural content ends far above the previous scrollTop.
  await page.evaluate((s) => window.fixture.step(s, 15), {
    items: [...history.slice(0, 2), { ...giantFinal, text: 'Collapsed.' }],
    busy: false,
    liveItem: null,
  });
  const after = await page.evaluate(() => {
    const root = document.querySelector('.transcript');
    const viewRect = root.getBoundingClientRect();
    const visibleRows = [...root.querySelectorAll('.transcript-virtual-row')].filter((el) => {
      const box = el.getBoundingClientRect();
      return box.bottom > viewRect.top + 4 && box.top < viewRect.bottom - 4;
    });
    return { visibleCount: visibleRows.length, scrollTop: root.scrollTop };
  });
  assert.ok(after.visibleCount > 0, 'viewport must still show real rows rather than blank floor whitespace');
  assert.deepEqual(errors, []);
});
