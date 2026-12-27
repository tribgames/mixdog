import test from 'node:test';
import assert from 'node:assert/strict';
import React, { act } from 'react';
import { TurnReviewBar } from './TurnReview';
import { installReviewDom } from './turn-review-test-support.mjs';

function mount(t, sessionId = 'sess-review-calls') {
  const pending = [];
  const requests = [];
  const reviewChanged = new Set();
  let reviewRevision = 0;
  const { dom, root } = installReviewDom(t, {
    desktop: {
      invokeCapability(request) {
        requests.push(request);
        return new Promise((resolve) => pending.push(resolve));
      },
      sections: {
        snapshot: async () => ({ status: { state: 'connected' }, entries: [] }),
        subscribe(listener) {
          reviewChanged.add(listener);
          return () => reviewChanged.delete(listener);
        },
      },
    },
  });
  const render = (items, busy, active = true) =>
    act(async () => root.render(React.createElement(TurnReviewBar, { items, sessionId, active, busy })));
  /** The host's TURN_REVIEW_CHANGED push: the runtime says the review may read differently. */
  const push = () =>
    act(async () => {
      const entry = { section: 'reviewDiff', key: null, revision: ++reviewRevision, value: {} };
      for (const listener of [...reviewChanged])
        listener({ kind: 'sections', changes: [{ section: 'reviewDiff', key: null, entry }] });
    });
  const answer = (value = {}) =>
    act(async () =>
      pending.shift()({
        value: {
          supported: true,
          authoritative: true,
          snapshotKind: 'worktree',
          patch: '',
          files: [],
          agents: [],
          ...value,
        },
      })
    );
  const bar = () => dom.window.document.querySelector('.turn-review-bar');
  const entryPending = () => Boolean(dom.window.document.querySelector('[data-entry-pending]'));
  return { dom, render, answer, push, bar, entryPending, pending, requests };
}

const prompt = { kind: 'user', id: 'prompt', text: 'Change a file' };
const edit = (id) => ({ kind: 'tool', id, name: 'apply_patch', args: {}, result: `Updated ${id}` });

test("a new prompt never shows the previous turn's review the runtime still answers with", async (t) => {
  const { render, answer, bar } = mount(t);
  const earlier = [
    { kind: 'user', id: 'turn-1', text: 'First' },
    edit('earlier'),
    { kind: 'turndone', id: 'done-1' },
    { kind: 'user', id: 'turn-2', text: 'Second' },
    { kind: 'status', id: 'thinking', status: 'Thinking' },
  ];
  const changed = { files: [{ path: 'a.txt', status: 'M', additions: 2, deletions: 0 }] };
  await render(earlier, true);
  await answer({ ...changed, snapshotKind: 'scoped', checkpointId: 'turn-1' });
  assert.equal(bar(), null);

  await render([...earlier, edit('current')], true);
  await answer({ ...changed, checkpointId: 'turn-2' });
  assert.ok(bar(), "the current turn's own review shows");
});

test('re-entering a session never lets its superseded read overwrite the newer answer', async (t) => {
  const pending = [];
  const requests = [];
  const { dom, root } = installReviewDom(t, {
    desktop: {
      invokeCapability(request) {
        requests.push(request);
        return new Promise((resolve) => pending.push(resolve));
      },
    },
  });
  const render = (sessionId, busy) =>
    act(async () =>
      root.render(React.createElement(TurnReviewBar, { items: [prompt, edit('same')], sessionId, active: true, busy }))
    );
  const reply = (index, additions) =>
    act(async () =>
      pending[index]({
        value: {
          supported: true,
          authoritative: true,
          snapshotKind: 'worktree',
          patch: '',
          agents: [],
          files: [{ path: 'a.txt', status: 'M', additions, deletions: 0 }],
        },
      })
    );
  const text = () => dom.window.document.querySelector('.turn-review-bar')?.textContent || '';

  await render('sess-reenter-a', true);
  await render('sess-reenter-b', true);
  await render('sess-reenter-a', true);
  assert.equal(requests.length, 3);
  assert.equal(requests[2].sessionId, 'sess-reenter-a');
  await reply(2, 5);
  assert.match(text(), /\+5/);
  await reply(0, 1);
  assert.match(text(), /\+5/, 'the older read of the same session is dropped');
  assert.doesNotMatch(text(), /\+1/);
  await reply(1, 2);
  assert.match(text(), /\+5/);
});

test('a turn of 200 lane publications reads the review once per file-changing tool and once at its end', async (t) => {
  const { render, pending, answer, requests } = mount(t, 'sess-review-publications');
  const drain = async () => {
    while (pending.length) await answer();
  };
  const publish = async (items, busy) => {
    await render(items, busy);
    await drain();
  };
  // The turn's first activity opens the review (one read); the count starts after it.
  let items = [prompt, { kind: 'text', id: 'first-text', text: 'start' }];
  await publish(items, true);
  const baseline = requests.length;
  const changing = new Set([50, 100, 150]);
  for (let index = 1; index <= 200; index += 1) {
    const item = changing.has(index)
      ? edit(`patch-${index}`)
      : index % 4 === 0
        ? { kind: 'text', id: `text-${index}`, text: `chunk ${index}` }
        : { kind: 'tool', id: `read-${index}`, name: 'read', args: {}, result: 'text', completedAt: index };
    items = [...items, item];
    await publish(items, true);
  }
  assert.equal(requests.length - baseline, 3, 'only the three file-changing tools read while the turn runs');
  await publish([...items, { kind: 'turndone', id: 'done' }], false);
  assert.equal(requests.length - baseline, 4, "the turn's end reads once more");
});
