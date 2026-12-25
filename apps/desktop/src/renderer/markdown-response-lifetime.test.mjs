import test from 'node:test';
import assert from 'node:assert/strict';
import React, { act } from 'react';
import { installTestDom } from './test-support/test-dom.mjs';
import { parseMarkdownToHast } from './markdown-ast';
import {
  _failMarkdownParsersForTest,
  parseStreamingMarkdownAst,
  preloadSyncMarkdownParser,
  readCachedStreamingMarkdownAst,
  SYNC_MARKDOWN_PARSE_BUDGET_MS,
  SYNC_MARKDOWN_PARSE_MAX_UTF16_UNITS,
  syncMarkdownParserLoad,
  terminateIdleMarkdownWorker,
} from './markdown-worker-client';
import { _runIdleReclaimForTest } from './idle-reclaim';
import { MarkdownParseOffscreenContext, MarkdownResponse } from './MarkdownResponse';
import StreamingMarkdownBody from './StreamingMarkdownBody';
import { MarkdownSessionContext } from './MarkdownLink';
import {
  assertKept,
  heldLiveDocument,
  lostFrom,
  owedLetters,
  lettersShown,
  shownOf,
  shownTextOf,
  viewOf,
  waitingFrom,
} from './test-support/live-markdown-reveal.mjs';
import { TranscriptRow } from './transcript-row';
import { REVEAL_END_MS } from './use-transcript-text-reveal';

function installFakeMarkdownWorker(t) {
  const original = Object.getOwnPropertyDescriptor(globalThis, 'Worker');
  const sent = [];
  let activeWorker = null;
  Object.defineProperty(globalThis, 'Worker', {
    configurable: true,
    value: class FakeMarkdownWorker {
      handlers = new Map();
      constructor() {
        activeWorker = this;
      }
      addEventListener(type, listener) {
        this.handlers.set(type, listener);
      }
      postMessage(message) {
        sent.push(message);
      }
      terminate() {}
      reply(message) {
        const root = parseMarkdownToHast(message.text);
        this.handlers.get('message')?.({ data: { id: message.id, root } });
      }
    },
  });
  t.after(() => {
    while (activeWorker) {
      const pending = sent.find((item) => !item.replied);
      if (!pending) break;
      pending.replied = true;
      activeWorker.reply(pending);
    }
    terminateIdleMarkdownWorker();
    if (original) Object.defineProperty(globalThis, 'Worker', original);
    else delete globalThis.Worker;
  });
  return {
    sent,
    flushNext: () =>
      act(async () => {
        const message = sent.find((item) => !item.replied);
        if (!message || !activeWorker) return;
        message.replied = true;
        activeWorker.reply(message);
        await Promise.resolve();
      }),
  };
}

async function mount(t) {
  const { root, document } = installTestDom(t, { rootId: 'root' });
  const worker = installFakeMarkdownWorker(t);
  await preloadSyncMarkdownParser();
  const render = (text, streaming) =>
    act(async () => root.render(text === null ? null : React.createElement(MarkdownResponse, { text, streaming })));
  return { document, render, worker };
}

/** The text a reply shows, its runs of white space as one. */
const shownText = (document) => (document.querySelector('.markdown')?.textContent ?? '').replace(/\s+/g, ' ').trim();

test('cold parser: a streamed TranscriptRow completing its paragraph never shows less, after each worker answer', async (t) => {
  assert.equal(syncMarkdownParserLoad(), 'idle', 'parser starts cold before first preload');
  const { root, document } = installTestDom(t, { rootId: 'root' });
  const worker = installFakeMarkdownWorker(t);
  const liveText = 'Prefix live text';
  // The same paragraph, completed past the main-thread parse bound.
  const finalText = `${liveText} ${'alpha '.repeat(SYNC_MARKDOWN_PARSE_MAX_UTF16_UNITS / 2)}and the end of the reply.`;
  const observed = [];
  const record = (when) => {
    const text = shownText(document);
    observed.push(`${when}: ${text.length}`);
    return text;
  };
  const renderRow = (item) =>
    React.createElement(
      MarkdownSessionContext.Provider,
      { value: 'cold-session' },
      React.createElement(TranscriptRow, { item, revealKey: 'cold-session:c1', paced: false })
    );

  // Synchronous act commits while dynamic import('./markdown-ast') is still pending.
  act(() => {
    root.render(renderRow({ id: 'c1', kind: 'assistant', text: liveText, streaming: true }));
  });
  assert.notEqual(syncMarkdownParserLoad(), 'ready', 'parser is still cold during first commit');
  assert.equal(record('streaming'), liveText);

  act(() => {
    root.render(renderRow({ id: 'c1', kind: 'assistant', text: finalText, streaming: false }));
  });
  assert.notEqual(syncMarkdownParserLoad(), 'ready', 'parser is still cold when final snapshot arrives');
  // Unpaced, the ended reply shows whole at once: its text does not wait for the parser.
  const ended = record('ended');
  let longest = ended.length;
  assert.ok(ended.endsWith('and the end of the reply.'), 'the final text shows while the parser is cold');

  await act(async () => {
    await preloadSyncMarkdownParser();
  });
  assert.equal(syncMarkdownParserLoad(), 'ready');
  // Each worker answer on its own: an answer for older text never takes back what shows.
  for (let answer = 1; answer <= 8 && worker.sent.some((message) => !message.replied); answer += 1) {
    await worker.flushNext();
    const text = record(`answer ${answer}`);
    assert.ok(
      text.length >= longest && text.endsWith('and the end of the reply.'),
      `answer ${answer} took back shown text: ${observed.join(', ')}`
    );
    longest = text.length;
  }
  assert.equal(worker.sent.filter((message) => !message.replied).length, 0, 'every parse answered');
  assert.equal(document.querySelector('.markdown')?.classList.contains('streaming'), false, 'settled');
});

test('a streamed paragraph past the main-thread parse bound, completed longer before its parse returns, never shows less', async (t) => {
  const { root, document } = installTestDom(t, { rootId: 'root' });
  const worker = installFakeMarkdownWorker(t);
  await preloadSyncMarkdownParser();
  const streamed = `Opening ${'word '.repeat(900)}`;
  assert.ok(streamed.length > SYNC_MARKDOWN_PARSE_MAX_UTF16_UNITS, 'the open paragraph parses on the worker');
  const finalText = `${streamed}and it runs on to its closing words.`;
  const renderRow = (item) =>
    act(async () =>
      root.render(
        React.createElement(
          MarkdownSessionContext.Provider,
          { value: 'regrow-session' },
          React.createElement(TranscriptRow, { item, revealKey: 'regrow-session:g1', paced: false })
        )
      )
    );

  await renderRow({ id: 'g1', kind: 'assistant', text: streamed, streaming: true });
  assert.ok(worker.sent.length > 0, 'the open paragraph went to the worker');
  await renderRow({ id: 'g1', kind: 'assistant', text: finalText, streaming: false });
  const observed = [];
  let longest = shownText(document).length;
  observed.push(`ended: ${longest}`);
  assert.ok(shownText(document).endsWith('closing words.'), 'the final text shows at once');
  for (let answer = 1; answer <= 8 && worker.sent.some((message) => !message.replied); answer += 1) {
    await worker.flushNext();
    const text = shownText(document);
    observed.push(`answer ${answer}: ${text.length}`);
    assert.ok(
      text.length >= longest && text.endsWith('closing words.'),
      `answer ${answer} took back shown text: ${observed.join(', ')}`
    );
    longest = text.length;
  }
  assert.equal(document.querySelector('.markdown')?.classList.contains('streaming'), false, 'settled');
});

test('a paced paragraph parsed just under the main-thread bound and completed past it shows all of it within REVEAL_END_MS, its parses held', async (t) => {
  const { root, document } = installTestDom(t, { rootId: 'root' });
  const worker = installFakeMarkdownWorker(t);
  await preloadSyncMarkdownParser();
  const streamed = `Opening ${'word '.repeat(816)}`;
  assert.ok(streamed.length < SYNC_MARKDOWN_PARSE_MAX_UTF16_UNITS, 'the streamed paragraph parses in the render');
  const finalText = `${streamed}and the paragraph runs on past the bound to its closing words.`;
  assert.ok(finalText.length > SYNC_MARKDOWN_PARSE_MAX_UTF16_UNITS, 'the completed paragraph parses on the worker');
  let now = 60_000;
  t.mock.method(performance, 'now', () => now);
  t.mock.timers.enable({ apis: ['setTimeout'] });
  const advance = async (ms) => {
    for (let at = 0; at < ms; at += 1) {
      now += 1;
      await act(async () => t.mock.timers.tick(1));
    }
  };
  const renderRow = (item) =>
    act(async () =>
      root.render(
        React.createElement(
          MarkdownSessionContext.Provider,
          { value: 'bound-session' },
          React.createElement(TranscriptRow, { item, revealKey: 'bound-session:p1', paced: true })
        )
      )
    );

  await renderRow({ id: 'p1', kind: 'assistant', text: streamed, streaming: true });
  await advance(100);
  assert.ok(document.querySelector('.markdown p:not(.markdown-plain)'), 'the streamed paragraph shows parsed');
  await renderRow({ id: 'p1', kind: 'assistant', text: finalText, streaming: false });
  await advance(REVEAL_END_MS + 16);
  assert.equal(worker.sent.filter((message) => message.replied).length, 0, 'no worker parse has answered');
  assert.ok(
    shownText(document).endsWith('to its closing words.'),
    `all of it shows ${REVEAL_END_MS + 16} ms after the completion: …${shownText(document).slice(-60)}`
  );
});

test('a settled reply too long for the parse cache shows its parse once the worker answers', async (t) => {
  const { document, render, worker } = await mount(t);
  const text = `## Long reply\n\n${'word '.repeat(30_000)}`;
  assert.ok(text.length > 128 * 1024, 'past what the parse cache keeps of one text');
  await render(text, false);
  assert.ok(document.querySelector('[data-transcript-pending]'), 'pending while the worker parse is in flight');
  assert.equal(worker.sent.length, 1, 'one off-main-thread worker parse dispatched');
  await worker.flushNext();
  assert.equal(document.querySelector('[data-transcript-pending]'), null, 'nothing is left pending');
  assert.equal(document.querySelector('h2')?.textContent, 'Long reply');
});

test('a reply unmounted while it streams runs none of its live parses still waiting', async (t) => {
  const { render, worker } = await mount(t);
  // One open block past the main-thread bound: each of its parses runs off-main-thread, one at a time.
  const open = `Streaming ${'word '.repeat(SYNC_MARKDOWN_PARSE_MAX_UTF16_UNITS / 4)}`;
  const before = worker.sent.length;
  await render(open, true);
  await render(`${open}more`, true);
  assert.equal(worker.sent.length, before + 1, 'the newer parse waits for the one out');
  await render(null);
  await worker.flushNext();
  assert.equal(worker.sent.length, before + 1, 'the waiting parse is never started');
});

test('a long streamed reply keeps its streamed render while resolving the final AST off-thread', async (t) => {
  const { document, render, worker } = await mount(t);
  const body = Array.from({ length: 120 }, (_, index) => `Paragraph ${index}: ${'alpha '.repeat(8)}`).join('\n\n');
  const streamed = `## Streamed Heading\n\n${body}`;
  const finalText = `${streamed}\n\nFinal **settled** line.`;
  assert.ok(finalText.length > SYNC_MARKDOWN_PARSE_MAX_UTF16_UNITS, 'exceeds sync parse bound');

  await render(streamed, true);
  assert.equal(document.querySelector('h2')?.textContent, 'Streamed Heading');
  const sentBeforeEnd = worker.sent.length;

  await render(finalText, false);
  assert.equal(
    document.querySelector('[data-transcript-pending]')?.hidden,
    true,
    'marks the final parse pending without a visible placeholder'
  );
  assert.equal(document.querySelector('h2')?.textContent, 'Streamed Heading', 'streamed heading remains visible');
  assert.equal(document.querySelector('strong'), null, 'final AST has not been synchronously parsed on main thread');
  assert.equal(worker.sent.length, sentBeforeEnd + 1, 'dispatches final full parse to worker host');
  assert.equal(worker.sent.at(-1).text, finalText);

  await worker.flushNext();
  assert.equal(document.querySelector('[data-transcript-pending]'), null, 'the final parse is no longer pending');
  assert.equal(document.querySelector('strong')?.textContent, 'settled', 'swaps in resolved worker AST');
});

test('a streamed TranscriptRow ending past the 128 KiB AST cache bound hands off its parsed AST without a second worker parse', async (t) => {
  const { root, document } = installTestDom(t, { rootId: 'root' });
  const worker = installFakeMarkdownWorker(t);
  await preloadSyncMarkdownParser();
  const finalText = `## Uncached Long Reply\n\n${'word '.repeat(30_000)}`;
  assert.ok(finalText.length > 128 * 1024, 'exceeds AST cache per-entry cap');
  const renderRow = (item) =>
    act(async () =>
      root.render(
        React.createElement(
          MarkdownSessionContext.Provider,
          { value: 'big-session' },
          React.createElement(TranscriptRow, { item, revealKey: 'big-session:b1', paced: false })
        )
      )
    );

  await renderRow({ id: 'b1', kind: 'assistant', text: '## Start\n\nHello', streaming: true });
  const sentBeforeEnd = worker.sent.length;

  await renderRow({ id: 'b1', kind: 'assistant', text: finalText, streaming: false });
  assert.equal(worker.sent.length, sentBeforeEnd + 1, 'dispatches one off-thread parse for the >128 KiB final text');
  assert.equal(worker.sent.at(-1).text, finalText);

  await worker.flushNext();
  assert.equal(
    worker.sent.filter((message) => message.text === finalText).length,
    1,
    'MarkdownResponse reuses the preparsed AST instead of triggering a second worker parse'
  );
  assert.equal(document.querySelector('h2')?.textContent, 'Uncached Long Reply');
  assert.equal(document.querySelector('.markdown')?.classList.contains('streaming'), false);
  assert.equal(document.querySelector('[data-transcript-pending]'), null);
});

test('a long paced reply ending while its whole parse runs off-thread shows all its text within REVEAL_END_MS of the completion, the parse time included', async (t) => {
  const { root, document } = installTestDom(t, { rootId: 'root' });
  const worker = installFakeMarkdownWorker(t);
  await preloadSyncMarkdownParser();
  const body = Array.from({ length: 120 }, (_, index) => `Paragraph ${index}: ${'alpha '.repeat(8)}`).join('\n\n');
  const streamed = `## Streamed Heading\n\n${body}`;
  const finalText = `${streamed}\n\nThe closing line comes with the completion and says the last thing.`;
  assert.ok(finalText.length > SYNC_MARKDOWN_PARSE_MAX_UTF16_UNITS, 'the whole parse runs off-thread');
  let now = 50_000;
  t.mock.method(performance, 'now', () => now);
  t.mock.timers.enable({ apis: ['setTimeout'] });
  // Every parse is answered but the whole reply's: that one stays in flight past the deadline.
  const answerOthers = async () => {
    for (const message of worker.sent) {
      if (message.replied || message.text === finalText) continue;
      await worker.flushNext();
    }
  };
  const advance = async (ms) => {
    for (let at = 0; at < ms; at += 1) {
      now += 1;
      await act(async () => t.mock.timers.tick(1));
      await answerOthers();
    }
  };
  const renderRow = (item) =>
    act(async () =>
      root.render(
        React.createElement(
          MarkdownSessionContext.Provider,
          { value: 'deadline-session' },
          React.createElement(TranscriptRow, { item, revealKey: 'deadline-session:d1', paced: true })
        )
      )
    );

  await renderRow({ id: 'd1', kind: 'assistant', text: streamed, streaming: true });
  await advance(100);
  assert.match(document.querySelector('.markdown')?.textContent ?? '', /Paragraph 119/, 'the streamed text shows');

  await renderRow({ id: 'd1', kind: 'assistant', text: finalText, streaming: false });
  const completedAt = now;
  await advance(REVEAL_END_MS + 16);
  const finalParse = worker.sent.find((message) => message.text === finalText);
  assert.ok(finalParse && !finalParse.replied, 'the whole parse is still in flight');
  assert.match(
    document.querySelector('.markdown')?.textContent ?? '',
    /says the last thing\./,
    `all of the reply shows ${now - completedAt} ms after its completion`
  );

  await worker.flushNext();
  await advance(400);
  assert.equal(
    document.querySelector('.markdown')?.classList.contains('streaming'),
    false,
    'settled once its parse lands'
  );
  assert.match(document.querySelector('.markdown')?.textContent ?? '', /says the last thing\./);
});

test('a settled coding reply does not shrink back to lastStreamingText or lose its Completed footer after idle AST cache reclaim', async (t) => {
  const { root, document } = installTestDom(t, { rootId: 'root' });
  const worker = installFakeMarkdownWorker(t);
  await preloadSyncMarkdownParser();
  const shortLive = 'Hello';
  const finalText = `## Cached Long Reply\n\n${'word '.repeat(1_200)}`;
  assert.ok(finalText.length > SYNC_MARKDOWN_PARSE_MAX_UTF16_UNITS, 'exceeds sync parse cap');
  assert.ok(finalText.length < 128 * 1024, 'fits in AST cache');

  // Pre-populate AST cache so settlement hits the cache directly without setting resolvedFinal.
  const cachedPromise = parseStreamingMarkdownAst(finalText);
  await worker.flushNext();
  await cachedPromise;
  assert.ok(readCachedStreamingMarkdownAst(finalText), 'final AST is cached before settlement');

  const completion = { id: 'td-reclaim', kind: 'turndone', status: 'complete', elapsedMs: 1_500 };
  const renderRow = (item, extra = {}) =>
    act(async () =>
      root.render(
        React.createElement(
          MarkdownSessionContext.Provider,
          { value: 'reclaim-session' },
          React.createElement(TranscriptRow, {
            item,
            completion: item.streaming ? undefined : completion,
            revealKey: 'reclaim-session:r1',
            paced: false,
            ...extra,
          })
        )
      )
    );

  await renderRow({ id: 'r1', kind: 'assistant', text: shortLive, streaming: true });
  await renderRow({ id: 'r1', kind: 'assistant', text: finalText, streaming: false });
  assert.equal(document.querySelector('h2')?.textContent, 'Cached Long Reply');
  assert.equal(document.querySelector('.markdown')?.classList.contains('streaming'), false);
  assert.ok(document.querySelector('.response-footer'), 'Completed footer shown at settlement');
  const settledLength = (document.querySelector('.markdown')?.textContent ?? '').length;
  assert.ok(settledLength > 4_000, 'full settled text is rendered');

  // Reclaim clears the global AST cache; a subsequent rerender with unchanged text must stay settled.
  _runIdleReclaimForTest();
  assert.equal(readCachedStreamingMarkdownAst(finalText), null, 'AST cache reclaimed');
  const sentBeforeRerender = worker.sent.length;
  await renderRow({ id: 'r1', kind: 'assistant', text: finalText, streaming: false }, { showTime: false });

  assert.equal(
    (document.querySelector('.markdown')?.textContent ?? '').length,
    settledLength,
    'full reply stays intact without shrinking back to lastStreamingText'
  );
  assert.equal(document.querySelector('.markdown')?.classList.contains('streaming'), false);
  assert.ok(document.querySelector('.response-footer'), 'Completed footer remains visible after cache reclaim');
  assert.equal(worker.sent.length, sentBeforeRerender, 'no redundant worker parse dispatched on unchanged text');
});

test('a non-fenced streaming tail crossing the 64 KiB cap stays visible instead of collapsing to empty', async (t) => {
  const { document, render, worker } = await mount(t);
  const { MAX_STREAMING_UNSTABLE_MARKDOWN_CHARS } = await import('./streaming-markdown');
  // Start just above sync parse bound (so worker parse is pending, no tail AST landed yet)
  // and grow past the 64 KiB live parse cutoff without closing the paragraph.
  const beforeCap = `Paragraph start ${'word '.repeat(SYNC_MARKDOWN_PARSE_MAX_UTF16_UNITS / 2)}`;
  assert.ok(beforeCap.length > SYNC_MARKDOWN_PARSE_MAX_UTF16_UNITS);
  assert.ok(beforeCap.length < MAX_STREAMING_UNSTABLE_MARKDOWN_CHARS);
  await render(beforeCap, true);
  assert.ok(document.querySelector('p.markdown-plain'), 'waiting prose renders before the 64 KiB cap');
  const sentBeforeCap = worker.sent.length;

  const pastCap = `${beforeCap}${'more '.repeat(Math.ceil((MAX_STREAMING_UNSTABLE_MARKDOWN_CHARS - beforeCap.length + 512) / 5))}`;
  assert.ok(pastCap.length > MAX_STREAMING_UNSTABLE_MARKDOWN_CHARS);
  await render(pastCap, true);
  const plain = document.querySelector('p.markdown-plain');
  assert.ok(plain, 'non-fenced tail stays visible past the 64 KiB parse cap');
  assert.ok(plain.textContent.length >= pastCap.trimEnd().length, 'full waiting text remains rendered');
  assert.equal(document.querySelector('[data-transcript-pending]'), null, 'capped tail stops awaiting live parse');
  assert.equal(worker.sent.length, sentBeforeCap, 'no new live parse work dispatched past 64 KiB');
});

test('an initially empty blockquote tail crossing 64 KiB falls back to visible waiting prose instead of dropping to empty', async (t) => {
  const { document, render } = await mount(t);
  await render('Intro\n\n> ', true);
  assert.equal(document.querySelector('p')?.textContent, 'Intro');

  const hugeTail = `Intro\n\n> ${'word '.repeat(14_000)}`;
  assert.ok(hugeTail.length > 70_000);
  await render(hugeTail, true);
  const plain = document.querySelector('p.markdown-plain');
  assert.ok(plain, 'non-fenced tail stays visible after an initially empty blockquote parse crosses 64 KiB');
  assert.ok(plain.textContent.length >= 70_000, 'full 70k tail text remains rendered');
});

test('MarkdownDocumentView normalizes leading-whitespace slotKeys and preserves the outer DOM box across waiting-to-parsed swaps', async (t) => {
  const { root, document } = installTestDom(t, { rootId: 'root' });
  const { MarkdownDocumentView } = await import('./MarkdownDocumentView');
  const { LiveMarkdownDocument, markdownPagesOf, unitsOf } = await import('./markdown-document');
  const { SYNC_MARKDOWN_PARSE_MAX_UTF16_UNITS } = await import('./markdown-worker-client');
  installFakeMarkdownWorker(t);

  // Leading whitespace: waiting unit and parsed AST unit share the same normalized slotKey.
  const paddedSource = `  plain **prose** ${'w'.repeat(SYNC_MARKDOWN_PARSE_MAX_UTF16_UNITS)}`;
  const liveDoc = new LiveMarkdownDocument(() => {});
  const waitingPages = liveDoc.update(paddedSource);
  let waitingLeaf = waitingPages;
  while (waitingLeaf && 'items' in waitingLeaf) waitingLeaf = waitingLeaf.items[0];
  const parsedAst = parseMarkdownToHast(paddedSource);
  const parsedUnits = unitsOf(parsedAst, 0, 0, paddedSource.length);
  assert.equal(waitingLeaf.slotKey, '@2', 'waiting unit normalizes slotKey past leading spaces');
  assert.equal(parsedUnits[0].slotKey, '@2', 'parsed unit starts at the same content offset');

  await act(async () =>
    root.render(
      React.createElement(MarkdownDocumentView, {
        root: markdownPagesOf([waitingLeaf]),
        copyControl: () => null,
      })
    )
  );
  const outerBefore = document.querySelector('.markdown-unit');
  assert.ok(outerBefore, 'renders stable outer unit box while waiting');
  assert.ok(outerBefore.querySelector('p.markdown-plain'), 'shows waiting prose inside outer unit');

  await act(async () =>
    root.render(
      React.createElement(MarkdownDocumentView, {
        root: markdownPagesOf(parsedUnits),
        copyControl: () => null,
      })
    )
  );
  const outerAfter = document.querySelector('.markdown-unit');
  assert.equal(outerAfter, outerBefore, 'outer DOM box stays connected and identical across UnitWaiting -> UnitBody');
  assert.equal(outerAfter.isConnected, true);
  assert.equal(outerAfter.querySelector('strong')?.textContent, 'prose');

  const initialAst = parseMarkdownToHast('First **version**');
  const initialUnits = unitsOf(initialAst, 0, 0, 'First **version**'.length);
  assert.equal(initialUnits[0].slotKey, '@0');

  await act(async () =>
    root.render(
      React.createElement(MarkdownDocumentView, {
        root: markdownPagesOf(initialUnits),
        copyControl: () => null,
      })
    )
  );
  const outerForRoleSwap = document.querySelector('.markdown-unit');
  const strong = document.querySelector('strong');
  assert.equal(strong?.textContent, 'version');

  // Waiting unit at the same source position must keep the prior parsed block visible.
  await act(async () =>
    root.render(
      React.createElement(MarkdownDocumentView, {
        root: markdownPagesOf([
          {
            key: 'wait@0',
            slotKey: '@0',
            node: null,
            from: 0,
            held: false,
            text: '## Heading replacement',
            pending: true,
          },
        ]),
        copyControl: () => null,
      })
    )
  );
  assert.equal(
    document.querySelector('.markdown-unit'),
    outerForRoleSwap,
    'outer box stays mounted while awaiting replacement'
  );
  assert.equal(document.querySelector('strong'), strong, 'prior parsed block stays mounted while replacement parses');
  assert.equal(document.querySelector('p.markdown-plain'), null, 'does not downgrade to raw plain text');
  assert.ok(document.querySelector('[data-transcript-pending]'), 'marks replacement parse pending');

  // Replacement AST with a different role at the same offset swaps in cleanly.
  const nextAst = parseMarkdownToHast('## Heading replacement');
  const nextUnits = unitsOf(nextAst, 0, 0, '## Heading replacement'.length);
  assert.equal(nextUnits[0].slotKey, '@0');
  await act(async () =>
    root.render(
      React.createElement(MarkdownDocumentView, {
        root: markdownPagesOf(nextUnits),
        copyControl: () => null,
      })
    )
  );
  assert.equal(document.querySelector('.markdown-unit'), outerForRoleSwap, 'outer box stays identical on role swap');
  assert.equal(document.querySelector('h2')?.textContent, 'Heading replacement');
  assert.equal(document.querySelector('[data-transcript-pending]'), null);
});

test('text shown as its waiting fallback does not fade in again when its parse lands; only text new with the parse fades', async (t) => {
  const { root, document } = installTestDom(t, { rootId: 'root' });
  const { MarkdownDocumentView } = await import('./MarkdownDocumentView');
  const { markdownPagesOf, unitsOf } = await import('./markdown-document');
  const { StreamFadeTimeline } = await import('./markdown-stream-fade');
  // No time passes: a word is unwrapped once its fade is over, by the clock and by a timer.
  t.mock.method(performance, 'now', () => 0);
  t.mock.timers.enable({ apis: ['setTimeout'] });
  const timeline = new StreamFadeTimeline();
  const shown = 'Already **shown** words.';
  const grown = `${shown} Then new ones.`;
  const view = (units) =>
    React.createElement(MarkdownDocumentView, {
      root: markdownPagesOf(units),
      fadeTimeline: timeline,
      copyControl: () => null,
    });
  const pass = (text) => {
    const read = timeline.read(text, performance.now());
    timeline.commit(read);
  };

  pass(shown);
  const waiting = { key: 'wait@0', slotKey: '@0', node: null, base: 0, from: 0, end: shown.length, held: false };
  await act(async () => root.render(view([{ ...waiting, text: shown, pending: true }])));
  assert.ok(document.querySelector('p.markdown-plain'), 'the text shows as its fallback while its parse is pending');

  pass(grown);
  await act(async () => root.render(view(unitsOf(parseMarkdownToHast(grown), 0, 0, grown.length))));
  assert.equal(document.querySelector('strong')?.textContent, 'shown', 'the parse landed');
  const fading = [...document.querySelectorAll('[data-stream-fade]')].map((node) => node.textContent).join('');
  assert.doesNotMatch(fading, /Already|shown|words/, 'text the fallback showed does not fade again');
  assert.match(fading, /Then new ones/, 'text new with the parse fades in');
});

test('a nonempty prior tail AST growing past the 64 KiB cap shows current tail text instead of freezing on the stale partial AST', async (t) => {
  const { document, render } = await mount(t);
  await render('Start', true);
  assert.equal(document.querySelector('p')?.textContent, 'Start', 'initial tail AST renders Start');

  const extended = `Start ${'x'.repeat(70_003)}`;
  assert.equal(extended.length, 70_009);
  await render(extended, true);
  const plain = document.querySelector('p.markdown-plain');
  assert.ok(plain, 'capped tail replaces stale partial AST with current tail text');
  assert.equal(plain.textContent.length, extended.length, 'full 70,009-char tail is visible');
  assert.equal(
    document.querySelector('[data-transcript-pending]'),
    null,
    'no pending marker once live parse is capped'
  );

  const outerAtCap = document.querySelector('.markdown-unit');
  const extendedMore = `${extended} tail`;
  await render(extendedMore, true);
  assert.equal(document.querySelector('.markdown-unit'), outerAtCap, 'subsequent capped chunks update in place');
  assert.equal(document.querySelector('p.markdown-plain')?.textContent.length, extendedMore.length);
});

test('indented code blocks with 4 spaces or a tab keep identical slotKey and outer DOM box from waiting to parsed', async (t) => {
  const { root, document } = installTestDom(t, { rootId: 'root' });
  const { MarkdownDocumentView } = await import('./MarkdownDocumentView');
  const { LiveMarkdownDocument, markdownPagesOf, unitsOf } = await import('./markdown-document');
  const { SYNC_MARKDOWN_PARSE_MAX_UTF16_UNITS } = await import('./markdown-worker-client');
  installFakeMarkdownWorker(t);

  for (const [label, prefix] of [
    ['4-space indented code block', '    '],
    ['tab-indented code block', '\t'],
  ]) {
    const source = `${prefix}const value = "${'a'.repeat(SYNC_MARKDOWN_PARSE_MAX_UTF16_UNITS)}";`;
    const liveDoc = new LiveMarkdownDocument(() => {});
    const waitingPages = liveDoc.update(source);
    let waitingLeaf = waitingPages;
    while (waitingLeaf && 'items' in waitingLeaf) waitingLeaf = waitingLeaf.items[0];
    const parsedAst = parseMarkdownToHast(source);
    const parsedUnits = unitsOf(parsedAst, 0, 0, source.length);
    assert.equal(waitingLeaf.slotKey, '@0', `${label}: waiting slotKey starts at indentation offset @0`);
    assert.equal(parsedUnits[0].slotKey, '@0', `${label}: parsed slotKey starts at indentation offset @0`);

    await act(async () =>
      root.render(
        React.createElement(MarkdownDocumentView, {
          root: markdownPagesOf([waitingLeaf]),
          copyControl: () => null,
        })
      )
    );
    const outerBefore = document.querySelector('.markdown-unit');
    assert.ok(outerBefore, `${label}: renders outer unit while waiting`);

    await act(async () =>
      root.render(
        React.createElement(MarkdownDocumentView, {
          root: markdownPagesOf(parsedUnits),
          copyControl: () => null,
        })
      )
    );
    const outerAfter = document.querySelector('.markdown-unit');
    assert.equal(outerAfter, outerBefore, `${label}: outer DOM box stays identical on parse completion`);
    assert.ok(outerAfter.querySelector('pre code'), `${label}: renders parsed indented code block`);
    await act(async () => root.render(null));
  }
});

test('a top-level raw-HTML block keeps its unit key from a tail parse to the whole parse', async () => {
  const { unitsOf } = await import('./markdown-document');
  const source = 'Intro.\n\n<div>raw</div>\n';
  const start = source.indexOf('<div>');
  const htmlKey = (units) => units.find((unit) => unit.node?.type === 'text' && unit.node.value.includes('<div>'))?.key;
  const whole = htmlKey(unitsOf(parseMarkdownToHast(source), 0, 0, source.length));
  const tail = htmlKey(unitsOf(parseMarkdownToHast(source.slice(start)), start, start, source.length));
  assert.equal(whole, `text@${start}`);
  assert.equal(tail, whole, 'the settled parse finds the live unit by its key');
});

test('offscreen MarkdownResponse rows preserve the main-thread sync parse budget for visible rows mounted after them', async (t) => {
  const { root, document } = installTestDom(t, { rootId: 'root' });
  const worker = installFakeMarkdownWorker(t);
  await preloadSyncMarkdownParser();
  const offscreenText = Array.from({ length: 4 }, (_, i) => `**offscreen-${i}** ${'a'.repeat(3500)}`);
  const visibleText = '**visible-tail-row** rendered synchronously';

  await act(async () => {
    root.render(
      React.createElement(
        'div',
        null,
        ...offscreenText.map((text, index) =>
          React.createElement(
            MarkdownParseOffscreenContext.Provider,
            { key: `off-${index}`, value: true },
            React.createElement(
              'div',
              { 'data-role': 'offscreen' },
              React.createElement(MarkdownResponse, { text, streaming: false })
            )
          )
        ),
        React.createElement(
          MarkdownParseOffscreenContext.Provider,
          { value: false },
          React.createElement(
            'div',
            { 'data-role': 'visible' },
            React.createElement(MarkdownResponse, { text: visibleText, streaming: false })
          )
        )
      )
    );
  });

  const visibleNode = document.querySelector('[data-role="visible"]');
  assert.equal(
    visibleNode.querySelector('[data-transcript-pending]'),
    null,
    'visible row parses synchronously instead of falling behind offscreen rows'
  );
  assert.equal(visibleNode.querySelector('strong')?.textContent, 'visible-tail-row');
  assert.equal(
    document.querySelectorAll('[data-role="offscreen"] [data-transcript-pending]').length,
    offscreenText.length,
    'uncached offscreen rows defer to the worker instead of spending sync parse budget'
  );
  await act(async () => {
    await Promise.resolve();
  });
  assert.equal(worker.sent.length, 1, 'offscreen rows serialize on the worker one at a time');
  while (worker.sent.some((message) => !message.replied)) {
    await worker.flushNext();
  }
  assert.equal(
    document.querySelectorAll('[data-role="offscreen"] [data-transcript-pending]').length,
    0,
    'all offscreen rows finish resolving through the worker queue'
  );
  await act(async () => root.render(null));
});

test('a row its entry mounts parses in that commit whatever its length, outside the frame budget; offscreen rows still go to the worker', async (t) => {
  const { root, document } = installTestDom(t, { rootId: 'root' });
  const worker = installFakeMarkdownWorker(t);
  await preloadSyncMarkdownParser();
  const entryText = `**entry-long** ${'e'.repeat(5 * SYNC_MARKDOWN_PARSE_MAX_UTF16_UNITS)}`;
  const visibleText = '**visible-short** after the entry row';
  const normalOffscreenText = `**normal-below** ${'n'.repeat(SYNC_MARKDOWN_PARSE_MAX_UTF16_UNITS + 64)}`;

  await act(async () => {
    root.render(
      React.createElement(
        'div',
        null,
        React.createElement(
          MarkdownParseOffscreenContext.Provider,
          { value: 'entry' },
          React.createElement(
            'div',
            { 'data-role': 'entry' },
            React.createElement(MarkdownResponse, { text: entryText, streaming: false })
          )
        ),
        React.createElement(
          MarkdownParseOffscreenContext.Provider,
          { value: true },
          React.createElement(
            'div',
            { 'data-role': 'normal' },
            React.createElement(MarkdownResponse, { text: normalOffscreenText, streaming: false })
          )
        ),
        React.createElement(
          MarkdownParseOffscreenContext.Provider,
          { value: false },
          React.createElement(
            'div',
            { 'data-role': 'visible' },
            React.createElement(MarkdownResponse, { text: visibleText, streaming: false })
          )
        )
      )
    );
  });

  const entryNode = document.querySelector('[data-role="entry"]');
  assert.equal(entryNode.querySelector('[data-transcript-pending]'), null, 'the entry row is parsed in the commit');
  assert.equal(entryNode.querySelector('strong')?.textContent, 'entry-long');
  const visibleNode = document.querySelector('[data-role="visible"]');
  assert.equal(
    visibleNode.querySelector('[data-transcript-pending]'),
    null,
    'the frame budget is left to visible rows'
  );
  assert.deepEqual(
    worker.sent.map((message) => message.text),
    [normalOffscreenText],
    'only the offscreen row goes to the worker'
  );
  await worker.flushNext();
  assert.equal(document.querySelectorAll('[data-transcript-pending]').length, 0);
  await act(async () => root.render(null));
});

test('a reply whose page parser throws in the commit that shows it renders its text instead of failing the render', async (t) => {
  const { root, document } = installTestDom(t, { rootId: 'root' });
  installFakeMarkdownWorker(t);
  await preloadSyncMarkdownParser();
  _failMarkdownParsersForTest(true);
  t.after(() => _failMarkdownParsersForTest(false));
  const texts = { entry: '**entry** reply', ended: '**ended** reply', body: '**body** reply' };
  const copyControl = () => null;
  await act(async () => {
    root.render(
      React.createElement(
        'div',
        null,
        React.createElement(
          MarkdownParseOffscreenContext.Provider,
          { value: 'entry' },
          React.createElement(
            'div',
            { 'data-role': 'entry' },
            React.createElement(MarkdownResponse, { text: texts.entry, streaming: false })
          ),
          React.createElement(
            'div',
            { 'data-role': 'body' },
            React.createElement(StreamingMarkdownBody, { text: texts.body, copyControl })
          )
        ),
        React.createElement(
          MarkdownParseOffscreenContext.Provider,
          { value: false },
          React.createElement(
            'div',
            { 'data-role': 'ended' },
            React.createElement(MarkdownResponse, { text: texts.ended, streaming: false })
          )
        )
      )
    );
  });
  // The page's parse threw: each reply waits on the parse off the commit, which ends as the plain text.
  await act(async () => {
    for (let turn = 0; turn < 4; turn += 1) await Promise.resolve();
  });
  for (const [role, text] of Object.entries(texts)) {
    const node = document.querySelector(`[data-role="${role}"]`);
    assert.equal(node.querySelector('[data-transcript-pending]'), null, `${role}: nothing left pending`);
    assert.equal(node.textContent, text, `${role}: its text shows as it is`);
  }
  await act(async () => root.render(null));
});

test('an entry parse of a text whose worker parse is still queued answers it: the worker never runs it', async (t) => {
  const { root, document } = installTestDom(t, { rootId: 'root' });
  const worker = installFakeMarkdownWorker(t);
  await preloadSyncMarkdownParser();
  const busy = `**busy** ${'b'.repeat(SYNC_MARKDOWN_PARSE_MAX_UTF16_UNITS + 8)}`;
  const queued = `**queued** ${'q'.repeat(SYNC_MARKDOWN_PARSE_MAX_UTF16_UNITS + 8)}`;
  const first = parseStreamingMarkdownAst(busy, true, 'high');
  const waiting = parseStreamingMarkdownAst(queued, true, 'normal');
  assert.deepEqual(
    worker.sent.map((message) => message.text),
    [busy],
    'one parse runs on the worker, the other waits'
  );
  await act(async () =>
    root.render(
      React.createElement(
        MarkdownParseOffscreenContext.Provider,
        { value: 'entry' },
        React.createElement(MarkdownResponse, { text: queued, streaming: false })
      )
    )
  );
  assert.equal(document.querySelector('strong')?.textContent, 'queued', 'the entry row is parsed in its commit');
  assert.equal((await waiting).children.length > 0, true, 'the queued parse is answered by the entry parse');
  await worker.flushNext();
  await first;
  assert.deepEqual(
    worker.sent.map((message) => message.text),
    [busy],
    'the text the entry parsed is never sent to the worker'
  );
  await act(async () => root.render(null));
});

test('a body past the parse cache bound that its entry parsed is not parsed again when the entry ends', async (t) => {
  const { root, document } = installTestDom(t, { rootId: 'root' });
  const worker = installFakeMarkdownWorker(t);
  await preloadSyncMarkdownParser();
  const text = `## Past the cache\n\n${'word '.repeat(30_000)}`;
  assert.ok(text.length > 128 * 1024, 'past what the parse cache keeps of one text');
  const copyControl = () => null;
  const renderIn = (mode) =>
    act(async () =>
      root.render(
        React.createElement(
          MarkdownParseOffscreenContext.Provider,
          { value: mode },
          React.createElement(StreamingMarkdownBody, { text, copyControl })
        )
      )
    );
  await renderIn('entry');
  assert.equal(document.querySelector('h2')?.textContent, 'Past the cache', 'parsed in the entry commit');
  await renderIn(false);
  await act(async () => {
    await Promise.resolve();
  });
  assert.equal(document.querySelector('h2')?.textContent, 'Past the cache', 'the parse stays');
  assert.deepEqual(worker.sent, [], 'no second parse goes to the worker');
  await act(async () => root.render(null));
});

test('a parsed paragraph completed past the main-thread bound shows its punctuated close with the update, its parse held', async (t) => {
  const { document, render, worker } = await mount(t);
  const streamed = `Opening ${'word '.repeat(812)}`;
  assert.ok(streamed.length < SYNC_MARKDOWN_PARSE_MAX_UTF16_UNITS, 'the streamed paragraph parses in the render');
  await render(streamed, true);
  assert.ok(document.querySelector('.markdown p:not(.markdown-plain)'), 'the streamed paragraph shows parsed');
  const completed = `${streamed}${'and then more words, '.repeat(12)}until it is Done!`;
  assert.ok(completed.length > SYNC_MARKDOWN_PARSE_MAX_UTF16_UNITS, 'the completed paragraph parses on the worker');
  await render(completed, true);
  assert.equal(worker.sent.filter((message) => message.replied).length, 0, 'no worker parse has answered');
  assert.ok(
    shownText(document).endsWith('until it is Done!'),
    `the close shows at once: …${shownText(document).slice(-60)}`
  );
});

test('an open paragraph past the bound, grown before its first parse lands, keeps its new words when that older parse lands', async (t) => {
  const { document, render, worker } = await mount(t);
  const open = `Opening ${'word '.repeat(900)}`;
  await render(open, true);
  assert.ok(document.querySelector('p.markdown-plain'), 'it waits for its parse as plain text');
  assert.equal(worker.sent.length, 1, 'its parse went to the worker');
  await render(`${open}and it works!`, true);
  const observed = [];
  const check = (when) => {
    const text = shownText(document);
    observed.push(`${when}: …${text.slice(-20)}`);
    assert.ok(text.endsWith('and it works!'), observed.join(', '));
  };
  check('grown');
  for (let answer = 1; answer <= 4 && worker.sent.some((message) => !message.replied); answer += 1) {
    await worker.flushNext();
    check(`answer ${answer}`);
  }
});

test('a parsed paragraph grown past the bound and followed by the next one before its parse lands keeps its words', async (t) => {
  const { document, render, worker } = await mount(t);
  const parsed = `Opening ${'word '.repeat(812)}`;
  await render(parsed, true);
  const grown = `${parsed}and then some plain closing words`;
  await render(grown, true);
  const observed = [];
  const check = (when) => {
    const text = shownText(document);
    observed.push(`${when}: …${text.slice(-48)}`);
    assert.ok(text.includes('and then some plain closing words'), observed.join(', '));
  };
  check('grown');
  await render(`${grown}\n\nNext paragraph`, true);
  check('next paragraph');
  assert.ok(shownText(document).endsWith('Next paragraph'));
  for (let answer = 1; answer <= 6 && worker.sent.some((message) => !message.replied); answer += 1) {
    await worker.flushNext();
    check(`answer ${answer}`);
  }
});

/** Renders each of `steps` (a text to stream, or 'answer' for the next worker answer) and asserts after each that the
 *  reply keeps all it showed and shows all it owes; returns what it shows at the end. */
async function streamKeeping(t, steps) {
  const { document, render, worker } = await mount(t);
  let before = [];
  let delivered = '';
  const check = (when) => {
    const shown = shownOf(document.querySelector('.markdown'));
    assertKept(before, shown, when);
    before = shown;
    const owed = owedLetters(delivered);
    const at = lettersShown(owed, shownTextOf(shown));
    assert.equal(
      at,
      owed.length,
      `${when}: shows …${owed.slice(Math.max(0, at - 40), at)}| but not ${owed.slice(at, at + 40)}…`
    );
  };
  for (const [index, step] of steps.entries()) {
    if (step === 'answer') await worker.flushNext();
    else {
      delivered = step;
      await render(step, true);
    }
    check(`step ${index} (${step === 'answer' ? 'answer' : 'delivery'})`);
  }
  while (worker.sent.some((message) => !message.replied)) {
    await worker.flushNext();
    check('a later answer');
  }
  return { document, shown: shownTextOf(before) };
}

test('a pipe added to a line already shown does not take the line back while it could still head a table', async (t) => {
  const lead = `Opening ${'word '.repeat(812)}Choose A`;
  const { shown } = await streamKeeping(t, [lead, `${lead} | B.`, `${lead} | B. Then more.`]);
  assert.ok(shown.endsWith('ChooseA|B.Thenmore.'), shown.slice(-40));
});

test('text added inside an open inline code span stays literal when an older parse of the span lands', async (t) => {
  const open = `Opening ${'word '.repeat(900)}see \`example`;
  const grown = `${open} [docs](https://example.org/help) end`;
  const { shown } = await streamKeeping(t, [open, grown, 'answer', `${grown} and more`]);
  assert.ok(shown.includes('example[docs](https://example.org/help)endandmore'), shown.slice(-80));
});

test('a code block whose parse ends on a blank line runs on without an extra blank line', async (t) => {
  const lines = Array.from({ length: 160 }, (_, index) => `const value${index} = ${index}; // line ${index}`).join(
    '\n'
  );
  const fence = `\`\`\`js\n${lines}\nconst last = 1;\n\n`;
  assert.ok(fence.length > SYNC_MARKDOWN_PARSE_MAX_UTF16_UNITS, 'the open fence parses on the worker');
  const { document } = await streamKeeping(t, [
    fence,
    'answer',
    `${fence}const next = 2;\n`,
    `${fence}const next = 2;\nconst more = 3;\n`,
  ]);
  assert.match(
    document.querySelector('.markdown pre')?.textContent ?? '',
    /const last = 1;\n\nconst next = 2;\nconst more = 3;/
  );
});

/** A held live reply rendered through `steps`: a text to deliver, or 'oldest' / 'newest' to answer that parse still out.
 *  After each it asserts the reply keeps all it showed (I2's oracle); returns the DOM root and the held reply. Main-thread
 *  parses take the time `now` tells, none by default. */
async function heldKeeping(t, steps, now = () => 0) {
  const { root, document } = installTestDom(t, { rootId: 'root' });
  await preloadSyncMarkdownParser();
  t.mock.method(performance, 'now', now);
  const live = heldLiveDocument();
  const shownNow = () => shownOf(document.getElementById('root'));
  let before = [];
  for (const [index, step] of steps.entries()) {
    if (step === 'oldest' || step === 'newest') {
      const entry = step === 'oldest' ? live.pending[0] : live.pending[live.pending.length - 1];
      assert.ok(entry, `step ${index}: a parse is still out`);
      await live.answer(entry);
    } else live.doc.update(step);
    await act(async () => root.render(viewOf('held', live.doc.current())));
    live.doc.flush();
    const shown = shownNow();
    assertKept(
      before,
      shown,
      `step ${index} (${step.length > 12 ? `delivery of …${JSON.stringify(step.slice(-40))}` : step})`
    );
    before = shown;
  }
  return { document, live, text: () => shownTextOf(shownNow()) };
}

const UNDER_BOUND = `Opening ${'word '.repeat(812)}`;
const OVER_BOUND = `Opening ${'word '.repeat(830)}`;

test('a bare number on a line of its own that showed before the paragraph’s parse stays when that parse lands without it', async (t) => {
  assert.ok(UNDER_BOUND.length < SYNC_MARKDOWN_PARSE_MAX_UTF16_UNITS, 'the paragraph parses in the render');
  const grown = `${UNDER_BOUND}Another sentence follows it here.\n42 `;
  assert.ok(grown.length > SYNC_MARKDOWN_PARSE_MAX_UTF16_UNITS, 'grown, it parses on the worker');
  const run = await heldKeeping(t, [UNDER_BOUND, grown, 'newest', `${grown}apples.`, 'newest']);
  assert.ok(run.text().endsWith('here.42apples.'), run.text().slice(-40));
});

test('an image destination shown before its paragraph’s parse lands stays until the image forms', async (t) => {
  assert.ok(OVER_BOUND.length > SYNC_MARKDOWN_PARSE_MAX_UTF16_UNITS, 'the paragraph parses on the worker');
  const open = `${OVER_BOUND}\n![plot](https://example.org/chart`;
  const run = await heldKeeping(t, [OVER_BOUND, 'oldest', open, 'newest', `${open}.png) done`, 'newest']);
  assert.ok(run.document.querySelector('#root img'), 'the image formed');
  assert.ok(run.text().endsWith('done'), run.text().slice(-40));
});

test('a URL literal in a code span stays when an older parse lands that reads its line in pieces as a link', async (t) => {
  // Backtick runs 1, 3, 2, 1: the whole line is one code span, the link in it literal.
  const grown = `${UNDER_BOUND}Here is the literal notation: \`example\``;
  const full = `${grown}\`\` or \`\` [docs](https://example.org/help) end\``;
  const run = await heldKeeping(t, [UNDER_BOUND, grown, full, 'oldest', 'newest']);
  assert.ok(run.text().endsWith('[docs](https://example.org/help)end'), run.text().slice(-60));
});

test('text delivered after a line healing holds whole shows when the paragraph grows past the bound', async (t) => {
  const pipes = `${UNDER_BOUND}Choose A | B.`;
  assert.ok(pipes.length <= SYNC_MARKDOWN_PARSE_MAX_UTF16_UNITS, 'the line that may head a table parses in the render');
  const full = `${pipes} Or pick C | D, not E.\n\n`;
  assert.ok(full.length > SYNC_MARKDOWN_PARSE_MAX_UTF16_UNITS, 'grown, it parses on the worker');
  const run = await heldKeeping(t, [UNDER_BOUND, pipes, full]);
  assert.ok(run.text().endsWith('D,notE.'), run.text().slice(-40));
});

test('a destination healing held shows as written once a blank line ends its paragraph, before that paragraph’s parse lands', async (t) => {
  const link = `${UNDER_BOUND}it works! **Yes**, see [d`;
  assert.ok(link.length <= SYNC_MARKDOWN_PARSE_MAX_UTF16_UNITS, 'the link’s start parses in the render');
  const ended = `${link}ocs](ht\n\n`;
  assert.ok(ended.length > SYNC_MARKDOWN_PARSE_MAX_UTF16_UNITS, 'grown, the paragraph parses on the worker');
  const run = await heldKeeping(t, [link, ended, `${ended}tps:`]);
  assert.ok(run.text().endsWith('seedocshttps:'), run.text().slice(-40));
});

test('a row’s cell past its head, shown as written while the table’s parse cannot run, shows its separator', async (t) => {
  const rows = Array.from({ length: 200 }, (_, index) => `| row ${index} | ${index * 7}! | note ${index} |`);
  const table = ['| Name | Value | Note |', '| --- | ---: | :-- |', ...rows, '| row y | 7 | l |'].join('\n');
  assert.ok(table.length > SYNC_MARKDOWN_PARSE_MAX_UTF16_UNITS, 'the open table parses on the worker');
  // Every main-thread parse takes longer than its budget: after the first, a row's rest shows as written.
  let clock = 0;
  const run = await heldKeeping(
    t,
    [table, 'newest', `${table} extra c`, `${table} extra cell`, 'newest', 'newest'],
    () => (clock += SYNC_MARKDOWN_PARSE_BUDGET_MS + 1)
  );
  assert.ok(run.text().endsWith('rowy7l'), run.text().slice(-40));
});

const CODE_LINES = Array.from({ length: 160 }, (_, index) => `const value${index} = ${index}; // line ${index}`);

test('a code block keeps its blank line while its closing fence arrives before its parse lands', async (t) => {
  const fence = `\`\`\`js\n${CODE_LINES.join('\n')}\nA`;
  assert.ok(fence.length > SYNC_MARKDOWN_PARSE_MAX_UTF16_UNITS, 'the open fence parses on the worker');
  const run = await heldKeeping(t, [fence, 'oldest', `${fence}\nB\n\n`, `${fence}\nB\n\n\`\`\``, 'newest']);
  assert.ok(run.document.querySelector('#root pre')?.textContent.endsWith('A\nB\n'));
});

test('an indented fence’s lines run on without the indentation its parse strips', async (t) => {
  const fence = `  \`\`\`js\n${CODE_LINES.map((line) => `  ${line}`).join('\n')}\n  A`;
  assert.ok(fence.length > SYNC_MARKDOWN_PARSE_MAX_UTF16_UNITS, 'the open fence parses on the worker');
  const run = await heldKeeping(t, [fence, 'oldest', `${fence}\n  B\n`, 'newest', `${fence}\n  B\n  C`]);
  assert.ok(run.document.querySelector('#root pre')?.textContent.endsWith('A\nB\nC'));
});

test('a code block streamed a few characters at a time, its parse lagging and then past the live-parse cap, shows each line as it arrives and keeps it', async (t) => {
  const lines = (from, to) => CODE_LINES.slice(from, to).join('\n');
  const head = `\`\`\`ts\n${lines(0, 40)}\n`;
  const lagging = `${head}${lines(40, 160)}\n`;
  assert.ok(lagging.length > SYNC_MARKDOWN_PARSE_MAX_UTF16_UNITS, 'grown, the open fence parses on the worker');
  // Carriage returns, a blank line, a line of spaces, a line that starts like the closing fence and then is code.
  const pieces = ['let a', ' = 1;\r', '\n', '\r\n', '   ', '\n', '`', '`', 'x;\n', '  b();'];
  const grown = (from) => pieces.map((_, index) => `${from}${pieces.slice(0, index + 1).join('')}`);
  const lagged = grown(lagging).at(-1);
  const capped = `${lagged}\n${Array.from({ length: 13 }, () => lines(0, 160)).join('\n')}\n`;
  assert.ok(capped.length > 64 * 1024, 'grown again, the open fence is past the live-parse cap');
  const closed = `${grown(capped).at(-1)}\n\`\``;
  const { document } = await streamKeeping(t, [
    head,
    ...grown(lagging),
    'answer',
    capped,
    ...grown(capped),
    closed,
    `${closed}\`\n\nAfter.`,
  ]);
  const code = document.querySelector('.markdown pre')?.textContent ?? '';
  assert.ok(code.endsWith('let a = 1;\n\n   \n``x;\n  b();'), JSON.stringify(code.slice(-40)));
});

test('I2’s oracle lets syntax go only as its structure forms, a destination or title only with its link', (t) => {
  const { document } = installTestDom(t, { rootId: 'root' });
  const shown = (html) => {
    const element = document.getElementById('root');
    element.innerHTML = html;
    return shownOf(element);
  };
  const allowed = (before, after) => lostFrom(shown(before), shown(after)) === -1;
  const cases = [
    ['<p>Total\n42 </p>', '<p>Total</p>', false, 'a bare number'],
    ['<p>Total\n42. x</p>', '<p>Total</p><ol start="42"><li>x</li></ol>', true, 'an item number with its item'],
    ['<p>a **b**</p>', '<p>a <strong>b</strong></p>', true, 'emphasis markers with their emphasis'],
    ['<p>a ** b</p>', '<p>a b</p>', false, 'emphasis markers without emphasis'],
    ['<p>Intro\n- item</p>', '<p>Intro</p><ul><li>item</li></ul>', true, 'a bullet with its item'],
    ['<p>a [docs](https://e.co/x</p>', '<p>a <a>docs</a></p>', false, 'a destination with an inert link'],
    ['<p>a [docs](</p>', '<p>a <a>docs</a></p>', true, 'brackets with an inert link'],
    [
      '<p>a [docs](https://e.co/x)</p>',
      '<p>a <a href="https://e.co/x">docs</a></p>',
      true,
      'a destination with its link',
    ],
    [
      '<p>or a |</p>',
      '<p>or a <span class="markdown-source">\\| b</span></p>',
      true,
      'an escape shown as written again',
    ],
    ['<p>or a |</p>', '<p>or a <span class="markdown-source">\\ b</span></p>', false, 'an escaped pipe gone'],
    ['<p>or a |</p>', '<p>or a \\| b</p>', false, 'an escape parsed, not shown as written'],
    [
      '<p>or a |</p>',
      '<p>or a <span class="markdown-source">\\<code>|</code> b</span></p>',
      false,
      'a pipe moved into code',
    ],
    ['<p>or a |</p>', '<p>or a <span class="markdown-source">\\<br>| b</span></p>', false, 'a backslash a line before'],
    [
      '<p>Total\n42. </p>',
      '<p>Total\n<span class="markdown-source">\\42. x</span></p>',
      false,
      'a backslash before a digit',
    ],
    [
      '<p>[a](https://e.co</p>',
      '<p>[a](<span class="markdown-source">\\https://e.co x</span></p>',
      false,
      'a backslash before a destination letter',
    ],
    ['<p>[a](https://e.co "Tip"</p>', '<p>[a](https://e.co</p>', false, 'a title without its link'],
    [
      '<p>[a](https://e.co "Tip")</p>',
      '<p><a href="https://e.co" title="Tip">a</a></p>',
      true,
      'a title with its link',
    ],
    ['<p>see ![plot](https://e.co/c.png</p>', '<p>see plot</p>', false, 'an image destination without the image'],
    [
      '<p>see ![plot](https://e.co/c.png)</p>',
      '<p>see <img src="https://e.co/c.png" alt="plot"></p>',
      true,
      'an image',
    ],
    ['<pre><code>x\n\n</code></pre>', '<pre><code>x\n</code></pre>', false, 'a blank line in code'],
    ['<pre><code>  x</code></pre>', '<pre><code>x</code></pre>', false, 'indentation in code'],
    ['<pre><code>a**b</code></pre>', '<pre><code>ab</code></pre>', false, 'syntax characters in code'],
    ['<p>a <code>[l](https://x.y)</code></p>', '<p>a <code>[l]</code></p>', false, 'a URL in inline code'],
    ['<p>a\n  b</p>', '<p>a b</p>', true, 'white space outside code'],
    ['<p>a <img src="https://e.co/c.png" alt="i"> b</p>', '<p>a ![i](https://e.co/c.png) b</p>', false, 'a picture'],
  ];
  for (const [before, after, expected, what] of cases) assert.equal(allowed(before, after), expected, what);
});

test('I2’s oracle names one more change: cells past a table’s declared columns go as the table forms', (t) => {
  const { document } = installTestDom(t, { rootId: 'root' });
  const shown = (html) => {
    const element = document.getElementById('root');
    element.innerHTML = html;
    return shownOf(element);
  };
  const allowed = (before, after) => lostFrom(shown(before), shown(after)) === -1;
  const written = '<p>| a | b |\n| --- | --- |\n| 1 | 2 | 3 |\n| 4 | 5 |</p>';
  const table = (first, second) =>
    `<table><thead><tr><th>a</th><th>b</th></tr></thead><tbody><tr>${first}</tr><tr>${second}</tr></tbody></table>`;
  const cases = [
    [
      written,
      table('<td>1</td><td>2</td>', '<td>4</td><td>5</td>'),
      true,
      'a row’s third cell under a two-column head',
    ],
    [written, table('<td>2</td>', '<td>4</td><td>5</td>'), false, 'a declared cell'],
    [written, table('<td>1</td><td>2</td>', '<td>5</td>'), false, 'the next row’s first cell'],
    [written, '<p>| a | b |\n| --- | --- |\n| 1 | 2 |\n| 4 | 5 |</p>', false, 'a third cell with no table formed'],
    [
      '<p>a b c</p>',
      '<table><tbody><tr><td>a</td><td>b</td></tr></tbody></table>',
      false,
      'prose that was never a row',
    ],
    [
      '<table><tbody><tr><td>a</td><td>b<span class="markdown-source"> | c</span></td></tr></tbody></table>',
      '<table><tbody><tr><td>a</td><td>b</td></tr></tbody></table>',
      true,
      'a row run on as written past its last cell, after a separator',
    ],
    [
      '<table><tbody><tr><td>a</td><td>b<span class="markdown-source"> c</span></td></tr></tbody></table>',
      '<table><tbody><tr><td>a</td><td>b</td></tr></tbody></table>',
      false,
      'the last cell run on as written, no separator',
    ],
    [
      '<table><tbody><tr><td>a</td><td>b<span class="markdown-source"> \\| c</span></td></tr></tbody></table>',
      '<table><tbody><tr><td>a</td><td>b</td></tr></tbody></table>',
      false,
      'the last cell run on with an escaped pipe',
    ],
    [
      '<table><tbody><tr><td>a</td><td>b c</td></tr></tbody></table>',
      '<table><tbody><tr><td>a</td><td>b</td></tr></tbody></table>',
      false,
      'a parsed cell’s text',
    ],
  ];
  for (const [before, after, expected, what] of cases) assert.equal(allowed(before, after), expected, what);
});

test('the delivery check waits only for a line the healer may hold as a table head', () => {
  const lead = 'Run this:\n';
  const owedWhole = (text, what) => assert.equal(waitingFrom(text), text.length, what);
  assert.equal(waitingFrom(`${lead}a | b`), lead.length, 'a bare pipe may head a table');
  assert.equal(waitingFrom(`${lead}| a`), lead.length, 'a leading pipe may head a table');
  owedWhole(`${lead}\`ls | wc -l\` counts`, 'a pipe in inline code');
  owedWhole(`${lead}a \\| b`, 'an escaped pipe');
  owedWhole('| a | b |\n| --- | --- |\n| 1 | 2', 'rows under a formed head');
  owedWhole(`${lead}a | b\n--- | ---`, 'a head with its delimiter row, before any body row');
  owedWhole(`${lead}a | b\n--- | ---\n`, 'a head with its delimiter row and its line break');
  assert.equal(
    waitingFrom(`${lead}a | b\n--- | --- | ---`),
    lead.length,
    'a delimiter row with more cells than its head'
  );
  assert.equal(waitingFrom(`${lead}a | b\n--- | :`), lead.length, 'a delimiter row still being written');
  assert.equal(waitingFrom(`${lead}see s://e`), lead.length + 4, 'a path still being written');
});

const OPEN_LIST = Array.from(
  { length: 70 },
  (_, index) => `- item ${index}: words with **bold** and [a link](https://e.co/${index})`
).join('\n');

/** A held live reply showing `before` (its open list's parse landed, a long paragraph's parse still out), then the
 *  update to `after`; what that update parsed on the main thread, and what it shows. */
async function updateOpenList(root, document, key, before, after) {
  const live = heldLiveDocument();
  live.doc.update(before);
  live.doc.flush();
  const open = live.pending.find((entry) => entry.text.endsWith(OPEN_LIST.slice(-40)));
  assert.ok(open, 'the open list went to the worker');
  await live.answer(open);
  live.doc.current();
  live.parsedNow.length = 0;
  live.doc.update(after);
  await act(async () => root.render(viewOf(key, live.doc.current())));
  const shown = () => document.getElementById('root').textContent.replace(/\s+/g, ' ').trim();
  return { live, parsedNow: live.parsedNow.slice(), shown: shown(), shownNow: shown };
}

test('text an update adds to an open list the worker parses shows before that parse lands, for main-thread parse work bounded and alike however long the reply, and not repeated for the same text', async (t) => {
  const { root, document } = installTestDom(t, { rootId: 'root' });
  await preloadSyncMarkdownParser();
  t.mock.method(performance, 'now', () => 0);
  assert.ok(OPEN_LIST.length > SYNC_MARKDOWN_PARSE_MAX_UTF16_UNITS, 'the open list parses on the worker');
  const long = `Long ${'paragraph '.repeat(500)}`;
  const update = async (paragraphs) => {
    const before = `${Array.from({ length: paragraphs }, (_, index) => `Paragraph ${index}.`).join('\n\n')}\n\n${long}\n\n${OPEN_LIST}`;
    const run = await updateOpenList(
      root,
      document,
      String(paragraphs),
      before,
      `${before}\n- added item! with **bold** words`
    );
    // A parse landing for another block publishes the reply again: the open list's text is what it was.
    const block = run.live.pending.find((entry) => entry.text.startsWith('Long'));
    assert.ok(block, 'the long paragraph parses on the worker');
    run.live.parsedNow.length = 0;
    await run.live.answer(block);
    await act(async () => root.render(viewOf(String(paragraphs), run.live.doc.current())));
    assert.deepEqual(run.live.parsedNow, [], 'nothing parses again for the text that did not change');
    assert.ok(run.shownNow().endsWith('added item! with bold words'), 'the added item still shows');
    return run;
  };
  const short = await update(3);
  const long300 = await update(300);
  for (const run of [short, long300]) {
    assert.ok(run.shown.endsWith('added item! with bold words'), `the added item shows: …${run.shown.slice(-40)}`);
  }
  assert.deepEqual(long300.parsedNow, short.parsedNow, 'the same main-thread parses behind 3 and 300 paragraphs');
  assert.ok(short.parsedNow.length > 0, 'the added item parsed on the main thread');
  assert.ok(
    short.parsedNow.reduce((sum, length) => sum + length, 0) <= SYNC_MARKDOWN_PARSE_MAX_UTF16_UNITS,
    `main-thread parse work stays in the sync bound: ${short.parsedNow}`
  );
});

test('a parse of what an open block added since its parse landed, slower than the budget, is not run again: the text goes on from what shows', async (t) => {
  const { root, document } = installTestDom(t, { rootId: 'root' });
  await preloadSyncMarkdownParser();
  let clock = 0;
  let step = 9;
  t.mock.method(performance, 'now', () => (clock += step));
  const before = OPEN_LIST;
  const first = `${before}${'\n- added item! with **bold** words'.repeat(40)}`;
  const run = await updateOpenList(root, document, 'slow', before, first);
  assert.ok(run.parsedNow.length > 0, 'the added item parsed on the main thread, slowly');
  const slowAt = Math.min(...run.parsedNow);
  step = 0;
  run.live.parsedNow.length = 0;
  run.live.doc.update(`${first}\n- another item done`);
  await act(async () => root.render(viewOf('slow', run.live.doc.current())));
  assert.ok(
    run.live.parsedNow.every((length) => length < slowAt),
    `no parse at or past the slow length ${slowAt}: ${run.live.parsedNow}`
  );
  assert.match(run.shownNow(), /added item! .*another item done$/);
});

test('an escaped pipe shown parsed keeps showing when one slow parse leaves its grown line to show as written', async (t) => {
  const { root, document } = installTestDom(t, { rootId: 'root' });
  await preloadSyncMarkdownParser();
  let lag = 0;
  t.mock.method(performance, 'now', () => lag);
  let slow = false;
  const live = heldLiveDocument(() => {
    if (slow) lag += SYNC_MARKDOWN_PARSE_BUDGET_MS + 1;
  });
  const lead = `Opening ${'word '.repeat(830)}Run \`ls | wc -l\` to`;
  assert.ok(lead.length > SYNC_MARKDOWN_PARSE_MAX_UTF16_UNITS, 'the open paragraph parses on the worker');
  // The parse of ` count, ` after the landed parse runs slowly: no last line that long parses again in the render. The
  // pipe's line after `or` parses (`x a \| `, shorter) and shows `a |`; once ` b a …` follows, more than the page parses in
  // a render, it shows as written, `a \| b a …`: the pipe shows again behind its backslash.
  const longer = 'and more '.repeat(460);
  const steps = [
    { text: lead, answer: true },
    { text: `${lead} count, `, answer: true, slow: true },
    { text: `${lead} count, or`, answer: true },
    { text: `${lead} count, or a \\| `, shows: 'ora|' },
    { text: `${lead} count, or a \\| b a ${longer}`, shows: `ora\\|ba${longer.replaceAll(' ', '')}` },
    { text: `${lead} count, or a \\| b a ${longer}as text.\n\nAfter.` },
  ];
  let before = [];
  const check = (when, delivered) => {
    const shown = shownOf(document.getElementById('root'));
    assertKept(before, shown, when);
    before = shown;
    const owed = owedLetters(delivered);
    assert.equal(lettersShown(owed, shownTextOf(shown)), owed.length, `${when}: shows all it owes`);
    return shownTextOf(shown);
  };
  const show = () => act(async () => root.render(viewOf('escaped-pipe', live.doc.current())));
  for (const step of steps) {
    slow = Boolean(step.slow);
    live.doc.update(step.text);
    await show();
    live.doc.flush();
    const shown = check(`delivered …${JSON.stringify(step.text.slice(-12))}`, step.text);
    if (step.shows) assert.ok(shown.endsWith(step.shows), `shows …${shown.slice(-20)}, not …${step.shows}`);
    while (step.answer && live.pending.length > 0) {
      await live.answer(live.pending[0]);
      await show();
      check(`answer after …${JSON.stringify(step.text.slice(-12))}`, step.text);
    }
    slow = false;
  }
  while (live.pending.length > 0) {
    await live.answer(live.pending[0]);
    await show();
    check('a later answer', steps.at(-1).text);
  }
  assert.ok(shownTextOf(before).endsWith(`ora|ba${longer.replaceAll(' ', '')}astext.After.`), shownTextOf(before).slice(-30));
  live.doc.retire();
});
