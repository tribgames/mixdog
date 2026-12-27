import assert from 'node:assert/strict';
import test from 'node:test';
import React, { act } from 'react';
import { installTestDom } from './test-support/test-dom.mjs';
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
