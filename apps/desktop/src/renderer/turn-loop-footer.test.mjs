import assert from 'node:assert/strict';
import test from 'node:test';
import React, { act } from 'react';
import { installTestDom } from './test-support/test-dom.mjs';
import { mountTranscriptPane } from './test-support/transcript-pane.mjs';
import { TranscriptResponseFooter } from './transcript-row';
import { liveLoopOf, TurnLoopContext, turnLoopOf } from './turn-loop';

const NOW = 1_800_000_000_000;
const LOOP = NOW - 300_000;
/** The loop's first turn: it started agents, which still ran as it ended. */
const first = {
  kind: 'turndone',
  id: 'end-1',
  status: 'complete',
  toolCount: 3,
  elapsedMs: 40_000,
  at: LOOP + 40_000,
  loopStartedAt: LOOP,
  backgroundRemaining: true,
};
const reply = { kind: 'assistant', id: 'reply-1', text: 'Started the agents.', at: LOOP + 39_000 };
/** The core's runtime `turnLoop` while two agents of the loop run. */
const agentsRunning = { startedAt: LOOP, turnId: 't1', running: 2, queued: 0, shells: 0, reports: 0 };
function mount(t) {
  let now = NOW;
  t.mock.method(Date, 'now', () => now);
  const dom = installTestDom(t, { rootId: 'root', globals: { React } });
  /** `snapshot`: the core's live fields; `running`: a turn runs. */
  const show = (items, { snapshot = {}, running = false } = {}, ...children) =>
    act(async () =>
      dom.root.render(
        React.createElement(
          TurnLoopContext.Provider,
          { value: turnLoopOf(items, liveLoopOf(snapshot, running)) },
          ...children
        )
      )
    );
  return { ...dom, show, advance: (ms) => (now += ms) };
}

const statuses = (document) => [...document.querySelectorAll('.turn-status')].map((node) => node.textContent);
test('a turn ending with its agents still running names the work the core counts, with no loop clock and no end time', async (t) => {
  const { document, show } = mount(t);
  const footer = React.createElement(TranscriptResponseFooter, { item: reply, completion: first });
  await show([first], { snapshot: { turnLoop: agentsRunning } }, footer);
  assert.deepEqual(statuses(document), ['2 agents running']);
  assert.equal(document.querySelector('.response-time'), null, 'a loop still running has no end time');
});

test('commands the open loop waits for keep the answer in progress; once it closes, those that still run stand beside the finished one, before its actions', async (t) => {
  const view = await mountTranscriptPane(t);
  const prompt = { kind: 'user', id: 'prompt', text: 'Start the server and the checks', at: LOOP };
  const foot = () => {
    const footer = view.document.querySelector('.response-footer');
    return {
      status: footer.querySelector('.turn-status > span:last-of-type').textContent,
      moves: Boolean(footer.querySelector('.turn-status-dots')),
      ended: Boolean(footer.querySelector('.response-time')),
      beside: footer.querySelector('.running-commands')?.textContent || undefined,
    };
  };
  const answered = [prompt, reply, first];
  const waits = { startedAt: LOOP, turnId: 't1', running: 0, queued: 0, shells: 1, reports: 0 };
  await view.render({ items: answered, turnLoop: waits, shellJobs: { count: 3 } });
  assert.deepEqual(foot(), { status: '1 command running', moves: true, ended: false, beside: undefined });

  const closed = [...answered, { kind: 'loopdone', id: 'done', loopStartedAt: LOOP, loopSettledAt: LOOP + 90_000 }];
  const finished = { status: 'Worked for 40s', moves: false, ended: true };
  await view.render({ items: closed, shellJobs: { count: 2 } });
  assert.deepEqual(foot(), { ...finished, beside: '2 commands running' });
  const count = view.document.querySelector('.response-footer > .running-commands');
  assert.ok(
    count.previousElementSibling.matches('.response-time') && count.nextElementSibling.matches('.message-actions')
  );
  await view.render({ items: closed, shellJobs: { count: 1 } });
  assert.deepEqual(foot(), { ...finished, beside: '1 command running' });

  const woken = [...closed, { kind: 'user', id: 'next', text: 'And now?', at: LOOP + 100_000 }];
  await view.render({ items: woken, busy: true, shellJobs: { count: 1 }, activityAt: LOOP + 100_000 });
  assert.deepEqual(foot(), { ...finished, beside: undefined }, 'another turn runs: this answer is not the last');
  await view.render({ items: closed, shellJobs: { count: 0 } });
  assert.deepEqual(foot(), { ...finished, beside: undefined });
});
