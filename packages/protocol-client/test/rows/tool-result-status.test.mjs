import assert from 'node:assert/strict';
import test from 'node:test';

import { aggregateResultPatch, toolCallOutcome } from '../../src/rows/tool-result-status.mjs';
import { deriveToolCardModel, deriveToolOutcomeTone } from '../../src/rows/tool-card-model.mjs';

function settledCard(name, args, result) {
  const outcome = toolCallOutcome({ name, toolKind: /^error:/i.test(result) ? 'error' : 'normal' }, result);
  const callFailedCount = outcome.isCallError ? 1 : 0;
  const exitFailedCount = outcome.isExitError ? 1 : 0;
  const model = deriveToolCardModel({
    name,
    args,
    result,
    rawResult: result,
    isError: outcome.isCallError,
    callErrorCount: callFailedCount,
    exitErrorCount: exitFailedCount,
    count: 1,
    completedCount: 1,
    completedAt: 1,
    nowMs: 2,
  });
  const tone = deriveToolOutcomeTone({
    groupCount: 1,
    callFailedCount,
    exitFailedCount,
    terminalStatus: model.terminalStatus,
  });
  return { model, tone };
}

test('status words inside command output or fetched text do not set the card status', () => {
  const shell = settledCard('shell', { command: 'gh run view' }, '[exit code: 0]\n\nstatus: running\nstatus: failed\n');
  assert.equal(shell.model.terminalStatus, 'completed');
  assert.equal(shell.tone, 'success');
  const page = settledCard('web_fetch', { url: 'https://example.com' }, '# Page\n\nstatus: cancelled\n');
  assert.equal(page.model.terminalStatus, 'completed');
  const background = settledCard(
    'shell',
    { command: 'npm test' },
    'background task\ntask_id: t1\nstatus: running\nstarted: 1\n\nstatus: failed\n'
  );
  assert.equal(background.model.terminalStatus, 'running');
});

test('user takeover and session cancellation render as cancelled, not failed', () => {
  for (const [name, result] of [
    ['computer', 'Error: computer_user_control_active: Computer Use is paused while the user has control'],
    ['computer', 'Error: computer_session_aborted: queued command was cancelled before execution'],
    ['browser', 'Error: Browser command interrupted by local user input. An earlier action may have completed.'],
  ]) {
    const { model, tone } = settledCard(name, {}, result);
    assert.equal(model.terminalStatus, 'cancelled');
    assert.equal(model.detailLine, 'Cancelled');
    assert.equal(tone, 'warning');
  }
  assert.equal(settledCard('browser', {}, 'Error: navigation failed: timed out').tone, 'error');
});

test('non-zero exit is a command failure, not a call error', () => {
  assert.deepEqual(toolCallOutcome({ isError: true }, '[exit code: 2]\nboom'), {
    isCallError: false,
    isExitError: true,
    exitCode: 2,
  });
});

test('aggregate result patch shares Ok/Failed/Exited counts across live and restore paths', () => {
  const calls = [
    { isError: false, isCallError: false, isExitError: false, summary: '12 lines' },
    { isError: true, isCallError: true, isExitError: false, summary: null },
  ];
  const patch = aggregateResultPatch({ calls }, calls, 2);
  assert.equal(patch.isError, true);
  assert.equal(patch.errorCount, 1);
  assert.equal(patch.callErrorCount, 1);
  assert.equal(patch.exitErrorCount, 0);
  assert.equal(patch.count, 2);
  assert.equal(patch.result, '1 Ok · 1 Failed');
  assert.equal(patch.text, patch.result);
  assert.equal(patch.toolMembers.length, 2);
});
