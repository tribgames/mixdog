// The Agents pane's work section: a collapsible group per Lead session (its
// own menu by `…`, right-click or touch long-press), the Lead row and one row
// per child agent; plus the status and time helpers the contact rows use.
import assert from 'node:assert/strict';
import test, { after } from 'node:test';
import { installTestDom } from './test-support/test-dom.mjs';

// react-dom's one-time event-support detection needs a DOM at import time.
const { restore: restoreBootstrapDom } = installTestDom(null);
after(restoreBootstrapDom);
const [{ agentActivityGroups }, { agentGroupIndicator }] = await Promise.all([
  import('./agent-activity-model.ts'),
  import('./agent-chat-summary.ts'),
]);

const NOW = Date.now();
const lead = (overrides = {}) => ({
  tag: 'lead:lead-a',
  agent: 'lead',
  sessionId: 'lead-a',
  ownerSessionId: 'lead-a',
  status: 'idle',
  stage: 'idle',
  idleSince: new Date(NOW - 60_000).toISOString(),
  ...overrides,
});
const worker = (tag, overrides = {}) => ({
  tag,
  agent: 'worker',
  sessionId: `s-${tag}`,
  ownerSessionId: 'lead-a',
  parentSessionId: 'lead-a',
  status: 'idle',
  stage: 'idle',
  settledAt: new Date(NOW - 30_000).toISOString(),
  ...overrides,
});
const running = { status: 'running', stage: 'running', turnStartedAt: NOW - 5_000, settledAt: null };
function indicator(pool, unread = []) {
  const [group] = agentActivityGroups(pool, (id) => id === 'lead-a');
  return agentGroupIndicator('lead-a', group.nodes, new Set(unread));
}

test("a home thread's work gives its contact exactly one status: approval > failure > running > unread, nothing when read", () => {
  const approval = worker('ask', { ...running, awaitingUser: 'approval' });
  const failed = worker('crash', { status: 'failed', stage: 'failed', failureReason: 'stalled' });
  const busy = worker('busy', running);
  assert.deepEqual(indicator([lead(), approval, failed, busy], ['lead-a']), { kind: 'attention' });
  assert.deepEqual(indicator([lead(), failed, busy], ['lead-a']), { kind: 'error' });
  assert.deepEqual(indicator([lead(), busy], ['lead-a']), { kind: 'running' });
  // The Lead's own work runs the spinner too.
  assert.deepEqual(indicator([lead(running)]), { kind: 'running' });
  // Only the owner's own unread reply marks the row: a finished member's
  // result reaches the user through the owner, never as a second dot.
  assert.deepEqual(indicator([lead(), worker('done')], ['lead-a', 's-done']), { kind: 'unread', count: 1 });
  assert.equal(indicator([lead(), worker('done')], ['s-done']), null);
  assert.equal(indicator([lead(), worker('done')]), null);
});
