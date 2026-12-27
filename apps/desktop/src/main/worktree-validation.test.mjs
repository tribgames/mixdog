import assert from 'node:assert/strict';
import test from 'node:test';
import { requiredDesktopCapabilityRequest } from './ipc-capability-request.ts';
const request = (capability, ...args) => requiredDesktopCapabilityRequest({ capability, args });

test('worktree capability arguments of the wrong shape are rejected', () => {
  for (const input of [
    { projectPath: '/p', branch: 'origin/x', remote: 'yes' },
    { projectPath: '/p', branch: 'origin/x', remote: true, create: true },
  ]) {
    assert.throws(() => request('selectProjectBranch', input), TypeError);
  }
  for (const [capability, ...args] of [
    ['getBranchMenu', {}],
    ['getProjectBranchMenu'],
    ['getProjectBranchMenu', { projectPath: '' }],
    ['getProjectBranchMenu', { projectPath: '/p', sessionId: 's' }],
    ['selectProjectBranch', { projectPath: '/p' }],
    ['selectProjectBranch', { branch: 'dev' }],
    ['selectProjectBranch', { projectPath: '/p', branch: 'dev', create: 'yes' }],
    ['selectProjectBranch', { projectPath: '/p', branch: 'dev', expectedRevision: 0 }],
    ['selectProjectBranch', { projectPath: '/p', branch: 'dev', startPoint: 'abc1234' }],
    ['selectProjectBranch', { projectPath: '/p', branch: 'dev', create: true, startPoint: '--force' }],
    ['selectProjectBranch', { projectPath: '/p', branch: 'dev', create: true, startPoint: 'main' }],
    ['selectProjectBranch', { projectPath: '/p', detach: '--detach' }],
    ['selectProjectBranch', { projectPath: '/p', detach: 'main' }],
    ['selectProjectBranch', { projectPath: '/p', detach: 'abc1234', branch: 'main' }],
    ['selectProjectBranch', { projectPath: '/p', detach: 'abc1234', create: true }],
    ['selectProjectBranch', { projectPath: '/p', detach: 'abc1234', startPoint: 'abc1234' }],
    ['selectBranch'],
    ['selectBranch', { branch: '' }],
    ['selectBranch', { branch: 'main', cwd: '/elsewhere' }],
    ['selectBranch', { branch: 'main', expectedRevision: -1 }],
    ['requestWorktree', 'name'],
    ['requestWorktree', { name: 3 }],
    ['requestWorktree', { confirmLarge: 'yes' }],
    ['requestWorktree', { provision: 'yes' }],
    ['requestWorktree', { provision: true, carryChanges: 'stash' }],
    ['requestWorktree', { provision: true, prompt: 'p', txId: 't' }],
    ['selectBranch', { branch: 'main', confirmLarge: 1 }],
    ['mergeWorkspace', { target: 'main' }],
    ['mergeWorkspace', { confirmed: true }],
    ['mergeWorkspace', { confirmed: true, target: 'main', cleanup: 'yes' }],
    ['mergeProjectBranch', { projectPath: '/p', branch: 'dev' }],
    ['mergeProjectBranch', { projectPath: '/p', target: 'main' }],
    ['mergeProjectBranch', { branch: 'dev', target: 'main' }],
    ['mergeProjectBranch', { projectPath: '/p', branch: 'dev', target: 'main', confirmed: true }],
    ['listWorktrees', {}],
    ['pruneWorktrees', { force: true }],
    ['removeWorktree', { force: 'yes' }],
    ['setWorktreeSettings', {}],
    ['setWorktreeSettings', { newTaskDefault: 'on' }],
    ['setWorktreeSettings', { sizeWarnBytes: 1.5 }],
    ['setWorktreeSettings', { autoCleanup: 1 }],
    ['setWorktreeSettings', { unknown: true }],
    ['setWorktreeSettings', { branchPrefix: 3 }],
    ['setWorktreeSettings', { maxWorktrees: -1 }],
    ['setWorktreeSettings', { maxWorktrees: 1001 }],
    ['setWorktreeSettings', { unusedDays: 1.5 }],
    ['setWorktreeSettings', { cleanupArchived: 'yes' }],
    ['setWorktreeSettings', { deleteBranch: 'yes' }],
    ['deleteWorktree'],
    ['deleteWorktree', {}],
    ['deleteWorktree', { entryId: 'x', force: 'yes' }],
    ['deleteWorktree', { entryId: 'x', sessionId: 's' }],
    ['restoreWorktree', {}],
    ['keepWorktree', { entryId: 'x', kept: 'yes' }],
  ]) {
    assert.throws(() => request(capability, ...args), TypeError, `${capability} ${JSON.stringify(args)}`);
  }
});
