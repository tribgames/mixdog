import assert from 'node:assert/strict';
import test from 'node:test';
import { worktreeFailure } from '../../renderer/worktree-branch-model.ts';
import { coreErrorForWindow } from '../../shared/core-lanes/core-error.ts';
import { worktreeErrorWithCode } from '../../shared/worktree-error.ts';

// The client library's failure shape: `message` is `<code> <reason> <jsonrpc message>`, `detail.data` the ErrorData.
const rpcFailure = (data) =>
  Object.assign(new Error(`-32600 ${data.reason} ${data.reason}`), {
    name: 'ClientError',
    detail: { kind: 'rpc', code: -32600, reason: data.reason, message: data.reason, data },
  });

test('a refused undo reaches the window with its closed cause as detail and its code beside it', () => {
  const pending = coreErrorForWindow(
    rpcFailure({
      reason: 'domainError',
      domain: 'session',
      code: 'undoPending',
      message: 'An undo operation is pending on this thread.',
      detail: { type: 'undoError', reason: 'undoPending' },
    })
  );
  assert.equal(pending.message, 'An undo operation is pending on this thread.');
  assert.equal(pending.code, 'undoPending');
  assert.deepEqual(pending.detail, { kind: 'undoError', reason: 'undoPending' });
  const ineligible = coreErrorForWindow(
    rpcFailure({
      reason: 'domainError',
      domain: 'session',
      code: 'undoTargetNotUserPrompt',
      message: 'Not a prompt.',
      detail: { type: 'undoIneligible', reason: 'notUserPrompt' },
    })
  );
  assert.deepEqual(ineligible.detail, { kind: 'undoIneligible', reason: 'notUserPrompt' });
});

test('a coded worktree refusal reaches the page in the shape worktreeFailure reads', () => {
  const shown = coreErrorForWindow(
    rpcFailure({
      reason: 'domainError',
      domain: 'worktree',
      code: 'WORKTREE_DIRTY',
      detail: { type: 'worktreeDirty', reason: 'project-dirty', count: 2, paths: ['a.ts', 'b.ts'] },
    })
  );
  // The same framing worktreeErrorWithCode gives an error: the code leads, the details trail as JSON.
  const node = worktreeErrorWithCode(
    Object.assign(new Error('WORKTREE_DIRTY'), {
      code: 'WORKTREE_DIRTY',
      details: { reason: 'project-dirty', count: 2, paths: ['a.ts', 'b.ts'] },
    })
  );
  assert.equal(shown.message, node.message);
  assert.equal(shown.code, 'WORKTREE_DIRTY');
  // Across IPC only the message survives; the page reads the code and details back out of it.
  const failure = worktreeFailure(new Error(shown.message));
  assert.equal(failure.code, 'WORKTREE_DIRTY');
  assert.deepEqual(failure.details, { reason: 'project-dirty', count: 2, paths: ['a.ts', 'b.ts'] });
});
