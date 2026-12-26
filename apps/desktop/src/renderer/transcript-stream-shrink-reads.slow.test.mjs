// The shrink hold of a followed streaming reply, in a real browser: a reveal step's mutation measures no row's content
// before the browser lays the change out (the row stands on a floor its content's own resize raises), and the end is
// still kept.
import assert from 'node:assert/strict';
import test from 'node:test';
import { fileURLToPath } from 'node:url';
import { build } from './test-support/cached-build.mjs';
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
  const steer = { actions: { sendNow() {}, cancel() {}, retry() {} }, draft: { current: null }, canSendNow: true };
  const noop = () => {};
  let state = { items: [], busy: false };
  const store = { subscribe: () => noop, get: () => state };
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
      gap: element.scrollHeight - element.clientHeight - element.scrollTop,
      end: element.scrollHeight - element.clientHeight,
      following: pane.follow.followingRef.current,
      streaming: Boolean(element.querySelector('.message.streaming')),
    };
  };
  /** Frames until the view has stood still for a while, fonts loaded and laid out. */
  const settle = async () => {
    await document.fonts.ready;
    let still = 0;
    let last = null;
    for (let at = 0; at < 600 && still < 12; at += 1) {
      await nextFrame();
      const now = view();
      const next = { top: now.scrollTop, end: now.scrollHeight };
      still = last && next.top === last.top && next.end === last.end ? still + 1 : 0;
      last = next;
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
    settle,
    /** Row contents measured between a reveal-like text change in the streaming reply and the end of the microtasks it
     *  queues: before the browser lays the change out. The rows themselves are the end pin's readiness check. */
    async contentReads() {
      const message = [...view().querySelectorAll('.message.streaming')].at(-1);
      const walker = document.createTreeWalker(message, NodeFilter.SHOW_TEXT);
      let text = null;
      for (let node = walker.nextNode(); node; node = walker.nextNode()) if (node.data.trim()) text = node;
      const reads = [];
      const rect = Element.prototype.getBoundingClientRect;
      Element.prototype.getBoundingClientRect = function () {
        const row = this.closest?.('.transcript-virtual-row');
        if (row && row !== this) reads.push(row.dataset.index);
        return rect.call(this);
      };
      try {
        text.appendData(' and a few more words of the reply that reveal in this step');
        for (let turn = 0; turn < 8; turn += 1) await Promise.resolve();
      } finally {
        Element.prototype.getBoundingClientRect = rect;
      }
      return reads;
    },
  };
`;

async function buildAssets() {
  const resolveDir = fileURLToPath(new URL('.', import.meta.url));
  const loader = { '.woff': 'dataurl', '.woff2': 'dataurl', '.ttf': 'dataurl', '.svg': 'dataurl' };
  const [bundle, styles] = await Promise.all([
    build({
      stdin: { resolveDir, loader: 'tsx', contents: HARNESS },
      outfile: 'transcript-stream-shrink-reads.js',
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
      outfile: 'transcript-stream-shrink-reads.css',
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

let browser;
test.after(() => browser?.close());

const body = (n) =>
  `Reply paragraph ${n} with enough words to wrap across a couple of lines, so the rows above have real, uneven heights.`;
const history = Array.from({ length: 30 }, (_, index) =>
  index % 2
    ? { kind: 'assistant', id: `h${index}`, text: `${body(index)}\n\n${body(index + 100)}`, at: 100 + index }
    : { kind: 'user', id: `h${index}`, text: `Earlier prompt ${index}`, at: 100 + index }
);
const streaming = {
  items: [...history, { kind: 'user', id: 'u1', text: 'Write the reply', at: 1_000 }],
  busy: true,
  liveItem: {
    kind: 'assistant',
    id: 'r1',
    text: 'The reply streams in with a first paragraph of words that wraps across the reading column.',
    at: 1_100,
    streaming: true,
  },
};

test("a reveal step in the followed reply measures no row's content before the browser lays it out, and the end is kept", async (t) => {
  const assets = await buildAssets();
  browser = await launchPuppeteerBrowser(puppeteer, {
    ...(process.env.CHROME_PATH ? { executablePath: process.env.CHROME_PATH } : { channel: 'chrome' }),
    headless: true,
  });
  const page = await browser.newPage();
  await pageHearsReplyStyle(page);
  t.after(() => page.close());
  const errors = [];
  page.on('pageerror', (error) => errors.push(error.message));
  await page.setViewport({ width: 1100, height: 700 });
  await page.setContent('<!doctype html><html><head></head><body><div id="root"></div></body></html>');
  await page.addStyleTag({ content: assets.css });
  await page.addStyleTag({
    content:
      '#root { position: fixed; left: 0; top: 0; width: 1100px; height: 700px; display: flex; container-type: size; }',
  });
  await page.addScriptTag({ content: assets.script });

  const rest = await page.evaluate((s) => window.fixture.mount(s, 's1'), streaming);
  assert.ok(rest.following && rest.streaming && rest.end > 0, 'following a streaming reply that overflows the view');
  assert.ok(Math.abs(rest.gap) <= 0.5, `mounted at the end (${rest.gap}px short)`);
  const reads = await page.evaluate(() => window.fixture.contentReads());
  assert.deepEqual(reads, [], "no row's content was measured in the mutation microtasks");
  const after = await page.evaluate(() => window.fixture.settle());
  assert.ok(Math.abs(after.gap) <= 0.5 && after.following, `the end is kept (${after.gap}px short)`);
  assert.deepEqual(errors, []);
});
