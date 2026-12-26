import assert from 'node:assert/strict';
import test from 'node:test';
import React, { act } from 'react';
import { installTestDom } from './test-support/test-dom.mjs';
import { waitFor } from './test-support/wait-for.mjs';

const { root, restore } = installTestDom(null, {
  html: '<!doctype html><html><body><div id="root"></div></body></html>',
  rootId: 'root',
  expose: ['HTMLElement', 'Node'],
});
test.after(() => restore());
window.requestAnimationFrame = (callback) => setTimeout(callback, 0);

const { useTranscriptRendererPreload } = await import('./app-root/use-transcript-renderer-preload.ts');
const { canSyncParseMarkdown, syncMarkdownParserLoad } = await import('./markdown-worker-client.ts');
const { _resetStartupReadsForTest, _waitingStartupReadsForTest, holdStartupReads, releaseStartupReads } = await import(
  './startup-reads.ts'
);
const { useMarkdownPrefetch } = await import('./transcript-list-markdown-prefetch.ts');

function Preload({ shown }) {
  useTranscriptRendererPreload(shown);
  return null;
}

test('the Markdown parser loads only once a conversation is shown, its highlighter with it', async () => {
  await act(async () => root.render(React.createElement(Preload, { shown: false })));
  assert.equal(syncMarkdownParserLoad(), 'idle', 'a window that shows no conversation loads no parser');

  await act(async () => root.render(React.createElement(Preload, { shown: true })));
  await waitFor(() => syncMarkdownParserLoad() === 'ready');
  const fenced = 'Run this:\n\n```ts\nconst answer = 42;\n```\n';
  assert.equal(canSyncParseMarkdown(fenced), true, 'a reply with fenced code parses in the first commit');
  const { parseMarkdownToHast } = await import('./markdown-ast.ts');
  assert.match(JSON.stringify(parseMarkdownToHast(fenced)), /hljs/, 'and its fence is highlighted');
  await act(async () => root.unmount());
});

test('replies beyond the viewport are parsed ahead only after the restored conversation is handed over', async (t) => {
  const { readCachedStreamingMarkdownAst } = await import('./markdown-worker-client.ts');
  _resetStartupReadsForTest();
  holdStartupReads();
  t.after(() => _resetStartupReadsForTest());
  const text = 'An *older* reply beyond the viewport.';
  const behind = 'Words behind the *line* of a turn’s work.';
  const rows = [
    { _tag: 'AssistantPart', item: { kind: 'assistant', text: 'shown' } },
    { _tag: 'TurnWork', rows: [{ _tag: 'AssistantPart', item: { kind: 'assistant', text: behind } }] },
    { _tag: 'AssistantPart', item: { kind: 'assistant', text } },
  ];
  let painted;
  function Prefetch() {
    painted = useMarkdownPrefetch(rows, 0, 0);
    return null;
  }
  const host = document.createElement('div');
  document.body.append(host);
  const { createRoot } = await import('react-dom/client');
  const prefetchRoot = createRoot(host);
  await act(async () => prefetchRoot.render(React.createElement(Prefetch)));
  assert.equal(_waitingStartupReadsForTest(), 0, 'nothing is read ahead of the first paint');
  painted();
  assert.equal(_waitingStartupReadsForTest(), 1, 'the read-ahead waits on the boot hold');
  assert.equal(readCachedStreamingMarkdownAst(text), null, 'nothing beyond the viewport parses before the handoff');
  await act(async () => releaseStartupReads());
  await waitFor(() => readCachedStreamingMarkdownAst(text) !== null);
  await waitFor(() => readCachedStreamingMarkdownAst(behind) !== null);
  const { runIdleReclaim } = await import('./idle-reclaim.ts');
  runIdleReclaim();
  assert.equal(readCachedStreamingMarkdownAst(text), null);
  window.dispatchEvent(new window.Event('focus'));
  await waitFor(() => readCachedStreamingMarkdownAst(text) !== null);
  await act(async () => prefetchRoot.unmount());
});
