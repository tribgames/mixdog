// What the user sees while a turn runs and things happen in the middle of it: every case is a run of states the pane
// renders in a real browser, sampled every frame from the event until it settles. In every frame the rows already on
// screen keep their place: pinned to the bottom, the bottom stays pinned and the rows above move as one; scrolled up, the
// row the user reads stays where it is. No row is drawn twice, changes place, or leaves and comes back.
import assert from 'node:assert/strict';
import test from 'node:test';
import { fileURLToPath } from 'node:url';
import { build } from './test-support/cached-build.mjs';
import { pageAssets } from './test-support/page-assets.mjs';
import { installVirtualClock, VIRTUAL_CLOCK_ARGS, wheelUnderVirtualClock } from './test-support/virtual-clock.mjs';
import { pageHearsReplyStyle } from './test-support/reply-style.mjs';
import { openWarmPage } from './test-support/warm-pages.mjs';
import puppeteer from 'puppeteer-core';
import { launchPuppeteerBrowser } from './test-support/browser-launch.mjs';

const HARNESS = `
  import { useCallback, useLayoutEffect, useMemo, useRef, useSyncExternalStore } from 'react';
  import { createRoot } from 'react-dom/client';
  import { flushSync } from 'react-dom';
  import { TurnCardsWithheldContext, TurnChangesContext, TurnRowsContext } from './TurnChangesCard';
  import { TranscriptList } from './TranscriptList';
  import { resetTurnChangesCache } from './turn-changes-model';
  import { resetTurnPreviews, runningTurnKeyOf } from './turn-preview-model';
  import { trailingTurnRuns, useConversationLinkSurfaces } from './use-conversation-link-surfaces';
  import { useConversationRowRenderer } from './use-conversation-row-renderer';
  import { useTranscriptRows } from './use-conversation-rows';
  import { useTranscriptFollow } from './use-transcript-follow';
  import { useTranscriptReveal } from './use-transcript-reveal';
  import { QuestionCard } from './QuestionCard';
  import { approvalQuestions } from './question-card-logic';
  import { SteerContext } from './steer-actions';
  import { pacedRevealCeiling } from './stream-reveal-hold';
  import { TranscriptEnteringContext } from './use-transcript-text-reveal';
  import { defaultSessionLaneStore } from './session-lane-store';
  import { transcriptUnsettled } from './test-support/transcript-settle.mjs';
  import { setToolActivityExpansion, toggleToolActivityExpandAll } from './tool-activity-expansion';
  import { createFindPainter } from './conversation-find-highlight';
  import { ConversationFindQueryContext } from './conversation-find-hint';

  const control = { sealed: true };
  // The pane's steer actions (steer-actions.ts): the line under a queued message draws its controls.
  const steer = { actions: { sendNow() {}, cancel() {}, retry() {} }, draft: { current: null }, canSendNow: true };
  window.mixdogDesktop = {
    invokeCapability: async (request) => {
      if (request.capability !== 'getTurnChanges') return { value: null };
      const checkpointId = request.args[0].checkpointId;
      const file = { path: 'src/a.ts', status: 'M', additions: 2, deletions: 1, state: 'applied', revertable: true };
      return { value: { status: control.sealed ? 'ready' : 'pending', checkpointId, revision: 1, root: 'C:/Project/app',
        files: control.sealed ? [file] : [], canUndo: true, canReapply: false } };
    },
  };
  const noop = () => {};
  let state = { items: [], busy: false };
  // What the open find bar looks for.
  let finding = '';
  let painter = null;
  const listeners = new Set();
  const store = {
    subscribe(listener) { listeners.add(listener); return () => listeners.delete(listener); },
    get: () => state,
  };
  const root = createRoot(document.getElementById('root'));
  // The pane's reveal signal: the visit a mount began is shown once the pane's own reveal says so.
  let visit = { shown: false, signal() {} };
  // The mounted pane's follow state (use-transcript-follow.ts) and its list's content.
  const pane = { follow: null, content: null };
  const beginVisit = () => {
    visit = { shown: false, signal() { this.shown = true; } };
    return visit;
  };

  // The session's own lane (session-lane-store.ts): what the working line and a thought under way are heard from.
  const publish = ({ items, busy, spinner = null, liveThought = null, turnId = busy ? 'turn' : '' }) =>
    defaultSessionLaneStore.apply({
      sessionId: 's1',
      snapshot: { sessionId: 's1', items, busy, spinner, streamingThought: liveThought, turnId },
    });

  function Shell({ sessionId }) {
    const props = useSyncExternalStore(store.subscribe, store.get);
    const query = useSyncExternalStore(store.subscribe, () => finding);
    const { items, busy, liveItem = null, steerItems = [], activityAt = 0, failedTurnKeys = [], approval = null } = props;
    const { liveThought = null } = props;
    // What the core publishes of the running work: the turn's (spinner), a command's (commandStatus) and the turn's
    // public reasoning summary (thinking).
    const { spinner = null, commandStatus = null, commandBusy = false, thinking = null } = props;
    // A waiting question is the live card the pane builds from the pending approval (use-conversation-approvals.tsx).
    const questions = approval?.kind === 'question' ? approvalQuestions(approval.args) : null;
    const draftsRef = useRef([]);
    const questionCard = questions
      ? <QuestionCard key={approval.id} questions={questions} resolve={async () => true} draftsRef={draftsRef} agentMode={false} />
      : null;
    const viewport = useRef(null), content = useRef(null);
    const scrollToEndRef = useRef(noop), setAnchorBottomRef = useRef(noop);
    const follow = useTranscriptFollow({ viewport, content, sessionKey: sessionId, scrollToEndRef, setAnchorBottomRef });
    pane.follow = follow;
    pane.content = content;
    const { transcriptRows, settledTurnKeys, turnPastEnd, pastLastEnd, trailingCheckpointShown } = useTranscriptRows({
      identity: sessionId, sessionKey: sessionId, settledItems: items, settledRowItems: items, failedTurnKeys,
      precomputedTurnKeys: null, pendingItems: [], steerItems, liveItem, liveThought, busy, commandBusy,
      commandActivityVisible: activityAt > 0, commandActivityStartedAt: activityAt, optimisticActivityStartedAt: 0,
    });
    const links = useConversationLinkSurfaces({}, {
      turnChangesSessionId: sessionId, turnChangesBusy: busy,
      turnChangesRunning: trailingTurnRuns(busy, 0, pastLastEnd),
      trailingCheckpointShown,
      runningTurnKey: trailingTurnRuns(busy, 0, turnPastEnd)
        ? runningTurnKeyOf(items, settledTurnKeys, settledTurnKeys.at(-1) ?? '') : '',
    });
    const { renderTranscriptRow } = useConversationRowRenderer({
      snapshot: { sessionId, busy, commandBusy, toolApproval: approval, spinner, commandStatus, thinking }, disclosureScope: sessionId, readOnly: false,
      transitioning: false, onOpenSettings: noop, settledItems: items, settledTurnKeys, optimisticActivityStartedAt: 0,
      submit: async () => true, questionCard, agentMode: false,
    });
    const renderRow = (row, index, rows) => renderTranscriptRow(row, index, rows);
    // As the pane does (use-conversation-timeline.ts): a visit stays hidden until its rows read back steady.
    const revealed = useTranscriptReveal({
      identity: sessionId, enabled: transcriptRows.length > 0, draft: false, viewport, content,
      hasScrollGesture: follow.hasScrollGesture, pinned: follow.following,
    });
    useLayoutEffect(() => { if (revealed) visit.signal(); }, [revealed]);
    // The pane's row contexts (conversation-pane-transcript.tsx): a card reads its turn's records and the view's
    // withheld cards, one set per session shown.
    const shownRows = useRef(transcriptRows);
    shownRows.current = transcriptRows;
    const rowsOf = useCallback(() => shownRows.current, []);
    const withheldCards = useMemo(() => new Set(), [sessionId]);
    // The pane marks an entry still covered (Conversation.tsx) and the follow state (conversation-pane-transcript.tsx):
    // a card's read decides from them whether it would move rows a reader sees.
    return <ConversationFindQueryContext.Provider value={query}><SteerContext.Provider value={steer}><TurnChangesContext.Provider value={links.turnChangesSurface}>
      <TurnRowsContext.Provider value={rowsOf}><TurnCardsWithheldContext.Provider value={withheldCards}>
      <TranscriptEnteringContext.Provider value={!revealed}>
      <section className="conversation" data-transcript-entering={revealed ? undefined : 'true'}><div className="transcript-shell">
        <div className="transcript" ref={viewport} role="log" onScroll={follow.handleScroll}
          style={revealed ? undefined : { visibility: 'hidden' }} data-following={follow.following ? 'true' : 'false'}
          onWheel={follow.handleWheel} onPointerDown={follow.handlePointerDown}
          onPointerMove={follow.handlePointerMove} onPointerUp={follow.handlePointerUp}
          onPointerCancel={follow.handlePointerUp}>
          <div className="thread">
            <TranscriptList sessionKey={sessionId} rows={transcriptRows} viewport={viewport} content={content}
              shouldAnchorBottom={follow.following}
              scrollToEndRef={scrollToEndRef} setAnchorBottomRef={setAnchorBottomRef}
              markProgrammaticScroll={follow.markProgrammaticScroll} hasScrollGesture={follow.hasScrollGesture}
              hasTouchScroll={follow.hasTouchScroll}
              onSelectionAutoScroll={follow.handleSelectionAutoScroll} renderRow={renderRow} />
          </div>
        </div>
      </div></section>
      </TranscriptEnteringContext.Provider>
      </TurnCardsWithheldContext.Provider></TurnRowsContext.Provider>
    </TurnChangesContext.Provider></SteerContext.Provider></ConversationFindQueryContext.Provider>;
  }

  const squash = (text) => (text || '').replace(/\\s+/g, ' ').trim();
  // The replies still marked streaming (revealing, or draining once ended), by row: how much text each shows, and whether
  // that is all its reveal goes to (a live reply's text up to its hold, an ended one's whole text), and whether its reply
  // has ended (the row drains).
  const streams = () => {
    const replies = new Map([...state.items, state.liveItem].flatMap((item) =>
      item?.kind === 'assistant'
        ? [['s1:' + item.id, { text: squash(item.streaming ? item.text.slice(0, pacedRevealCeiling(item.text)) : item.text),
          ended: !item.streaming }]]
        : []));
    return [...document.querySelectorAll('.transcript .message.streaming')].map((message) => {
      const key = message.closest('[data-timeline-key]')?.getAttribute('data-timeline-key') ?? '';
      const text = squash(message.textContent);
      const reply = replies.get(key);
      return {
        key,
        shown: text.length,
        whole: Boolean(reply) && text.includes(reply.text),
        ended: reply?.ended ?? true,
        known: Boolean(reply),
      };
    });
  };
  const shownNow = () => new Map(streams().map((stream) => [stream.key, stream.shown]));

  const sample = () => {
    const view = document.querySelector('.transcript');
    const box = view.getBoundingClientRect();
    // A prompt sent is laid out where it rests and shown rising there, and the rows of a followed end are shown gliding
    // to where they are laid out: they are read where they are laid out.
    const space = view.querySelector('.transcript-virtual-space');
    const shift = (node) => new DOMMatrix(getComputedStyle(node).transform).m42;
    const risen = space.getAnimations().length > 0 ? shift(space) : 0;
    const placeOf = (node) => { const r = node.getBoundingClientRect(); const by = risen + shift(node); return { top: r.top - by, bottom: r.bottom - by, height: r.height }; };
    return {
      t: performance.now(),
      // A hidden frame paints nothing the user sees.
      hidden: view.style.visibility === 'hidden',
      unsettled: view.querySelector('[data-disclosure-animating="true"]') ? 'a row is moving' : transcriptUnsettled(view, pane.content.current),
      streams: streams(),
      gap: view.scrollHeight - view.clientHeight - view.scrollTop,
      viewTop: box.top,
      viewBottom: box.bottom,
      // The room between the last row and the bottom of the pane.
      under: box.bottom - Math.max(...[...document.querySelectorAll('[data-timeline-key]')].map((node) => placeOf(node).bottom)),
      // The rows on screen: the list parks the far ones, which no user sees leave.
      rows: [...document.querySelectorAll('[data-timeline-key]')].flatMap((node) => {
        const r = placeOf(node);
        if (r.bottom <= box.top || r.top >= box.bottom) return [];
        const rising = risen + shift(node);
        const header = node.querySelector('.tool-activity-header');
        return [{ key: node.getAttribute('data-timeline-key'), top: r.top, height: r.height,
          natural: node.firstElementChild.getBoundingClientRect().height,
          easing: node.dataset.disclosureAnimating === 'true',
          tag: node.firstElementChild?.getAttribute('data-tag') || 'TurnGap',
          // The turn's working line stands in the header of this group, the band under it empty.
          line: Boolean(node.querySelector('.tool-activity[data-line="now"]')),
          // The header of a tool group, as it is painted, and what stands open over it.
          header: header ? header.getBoundingClientRect().top - rising : null,
          work: node.querySelector('.tool-activity-work')?.getBoundingClientRect().height ?? 0,
          thought: node.querySelector('.tool-activity-work .thought-item:last-child .thought-words')?.getBoundingClientRect().height ?? 0,
          words: node.querySelector('.live-activity-words')?.textContent ?? null,
          // A turn's end drawn as the footer of a reply.
          footer: Boolean(node.querySelector('.response-footer .turn-status, .response-footer-trailing .turn-status')),
          // The turn's changes card is drawn on the row, and the room it takes there (its box and margins).
          card: Boolean(node.querySelector('.turn-changes-card')),
          cardHeight: (() => {
            const card = node.querySelector('.turn-changes-card');
            if (!card) return 0;
            const style = getComputedStyle(card);
            return card.getBoundingClientRect().height + parseFloat(style.marginTop) + parseFloat(style.marginBottom);
          })(),
          // A streaming reply's text, from its first line's top to its last line's bottom: the room its text takes, no box
          // around it (null when no reply streams on the row).
          textHeight: (() => {
            const body = node.querySelector('.message.streaming .markdown');
            if (!body) return null;
            const lines = document.createRange();
            const walker = document.createTreeWalker(body, NodeFilter.SHOW_TEXT);
            let top = Infinity;
            let bottom = -Infinity;
            for (let text = walker.nextNode(); text; text = walker.nextNode()) {
              if (!text.data.trim()) continue;
              lines.selectNodeContents(text);
              for (const rect of lines.getClientRects()) {
                if (rect.height <= 0) continue;
                top = Math.min(top, rect.top);
                bottom = Math.max(bottom, rect.bottom);
              }
            }
            return bottom > top ? bottom - top : 0;
          })(),
          text: (node.textContent || '').replace(/\\s+/g, ' ').trim().slice(0, 80) }];
      }),
    };
  };
  // What a frame paints: read after the frame's layout and the list's own resize handling (an observer made in the frame
  // runs after the list's), not at its start, before a row that changed was measured.
  const probe = document.createElement('div');
  document.body.appendChild(probe);
  const painted = () => new Promise((resolve, reject) => {
    requestAnimationFrame(() => {
      const observer = new ResizeObserver(() => {
        observer.disconnect();
        try {
          resolve(sample());
        } catch (error) {
          reject(error);
        }
      });
      observer.observe(probe);
    });
  });
  // The cap only a page that never settles reaches: the slowest settle measured took 350 frames (a whole reveal, when a
  // step still waited for its end), and 600 frames stay inside puppeteer's 180 s protocol timeout down to 3.4 frames a
  // second.
  const SETTLE_FRAMES = 600;
  // What still keeps 'sample' from settling: the list (transcript-settle.mjs), a streaming reply not all shown that
  // shows nothing past what it showed before the event ('shown', by row): its reveal is not under way yet, or an ended
  // reply whose rest still flows out (bounded: use-transcript-text-reveal.ts REVEAL_END_MS): a later event meets no
  // drain. With 'whole' (a case's last state, which no later state's frames follow), a reply not all shown, or ended and
  // still marked streaming.
  const waits = (sample, shown, whole) => [
    sample.unsettled,
    ...sample.streams.flatMap((stream) => {
      if ((whole || (stream.ended && stream.known)) && !stream.whole) return ['the reveal of ' + stream.key + ' is not all shown'];
      if (whole && stream.ended) return [stream.key + ' still drains'];
      return stream.whole || stream.shown > (shown.get(stream.key) ?? 0)
        ? [] : ['the reveal of ' + stream.key + ' shows no more than its ' + stream.shown + ' characters'];
    }),
  ].filter(Boolean);
  const layout = (sample) => JSON.stringify([sample.hidden, sample.gap, sample.under, sample.rows]);
  // Every frame from now (after 'out') until one with nothing to wait for reads back as the frame before it: a streaming
  // reply's, between paced steps once its reveal is under way, so a later event meets it with text still to show. Past
  // the cap, what was sampled comes back with what never settled.
  const untilSettled = async (shown, whole, out = []) => {
    for (let count = 1; ; count += 1) {
      const sample = await painted();
      const before = out.at(-1);
      out.push(sample);
      const reasons = waits(sample, shown, whole);
      const held = before !== undefined && layout(sample) === layout(before);
      if (held && reasons.length === 0) return { frames: out, unsettled: '' };
      if (count >= SETTLE_FRAMES) {
        return { frames: out, unsettled: reasons.join('; ') || 'frame ' + (out.length - 1) + ' still moves' };
      }
    }
  };

  // Every frame painted from the mount until the pane reveals the visit, then those it shows until they settle.
  const untilShown = async (shownVisit, shown, whole) => {
    const out = [];
    while (!shownVisit.shown) {
      out.push(await painted());
      if (out.length >= SETTLE_FRAMES) return { frames: out, unsettled: 'the pane never reveals the visit' };
    }
    return untilSettled(shown, whole, out);
  };
  let mounted = 0;
  window.fixture = {
    mount(next) {
      resetTurnChangesCache();
      resetTurnPreviews();
      state = next;
      publish(next);
      mounted += 1;
      const shownVisit = beginVisit();
      flushSync(() => root.render(<Shell key={'s1:' + mounted} sessionId="s1" />));
      return untilShown(shownVisit, new Map(), false);
    },
    // Hides the pane and shows it again over the same state (a session switch away and back). 'whole': wait for the
    // streaming replies to be all shown and drained.
    remount(next, whole = false) {
      const shown = shownNow();
      flushSync(() => root.render(<div />));
      state = next;
      publish(next);
      mounted += 1;
      const shownVisit = beginVisit();
      flushSync(() => root.render(<Shell key={'s1:' + mounted} sessionId="s1" />));
      return untilShown(shownVisit, shown, whole);
    },
    async step(next, whole = false) {
      const shown = shownNow();
      if ('sealed' in next) control.sealed = next.sealed;
      state = next;
      // One frame of the lane reaches the pane as one update.
      flushSync(() => {
        publish(next);
        for (const listener of listeners) listener();
      });
      return untilSettled(shown, whole);
    },
    // The setting that says which calls stand open: a page without an address stores nothing of its own.
    expansion(mode) {
      Object.defineProperty(window, 'localStorage', { configurable: true, value: { getItem: () => mode, setItem() {} } });
      setToolActivityExpansion(mode);
      return untilSettled(shownNow(), false);
    },
    // The find bar looks for 'query': what it marks in the open thoughts, what of that is in the lines they show, and
    // the hints of folded parts.
    find(query) {
      finding = query;
      flushSync(() => listeners.forEach((listener) => listener()));
      painter?.clear();
      painter = createFindPainter(document.querySelector('.transcript'));
      painter.paint(query, '');
      return window.fixture.marks();
    },
    marks() {
      const boxOf = (range) => range.startContainer.parentElement.closest('.thought-words');
      const marked = [...CSS.highlights.get('conversation-find')].filter(boxOf);
      const inLines = (range) => {
        const hit = range.getBoundingClientRect();
        const lines = boxOf(range).getBoundingClientRect();
        return hit.top >= lines.top - 1 && hit.bottom <= lines.bottom + 1;
      };
      return {
        marked: marked.map(String),
        shown: marked.filter(inLines).map(String),
        hints: document.querySelectorAll('.conversation-find-fold-hint').length,
      };
    },
    // The reader left the end and the scroll that took them there is over, as the pane's follow state says.
    async reading() {
      while (pane.follow.following || pane.follow.hasScrollGesture()) await painted();
      return painted();
    },
    sample,
  };
`;

async function buildAssets() {
  const resolveDir = fileURLToPath(new URL('.', import.meta.url));
  const loader = { '.woff': 'dataurl', '.woff2': 'dataurl', '.ttf': 'dataurl', '.svg': 'dataurl' };
  const [bundle, styles] = await Promise.all([
    build({
      stdin: { resolveDir, loader: 'tsx', contents: HARNESS },
      outfile: 'transcript-midturn-stability.js',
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
          '@import "./font-faces.css"; @import "./ui/tokens.css"; @import "./styles.css"; @import "./desktop.css"; @import "./mobile-web-runtime.css";',
      },
      outfile: 'transcript-midturn-stability.css',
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
async function openPage(t, { phone = false, touch = false } = {}) {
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
  const { page, close } = await openWarmPage(browser);
  await pageHearsReplyStyle(page);
  t.after(close);
  const errors = [];
  page.on('pageerror', (error) => {
    errors.push(error.message);
    t.diagnostic(`page error: ${error.stack ?? error.message}`);
  });
  // The phone client marks its surface (mobile-surface.ts): its controls take 44px touch boxes.
  if (phone) await page.setViewport({ width: 412, height: 800, isMobile: true, hasTouch: true, deviceScaleFactor: 1 });
  // A desktop window whose primary pointer is coarse (a touch screen): the desktop layout with 44px tap targets.
  else if (touch)
    await page.setViewport({ width: 900, height: 700, isMobile: true, hasTouch: true, deviceScaleFactor: 1 });
  else await page.setViewport({ width: 900, height: 700 });
  await page.setContent(
    `<!doctype html><html ${phone ? 'data-mixdog-mobile-tabs' : ''}><head><meta name="viewport" content="width=device-width, initial-scale=1"></head><body><div id="root"></div></body></html>`
  );
  await installVirtualClock(page);
  await installAssets(page, '#root { position: fixed; inset: 0; display: flex; container-type: size; }');
  return { page, errors, close };
}
test.after(async () => {
  if (shared) await (await shared).browser.close();
});

// ---- the conversation

const body = (n) =>
  `Reply paragraph ${n} with enough words to wrap across a couple of lines, so the rows above have real, uneven heights.`;
const history = Array.from({ length: 10 }, (_, index) =>
  index % 2
    ? { kind: 'assistant', id: `h${index}`, text: `${body(index)}\n\n${body(index + 100)}`, at: 100 + index }
    : { kind: 'user', id: `h${index}`, text: `Earlier prompt ${index}`, at: 100 + index }
);
const historyEnd = {
  kind: 'turndone',
  id: 'h-end',
  status: 'done',
  verb: 'Thought',
  checkpointId: 'h8',
  finalAssistantId: 'h9',
  elapsedMs: 20_000,
  at: 120,
};
const base = [...history, historyEnd];
const prompt = { kind: 'user', id: 'u1', text: 'Change the files', checkpointId: 'cp', at: 1_000 };
const words = (count) => Array.from({ length: count }, (_, at) => `word${at}`).join(' ');
const streaming = (count) => ({ kind: 'assistant', id: 'a1', text: words(count), streaming: true, at: 1_100 });
const settledReply = (count) => ({ kind: 'assistant', id: 'a1', text: words(count), at: 1_100 });
const tool = (id, status = 'done') => ({
  kind: 'tool',
  id,
  callId: id,
  name: 'read',
  args: { path: `src/${id}.ts` },
  at: 1_200,
  ...(status === 'done' ? { result: 'ok' } : { status: 'running' }),
});
const patch = { kind: 'tool', id: 'p1', callId: 'p1', name: 'apply_patch', args: { path: 'src/a.ts' }, result: 'ok' };
const queued = (id, text) => ({
  id,
  kind: 'user',
  text,
  pending: true,
  accepted: true,
  submittedAt: 1_500,
  at: 1_500,
  queuedBehindTurn: true,
  steer: 'pending',
  queueEntry: { id, text },
});
const steered = (id, text) => ({ kind: 'user', id, text, steered: true, at: 1_600 });
const end = (extra = {}) => ({
  kind: 'turndone',
  id: 'end',
  status: 'done',
  verb: 'Thought',
  checkpointId: 'cp',
  elapsedMs: 40_000,
  at: 2_000,
  ...extra,
});
const running = (items, extra = {}) => ({
  items: [...base, prompt, ...items],
  busy: true,
  activityAt: 1_000,
  ...extra,
});
const idle = (items, extra = {}) => ({ items: [...base, prompt, ...items], busy: false, ...extra });

// ---- what a frame may and may not do

/** The rows two samples share, in order, with how far each moved and whether its height changed. */
function moves(before, after) {
  const was = new Map(before.rows.map((row) => [row.key, row]));
  return after.rows.map((row) => {
    const old = was.get(row.key);
    return old ? { key: row.key, dy: row.top - old.top, grew: row.height !== old.height } : { key: row.key };
  });
}

/** The keys of every sample: each once, in an order no sample breaks, and a row that left never comes back. */
function assertRows(samples, label) {
  for (const [at, sample] of samples.entries()) {
    const keys = sample.rows.map((row) => row.key);
    assert.equal(new Set(keys).size, keys.length, `${label} frame ${at}: a row is drawn twice: ${keys.join(', ')}`);
  }
  for (let at = 1; at < samples.length; at += 1) {
    const before = samples[at - 1].rows.map((row) => row.key);
    const now = samples[at].rows.map((row) => row.key);
    assert.deepEqual(
      now.filter((key) => before.includes(key)),
      before.filter((key) => now.includes(key)),
      `${label} frame ${at}: rows changed places`
    );
    const rise = Math.min(
      0,
      ...moves(samples[at - 1], samples[at]).flatMap((row) => (row.dy === undefined ? [] : [row.dy]))
    );
    for (const row of samples[at - 1].rows) {
      if (now.includes(row.key)) continue;
      // Pushed up out of view by what came in below: it left the screen, not the transcript.
      if (row.top + row.height + rise <= samples[at].viewTop + 1) continue;
      const back = samples.slice(at + 1).some((sample) => sample.rows.some((later) => later.key === row.key));
      assert.ok(!back, `${label} frame ${at}: row ${row.key} leaves and comes back`);
    }
  }
}

const placed = (sample) =>
  sample.rows.map((row) => `${row.key}@${row.top.toFixed(0)}/${row.height.toFixed(0)}`).join(' ');

/** Pinned, the one rule: in every frame the last row ends `under` above the pane's bottom (the room it has at rest: no
 *  band is ever left under the rows) and the rows stand edge to edge. So a row whose size changed, came or left moves the
 *  rows above it in that frame, as one, by exactly that change, and a frame where nothing changed moves nothing. */
function assertPinned(samples, label, under) {
  for (const [at, sample] of samples.entries()) {
    assert.ok(Math.abs(sample.gap) <= 1, `${label} frame ${at}: the bottom is not pinned (${sample.gap}px)`);
    assert.ok(
      Math.abs(sample.under - under) <= 1,
      `${label} frame ${at}: the last row ends ${(sample.under - under).toFixed(1)}px above its place at the bottom: ${placed(sample)}`
    );
    for (let row = 1; row < sample.rows.length; row += 1) {
      const above = sample.rows[row - 1];
      const apart = sample.rows[row].top - (above.top + above.height);
      assert.ok(
        Math.abs(apart) <= 1,
        `${label} frame ${at}: ${sample.rows[row].key} stands ${apart.toFixed(1)}px off the row above it: ${placed(sample)}`
      );
    }
  }
  for (let at = 1; at < samples.length; at += 1) {
    const before = samples[at - 1];
    const now = samples[at];
    const all = moves(before, now);
    const shared = all.filter((row) => row.dy !== undefined);
    if (shared.length === 0) continue;
    // A row coming into or leaving view at the top edge (before every row both frames show) is no change of the content.
    const firstShared = all.findIndex((row) => row.dy !== undefined);
    const firstBefore = before.rows.findIndex((row) => row.key === shared[0].key);
    const kept = new Set(now.rows.map((row) => row.key));
    const changed =
      all.some((row, index) => (row.dy === undefined && index > firstShared) || row.grew) ||
      before.rows.some((row, index) => index > firstBefore && !kept.has(row.key));
    if (changed) continue;
    const moved = shared.filter((row) => Math.abs(row.dy) > 1);
    assert.ok(
      moved.length === 0,
      `${label} frame ${at}: rows move with no row changed (${moved.map((row) => `${row.key}${row.dy > 0 ? '+' : ''}${row.dy.toFixed(1)}`).join(' ')}); before: ${placed(before)}; after: ${placed(now)}`
    );
  }
}

/** A row took another's place in the same role (the end row for the band, a sent message for its queued bubble): every
 *  row shown before stands where it stood, in every frame. */
function assertStill(before, samples, label) {
  for (const [at, sample] of samples.entries()) {
    const moved = moves(before, sample).filter((row) => row.dy !== undefined && Math.abs(row.dy) > 1);
    assert.ok(
      moved.length === 0,
      `${label} frame ${at}: a replacement moves rows (${moved.map((row) => `${row.key}${row.dy > 0 ? '+' : ''}${row.dy.toFixed(1)}`).join(' ')}); before: ${placed(before)}; after: ${placed(sample)}`
    );
  }
}

/** While a turn runs: its working band is drawn, and no reply under the last prompt carries a turn's end as its footer. */
function assertRunning(samples, label) {
  for (const [at, sample] of samples.entries()) {
    assert.equal(
      sample.rows.at(-1)?.tag,
      'Thinking',
      `${label} frame ${at}: the working band is not the last row: ${placed(sample)}`
    );
    const prompt = sample.rows.findLastIndex((row) => row.tag === 'UserMessage');
    const closed = sample.rows.filter((row, index) => index > prompt && row.footer);
    assert.deepEqual(
      closed.map((row) => row.key),
      [],
      `${label} frame ${at}: a reply carries an end footer while its turn runs`
    );
  }
}

/** Pinned, one movement: whatever comes, grows or folds, the rows above it go one way, without a step back. */
function assertOneWay(samples, label) {
  let way = 0;
  for (let at = 1; at < samples.length; at += 1) {
    const top = moves(samples[at - 1], samples[at]).find((row) => row.dy !== undefined);
    if (!top || Math.abs(top.dy) <= 1) continue;
    way ||= Math.sign(top.dy);
    assert.equal(
      Math.sign(top.dy),
      way,
      `${label} frame ${at}: ${top.key} goes back by ${top.dy.toFixed(1)}px; before: ${placed(samples[at - 1])}; after: ${placed(samples[at])}`
    );
  }
}

/** The working band is one row through the frames: one key, and one height wherever it stands under the turn's output with
 *  the working line in it. */
function assertOneBand(samples, label) {
  const bands = samples.flatMap((sample, at) => {
    const index = sample.rows.findIndex((row) => row.tag === 'Thinking');
    return index < 0 ? [] : [{ at, row: sample.rows[index], above: sample.rows[index - 1]?.tag }];
  });
  assert.ok(bands.length > 0, `${label}: a working band is drawn`);
  const keys = [...new Set(bands.map((band) => band.row.key))];
  assert.deepEqual(keys, [keys[0]], `${label}: the working band changes identity`);
  const seated = bands.filter(
    (band) => band.row.natural > 0 && (band.above === 'AssistantPart' || band.above === 'ToolActivity')
  );
  const heights = [...new Set(seated.map(({ row }) => Math.round(row.easing ? row.natural : row.height)))];
  assert.deepEqual(heights, heights.slice(0, 1), `${label}: the working band changes height under the turn's output`);
}

/** Scrolled up: the row the user reads, and every row in view above it, keeps its viewport offset in every frame. */
function assertAnchored(before, samples, anchor, label) {
  const above = before.rows.filter((row) => row.top <= anchor.top);
  for (const [at, sample] of samples.entries()) {
    const row = sample.rows.find((candidate) => candidate.key === anchor.key);
    assert.ok(row, `${label} frame ${at}: the row read (${anchor.key}) is gone`);
    for (const was of above) {
      const now = sample.rows.find((candidate) => candidate.key === was.key);
      assert.ok(now, `${label} frame ${at}: ${was.key}, in view above the row read, is gone`);
      assert.ok(
        Math.abs(now.top - was.top) <= 1,
        `${label} frame ${at}: ${was.key}, in view, moved ${(now.top - was.top).toFixed(1)}px`
      );
    }
  }
}

/** Plays `states` from `start` pinned to the bottom, then again scrolled up, and checks every frame. */
async function playCase(
  t,
  start,
  states,
  { remountAt = -1, phone = false, touch = false, band = false, frames = null } = {}
) {
  for (const mode of ['pinned', 'scrolled']) {
    const { page, errors, close } = await openPage(t, { phone, touch });
    const mount = await page.evaluate((s) => window.fixture.mount(s), start);
    const mounted = mount.frames;
    assert.ok(!mounted.at(-1).hidden, `${mode}: the pane is shown once mounted`);
    assert.equal(mount.unsettled, '', `${mode}: the mounted pane settles`);
    let anchor = null;
    if (mode === 'scrolled') {
      await page.mouse.move(phone ? 200 : 450, 300);
      await wheelUnderVirtualClock(page, -260);
      const now = await page.evaluate(() => window.fixture.reading());
      anchor = now.rows.find((row) => row.top >= now.viewTop + 40 && row.top < now.viewBottom - 200);
      assert.ok(anchor, 'a row to read once scrolled up');
    }
    // The room under the last row at rest.
    const under = mounted.at(-1).under;
    const all = [mode === 'pinned' ? mounted.at(-1) : await page.evaluate(() => window.fixture.sample())];
    for (const [index, state] of states.entries()) {
      const label = `${mode} state ${index}`;
      // No state follows the last one: its frames run until its replies are all shown and drained.
      const whole = index === states.length - 1;
      const drawn =
        index === remountAt
          ? await page.evaluate((s, w) => window.fixture.remount(s, w), state, whole)
          : await page.evaluate((s, w) => window.fixture.step(s, w), state, whole);
      const samples = drawn.frames.filter((sample) => !sample.hidden);
      assert.ok(samples.length > 0, `${label}: the pane is shown`);
      if (index === remountAt) {
        // Shown again (or read again, every row under its stored id): each row on screen, counted from the bottom, lands
        // where the one it stands for was left, and stays. A turn's changes card the first visit held back (its read
        // landed after that visit was shown, and would have moved the rows in view) is drawn by the return from its
        // first frame: the rows above it stand higher by it. A reply the reader left with text still to reveal shows all
        // it received from the return's first frame (its list enters: use-transcript-text-reveal.ts
        // TranscriptEnteringContext), so it stands taller by what that text takes, and the rows above it higher.
        const left = all.at(-1);
        if (mode === 'pinned') {
          assertPinned(samples, label, under);
          let grown = 0;
          // Whole rows: a sliver at the top edge leaves with the least growth below.
          for (const [back, row] of [...left.rows].reverse().entries()) {
            if (row.top - grown < left.viewTop) continue;
            const missing = samples.findIndex((sample) => !sample.rows.at(-1 - back));
            assert.equal(
              missing,
              -1,
              `${label}: shown again, the row in ${row.key}'s place (${row.top.toFixed(0)}..${(row.top + row.height).toFixed(0)}) is missing at frame ${missing}, back at frame ${samples.findIndex((sample, at) => at > missing && sample.rows.at(-1 - back))}; view from ${samples[missing]?.viewTop}`
            );
            const now = samples[0].rows.at(-1 - back);
            // Only the card's own room is taken out of the row's growth: any other growth of the row fails.
            const card = now?.card && !row.card ? now.cardHeight : 0;
            const unrevealed = left.streams.find((stream) => stream.key === row.key && !stream.whole);
            let revealed = 0;
            if (unrevealed && now) {
              const returned = samples[0].streams.find((stream) => stream.key === row.key);
              assert.ok(
                returned?.whole,
                `${label}: shown again, ${row.key}, left with ${unrevealed.shown} characters shown, shows ${returned?.shown} on the return's first frame, not all it received`
              );
              // The room the text revealed on the return takes, and nothing else the row grew by.
              assert.ok(
                row.textHeight !== null && now.textHeight !== null,
                `${label}: shown again, ${row.key}'s text is measured as it was left and as it is shown`
              );
              revealed = now.textHeight - row.textHeight;
              assert.ok(
                revealed >= -1,
                `${label}: shown again, ${row.key} shows all it received ${-revealed}px shorter`
              );
            }
            assert.ok(
              now &&
                Math.abs(now.top + card + revealed - (row.top - grown)) <= 1 &&
                Math.abs(now.height - card - revealed - row.height) <= 1,
              `${label}: shown again, ${row.key} lands as ${now?.key} ${now ? `${(now.top - row.top).toFixed(1)}px away, ${(now.height - row.height).toFixed(1)}px taller` : 'off screen'}${card ? ` (its changes card ${card.toFixed(0)}px)` : ''}${revealed ? ` (${revealed.toFixed(0)}px of text left to reveal)` : ''}; left ${left.rows.map((r) => `${r.key}@${r.top.toFixed(0)}/${r.height.toFixed(0)}`).join(' ')}; shown ${samples[0].rows.map((r) => `${r.key}@${r.top.toFixed(0)}/${r.height.toFixed(0)}`).join(' ')}`
            );
            grown += card + revealed;
          }
        }
        all.length = 0;
      } else if (mode === 'pinned') {
        assertPinned([all.at(-1) ?? samples[0], ...samples], label, under);
        if (state.still && all.length) assertStill(all.at(-1), samples, label);
        if (state.oneWay && all.length) assertOneWay([all.at(-1), ...samples], label);
      } else if (anchor && samples[0].rows.some((row) => row.key === anchor.key)) {
        assertAnchored(all.at(-1) ?? samples[0], samples, anchor, label);
      }
      // The case's own reading of the state's frames, with the frame they followed.
      if (frames && all.length) frames({ index, samples, label, pinned: mode === 'pinned', before: all.at(-1) });
      all.push(...samples);
      assertRows(all, label);
      if (band && mode === 'pinned' && state.busy) assertRunning(samples, label);
      assert.equal(drawn.unsettled, '', `${label}: the frames settle`);
    }
    if (band && mode === 'pinned') assertOneBand(all, 'pinned');
    assert.deepEqual(errors, [], `${mode}: no page errors`);
    t.diagnostic(
      `${mode}: ${all.length} frames, last rows ${all
        .at(-1)
        .rows.map((row) => row.key)
        .join(' ')}`
    );
    await close();
  }
}

// ---- the cases

test('streamed text growing, then settling into its stored row', async (t) => {
  await playCase(t, running([streaming(20)]), [
    running([], { liveItem: streaming(60) }),
    running([], { liveItem: streaming(140) }),
    running([settledReply(140)]),
    idle([settledReply(140), end({ finalAssistantId: 'a1' })]),
  ]);
});

test('a tool row appearing while text streams above, and the tools folding into a group', async (t) => {
  await playCase(t, running([settledReply(30)]), [
    running([settledReply(30), tool('t1', 'running')]),
    running([settledReply(30), tool('t1')]),
    running([settledReply(30), tool('t1'), tool('t2', 'running')]),
    running([settledReply(30), tool('t1'), tool('t2'), tool('t3')]),
    running([settledReply(30), tool('t1'), tool('t2'), tool('t3')], { liveItem: { ...streaming(40), id: 'a2' } }),
  ]);
});

test('steering while text streams: queued, taken by the turn, and the turn ends', async (t) => {
  const steer = queued('q1', 'Also update the docs');
  await playCase(t, running([], { liveItem: streaming(30) }), [
    running([], { liveItem: streaming(50), steerItems: [steer] }),
    running([], { liveItem: streaming(80), steerItems: [steer] }),
    running([settledReply(80), steered('q1', 'Also update the docs')]),
    running([settledReply(80), steered('q1', 'Also update the docs')], { liveItem: { ...streaming(30), id: 'a2' } }),
    idle([
      settledReply(80),
      steered('q1', 'Also update the docs'),
      { ...settledReply(30), id: 'a2' },
      end({ finalAssistantId: 'a2' }),
    ]),
  ]);
});

test('send now: the queued message takes the turn over, the end and change card arrive, the next turn runs', async (t) => {
  const steer = queued('q1', 'Use the other file');
  const takenOver = { ...end({ status: 'cancelled', cause: 'message', toolCount: 1 }), id: 'end' };
  const next = { kind: 'user', id: 'q1', text: 'Use the other file', at: 1_700 };
  await playCase(t, running([patch]), [
    running([patch], { steerItems: [steer] }),
    running([patch], { steerItems: [{ ...steer, steer: 'sending' }] }),
    // The change card's record is read once the session idles: the end stands without it meanwhile.
    running([patch, takenOver], { steerItems: [{ ...steer, steer: 'sending' }], activityAt: 1_700, sealed: false }),
    // The stopped turn is over and the next one has not started: the core still lists the message, sent now.
    idle([patch, takenOver], { steerItems: [{ ...steer, steer: 'sending' }], sealed: false }),
    running([patch, takenOver], { steerItems: [{ ...steer, steer: 'sending' }], activityAt: 2_100, sealed: false }),
    // Its own row takes the sent bubble's place.
    running([patch, takenOver, next], { activityAt: 2_100, still: true }),
    idle(
      [
        patch,
        takenOver,
        next,
        { ...settledReply(20), id: 'a2' },
        { ...end({ id: 'end2', checkpointId: 'q1', finalAssistantId: 'a2' }) },
      ],
      { sealed: true }
    ),
  ]);
});

test('the turn end and change card arriving at the end of a turn, then the stored end replacing the live one', async (t) => {
  await playCase(t, running([patch, settledReply(40)]), [
    running([patch, settledReply(40), end({ finalAssistantId: 'a1' })], { sealed: false }),
    idle([patch, settledReply(40), end({ finalAssistantId: 'a1' })], { sealed: true }),
    idle([patch, settledReply(40), end({ id: 'a1:2', finalAssistantId: 'a1' })]),
  ]);
});

test('the session hidden and shown again mid-turn, then the turn going on and ending', async (t) => {
  const steer = queued('q1', 'And the tests');
  await playCase(
    t,
    running([tool('t1')], { liveItem: streaming(40) }),
    [
      running([tool('t1')], { liveItem: streaming(60), steerItems: [steer] }),
      running([tool('t1')], { liveItem: streaming(60), steerItems: [steer] }),
      running([tool('t1')], { liveItem: streaming(80), steerItems: [steer] }),
      running([tool('t1'), settledReply(80), steered('q1', 'And the tests')]),
      idle([tool('t1'), settledReply(80), steered('q1', 'And the tests'), end({ finalAssistantId: 'a1' })]),
    ],
    { remountAt: 1 }
  );
});

test('read again after a restart: every live row replaced by its stored record', async (t) => {
  const live = [patch, settledReply(40), end({ finalAssistantId: 'a1' })];
  const restored = [
    { ...patch, id: 'r-p1' },
    { ...settledReply(40), id: 'r-a1' },
    end({ id: 'r-end', finalAssistantId: 'r-a1' }),
  ];
  await playCase(t, idle(live), [idle(restored)], { remountAt: 0 });
});

// ---- cards and waits in the middle of a turn

const reply2 = (count) => ({ ...streaming(count), id: 'a2', at: 1_400 });
const settled2 = (count) => ({ ...settledReply(count), id: 'a2', at: 1_400 });
const askArgs = { questions: [{ question: 'Which file?', options: [{ label: 'a.ts' }, { label: 'b.ts' }] }] };
const ask = (result) => ({
  kind: 'tool',
  id: 'ask1',
  callId: 'ask1',
  name: 'ask_user',
  args: askArgs,
  at: 1_300,
  ...(result ? { result } : { status: 'running' }),
});
const question = { id: 'ap1', kind: 'question', toolCallId: 'ask1', args: askArgs };
const answeredText =
  'User has answered your questions: "Which file?"="a.ts". You can now continue with these answers in mind.';

test('an ask_user card appearing under streamed text, answered, and the turn going on', async (t) => {
  await playCase(t, running([], { liveItem: streaming(30) }), [
    running([settledReply(30), ask()], { approval: question }),
    running([settledReply(30), ask()], { approval: question }),
    running([settledReply(30), ask(answeredText)]),
    running([settledReply(30), ask(answeredText)], { liveItem: reply2(40) }),
    idle([settledReply(30), ask(answeredText), settled2(40), end({ finalAssistantId: 'a2' })]),
  ]);
});

// ---- the working band through a turn

const divider = {
  kind: 'statusdone',
  id: 'divider:k1',
  status: 'compacted',
  label: 'Conversation compacted',
  at: 1_950,
};

test('back-to-back turns: the working band stays one row from one turn into the next', async (t) => {
  const first = [settledReply(30), tool('t1')];
  const firstEnd = end({ finalAssistantId: 'a1', at: 1_250 });
  const next = { kind: 'user', id: 'u2', text: 'And the tests', checkpointId: 'cp2', at: 1_300 };
  await playCase(
    t,
    running(first),
    [
      // The first turn's end and the next turn's prompt: the session never idles between them.
      running([...first, firstEnd, next], { activityAt: 1_300 }),
      running([...first, firstEnd, next], { activityAt: 1_300, liveItem: reply2(20) }),
      running([...first, firstEnd, next, settled2(20), tool('t2')], { activityAt: 1_300 }),
      idle([
        ...first,
        firstEnd,
        next,
        settled2(20),
        tool('t2'),
        end({ id: 'e2', checkpointId: 'cp2', finalAssistantId: 'a2', at: 1_500 }),
      ]),
    ],
    { band: true }
  );
});

// ---- what the band says: a stop, and a compaction's end

const SURFACES = [
  ['desktop', {}],
  ['touch', { touch: true }],
  ['phone', { phone: true }],
];
const working = (mode, extra = {}) => ({ active: true, verb: 'Working', startedAt: 1_000, mode, ...extra });
/** The row the working line stands in: its own band, or the group the turn is at work in. */
const bandOf = (sample) => sample.rows.find((row) => row.line) ?? sample.rows.find((row) => row.tag === 'Thinking');
const sameBox = (row, other) => Math.abs(row.top - other.top) <= 1 && Math.abs(row.height - other.height) <= 1;

for (const [surface, options] of SURFACES)
  test(`${surface}: Stop pressed while a tool runs: the line says stopping in place until the end row comes under the tools`, async (t) => {
    const tools = [patch, tool('t1', 'running')];
    const stopping = working('tool-use', { stopping: true });
    const stopped = [patch, tool('t1'), end({ status: 'cancelled' })];
    await playCase(
      t,
      running(tools, { spinner: working('tool-use') }),
      [
        running(tools, { spinner: stopping, still: true }),
        // The tool ignores the abort: the turn goes on reporting its work.
        running(tools, { spinner: { ...stopping, mode: 'requesting', outputTokens: 40 }, still: true }),
        running([patch, tool('t1')], { spinner: stopping }),
        idle(stopped, { sealed: false, oneWay: true }),
        idle(stopped, { sealed: true }),
      ],
      {
        ...options,
        frames({ index, samples, label, pinned, before }) {
          const was = bandOf(before);
          for (const [at, sample] of samples.entries()) {
            const band = bandOf(sample);
            if (index >= 3) {
              assert.equal(band, undefined, `${label} frame ${at}: no working line once the turn has ended`);
              if (pinned)
                assert.equal(sample.rows.at(-1).tag, 'AssistantPart', `${label} frame ${at}: its end is last`);
              continue;
            }
            if (pinned) assert.ok(band, `${label} frame ${at}: the working band is drawn`);
            if (!band) continue;
            assert.match(band.text, /Stopping…/, `${label} frame ${at}: the band says it is stopping`);
            if (!was) continue;
            assert.equal(band.key, was.key, `${label} frame ${at}: the band is the row it was`);
            if (index < 2) assert.ok(sameBox(band, was), `${label} frame ${at}: the band keeps its slot`);
          }
        },
      }
    );
  });

/** The frames a compaction's divider arrives in: it has the box the working band had, and no band still says compacting. */
function assertDividerSeated({ samples, label, pinned, before }, { goesOn }) {
  const was = bandOf(before);
  let shown = 0;
  for (const [at, sample] of samples.entries()) {
    const index = sample.rows.findIndex((row) => row.tag !== 'TurnGap' && row.key.includes('divider:k1'));
    if (pinned) assert.ok(index >= 0, `${label} frame ${at}: the divider is drawn: ${placed(sample)}`);
    const band = bandOf(sample);
    if (band) assert.doesNotMatch(band.text, /Compacting/, `${label} frame ${at}: the band still says compacting`);
    if (goesOn && pinned) assert.equal(sample.rows.at(-1).tag, 'Thinking', `${label} frame ${at}: the band goes on`);
    if (index < 0 || !was) continue;
    const row = sample.rows[index];
    const growing = row.easing && index < sample.rows.length - 1;
    if (growing) {
      assert.ok(row.height >= shown && row.height <= was.height, `${label} frame ${at}: the added space only grows`);
    }
    shown = row.height;
    assert.ok(
      Math.abs((growing ? row.natural : row.height) - was.height) <= 1,
      `${label} frame ${at}: the divider is ${(row.height - was.height).toFixed(1)}px taller than the band it follows; before: ${placed(before)}; after: ${placed(sample)}`
    );
    if (band) {
      assert.equal(sample.rows[index + 1]?.key, band.key, `${label} frame ${at}: the band stands under the divider`);
      assert.ok(
        Math.abs(band.height - was.height) <= 1,
        `${label} frame ${at}: under the divider the band is ${(band.height - was.height).toFixed(1)}px taller`
      );
    }
  }
}

for (const [surface, options] of SURFACES) {
  test(`${surface}: a compaction ending mid-turn: its divider takes the band's seat and the band goes on under it`, async (t) => {
    const before = [settledReply(30), tool('t1')];
    await playCase(
      t,
      running(before, { spinner: working('compacting') }),
      [
        // The divider is read before the turn's next phase is.
        running([...before, divider], { spinner: working('compacting') }),
        running([...before, divider], { spinner: working('requesting'), still: true }),
        running([...before, divider], { spinner: working('responding'), liveItem: reply2(20) }),
        idle([...before, divider, settled2(20), end({ finalAssistantId: 'a2' })]),
      ],
      {
        ...options,
        frames(read) {
          if (read.index === 0) {
            assert.match(bandOf(read.before)?.text ?? 'Compacting', /Compacting/, 'the band said compacting');
            assertDividerSeated(read, { goesOn: true });
          }
        },
      }
    );
  });
}
