import assert from 'node:assert/strict';
import test from 'node:test';

import { _runIdleReclaimForTest } from './idle-reclaim.ts';
import { enforceRendererCacheBudget, totalBudgetedChars } from './renderer-cache-budget.ts';
import { readVisualizeInlineBody, resetVisualizeInlineBodies } from './visualize-inline-body.ts';

const at = { sessionId: 's1', tabId: 'i1', revision: 2, index: 0 };
const deferredPane = {
  kind: 'inline',
  label: 'Pipeline',
  target: 'Pipeline',
  url: '',
  inline: { kind: 'mermaid', source: '', title: 'Pipeline', deferred: true },
};

test('a left-out inline source is read once per tab revision and pane; a full one is used as is', async () => {
  resetVisualizeInlineBodies();
  const reads = [];
  const read = async (...args) => {
    reads.push(args);
    return { kind: 'mermaid', source: 'flowchart LR\n  A --> B', title: 'Pipeline' };
  };
  const first = await readVisualizeInlineBody(deferredPane, at, read);
  assert.equal(first.source, 'flowchart LR\n  A --> B');
  await readVisualizeInlineBody(deferredPane, at, read);
  assert.deepEqual(reads, [['s1', 'i1', 0]], 'the same revision is not read again');
  await readVisualizeInlineBody(deferredPane, { ...at, revision: 3 }, read);
  assert.equal(reads.length, 2, 'a new revision reads again');
  const full = { ...deferredPane, inline: { kind: 'svg', source: '<svg/>' } };
  assert.equal(await readVisualizeInlineBody(full, at, read), full.inline);
  assert.equal(reads.length, 2);
});

test('a failed read is not kept: the next showing asks again', async () => {
  resetVisualizeInlineBodies();
  let calls = 0;
  const failing = async () => {
    calls += 1;
    throw new Error('closed');
  };
  await assert.rejects(readVisualizeInlineBody(deferredPane, at, failing), /closed/);
  await assert.rejects(readVisualizeInlineBody(deferredPane, at, failing), /closed/);
  assert.equal(calls, 2);
});

test('deleting a session releases its inline sources, including a read still in flight', async () => {
  const { releaseVisualizeSession } = await import('./visualize-store.ts');
  resetVisualizeInlineBodies();
  const pending = Promise.withResolvers();
  const first = readVisualizeInlineBody(deferredPane, at, () => pending.promise);
  await readVisualizeInlineBody(deferredPane, { ...at, index: 1 }, async () => ({ source: 'old' }));
  releaseVisualizeSession(at.sessionId);
  pending.resolve({ source: 'late' });
  await first;
  assert.equal((await readVisualizeInlineBody(deferredPane, at, async () => ({ source: 'fresh' }))).source, 'fresh');
  const next = await readVisualizeInlineBody(deferredPane, { ...at, index: 1 }, async () => ({ source: 'new' }));
  assert.equal(next.source, 'new');
});

test('kept sources count against the renderer cache budget by length and go on idle reclaim', async () => {
  resetVisualizeInlineBodies();
  let calls = 0;
  const read = async (_s, _t, index) => {
    calls += 1;
    return { kind: 'mermaid', source: 'x'.repeat(1000 * (index + 1)) };
  };
  await readVisualizeInlineBody(deferredPane, at, read);
  await readVisualizeInlineBody(deferredPane, { ...at, index: 1 }, read);
  assert.equal(totalBudgetedChars(), 3000);
  enforceRendererCacheBudget(2000);
  assert.equal(totalBudgetedChars(), 2000, 'the oldest source goes first');
  await readVisualizeInlineBody(deferredPane, { ...at, index: 1 }, read);
  assert.equal(calls, 2, 'the newer source is still kept');
  _runIdleReclaimForTest();
  assert.equal(totalBudgetedChars(), 0);
  await readVisualizeInlineBody(deferredPane, { ...at, index: 1 }, read);
  assert.equal(calls, 3, 'a reclaimed source is read again');
});
