import assert from 'node:assert/strict';
import test from 'node:test';

import React, { act } from 'react';
import { createRoot } from 'react-dom/client';
import { renderToStaticMarkup } from 'react-dom/server';
import { installTestDom } from './test-support/test-dom.mjs';

installTestDom(null, {
  html: '<!doctype html><html><body></body></html>',
  jsdom: { url: 'https://mixdog.test/' },
  expose: ['Element', 'HTMLElement', 'MouseEvent', 'Event'],
});

const { FullToolOutputButton, resetFullToolOutputs, useFullToolOutput } = await import('./tool-full-output.tsx');

const FULL = 'full output '.repeat(2_000);
const CUT = {
  id: 'call-1',
  kind: 'tool',
  name: 'shell',
  result: 'head\n[… 1 characters omitted …]\ntail',
  remoteOutputTruncated: FULL.length,
};

function Harness({ item, wanted = false }) {
  const output = useFullToolOutput('session-1', item, wanted);
  return React.createElement(
    'div',
    null,
    React.createElement('pre', { 'data-result': true }, String(output.item.result)),
    React.createElement(FullToolOutputButton, { output })
  );
}

async function mount(item, props = {}) {
  const host = document.createElement('div');
  document.body.append(host);
  const root = createRoot(host);
  await act(async () => root.render(React.createElement(Harness, { item, ...props })));
  return {
    render: (next) => act(async () => root.render(React.createElement(Harness, next))),
    button: () => host.querySelector('button'),
    result: () => host.querySelector('[data-result]').textContent,
    async click() {
      await act(async () =>
        host.querySelector('button').dispatchEvent(new window.MouseEvent('click', { bubbles: true }))
      );
    },
    async unmount() {
      await act(async () => root.unmount());
      host.remove();
    },
  };
}

function deferred() {
  let resolve;
  let reject;
  const promise = new Promise((done, fail) => {
    resolve = done;
    reject = fail;
  });
  return { promise, resolve, reject };
}

test('Show full output: loading, retry after a failure, then the full text replaces the cut one', async () => {
  resetFullToolOutputs();
  const reads = [];
  const pending = [deferred(), deferred()];
  window.mixdogDesktop = {
    readTranscriptItem: (sessionId, itemId) => {
      reads.push([sessionId, itemId]);
      return pending[reads.length - 1].promise;
    },
  };
  const view = await mount(CUT);
  assert.equal(view.button().textContent, 'Show full output');
  assert.equal(view.button().disabled, false);
  assert.match(view.result(), /omitted/u);

  // Loading: the button is disabled and says so while the host reads.
  await view.click();
  assert.deepEqual(reads, [['session-1', 'call-1']]);
  assert.equal(view.button().textContent, 'Loading…');
  assert.equal(view.button().disabled, true);

  // Retry: a failed read offers the button again and keeps the cut text.
  await act(async () => pending[0].reject(new Error('relay dropped')));
  assert.equal(view.button().textContent, 'Retry');
  assert.equal(view.button().disabled, false);
  assert.match(view.result(), /omitted/u);

  // Success: the uncut result is shown and the button is gone.
  await view.click();
  assert.equal(reads.length, 2);
  assert.equal(view.button().textContent, 'Loading…');
  await act(async () => pending[1].resolve({ id: 'call-1', result: FULL, rawResult: FULL }));
  assert.equal(view.result(), FULL);
  assert.equal(view.button(), null);
  await view.unmount();

  // A remounted row (the virtual list) holds nothing of it: it can read it again.
  const again = await mount(CUT);
  assert.match(again.result(), /omitted/u);
  assert.equal(again.button().textContent, 'Show full output');
  assert.equal(reads.length, 2, 'no read until asked');
  await again.unmount();
});

test('a cut thought reads the rest by itself as it opens, and never offers the button for it', async () => {
  resetFullToolOutputs();
  const pending = deferred();
  let reads = 0;
  window.mixdogDesktop = {
    readTranscriptItem: () => {
      reads += 1;
      return pending.promise;
    },
  };
  const thought = { ...CUT, id: 'thought-1', kind: 'thought', name: undefined };
  const first = renderToStaticMarkup(React.createElement(Harness, { item: thought, wanted: true }));
  assert.match(first, /Loading…/u, 'before its read has begun');
  const view = await mount(thought);
  assert.equal(reads, 0, 'shut, it reads nothing');
  await view.render({ item: thought, wanted: true });
  assert.equal(reads, 1);
  assert.equal(view.button().textContent, 'Loading…');
  await act(async () => pending.resolve({ id: 'thought-1', result: FULL }));
  assert.equal(view.result(), FULL);
  assert.equal(view.button(), null);
  await view.unmount();
});

test('a row that changed is never shown a text fetched for its earlier revision', async () => {
  resetFullToolOutputs();
  const v1 = { ...CUT, remoteOutputTruncated: FULL.length, completedAt: 1 };
  const v2 = {
    ...CUT,
    result: 'head2\n[… 9 characters omitted …]\ntail2',
    remoteOutputTruncated: FULL.length + 500,
    completedAt: 2,
  };
  const grown = FULL + 'x'.repeat(500);
  window.mixdogDesktop = { readTranscriptItem: async () => ({ id: 'call-1', result: FULL, rawResult: FULL }) };
  const view = await mount(v1);
  await view.click();
  assert.equal(view.result(), FULL);
  // The same row id, longer output and a newer completion: the cache entry is for v1 only.
  window.mixdogDesktop = { readTranscriptItem: async () => ({ id: 'call-1', result: grown, rawResult: grown }) };
  await view.render({ item: v2 });
  assert.match(view.result(), /head2/u);
  assert.equal(view.button().textContent, 'Show full output');
  await view.click();
  assert.equal(view.result(), grown);
  // Back to v1: v2's entry left with its row, and v1's text is never v2's.
  await view.render({ item: v1 });
  assert.match(view.result(), /omitted/u);
  await view.unmount();
});

test('two revisions that differ only in the omitted middle do not share a read', async () => {
  resetFullToolOutputs();
  const WHOLE_1 = `a${'1'.repeat(5_000)}z`;
  const WHOLE_2 = `a${'2'.repeat(5_000)}z`;
  const v1 = { ...CUT, remoteOutputRevision: 'rev-1' };
  const v2 = { ...CUT, remoteOutputRevision: 'rev-2' };
  window.mixdogDesktop = { readTranscriptItem: async () => ({ id: 'call-1', result: WHOLE_1, rawResult: WHOLE_1 }) };
  const view = await mount(v1);
  await view.click();
  assert.equal(view.result(), WHOLE_1);
  await view.render({ item: v2 });
  assert.equal(view.result(), CUT.result, 'the older middle is not shown for the newer revision');
  assert.equal(view.button().textContent, 'Show full output');
  window.mixdogDesktop = { readTranscriptItem: async () => ({ id: 'call-1', result: WHOLE_2, rawResult: WHOLE_2 }) };
  await view.click();
  assert.equal(view.result(), WHOLE_2);
  await view.unmount();
});
