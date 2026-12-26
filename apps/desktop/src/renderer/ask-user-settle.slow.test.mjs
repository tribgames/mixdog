// An answered question card settling into its record, in a real browser with the app's stylesheet and the session
// pane's own rows, follow, list and question card: from the last answer on, the card stays drawn and eases once into
// its record (never gone and back), a followed view goes back only by the room the card gives up, and the rows above
// the card stay where they are once the view no longer follows.
import assert from 'node:assert/strict';
import test from 'node:test';
import { fileURLToPath } from 'node:url';
import { build } from './test-support/cached-build.mjs';
import puppeteer from 'puppeteer-core';
import { launchPuppeteerBrowser } from '../../../../src/runtime/shared/browser-launch.mjs';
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
  import { useConversationApprovals } from './use-conversation-approvals';
  import { useTranscriptRows } from './use-conversation-rows';
  import { useTranscriptFollow } from './use-transcript-follow';
  import { SteerContext } from './steer-actions';

  // The core's reply to this device's answer, released when the test says.
  const replies = [];
  window.mixdogDesktop = {
    invokeCapability: async () => ({ value: null }),
    resolveToolApprovalForSession: () => new Promise((resolve) => replies.push(resolve)),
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
  const pane = { follow: null, rerender: null };
  const routeSessionIdRef = { current: 's1' };

  function Shell({ sessionId }) {
    const snapshot = useSyncExternalStore(store.subscribe, store.get);
    const { items, busy, activityAt = 0 } = snapshot;
    const viewport = useRef(null), content = useRef(null);
    const scrollToEndRef = useRef(noop), setAnchorBottomRef = useRef(noop);
    const follow = useTranscriptFollow({ viewport, content, sessionKey: sessionId, scrollToEndRef, setAnchorBottomRef });
    pane.follow = follow;
    const { questionCard } = useConversationApprovals(snapshot, routeSessionIdRef);
    const { transcriptRows, settledTurnKeys, turnPastEnd, pastLastEnd } = useTranscriptRows({
      identity: sessionId, sessionKey: sessionId, settledItems: items, settledRowItems: items, failedTurnKeys: [],
      precomputedTurnKeys: null, pendingItems: snapshot.pendingItems ?? [], steerItems: [], liveItem: null, busy,
      commandBusy: false, commandActivityVisible: activityAt > 0, commandActivityStartedAt: activityAt,
      optimisticActivityStartedAt: 0,
    });
    const links = useConversationLinkSurfaces({}, {
      turnChangesSessionId: sessionId, turnChangesBusy: busy,
      turnChangesRunning: trailingTurnRuns(busy, 0, pastLastEnd),
      runningTurnKey: trailingTurnRuns(busy, 0, turnPastEnd)
        ? runningTurnKeyOf(items, settledTurnKeys, settledTurnKeys.at(-1) ?? '') : '',
    });
    const { renderTranscriptRow } = useConversationRowRenderer({
      snapshot: { ...snapshot, sessionId }, disclosureScope: sessionId, readOnly: false,
      transitioning: false, onOpenSettings: noop, settledItems: items, settledTurnKeys, optimisticActivityStartedAt: 0,
      submit: async () => true, questionCard, agentMode: false,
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
  const cardRow = () =>
    document.querySelector('.question-card, .ask-user-record')?.closest('.transcript-virtual-row') ?? null;
  /** One frame as the reader sees it: the card's row (its key, top and height), the watched rows' tops, the view's
   *  scrollTop, how far it is from its end and whether it follows. */
  const sample = (label, keys) => {
    const port = view().getBoundingClientRect();
    const row = cardRow();
    const rect = row?.getBoundingClientRect();
    return {
      label,
      card: row ? { key: row.dataset.timelineKey, top: rect.top - port.top, height: rect.height } : null,
      record: Boolean(document.querySelector('.ask-user-record')),
      // The record's lines as read: each question (none for a lone one, whose title it is) and its answer chips.
      answers: [...document.querySelectorAll('.ask-user-record .ask-user-record-question')].map((line) => ({
        q: line.querySelector('.ask-user-record-q')?.textContent ?? null,
        chips: [...line.querySelectorAll('.ask-user-record-chip')].map((chip) => chip.textContent),
      })),
      rows: Object.fromEntries(keys.map((key) => {
        const box = rowOf(key)?.getBoundingClientRect();
        return [key, box ? box.top - port.top : null];
      })),
      scrollTop: view().scrollTop,
      offEnd: view().scrollHeight - view().clientHeight - view().scrollTop,
      following: Boolean(pane.follow.following && pane.follow.followingRef.current),
    };
  };
  const publish = (next) => {
    state = next;
    for (const listener of listeners) listener();
  };

  window.fixture = {
    async mount(next) {
      setToolActivityExpansion('collapsed');
      resetTurnChangesCache();
      resetTurnPreviews();
      state = next;
      flushSync(() => root.render(<Shell sessionId="s1" />));
      for (let at = 0; at < 40; at += 1) await frame();
      return sample('mount', []);
    },
    following: () => Boolean(pane.follow.following && pane.follow.followingRef.current),
    offsetOf: (key) => {
      const row = rowOf(key);
      return row ? Math.round(row.getBoundingClientRect().top - view().getBoundingClientRect().top) : null;
    },
    cardKey: () => cardRow()?.dataset.timelineKey ?? null,
    /** Runs \`steps\` in order, every frame after each one sampled: \`pick\` clicks an option of the live card (the last
     *  one sends), \`close\` closes it unanswered, \`reply\` lets the core's answer to it come back, \`state\` publishes the
     *  next state. */
    async run(steps, keys) {
      const frames = [sample('before', keys)];
      for (const step of steps) {
        if (step.pick !== undefined) document.querySelectorAll('.question-card .question-option')[step.pick].click();
        else if (step.close) document.querySelector('.question-card .question-close').click();
        else if (step.reply) replies.shift()?.(true);
        else publish(step.state);
        for (let at = 0; at < (step.frames ?? 20); at += 1) {
          await frame();
          frames.push(sample(step.label ?? '', keys));
        }
      }
      return frames;
    },
  };
`;

async function buildAssets() {
  const resolveDir = fileURLToPath(new URL('.', import.meta.url));
  const loader = { '.woff': 'dataurl', '.woff2': 'dataurl', '.ttf': 'dataurl', '.svg': 'dataurl' };
  const [bundle, styles] = await Promise.all([
    build({
      stdin: { resolveDir, loader: 'tsx', contents: HARNESS },
      outfile: 'ask-user-settle.js',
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
      outfile: 'ask-user-settle.css',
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
async function openPage(t) {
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
const read = (id, at) => ({
  kind: 'tool',
  id,
  callId: id,
  name: 'read',
  args: { path: `src/${id}.ts` },
  at,
  result: 'ok',
  status: 'done',
});
/** Turn `n`: a prompt, two reads, a reply and its end. */
const turn = (n) => [
  { kind: 'user', id: `u${n}`, text: `Prompt ${n}`, at: n * 100 },
  read(`c${n}-0`, n * 100 + 1),
  read(`c${n}-1`, n * 100 + 2),
  { kind: 'assistant', id: `a${n}`, text: `${paragraph(n)}\n\n${paragraph(n + 50)}`, at: n * 100 + 60 },
  { kind: 'turndone', id: `d${n}`, status: 'complete', verb: 'Completed', finalAssistantId: `a${n}`, at: n * 100 + 70 },
];
const option = (label) => ({ label, description: `What choosing ${label} means for the build` });
const QUESTIONS = [
  {
    question: 'Which bundler should the build use?',
    header: 'Bundler',
    options: [option('esbuild'), option('rollup')],
  },
  {
    question: 'Where should the output go?',
    header: 'Output',
    options: [option('dist'), option('out'), option('build')],
  },
  { question: 'Should the build minify?', header: 'Minify', options: [option('Yes'), option('No')] },
];
/** The result `ask_user` returns for one pick per question (session-state.ts `askUserAnswersText`). */
const answered = (questions, picks) =>
  `User has answered your questions: ${questions
    .map((q, i) => `${JSON.stringify(q.question)}=${JSON.stringify(q.options[picks[i]].label)}`)
    .join('; ')}. You can now continue with these answers in mind.`;
/** The lines the record of `questions` shows for `picks` (none: no answer). */
const recordLines = (questions, picks) =>
  questions.map((q, i) => ({
    q: questions.length > 1 ? q.question : null,
    chips: picks ? [q.options[picks[i]].label] : [],
  }));

/** A followed transcript whose last turn asks `questions` after a read; `result`: the ask's result, once it has one. */
function asking(questions, { result, extra = [], busy = true, approval = true } = {}) {
  const ask = {
    kind: 'tool',
    id: 'item-q9',
    callId: 'q9',
    name: 'ask_user',
    args: { questions },
    at: 9_002,
    ...(result === undefined ? { status: 'running' } : { result, status: 'done' }),
  };
  const items = [
    ...Array.from({ length: 6 }, (_, n) => turn(n + 1)).flat(),
    { kind: 'user', id: 'u9', text: 'Set up the build', at: 9_000 },
    read('c9-0', 9_001),
    ask,
    ...extra,
  ];
  return {
    items,
    busy,
    activityAt: 9_000,
    ...(approval ? { toolApproval: { id: 'ap-q9', kind: 'question', toolCallId: 'q9', args: { questions } } } : {}),
  };
}
const reply = (text) => ({ kind: 'assistant', id: 'a9', text, at: 9_100 });

const DISMISSED =
  'User closed the questions without answering. Proceed with your best judgment; ask again only if something new depends on it.';
const PROMPT = { kind: 'user', id: 'u10', text: 'Thanks, carry on', at: 9_300 };

/** The watched steps from the reader's last act on the card (`last`: the option picked, `close`, or none when another
 *  device answers): the core's reply to it and the state that ends the question come in `order`, then the agent's
 *  reply streams in two parts and the reader's next prompt comes. */
function settling(questions, { last, result, order = 'state first' }) {
  const settled = (extra = []) => asking(questions, { result, approval: false, extra });
  const ends = {
    'state first': [
      { state: settled(), label: 'settled' },
      { reply: true, label: 'reply', frames: 3 },
    ],
    // The reply comes back well before the state, with nothing else happening in between.
    'reply first': [
      { reply: true, label: 'reply', frames: 12 },
      { state: settled(), label: 'settled' },
    ],
    elsewhere: [{ state: settled(), label: 'settled' }],
  }[order];
  const streamed = `${paragraph(9)}\n\n${paragraph(10)}`;
  return [
    ...(last === undefined
      ? []
      : [last === 'close' ? { close: true, label: 'close', frames: 3 } : { pick: last, label: 'send', frames: 3 }]),
    ...ends,
    { state: settled([reply(paragraph(9))]), label: 'streaming' },
    { state: settled([reply(streamed)]), label: 'streamed' },
    { state: settled([reply(streamed), PROMPT]), label: 'next prompt' },
  ];
}

/** Opens the transcript on the waiting card and answers every question before the last one (not watched). */
async function openAsking(t, questions, picks = []) {
  const { page, errors } = await openPage(t);
  const mounted = await page.evaluate((s) => window.fixture.mount(s), asking(questions));
  assert.equal(mounted.following, true, 'the view follows its end');
  await page.evaluate(
    (s) => window.fixture.run(s, []),
    picks.map((pick) => ({ pick }))
  );
  return { page, errors };
}

const where = (frame) =>
  `${frame.label}: card ${frame.card ? `${frame.card.top}+${frame.card.height}` : 'gone'}, scrollTop ${frame.scrollTop}`;

/** Every frame: the card is drawn and only ever gets shorter (the live card easing into its record, never gone and
 *  back), the view stays at its followed end, and it goes back only by the room the card gives up in that frame: the
 *  rest of the time it moves on. */
function assertFollowedSettles(frames, label) {
  for (const [at, frame] of frames.entries()) {
    assert.ok(frame.card, `${label}: frame ${at} (${where(frame)}): the card is drawn`);
    assert.equal(frame.following, true, `${label}: frame ${at}: still following`);
    assert.ok(Math.abs(frame.offEnd) <= 1, `${label}: frame ${at}: ${frame.offEnd}px off the end`);
    if (at === 0) continue;
    const previous = frames[at - 1];
    const gaveUp = previous.card.height - frame.card.height;
    assert.ok(gaveUp >= -0.5, `${label}: frame ${at} (${where(frame)}): the card grew ${-gaveUp}px`);
    const back = previous.scrollTop - frame.scrollTop;
    // The view's offset is a whole pixel; the card's height is not.
    assert.ok(
      back <= Math.max(0, gaveUp) + 1,
      `${label}: frame ${at} (${where(frame)}): the view went back ${back}px, the card gave up ${gaveUp}px`
    );
  }
  assert.equal(frames.at(-1).record, true, `${label}: the card rests as its record`);
}

/** Once the core has accepted the answer, and before the state says so, the card is already its record, by the last
 *  frame of that wait, with the same lines the record the state brings shows: `lines`, in order. */
function assertRecordOnAccept(frames, lines, label) {
  const accepted = frames.filter((frame) => frame.label === 'reply').at(-1);
  assert.equal(accepted.record, true, `${label}: the accepted answer shows as its record before the state catches up`);
  assert.deepEqual(accepted.answers, lines, `${label}: the record drawn on acceptance`);
  assert.deepEqual(frames.at(-1).answers, lines, `${label}: the record the state brings`);
}

const PICKS = [0, 1, 0];
const answers = answered(QUESTIONS, PICKS);

for (const order of ['state first', 'reply first']) {
  test(`three questions answered at the followed end (${order}): the view goes back only with the card`, async (t) => {
    const { page, errors } = await openAsking(t, QUESTIONS, PICKS.slice(0, -1));
    const steps = settling(QUESTIONS, { last: PICKS.at(-1), result: answers, order });
    const frames = await page.evaluate((s) => window.fixture.run(s, []), steps);
    assertFollowedSettles(frames, order);
    if (order === 'reply first') assertRecordOnAccept(frames, recordLines(QUESTIONS, PICKS), order);
    else assert.deepEqual(frames.at(-1).answers, recordLines(QUESTIONS, PICKS), 'the record the state brings');
    assert.deepEqual(errors, []);
  });
}

test('one question answered at the followed end: the view goes back only with the card', async (t) => {
  const one = QUESTIONS.slice(0, 1);
  const { page, errors } = await openAsking(t, one);
  const steps = settling(one, { last: 1, result: answered(one, [1]), order: 'reply first' });
  const frames = await page.evaluate((s) => window.fixture.run(s, []), steps);
  assertFollowedSettles(frames, 'one question');
  assertRecordOnAccept(frames, recordLines(one, [1]), 'one question');
  assert.deepEqual(errors, []);
});

test('questions closed unanswered at the followed end: the view goes back only with the card', async (t) => {
  const { page, errors } = await openAsking(t, QUESTIONS);
  const steps = settling(QUESTIONS, { last: 'close', result: DISMISSED, order: 'reply first' });
  const frames = await page.evaluate((s) => window.fixture.run(s, []), steps);
  assertFollowedSettles(frames, 'closed');
  assertRecordOnAccept(frames, recordLines(QUESTIONS, null), 'closed');
  assert.deepEqual(errors, []);
});

test('questions answered on another device at the followed end: the view goes back only with the card', async (t) => {
  const { page, errors } = await openAsking(t, QUESTIONS);
  const steps = settling(QUESTIONS, { result: answers, order: 'elsewhere' });
  const frames = await page.evaluate((s) => window.fixture.run(s, []), steps);
  assertFollowedSettles(frames, 'elsewhere');
  assert.deepEqual(errors, []);
});

test('questions answered with the reader scrolled up: the rows above the card stay where they are', async (t) => {
  const { page, errors } = await openAsking(t, QUESTIONS, PICKS.slice(0, -1));
  await page.mouse.move(VIEWPORT.width / 2, VIEWPORT.height / 2);
  // The reader scrolls up with the wheel, a notch at a time, until the view no longer follows its end.
  for (let notch = 0; notch < 10 && (await page.evaluate(() => window.fixture.following())); notch += 1) {
    // The notch's scroll lets go of the end in the scroll handler (use-transcript-follow.ts handleWheel): waited out to
    // its scrollend, then the frame that commits it.
    await page.evaluate(() => {
      window.notchScrolled = new Promise((resolve) =>
        document
          .querySelector('.transcript')
          .addEventListener('scrollend', () => requestAnimationFrame(() => requestAnimationFrame(resolve)), {
            once: true,
          })
      );
    });
    await page.mouse.wheel({ deltaY: -150 });
    await page.evaluate(() => window.notchScrolled);
  }
  assert.equal(await page.evaluate(() => window.fixture.following()), false, 'the reader left the end');
  const steps = settling(QUESTIONS, { last: PICKS.at(-1), result: answers, order: 'reply first' });
  const frames = await page.evaluate((s, k) => window.fixture.run(s, k), steps, ['s1:u9']);
  const start = frames[0];
  assert.ok(start.rows['s1:u9'] !== null, 'the prompt above the card is in view');
  for (const [at, frame] of frames.entries()) {
    assert.equal(frame.following, false, `frame ${at}: the reader's place is kept`);
    assert.ok(frame.card, `frame ${at} (${where(frame)}): the card is drawn`);
    assert.ok(
      Math.abs(frame.rows['s1:u9'] - start.rows['s1:u9']) < 1,
      `frame ${at} (${where(frame)}): the prompt above moved ${frame.rows['s1:u9'] - start.rows['s1:u9']}px`
    );
    assert.ok(Math.abs(frame.card.top - start.card.top) < 1, `frame ${at} (${where(frame)}): the card's top moved`);
  }
  assertRecordOnAccept(frames, recordLines(QUESTIONS, PICKS), 'scrolled up');
  assert.deepEqual(errors, []);
});
