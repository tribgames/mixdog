import assert from 'node:assert/strict';
import test from 'node:test';

import { act } from 'react';
import { installTestDom } from './test-support/test-dom.mjs';

installTestDom(null, {
  html: '<!doctype html><html><body></body></html>',
  jsdom: { url: 'https://mixdog.test/' },
  expose: ['Element', 'HTMLElement', 'Event'],
});

const { heldToolOutputReads, prefetchToolOutputs, resetFullToolOutputs, TOOL_OUTPUT_PREFETCH_RETRY_MS } = await import(
  './tool-full-output.tsx'
);
const { resetToolOutputPrefetch } = await import('./tool-output-prefetch.ts');

const cutRow = (id) => ({
  id,
  kind: 'tool',
  name: 'read',
  result: '1\tc\n2\tc',
  remoteOutputTruncated: 400,
  remoteOutputNotes: { result: { kind: 'omitted', at: 7, omitted: 393 } },
  completedAt: 1,
});

test('failed reads are bounded and prefetched again only after a while', async () => {
  resetFullToolOutputs();
  resetToolOutputPrefetch();
  const asked = [];
  window.mixdogDesktop = {
    readTranscriptItem: async (_session, id) => {
      asked.push(id);
      throw new Error('offline');
    },
  };
  const owner = {};
  const rows = Array.from({ length: 80 }, (_, n) => cutRow(`f${n}`));
  await act(async () => {
    prefetchToolOutputs('session-1', rows, owner);
    for (let n = 0; n < 200 && asked.length < rows.length; n += 1)
      await new Promise((resolve) => setTimeout(resolve, 0));
  });
  assert.equal(asked.length, rows.length);
  assert.ok(heldToolOutputReads() <= 64, `failures are held to the limit (${heldToolOutputReads()})`);
  const realNow = Date.now;
  try {
    await act(async () => prefetchToolOutputs('session-1', [rows.at(-1)], owner));
    assert.equal(asked.length, rows.length, 'a fresh failure is not read again');
    await act(async () => prefetchToolOutputs('session-1', [rows[0]], owner));
    assert.equal(asked.length, rows.length, 'a fresh failure dropped from the held reads keeps its wait');
    Date.now = () => realNow() + TOOL_OUTPUT_PREFETCH_RETRY_MS;
    await act(async () => prefetchToolOutputs('session-1', [rows.at(-1)], owner));
    assert.equal(asked.length, rows.length + 1, 'an old failure is read again');
  } finally {
    Date.now = realNow;
  }
});

test('a read is held per session: the same row id in another session reads again', async () => {
  resetFullToolOutputs();
  resetToolOutputPrefetch();
  const asked = [];
  window.mixdogDesktop = {
    readTranscriptItem: async (session, id) => {
      asked.push(`${session}/${id}`);
      return { id, result: `full ${session}` };
    },
  };
  await act(async () => prefetchToolOutputs('session-1', [cutRow('a')], {}));
  await act(async () => prefetchToolOutputs('session-2', [cutRow('a')], {}));
  assert.deepEqual(asked, ['session-1/a', 'session-2/a']);
});
