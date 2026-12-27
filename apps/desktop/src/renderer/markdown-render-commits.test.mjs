import test from 'node:test';
import assert from 'node:assert/strict';

import React, { act } from 'react';
import { createRoot } from 'react-dom/client';
import { installTestDom } from './test-support/test-dom.mjs';
import {
  parseStreamingMarkdownAst,
  preloadSyncMarkdownParser,
  SYNC_MARKDOWN_PARSE_MAX_UTF16_UNITS,
} from './markdown-worker-client';
import StreamingMarkdownBody from './StreamingMarkdownBody';
import { TranscriptRow } from './transcript-row';
import { preloadMarkdownBody } from './markdown-body-loader';

const SETTLED_REPLY = [
  '## Settled reply',
  '',
  'See https://example.com/docs/streaming and [the guide](https://example.org/a/b) for **details**.',
  '',
  '- first item',
  '- second item',
  '',
  '| col 1 | col 2 |',
  '| --- | --- |',
  '| a | b |',
  '',
  '```ts',
  'const answer: number = 42;',
  '```',
  '',
  'Summary paragraph.',
].join('\n');

function firstCommitShape(host) {
  return {
    heading: host.querySelector('h2')?.textContent,
    links: [...host.querySelectorAll('a[href]')].map((link) => link.getAttribute('href')),
    table: Boolean(host.querySelector('.markdown-table table')),
    code: Boolean(host.querySelector('.markdown-code:not(.markdown-code-fallback)')),
    fallback: Boolean(host.querySelector('.markdown-code-fallback, .markdown-plain')),
    pending: Boolean(host.querySelector('[data-transcript-pending]')),
  };
}

test('a mounted reply survives an idle reclaim: the next commit keeps its parsed elements', async () => {
  const { _runIdleReclaimForTest } = await import('./idle-reclaim.ts');
  await withDom(async ({ host, root }) => {
    await preloadMarkdownBody();
    // Parsed ahead (as a warm transcript is), so no synchronous parse spends
    // this frame's allowance and leaves a frame reset queued for later tests.
    const text = `${SETTLED_REPLY}\n\nIdle ${Date.now()}.`;
    await parseStreamingMarkdownAst(text);
    let commits = [];
    // A fresh item object each time, as a lane frame delivers it.
    const render = () =>
      act(async () =>
        root.render(
          React.createElement(
            React.Profiler,
            { id: 'idle', onRender: () => commits.push(firstCommitShape(host)) },
            React.createElement(TranscriptRow, { item: { id: 'idle-reply', kind: 'assistant', text } })
          )
        )
      );
    await render();
    const markdown = host.querySelector('.markdown');
    const html = markdown.outerHTML;
    assert.equal(firstCommitShape(host).pending, false);
    _runIdleReclaimForTest();
    commits = [];
    await render();
    assert.ok(
      commits.every((shape) => !shape.pending),
      'no pending (unparsed) frame on return'
    );
    assert.equal(host.querySelector('.markdown'), markdown, 'the same element, not a remount');
    assert.equal(host.querySelector('.markdown').outerHTML, html, 'unchanged markup');
  });
});

/** A distinct settled reply of exactly `units` UTF-16 code units. */
function settledReplyOf(units, tag) {
  let text = `## ${tag}\n\n`;
  while (text.length < units) text += `${SETTLED_REPLY.replace('Settled reply', `${tag} part`)}\n\n`;
  return text.slice(0, units);
}

test('replies mounting in one commit share one frame of synchronous parsing; one reply still parses at once', async () => {
  await preloadMarkdownBody();
  await preloadSyncMarkdownParser();
  const { CopyControl } = countingCopyControl();
  const stamp = Date.now();
  const mounted = [1, 2, 3, 4, 5].map((n) => settledReplyOf(3000, `Burst ${stamp} ${n}`));
  const single = settledReplyOf(SYNC_MARKDOWN_PARSE_MAX_UTF16_UNITS, `Single ${stamp}`);
  assert.equal(single.length, SYNC_MARKDOWN_PARSE_MAX_UTF16_UNITS);
  // A reply still waiting for its parse shows the source projection (fenced
  // code) and a pending marker; a parsed one has table and code-card structure.
  const shape = (host) => ({
    pending: host.querySelectorAll('[data-transcript-pending]').length,
    // Source painted while waiting: fallback code cards, plain prose or raw table pipes.
    source: Boolean(host.querySelector('.markdown-code-fallback, .markdown-plain')) || host.textContent.includes('| '),
    table: Boolean(host.querySelector('.markdown-table-frame table')),
  });
  await withDom(async ({ host, root }) => {
    // Frames fire only when the test says so.
    const frames = [];
    globalThis.requestAnimationFrame = (callback) => frames.push(callback);
    const nextFrame = () => {
      for (const callback of frames.splice(0)) callback(0);
    };
    const bodies = [];
    for (const text of mounted) {
      bodies.push(React.createElement(StreamingMarkdownBody, { key: text, text, copyControl: CopyControl }));
    }
    const commits = [];
    await act(async () =>
      root.render(
        React.createElement(React.Profiler, { id: 'burst', onRender: () => commits.push(shape(host)) }, bodies)
      )
    );
    assert.deepEqual(
      commits[0],
      { pending: 1, source: false, table: true },
      'visible tail replies share the frame allowance; replies beyond it wait for the worker, painting no raw source'
    );
    assert.equal(frames.length, 1, 'the allowance renews through a single animation frame');
    // The worker path still delivers every reply.
    await act(async () => {
      await Promise.all(mounted.map((text) => parseStreamingMarkdownAst(text)));
    });
    assert.deepEqual(shape(host), { pending: 0, source: false, table: true });

    // More than the old 16ms wall-clock window later, still no frame: still spent.
    await new Promise((resolve) => setTimeout(resolve, 40));
    const early = settledReplyOf(1200, `Early ${stamp}`);
    const unrenewed = [];
    await act(async () =>
      root.render(
        React.createElement(
          React.Profiler,
          { id: 'early', onRender: () => unrenewed.push(shape(host)) },
          React.createElement(StreamingMarkdownBody, { key: early, text: early, copyControl: CopyControl })
        )
      )
    );
    assert.equal(unrenewed[0].pending, 1, 'no frame, no new allowance');

    // A frame boundary renews it: a single reply of the largest size paints parsed in its first commit.
    nextFrame();
    const first = [];
    await act(async () =>
      root.render(
        React.createElement(
          React.Profiler,
          { id: 'single', onRender: () => first.push(shape(host)) },
          React.createElement(StreamingMarkdownBody, { key: single, text: single, copyControl: CopyControl })
        )
      )
    );
    assert.deepEqual(first[0], { pending: 0, source: false, table: true }, 'a single reply parses on its first frame');

    // Larger than the cap never parses synchronously, frame or not.
    nextFrame();
    const tooLarge = settledReplyOf(SYNC_MARKDOWN_PARSE_MAX_UTF16_UNITS + 1, `Large ${stamp}`);
    const larger = [];
    await act(async () =>
      root.render(
        React.createElement(
          React.Profiler,
          { id: 'large', onRender: () => larger.push(shape(host)) },
          React.createElement(StreamingMarkdownBody, { key: tooLarge, text: tooLarge, copyControl: CopyControl })
        )
      )
    );
    assert.deepEqual(larger[0], { pending: 1, source: false, table: false });
    nextFrame();
  });
});

async function withDom(run) {
  const { dom, restore } = installTestDom(null, { jsdom: { url: 'http://localhost/' } });
  const host = dom.window.document.getElementById('root');
  const root = createRoot(host);
  try {
    await run({ host, root });
  } finally {
    await act(async () => root.unmount());
    restore();
  }
}

function countingCopyControl() {
  const counts = { renders: 0, mounts: 0 };
  function CopyControl({ value, label, className }) {
    counts.renders += 1;
    React.useEffect(() => {
      counts.mounts += 1;
    }, []);
    return React.createElement('button', { type: 'button', className, 'aria-label': label, 'data-copy': value });
  }
  return { CopyControl, counts };
}
