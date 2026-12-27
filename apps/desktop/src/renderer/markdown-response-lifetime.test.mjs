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
  SYNC_MARKDOWN_PARSE_MAX_UTF16_UNITS,
  syncMarkdownParserLoad,
  terminateIdleMarkdownWorker,
} from './markdown-worker-client';
import { _runIdleReclaimForTest } from './idle-reclaim';
import { MarkdownParseOffscreenContext, MarkdownResponse } from './MarkdownResponse';
import StreamingMarkdownBody from './StreamingMarkdownBody';
import { MarkdownSessionContext } from './MarkdownLink';
import { TranscriptRow } from './transcript-row';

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
