import assert from 'node:assert/strict';
import test from 'node:test';
import { rowOf } from '../../../../packages/protocol-client/src/rows.ts';
import { transcriptTurnKeys } from './renderer-logic.mjs';
import { turnSampledOutput } from './transcript-rows.ts';

const OWNER = 'sess_lead';
/** Where the desktop resolved the worker's `site/a.html`: its own worktree, not the lead's folder. */
const TARGET = '/w/worktree-1/site/a.html';

/** A worker's open of `TARGET` as the lead's conversation keeps it (owner_opens.rs), through the protocol client. */
function workerOpen(id, at, source) {
  const input = source ? { content: { kind: 'html', title: 'Big', source } } : { targets: [TARGET], label: 'A' };
  const tabs = [
    { id: 'v2', kind: source ? 'inline' : 'html', label: source ? 'Big' : 'A', target: source ? 'Big' : TARGET },
  ];
  return rowOf({
    type: 'toolCall',
    id,
    name: 'visualize',
    input: { action: 'open', input },
    meta: {
      status: 'completed',
      at,
      ext: {
        openedBy: {
          taskId: 'task_w1',
          sessionId: 'sess_w1',
          callId: 'call_w',
          tabs,
          ownerTurnId: 'turn_a',
          launchCallId: 'call_launch',
        },
      },
    },
    run: {
      result: `Showing ${source ? 'Big' : 'site/a.html'} as tab v2 (version 1).`,
      toolMeta: { code: 'visualize_owner', missing: [], ownerSessionId: OWNER },
    },
  });
}

const tool = (id, name, turnId, callId, args, result, at) => ({
  kind: 'tool',
  id,
  name,
  turnId,
  callId,
  args,
  result,
  status: 'done',
  completedCount: 1,
  startedAt: at,
  completedAt: at,
});

/** Turn A launches a worker; turn B is the lead's next one. `arrived` lands among B's rows, as a worker's open does when it
 *  comes while B runs. */
function conversation(
  arrived,
  bEnd = { kind: 'turndone', id: 'd2', status: 'done', attemptId: 'att2', checkpointId: 'cp2' }
) {
  return [
    { kind: 'user', id: 'u1', turnId: 'turn_a', checkpointId: 'cp1', text: 'build a page in the background', at: 1 },
    tool('t-agent', 'agent', 'turn_a', 'call_launch', { agent: 'worker', prompt: 'build it' }, 'task_w1 started', 2),
    { kind: 'assistant', id: 'a1', turnId: 'turn_a', text: 'A worker is on it.', at: 3 },
    { kind: 'turndone', id: 'd1', status: 'done', attemptId: 'att1', checkpointId: 'cp1', at: 4 },
    { kind: 'user', id: 'u2', turnId: 'turn_b', checkpointId: 'cp2', text: 'meanwhile, check my notes', at: 10 },
    ...arrived,
    { ...bEnd, at: 30 },
  ];
}

test('a retry of a later turn that failed before any output of its own resubmits its prompt, a worker’s open among its rows or not', () => {
  const failed = { kind: 'turndone', id: 'd2', status: 'error', attemptId: 'att2', checkpointId: 'cp2' };
  const items = conversation([workerOpen('visualize-open-1', 20)], failed);
  const keys = transcriptTurnKeys(items);
  const later = keys[items.findIndex((item) => item.id === 'u2')];
  assert.equal(turnSampledOutput(items, keys, later), false);
});
