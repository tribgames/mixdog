import assert from 'node:assert/strict';
import test from 'node:test';

import {
  aggregateRawResult,
  aggregateResultPatch,
  aggregateToolMembers,
  assignUiDiffFromMessage,
  failureDetailText,
  shellCommandExitCode,
  stringUiDiffPatch,
  toolCallOutcome,
  toolResultDisplay,
  uiDiffFromMessage,
  uiDiffPatchFromMessage,
} from '../../src/rows/tool-result-status.mjs';
import {
  deriveToolCardModel,
  deriveToolOutcomeTone,
  displayTerminalStatus,
  shellDisplayStatus,
} from '../../src/rows/tool-card-model.mjs';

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

test('git exits render like shell exits and diff exit-code signals stay successful', () => {
  const exit = settledCard('git', { command: 'git show missing' }, 'exit 128\nfatal: missing ref\n');
  assert.equal(exit.model.terminalStatus, 'exit');
  assert.equal(exit.tone, 'warning');
  const signal = settledCard('git', { command: 'git diff --quiet' }, 'exit 1\n[outcome: no-match]\n');
  assert.equal(signal.model.terminalStatus, 'completed');
  assert.equal(signal.tone, 'success');
  const conflicts = settledCard(
    'git',
    { command: 'git merge-tree --write-tree a b' },
    'exit 1\n[outcome: conflicts]\nmerge has conflicts (see the CONFLICT lines); this is a result, not a command failure\n'
  );
  assert.equal(conflicts.model.terminalStatus, 'completed');
  assert.equal(conflicts.tone, 'success');
});

test('graph file misses and out-of-range reads are empty results, not failures', () => {
  const graph = settledCard('code_graph', { mode: 'callers' }, 'Error: callers: file not found: a.mjs');
  assert.equal(graph.tone, 'success');
  const symbol = settledCard(
    'code_graph',
    { mode: 'references' },
    'Error: code_graph references: symbol "run" not found in src/a.mjs'
  );
  assert.equal(symbol.tone, 'success');
  const gitGrep = settledCard('git', { command: 'git grep absent' }, 'exit 1\n[outcome: no-match]\n');
  assert.equal(gitGrep.tone, 'success');
  const read = settledCard('read', { file_path: 'a.mjs' }, '(no lines in range; file has 10 lines)');
  assert.equal(read.model.resultSummary, '0 lines');
});

test('the aggregate raw result numbers each resolved member output exactly as before', () => {
  const big = `${'line of tool output\n'.repeat(20_000)}tail`;
  const calls = [
    { resolved: true, name: 'grep', rawResultText: 'a.js:1: hit\n\n  ' },
    { resolved: false, name: 'read', rawResultText: 'still running' },
    { resolved: true, name: '', category: 'Search', resultText: 'only display text' },
    { resolved: true, name: 'read', rawResultText: '   \n' },
    { resolved: true, rawResultText: big },
  ];
  // The previous join-based construction is the reference.
  const reference = [];
  for (const rec of calls) {
    if (rec.resolved !== true) continue;
    const text = String(rec.rawResultText ?? rec.resultText ?? '').replace(/\s+$/, '');
    if (!text.trim()) continue;
    reference.push(`${reference.length + 1}. ${String(rec.name || rec.category || 'tool').trim() || 'tool'}\n${text}`);
  }
  const joined = aggregateRawResult(calls);
  assert.equal(joined, reference.join('\n\n'));
  assert.ok(
    joined.startsWith('1. grep\na.js:1: hit\n\n2. Search\nonly display text\n\n3. tool\nline of tool output\n')
  );
  assert.ok(joined.endsWith('\ntail'));
  assert.equal(aggregateRawResult([]), '');
  assert.equal(aggregateRawResult([{ resolved: false, rawResultText: 'x' }]), '');
  assert.equal(aggregateRawResult(null), '');
});

test('git raw and batched failures retain exit classification', () => {
  for (const text of [
    'exit 128\nfatal: missing\n',
    '## git status\n## main\n\n## git show missing\nexit 128\nfatal: missing\nerror: command failed: git show missing',
  ]) {
    assert.deepEqual(toolCallOutcome({ name: 'git' }, text), {
      isCallError: false,
      isExitError: true,
      exitCode: 128,
    });
  }
  assert.equal(toolCallOutcome({ name: 'git' }, 'error: git requires command').isCallError, true);
  assert.equal(toolCallOutcome({ name: 'git' }, '## main\n M a.txt\n').isExitError, false);
});

test("a worktree tool result reads as the git tool's worktree action did", () => {
  assert.equal(toolCallOutcome({ name: 'worktree' }, 'error: not the Lead').isCallError, true);
  assert.deepEqual(toolCallOutcome({ name: 'worktree' }, '{"ok":true}'), {
    isCallError: false,
    isExitError: false,
    exitCode: null,
  });
});

test('a shell differs or conflicts status line right after the exit line is no failed command', () => {
  const shell = { name: 'shell', isError: true };
  for (const result of [
    '[exit code: 1]\n[outcome: differs]\n\ndiff --git a/a b/b\n',
    '[tool output offloaded: shell x]\n\n[exit code: 1]\n[outcome: conflicts]\n\nCONFLICT (content): a',
  ]) {
    assert.deepEqual(toolCallOutcome(shell, result), { isCallError: false, isExitError: false, exitCode: 1 }, result);
  }
  assert.equal(toolCallOutcome(shell, '[exit code: 1]\n\nout\n[outcome: no-match]\n').isExitError, false, 'as before');
});

test('a shell differs or conflicts status line leaves the shown body with the exit header', () => {
  const patch = 'diff --git a/a b/a\n--- a/a\n+++ b/a\n@@ -1 +1 @@\n-x\n+y\n';
  const differs = toolResultDisplay({ isError: true }, `[exit code: 1]\n[outcome: differs]\n\n${patch}`, 'shell');
  assert.equal(differs.text, patch);
  assert.equal(differs.isExitError, false);
  assert.equal(toolResultDisplay({}, '[exit code: 1]\n[outcome: conflicts]\n\nCONFLICT', 'shell').text, 'CONFLICT');
  const printed = toolResultDisplay({}, '[exit code: 1]\n\n[outcome: differs]\nout', 'shell');
  assert.equal(printed.text, '[outcome: differs]\nout', 'a line a program printed stays');
});

test('an outcome a program printed in the output does not change a failing shell row, old git rows unchanged', () => {
  const shell = { name: 'shell', isError: true };
  for (const result of [
    '[exit code: 1]\n\n[outcome: differs]\n',
    '[exit code: 1]\n\nchecking\n[outcome: conflicts]\n',
    '[outcome: differs]\n[exit code: 1]\n\nx',
    '[exit code: 1]\n⚠️ note\n[outcome: conflicts]\n\nx',
  ]) {
    const outcome = toolCallOutcome(shell, result);
    assert.equal(outcome.isExitError || outcome.isCallError, true, result);
  }
  assert.equal(toolCallOutcome({ name: 'git' }, 'exit 1\nCONFLICT\n[outcome: conflicts]').isExitError, false);
  assert.equal(toolCallOutcome({ name: 'git' }, 'exit 1\n[outcome: differs]\ndiff').isExitError, true);
});

test('a coded worktree refusal fails the call, a question for the user does not, old git rows unchanged', () => {
  const unmerged = '{"ok":false,"code":"WORKTREE_UNMERGED","error":"The worktree branch has commits that are not merged."}';
  const dirty = '{"ok":false,"code":"WORKTREE_DIRTY","error":"The worktree has uncommitted changes."}';
  assert.equal(toolCallOutcome({ name: 'worktree' }, unmerged).isCallError, true);
  assert.equal(toolCallOutcome({ name: 'worktree' }, dirty).isCallError, true);
  assert.equal(toolCallOutcome({ name: 'git' }, unmerged).isCallError, false, 'as the old git worktree row read');
  for (const code of ['WORKTREE_DIRTY_CHOICE', 'WORKTREE_LARGE_REPO_CONFIRM']) {
    const asked = `{"ok":false,"code":"${code}","error":"Decide first.","next":"Ask the user."}`;
    assert.equal(toolCallOutcome({ name: 'worktree' }, asked).isCallError, false, code);
  }
});

test('exit 0 is a plain success, never the Exit bucket', () => {
  const rawText = '[exit code: 0]\nall good';
  assert.equal(shellCommandExitCode(rawText), 0);
  assert.deepEqual(toolCallOutcome({ isError: false }, rawText), {
    isCallError: false,
    isExitError: false,
    exitCode: 0,
  });
});

test('a recognized exit 0 wins over a provider error envelope', () => {
  const outcome = toolCallOutcome({ isError: true }, '[exit code: 0]\nnoise on stderr');
  assert.equal(outcome.isCallError, false);
  assert.equal(outcome.isExitError, false);
});

test('non-zero exit is a command failure, not a call error', () => {
  assert.deepEqual(toolCallOutcome({ isError: true }, '[exit code: 2]\nboom'), {
    isCallError: false,
    isExitError: true,
    exitCode: 2,
  });
});

test('offloaded shell previews retain exit classification', () => {
  const rawText = `[tool output offloaded: shell → C:/safe/result.txt (60 KB, 900 lines, sha256 ${'a'.repeat(64)})]\n\n[exit code: 2]\nboom`;
  assert.equal(shellCommandExitCode(rawText), 2);
  assert.deepEqual(toolCallOutcome({ isError: false }, rawText), {
    isCallError: false,
    isExitError: true,
    exitCode: 2,
  });
});

test('recognized no-match is a successful completed probe', () => {
  const rawText = '[exit code: 1]\n[outcome: no-match]\n[completed: shell executed the command]\n\n(no output)';
  assert.deepEqual(toolCallOutcome({ isError: true }, rawText), {
    isCallError: false,
    isExitError: false,
    exitCode: 1,
  });
});

test('timeout/signal results never classify as a plain command exit', () => {
  assert.equal(shellCommandExitCode('[timeout: 5000ms signal: SIGKILL]\n[exit code: 1]'), null);
  const outcome = toolCallOutcome({ isError: true }, '[signal: SIGTERM]\nkilled');
  assert.equal(outcome.isCallError, true);
  assert.equal(outcome.isExitError, false);
});

test('provider envelope error without an exit header is a call failure', () => {
  const outcome = toolCallOutcome({ isError: true }, 'Error: transport failed');
  assert.equal(outcome.isCallError, true);
  assert.equal(outcome.isExitError, false);
});

test('read-only navigation misses stay neutral even with an error envelope', () => {
  const rawText = 'Error: no such path C:\\Users\\missing\\.mixdog\\.';
  assert.deepEqual(toolCallOutcome({ isError: true, toolName: 'find' }, rawText), {
    isCallError: false,
    isExitError: false,
    exitCode: null,
  });
  assert.equal(
    toolCallOutcome({ isError: true, toolName: 'read' }, 'Error: EACCES: permission denied, open C:\\private.txt')
      .isCallError,
    true
  );
});

test('failure detail keeps Ok / Failed / command-failure buckets distinct', () => {
  assert.equal(
    failureDetailText({ succeeded: 1, realErrors: 1, exitErrors: 1, exitCode: 3 }),
    '1 Ok · 1 Failed · 1 Exited non-zero'
  );
  assert.equal(failureDetailText({ succeeded: 0, realErrors: 0, exitErrors: 1, exitCode: 3 }), 'Exited 3');
  // Exit 0 no longer feeds exitErrors, so an all-success group is pure Ok.
  assert.equal(failureDetailText({ succeeded: 2, realErrors: 0, exitErrors: 0 }), '2 Ok');
});

test('shared TUI/desktop tone keeps command failures warning and tool failures red', () => {
  assert.equal(shellDisplayStatus({ exitFailedCount: 1 }), 'exit');
  assert.equal(displayTerminalStatus('exit'), 'Exited');
  assert.equal(deriveToolOutcomeTone({ terminalStatus: 'exit', exitFailedCount: 1 }), 'warning');
  assert.equal(deriveToolOutcomeTone({ terminalStatus: 'failed', callFailedCount: 1 }), 'error');
});

test('message uiDiff copies a present string and blanks a malformed value', () => {
  assert.equal(uiDiffFromMessage(undefined), undefined);
  assert.equal(uiDiffFromMessage({ result: 'ok' }), undefined);
  assert.equal(uiDiffFromMessage({ uiDiff: 'diff --git a b' }), 'diff --git a b');
  assert.equal(uiDiffFromMessage({ uiDiff: 12 }), '');
  assert.deepEqual(uiDiffPatchFromMessage({ uiDiff: 'patch' }), { uiDiff: 'patch' });
  assert.deepEqual(uiDiffPatchFromMessage({}), {});
  const rec = {};
  assignUiDiffFromMessage(rec, { uiDiff: 'kept' });
  assert.equal(rec.uiDiff, 'kept');
  assert.deepEqual(stringUiDiffPatch('only-strings'), { uiDiff: 'only-strings' });
  assert.deepEqual(stringUiDiffPatch(1), {});
});

test('tool result display keeps shell exits as detail and envelope errors as failures', () => {
  assert.deepEqual(toolResultDisplay({ isError: true }, '[exit code: 2]\nboom', 'shell'), {
    isCallError: false,
    isExitError: true,
    exitCode: 2,
    isError: false,
    text: 'boom',
  });
  const failed = toolResultDisplay({ isError: true }, 'transport failed', 'grep');
  assert.equal(failed.isCallError, true);
  assert.equal(failed.isError, true);
  assert.match(failed.text, /^Error:/);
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

test('aggregate members preserve atomic tool identity, inputs, outputs, and order', () => {
  const members = aggregateToolMembers([
    {
      callId: 'call-read',
      name: 'read',
      args: { file_path: 'a.ts' },
      resultText: 'source',
      resolved: true,
      isError: false,
    },
    {
      callId: 'call-shell',
      name: 'shell',
      args: { command: 'exit 2' },
      resultText: 'boom',
      rawResultText: '[exit code: 2]\nboom',
      resolved: true,
      isError: false,
      isExitError: true,
      uiDiff: 'diff --git a b',
    },
  ]);
  assert.deepEqual(
    members.map(({ id, name, args, result, rawResult, exitErrorCount }) => ({
      id,
      name,
      args,
      result,
      rawResult,
      exitErrorCount,
    })),
    [
      {
        id: 'call-read',
        name: 'read',
        args: { file_path: 'a.ts' },
        result: 'source',
        rawResult: 'source',
        exitErrorCount: 0,
      },
      {
        id: 'call-shell',
        name: 'shell',
        args: { command: 'exit 2' },
        result: 'boom',
        rawResult: '[exit code: 2]\nboom',
        exitErrorCount: 1,
      },
    ]
  );
  assert.equal(Object.hasOwn(members[0], 'uiDiff'), false);
  assert.equal(members[1].uiDiff, 'diff --git a b');
});
