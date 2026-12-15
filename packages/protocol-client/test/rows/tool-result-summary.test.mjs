import assert from 'node:assert/strict';
import test from 'node:test';

import {
  extractErrorCause,
  isEmptyLookupResult,
  parseLineDelta,
  summarizeToolResult,
} from '../../src/rows/tool-result-summary.mjs';
import { cancelledCallWasStopped } from '../../src/rows/tool-status.mjs';
import { formatAggregateDetail } from '../../src/rows/tool-surface.mjs';
import {
  renderAgentCompletionEnvelope,
  renderShellCompletionEnvelope,
} from '../../src/shared/task-notification-envelope.mjs';

test('ask_user summaries cover picks, and a composer reply compactly', () => {
  assert.equal(
    summarizeToolResult(
      'ask_user',
      {},
      'User has answered your questions: "q"="A". You can now continue with these answers in mind.'
    ),
    '"q"="A".'
  );
  assert.equal(
    summarizeToolResult(
      'ask_user',
      {},
      'User replied in chat: "keep \\"sort\\"". User has answered your questions: "q1"="PG"; "q2"=(no answer). You can now continue with these answers in mind.'
    ),
    'Answered in chat: keep "sort"'
  );
  assert.equal(
    summarizeToolResult(
      'ask_user',
      {},
      'User replied in chat: "just text". You can now continue with these answers in mind.'
    ),
    'Answered in chat: just text'
  );
});

test('git summaries accept raw status, mutations, batches, failures and stored JSON', () => {
  assert.equal(summarizeToolResult('git', {}, '## main\n M a.txt\n'), '## main');
  assert.equal(summarizeToolResult('git', {}, ''), '(No Output)');
  assert.equal(summarizeToolResult('git', {}, '[main abc1234] title\n 1 file changed\n'), '[main abc1234] title');
  assert.equal(summarizeToolResult('git', {}, '## git add a.txt\n\n## git status\n## main\nA  a.txt\n'), '## main');
  assert.equal(summarizeToolResult('git', {}, 'exit 128\nfatal: missing ref\n'), 'Exit 128');
  assert.equal(
    summarizeToolResult(
      'git',
      {},
      '## git show missing\nexit 128\nfatal: missing\nerror: command failed: git show missing'
    ),
    'Exit 128'
  );
  assert.equal(summarizeToolResult('git', {}, 'blob contents\nexit 128\n'), 'blob contents');
  assert.equal(
    summarizeToolResult(
      'git',
      {},
      '## git status\n## main\n\n## git show missing\nexit 128\nfatal: missing\nerror: command failed: git show missing'
    ),
    'Exit 128'
  );
  assert.equal(
    summarizeToolResult('git', {}, 'error: command must begin with git'),
    'error: command must begin with git'
  );
  assert.equal(summarizeToolResult('git', {}, '{"ok":true,"clean":true}'), 'Ok');
  assert.equal(summarizeToolResult('worktree', { action: 'enter' }, '{"ok":true,"clean":true}'), 'Ok');
  assert.equal(summarizeToolResult('worktree', { action: 'enter' }, 'error: not the Lead'), 'error: not the Lead');
  const unmerged =
    '{"ok":false,"code":"WORKTREE_UNMERGED","error":"The worktree branch has commits that are not merged."}';
  assert.equal(
    summarizeToolResult('worktree', { action: 'remove' }, unmerged),
    'The worktree branch has commits that are not merged.'
  );
  assert.equal(
    summarizeToolResult('git', { action: 'worktree' }, unmerged),
    'Failed',
    'as the old git worktree row read'
  );
});

test('tagged completion summaries show result content or failure, not wire fields', () => {
  const completed = renderAgentCompletionEnvelope({
    id: 'task_agent_summary',
    status: 'completed',
    result: '**Reviewed** three files.',
  });
  assert.equal(summarizeToolResult('agent', {}, completed), 'Reviewed three files.');
  const failed = renderAgentCompletionEnvelope({
    id: 'task_agent_summary',
    status: 'failed',
    error: 'quota exhausted',
  });
  assert.equal(summarizeToolResult('agent', {}, failed, true), 'quota exhausted');
  assert.equal(summarizeToolResult('agent', {}, failed), null);
  const shell = renderShellCompletionEnvelope({
    jobId: 'job_summary',
    status: 'completed',
    exitCode: 2,
    command: 'npm test',
  });
  assert.equal(summarizeToolResult('shell', {}, shell), 'Shell task completed (exit 2): npm test');
});

test('line deltas accept native, JS, legacy, and aggregated count fields', () => {
  for (const text of [
    '+292/-2',
    '+292 -2',
    '+292 Lines · -2 Lines',
    '(+292 lines, -2 lines)',
    '+291 lines · -1 line, +1 line · -1 line',
  ]) {
    assert.deepEqual(parseLineDelta(text), { added: 292, removed: 2, seen: true }, text);
  }
  assert.deepEqual(parseLineDelta('+0 -0'), { added: 0, removed: 0, seen: true });
});

test('line deltas ignore signed numbers in filenames and unrelated details', () => {
  for (const filename of [
    'report-20260920.md',
    'report-2026-09-20.md',
    'report+20260920.md',
    'report -20260920.md',
    '-20260920',
    'report-20260920',
  ]) {
    const summary = `Created ${filename}`;
    assert.deepEqual(parseLineDelta(summary), { added: 0, removed: 0, seen: false }, summary);
    assert.deepEqual(
      parseLineDelta(`${summary} · +292 lines · -2 lines`),
      { added: 292, removed: 2, seen: true },
      summary
    );
  }
  for (const text of [null, '', 'Exit -1', 'cost +1.25', 'version-123', 'read 20 lines']) {
    assert.deepEqual(parseLineDelta(text), { added: 0, removed: 0, seen: false }, String(text));
  }
});

test('patch summaries and card aggregation preserve only actual edit counts', () => {
  const created = summarizeToolResult(
    'apply_patch',
    {},
    'Applied 1 File (Native)\n  OK Add reports/report-20260920.md — +292'
  );
  const modified = summarizeToolResult(
    'apply_patch',
    {},
    'Applied 1 File (JS)\n  OK Modify reports/report+20260912.md — +1 Line · -2 Lines'
  );
  assert.equal(created, 'Created report-20260920.md · +292 lines');
  assert.equal(modified, 'Updated report+20260912.md · +1 line · -2 lines');
  assert.deepEqual(parseLineDelta(created), { added: 292, removed: 0, seen: true });
  assert.equal(formatAggregateDetail([created, modified]), '+293 lines · -2 lines');
  assert.equal(formatAggregateDetail(['Created report-20260920.md']), 'Created report-20260920.md');
});

test('aggregate detail merges counted summaries by kind in first-seen order and dedupes the rest', () => {
  assert.equal(
    formatAggregateDetail(['Read 3 lines', '5 lines', 'image', 'Found 48 matches', 'Found 1 match', 'Docs', 'Docs']),
    '8 lines, 1 image, 49 matches, Docs'
  );
});

test("an edit's delete and move read as their outcome line and fold into the files-changed detail", () => {
  const deleted = summarizeToolResult('edit', { file_path: 'a.txt', op: 'delete' }, 'Deleted a.txt');
  const moved = summarizeToolResult('edit', { file_path: 'b.txt', op: 'move', to: 'c/b.txt' }, 'Moved b.txt → c/b.txt');
  assert.equal(deleted, 'Deleted a.txt');
  assert.equal(moved, 'Moved b.txt → c/b.txt');
  assert.equal(formatAggregateDetail([moved]), 'Moved b.txt → c/b.txt');
  assert.equal(formatAggregateDetail([deleted, moved]), 'Updated 2 files');
  assert.equal(
    summarizeToolResult(
      'edit',
      { file_path: 'a.txt', old_string: 'x', new_string: 'y' },
      'Updated a.txt (1 replacement)'
    ),
    null
  );
});

test('aggregate detail keeps a dry-run check delta out of the real edit delta', () => {
  assert.equal(
    formatAggregateDetail(['Checked a.js · +7 -5', 'Checked b.js · +1 -1']),
    'Checked 2 files · +8 lines · -6 lines'
  );
  assert.equal(
    formatAggregateDetail(['Updated a.js · +1 line · -2 lines', 'Checked a.js · +7 line · -5 lines']),
    '+1 line · -2 lines, Checked a.js'
  );
});

test('shell exit summaries accept both wire marker spellings', () => {
  assert.equal(summarizeToolResult('shell', {}, '[exit: 2]'), 'Exit 2');
  assert.equal(summarizeToolResult('shell', {}, '[exit code: 2]'), 'Exit 2');
  assert.equal(summarizeToolResult('shell', {}, '[status: failed]\n[exit code: 2]'), 'Failed · Exit 2');
});

test('status envelopes do not become successful agent or JSON result bodies', () => {
  assert.equal(summarizeToolResult('agent', {}, 'agent task: task-1\nstatus: completed\nmodel: gpt-5'), null);
  assert.equal(summarizeToolResult('request_user_input', {}, '{"status":"completed","message":"ok"}'), null);
  assert.equal(summarizeToolResult('web_search', {}, 'background task\ntask_id: t1\nstatus: running'), null);
});

test('envelope fields and the background task header never become the summary', () => {
  assert.equal(
    summarizeToolResult('task', {}, 'background task\ntask_id: t\nsurface: web_search\nstatus: completed'),
    null
  );
  assert.equal(summarizeToolResult('task', {}, 'surface: web_search\noperation: search\nlabel: x\nexit_code: 0'), null);
  assert.equal(
    summarizeToolResult('shell', {}, 'background task\ntask_id: t\nlabel: sleep\nstatus: running\n\nbuilding…'),
    'building…'
  );
  assert.equal(summarizeToolResult('shell', {}, 'background task\ntask_id: t\nstatus: running'), null);
});

test('task and shell result phrases go through the translate callback', () => {
  const ko = { Completed: '완료', Cancelled: '취소됨', Running: '실행 중' };
  const translate = (key, original, options = {}) => {
    if (key === 'Shell task {{status}} (exit {{code}})') return `셸 작업 ${options.status} (종료 ${options.code})`;
    if (key === 'Background tasks: {{count}}') return `백그라운드 작업 ${options.count}개`;
    if (key === '{{count}} items') return `${options.count}개`;
    return ko[key] ?? original;
  };
  const notice = renderShellCompletionEnvelope({
    jobId: 'job_1',
    status: 'completed',
    exitCode: 0,
    command: 'npm test',
  });
  assert.equal(summarizeToolResult('shell', {}, notice, false, translate), '셸 작업 완료 (종료 0): npm test');
  assert.equal(summarizeToolResult('shell', {}, notice), 'Shell task completed (exit 0): npm test');
  assert.equal(summarizeToolResult('task', {}, 'cancelled', false, translate), '취소됨');
  assert.equal(summarizeToolResult('task', {}, 'cancelled'), 'cancelled');
  assert.equal(
    summarizeToolResult('task', {}, 'background tasks: 3\n- a shell/shell running', false, translate),
    '백그라운드 작업 3개'
  );
  assert.equal(summarizeToolResult('task', {}, 'background tasks: 3\n- a'), 'background tasks: 3');
  assert.equal(summarizeToolResult('task', {}, 'Job still running; 2 new lines.', false, translate), '실행 중');
  assert.equal(summarizeToolResult('cwd', {}, '[]', false, translate), '0개');
});

test('every status spelling maps to one localized vocabulary, including error results', () => {
  const ko = {
    Queued: '대기열',
    Running: '실행 중',
    Completed: '완료',
    Failed: '실패',
    Cancelled: '취소됨',
    'Timed out': '시간 초과',
    Pending: '대기 중',
  };
  const translate = (key, original, options = {}) => {
    if (key === 'Shell task {{status}} (exit {{code}})') return `셸 작업 ${options.status} (종료 ${options.code})`;
    return ko[key] ?? original;
  };
  const expected = {
    queued: '대기열',
    running: '실행 중',
    completed: '완료',
    failed: '실패',
    cancelled: '취소됨',
    timeout: '시간 초과',
    pending: '대기 중',
  };
  for (const [status, label] of Object.entries(expected)) {
    assert.equal(summarizeToolResult('shell', {}, `[status: ${status}]`, false, translate), label, status);
  }
  const failedNotice = renderShellCompletionEnvelope({
    jobId: 'job_1',
    status: 'failed',
    exitCode: 2,
    command: 'npm test',
  });
  assert.equal(summarizeToolResult('shell', {}, failedNotice, true, translate), '셸 작업 실패 (종료 2): npm test');
  assert.equal(summarizeToolResult('shell', {}, failedNotice, true), 'Shell task failed (exit 2): npm test');
});

test('translate callback is invoked only for module-authored phrases', () => {
  const calls = [];
  const tr = (key, original, options) => {
    calls.push([key, original, options]);
    return `T(${key})`;
  };
  const keys = () => calls.splice(0).map(([key, , options]) => [key, options]);

  assert.equal(summarizeToolResult('read', {}, 'a\nb', false, tr), 'T({{count}} lines)');
  assert.deepEqual(keys(), [['{{count}} lines', { count: 2 }]]);
  assert.equal(summarizeToolResult('read', {}, '[image: x.png]', false, tr), 'T(Image)');
  assert.equal(summarizeToolResult('grep', {}, '(no matches)', false, tr), 'T({{count}} matches)');
  assert.deepEqual(keys().slice(-1), [['{{count}} matches', { count: 0 }]]);
  assert.equal(summarizeToolResult('shell', {}, '', false, tr), 'T(No output)');
  assert.equal(calls.pop()[1], '(No Output)');
  assert.equal(summarizeToolResult('code_graph', {}, '3 references', false, tr), 'T({{count}} references)');
  assert.deepEqual(keys().slice(-1), [['{{count}} references', { count: 3 }]]);
  assert.equal(summarizeToolResult('skill', { name: 'Image' }, 'ok', false, tr), 'T(Loaded {{name}})');
  assert.deepEqual(keys(), [['Loaded {{name}}', { name: 'Image' }]]);
  assert.equal(
    summarizeToolResult('agent', {}, 'agents: 2\ntasks: 1', false, tr),
    'T({{count}} agents) · T({{count}} tasks)'
  );
  assert.equal(summarizeToolResult('recall', {}, '(no results)', false, tr), 'T(No results)');
  calls.length = 0;
  assert.equal(
    summarizeToolResult('shell', {}, '[task_id: Image]\n[status: completed]\n[exit: 3]', false, tr),
    'Image · T(Completed) · T(Exit {{code}})'
  );
  assert.deepEqual(keys(), [
    ['Completed', {}],
    ['Exit {{code}}', { code: '3' }],
  ]);
});

test('translate callback never sees raw content as keys', () => {
  const calls = [];
  const tr = (key, original) => {
    calls.push([key, original]);
    return `T(${key})`;
  };
  assert.equal(summarizeToolResult('shell', {}, 'Image', false, tr), 'Image');
  assert.equal(summarizeToolResult('shell', {}, '[status: weird]\n[task_id: 3 files]', false, tr), '3 files · Weird');
  assert.equal(summarizeToolResult('agent', {}, 'Loaded Agent, 3 files', false, tr), 'Loaded Agent, 3 files');
  assert.equal(summarizeToolResult('mcp__srv__ask', {}, 'No results', false, tr), 'No results');
  assert.equal(summarizeToolResult('shell', {}, 'Failed: boom', true, tr), 'Failed: boom');
  assert.equal(summarizeToolResult('cwd', {}, '{"cwd":"3 files"}', false, tr), '3 files');
  assert.equal(summarizeToolResult('update_plan', {}, '{"message":"Image"}', false, tr), 'Image');
  assert.deepEqual(calls, []);
});

test("a read's view line is not counted as a line of the file", () => {
  assert.equal(summarizeToolResult('read', {}, '[a.txt#AB12CD34]\n1\ta\n2\tb'), '2 lines');
  const tagged = 'read 2\n\n[a.txt#AB12CD34]\n1\ta\n\n[b.txt#1234ABCD]\n1\tb';
  assert.equal(summarizeToolResult('read', {}, tagged), '7 lines');
});

test('default translate preserves English output', () => {
  assert.equal(summarizeToolResult('read', {}, '[image: x.png]'), 'Image');
  assert.equal(summarizeToolResult('skill', { name: 'x' }, 'ok'), 'Loaded x');
  assert.equal(summarizeToolResult('agent', {}, '(no agents or tasks)'), 'No agents or tasks');
});

test('singular counts still translate through the canonical plural key', () => {
  const calls = [];
  const tr = (key, original, options) => {
    calls.push([key, original, options]);
    return `T(${key})`;
  };
  assert.equal(summarizeToolResult('read', {}, 'only', false, tr), 'T({{count}} lines)');
  assert.equal(summarizeToolResult('grep', {}, 'a.js:1:x', false, tr), 'T({{count}} matches)');
  assert.equal(summarizeToolResult('recall', {}, 'entry #1', false, tr), 'T({{count}} memories)');
  assert.deepEqual(calls, [
    ['{{count}} lines', '1 line', { count: 1 }],
    ['{{count}} matches', '1 match', { count: 1 }],
    ['{{count}} memories', '1 Memory', { count: 1 }],
  ]);
});

test('a failure presented by what it failed on reads the reason below it', () => {
  assert.equal(
    extractErrorCause('Error: [https://example.com/a]\n(error: HTTP 500)\nerrorCode: HTTP_ERROR'),
    'HTTP 500'
  );
  assert.equal(
    extractErrorCause('Error: {"ok":false,"status":"failed","error":"paths must stay inside the project"}'),
    'paths must stay inside the project'
  );
});

test('a tool name in a failure keeps its underscores; emphasis is still dropped', () => {
  assert.equal(
    extractErrorCause('Error: MCP tool "mcp__gmail-2__search_emails" is unavailable'),
    'MCP tool "mcp__gmail-2__search_emails" is unavailable'
  );
  assert.equal(extractErrorCause('Error: the __config__ file failed to load'), 'the config file failed to load');
});

test('a failure that is only a status word is UI text, passed to the translator', () => {
  const translate = (key, _original) => `<${key}>`;
  assert.equal(summarizeToolResult('grep', { pattern: 'x' }, 'Cancelled', true, translate), '<Cancelled>');
  assert.equal(summarizeToolResult('grep', { pattern: 'x' }, 'Cancelled', true), 'Cancelled');
  assert.equal(
    summarizeToolResult('grep', { pattern: 'x' }, 'Error: grep failed: bad pattern', true, translate),
    'grep failed: bad pattern'
  );
});

test('the one word a cancel action answers is UI text; the same word in content is not', () => {
  const translate = (key, _original) => `<${key}>`;
  assert.equal(
    summarizeToolResult('github', { action: 'run.cancel', id: 7 }, 'Cancelled', false, translate),
    '<Cancelled>'
  );
  assert.equal(
    summarizeToolResult('setup', { action: 'cancel_quota_resume' }, 'Cancelled', false, translate),
    '<Cancelled>'
  );
  assert.equal(summarizeToolResult('github', { action: 'run.view', id: 7 }, 'Cancelled', false, translate), null);
  assert.equal(summarizeToolResult('read', { file_path: 'a.txt' }, 'Cancelled', false, translate), '<{{count}} lines>');
});

test('only an explicit interruption, or the bare word outside a cancel action, is a stop', () => {
  const cancel = { args: { action: 'cancel', task_id: 't' } };
  assert.equal(cancelledCallWasStopped('Cancelled', cancel), false);
  assert.equal(cancelledCallWasStopped('Cancelled', { args: { action: 'run.cancel' } }), false);
  assert.equal(cancelledCallWasStopped('Interrupted by process restart', cancel), true);
  assert.equal(cancelledCallWasStopped('Error: Browser command interrupted by local user input.', cancel), true);
  assert.equal(cancelledCallWasStopped('Cancelled', { args: { action: 'read' } }), true);
  assert.equal(cancelledCallWasStopped('Cancelled', { ...cancel, errored: true }), true);
  // A cancelled job's status in an envelope is the job's, not the call's.
  assert.equal(cancelledCallWasStopped('status: cancelled\ntask_id: t', { args: { action: 'read' } }), false);
  assert.equal(cancelledCallWasStopped('[status: cancelled]\n', { command: true }), true);
});

test("an empty lookup is the runtime's own note, never a path that reads like one", () => {
  const empty = '(no files found) pattern="*.zz" path=.; .: path exists (dir)';
  assert.equal(isEmptyLookupResult(empty), true);
  assert.equal(isEmptyLookupResult(`${empty}\n[warning] search deadline reached; partial results shown.`), true);
  assert.equal(isEmptyLookupResult('(no symbol matches in cwd=C:/repo)\ngraph: nodes=12'), true);
  assert.equal(isEmptyLookupResult("(no references)\n# 'run' is declared (a.ts:1); no matches were found."), true);
  assert.equal(isEmptyLookupResult('No files.md'), false);
  assert.equal(isEmptyLookupResult('(no files found).md'), false);
  assert.equal(isEmptyLookupResult('No files found'), false);
  assert.equal(isEmptyLookupResult('(no fuzzy match for "a")\nsrc/b.ts'), false);
  const tr = (key, _original, options) => `${options?.count ?? ''} ${key}`.trim();
  assert.equal(summarizeToolResult('glob', { pattern: '*.md' }, 'No files.md', false, tr), '1 {{count}} files');
  assert.equal(summarizeToolResult('glob', { pattern: '*.zz' }, empty, false, tr), '0 {{count}} files');
  assert.equal(summarizeToolResult('list', { path: 'x' }, '(empty directory)', false, tr), '0 {{count}} entries');
});
