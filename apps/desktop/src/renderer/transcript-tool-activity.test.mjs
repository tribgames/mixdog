import test from 'node:test';
import assert from 'node:assert/strict';
import { projectSettledTranscriptRows } from './transcript-rows.ts';
import { lineCountsOf } from './tool-line-counts.tsx';
import { toolWorkSummary } from './transcript-tool-core.ts';
import { desktopToolActivityItemPresentation } from './transcript-tool-model.ts';
import { paceThinking, turnWorkLabel } from './working-line.ts';

const call = (name, args, extra) => ({
  kind: 'tool',
  id: `made-${name}`,
  name,
  args,
  result: 'ok',
  completedAt: 1,
  ...extra,
});
const edit = (file, added, removed, extra) =>
  call(
    'edit',
    { file_path: file, old_string: 'x', new_string: 'y' },
    {
      uiDiff: [
        `diff --git a/${file} b/${file}`,
        `--- a/${file}`,
        `+++ b/${file}`,
        `@@ -1,${removed + 1} +1,${added + 1} @@`,
        ' kept',
        ...Array(removed).fill('-old'),
        ...Array(added).fill('+new'),
      ].join('\n'),
      ...extra,
    }
  );

test('a failed turn with no completion marker shows its failure even when its last item shows nothing', () => {
  const notice = { kind: 'notice', id: 'notice', text: 'Provider retry', tone: 'warn' };
  const blank = { kind: 'assistant', id: 'blank', text: '\n' };
  const { rows } = projectSettledTranscriptRows({
    sessionKey: 'session',
    items: [notice, blank],
    turnKeys: ['turn', 'turn'],
    failedTurns: new Set(['turn']),
  });
  assert.deepEqual(
    rows.map((row) => row._tag),
    ['AssistantPart', 'Error']
  );
  assert.equal(rows[1].item, notice);
});

test('desktop activity masks secret fields and keeps routine load results collapsed', () => {
  const unknown = desktopToolActivityItemPresentation({
    kind: 'tool',
    id: 'secret',
    name: 'unknown_tool',
    args: { foo: 'bar', api_key: 'secret' },
    result: 'ok',
    completedAt: 1,
  });
  assert.equal(unknown.subject, 'foo=bar · api_key=••••••');
  assert.equal(unknown.fields.find((field) => field.key === 'api_key')?.value, '••••••');

  const skill = desktopToolActivityItemPresentation({
    kind: 'tool',
    id: 'skill',
    name: 'skill',
    args: { name: 'setup' },
    result: 'Loaded skill',
    completedAt: 1,
  });
  assert.equal(skill.title, 'Skill setup');
  assert.equal(skill.subject, '');
  assert.equal(skill.resultLabel, '');
  assert.equal(skill.hasDetails, false);
});

test('desktop activity keeps failures visible and suppresses image marker bodies', () => {
  const failed = desktopToolActivityItemPresentation({
    kind: 'tool',
    id: 'failed',
    name: 'shell',
    args: { command: 'npm test' },
    result: 'Error: tests failed',
    rawResult: 'Error: tests failed',
    isError: true,
    completedAt: 1,
  });
  assert.equal(failed.tone, 'error');
  assert.match(failed.resultLabel, /tests failed/i);
  assert.equal(failed.outputText, 'Error: tests failed');

  const image = desktopToolActivityItemPresentation({
    kind: 'tool',
    id: 'image',
    name: 'view_image',
    args: { path: 'shot.png' },
    result: '[image: shot.png]',
    completedAt: 1,
  });
  assert.equal(image.title, 'Image viewing');
  assert.equal(image.resultLabel, 'Image');
  assert.equal(image.hasDetails, false);
});

test('a group says what was done by kind: the two that came first, the best ranked of the others and then the rest', () => {
  const read = (...files) => call('read', { file_path: files.length > 1 ? files : files[0] });
  const shell = () => call('shell', { command: 'npm test' });
  const calls = [read('a.ts'), read('a.ts', 'b.ts'), shell(), edit('a.ts', 1, 1), edit('a.ts', 1, 0), read('c.ts')];
  assert.equal(toolWorkSummary(calls), 'Read 3 files, ran 1 command, edited 1 file', 'a file counts once');
  const more = [...calls, call('grep', { pattern: ['x', 'y'] }), call('web_search', { query: 'x' }), shell()];
  assert.equal(
    toolWorkSummary(more),
    'Read 3 files, ran 2 commands, edited 1 file and made 2 more tool calls',
    'what comes later joins its kind in its place'
  );
  const looked = [read('a.ts'), call('grep', { pattern: 'x' }), call('list', { path: 'src' })];
  assert.equal(toolWorkSummary(looked), 'Read 1 file, searched code once, listed folders once');
  assert.equal(
    toolWorkSummary([...looked, edit('a.ts', 1, 1)]),
    'Read 1 file, searched code once, edited 1 file and made 1 more tool call',
    'a kind of a higher rank takes the third place only'
  );
  const failed = call('shell', { command: 'x' }, { isError: true, result: 'Error: no' });
  assert.equal(toolWorkSummary([failed, call('grep', { pattern: ['x', 'y'] })]), 'Ran 1 command, searched code once');
  const connected = [call('mcp__gmail__search', { query: 'x' }), call('browser', { action: 'open' })];
  assert.equal(toolWorkSummary(connected), 'Used MCP Gmail once, used the browser once');
  const waits = call('task', { action: 'wait', task_id: 't1' });
  assert.equal(toolWorkSummary([shell(), waits]), 'Ran 1 command and made 1 more tool call', 'a wait is not told of');
  assert.equal(toolWorkSummary([waits, call('load_tool', { names: 'x' })]), '2 tools used');
  assert.equal(toolWorkSummary([shell()], { total: 4 }), 'Ran 1 command and made 3 more tool calls');
  const imported = (name, count) =>
    call(name, undefined, { count, completedCount: count, imported: true, result: undefined });
  const taken = [imported('read', 5), imported('edit', 3), imported('shell', 2), imported('grep', 4)];
  assert.equal(
    toolWorkSummary(taken),
    'Read 5 files, edited 3 files, ran 2 commands and made 4 more tool calls',
    'a row of an imported conversation stands for all its calls'
  );
  assert.equal(
    toolWorkSummary([...taken, read('a.ts'), read('a.ts')], { total: 6 }).match(/Read \d+ files/)[0],
    'Read 6 files'
  );
});

test('the line over the work says the same of calls that run as of calls that are over, and counts the reports among them', () => {
  const runs = (item) => ({ ...item, result: undefined, completedAt: undefined });
  const calls = [call('read', { file_path: 'a.ts' }), call('grep', { pattern: 'x' }), call('shell', { command: 'x' })];
  const row = (items, more) => ({ rows: [{ _tag: 'ToolActivity', items }], ...more });
  const says = 'Read 1 file, searched code once, ran 1 command';
  assert.equal(turnWorkLabel(row(calls.map(runs), { line: true })), says);
  assert.equal(turnWorkLabel(row([calls[0], ...calls.slice(1).map(runs)], { line: true })), says);
  assert.equal(turnWorkLabel(row(calls, { tools: 3 })), says);
  const report = (name, status = 'completed') => call(name, { type: 'result', status, task_id: 't1', surface: name });
  const reports = [report('agent'), report('agent'), report('shell')];
  const joined = `${says} and made 3 more tool calls`;
  assert.equal(turnWorkLabel(row([...calls.map(runs), ...reports], { line: true })), joined);
  assert.equal(turnWorkLabel(row([...calls, ...reports], { tools: 3 })), joined);
  for (const state of [{ line: true }, { tools: 0 }])
    assert.equal(turnWorkLabel(row(reports, state)), '2 agent replies, 1 command finished');
  assert.equal(turnWorkLabel(row([report('shell', 'check-in')], { line: true })), '1 background task');
  assert.equal(turnWorkLabel(row([], { woke: { agent: 1, shell: 0, other: 0 }, tools: 0 })), '1 agent reply');
  assert.equal(turnWorkLabel(row([], { line: true })), 'Thought');
});

test('the band says that the model thinks at once as a turn begins, else after 5 s of silence or of one thought', () => {
  const band = () => {
    const pace = { shown: undefined, since: 0, silentSince: 0 };
    return (now, { busy = false, rests = false, thoughtAt = 0 } = {}) => [
      paceThinking(pace, { busy, rests, thoughtAt }, now),
      pace.thinks,
    ];
  };
  const turn = band();
  assert.deepEqual(turn(1_000), [5_000, true], 'nothing told yet');
  assert.deepEqual(turn(2_000, { busy: true }), [0, false], 'a call runs or a text is written');
  assert.deepEqual(turn(3_000), [5_000, false]);
  assert.deepEqual(turn(7_999), [1, false]);
  assert.deepEqual(turn(8_000), [0, true]);
  assert.deepEqual(turn(9_000, { busy: true }), [0, false]);
  assert.deepEqual(turn(9_100, { thoughtAt: 9_050 }), [4_950, false]);
  assert.deepEqual(turn(14_050, { thoughtAt: 9_050 }), [0, true]);
  const woken = band();
  assert.deepEqual(woken(1_000, { rests: true }), [5_000, false], 'the line over it says what woke the turn');
  assert.deepEqual(woken(6_000, { rests: true }), [0, true]);
});

test('the total of a group adds up each of its edits once, as their rows have them', () => {
  const failed = edit('c.ts', 9, 9, { isError: true, result: 'Error: no' });
  const running = edit('d.ts', 9, 9, { completedAt: undefined, result: undefined });
  const calls = [edit('a.ts', 2, 1), edit('a.ts', 3, 0), edit('b.ts', 7, 2), failed, running];
  assert.deepEqual(lineCountsOf(calls), { additions: 12, deletions: 3 });
  assert.equal(lineCountsOf([call('read', { file_path: 'a.ts' }), failed]), null);
});

test("a restored turn whose core row carries its completions is cut by them even when a result quotes the next task's envelope", async () => {
  const { rowsOf, mergeToolRows } = await import('../../../../packages/protocol-client/src/rows.ts');
  const envelope = (id, status, summary, result = '') =>
    [
      '<task-notification>',
      `<task-id>${id}</task-id>`,
      `<status>${status}</status>`,
      `<summary>${summary}</summary>`,
      ...(result ? ['<result>', result, '</result>'] : []),
      '</task-notification>',
    ].join('\n');
  const bad = envelope('t1', 'failed', 'Agent "fix" failed: boom');
  // The first result quotes the envelope of the very next completion: the text alone cannot tell it from the real one.
  const ok = envelope('t0', 'completed', 'Agent "rev" completed', `see\n${bad}`);
  const shell = envelope('t2', 'completed', 'Shell task completed (exit 0): npm test');
  const envelopes = [ok, bad, shell];
  const content = envelopes.join('\n');
  const surfaces = ['agent', 'agent', 'shell'];
  const statuses = ['completed', 'failed', 'completed'];
  let at = 0;
  const completions = envelopes.map((text, index) => {
    const entry = {
      executionId: `t${index}`,
      surface: surfaces[index],
      status: statuses[index],
      start: at,
      end: at + text.length,
    };
    at = entry.end + 1;
    return entry;
  });
  const item = (details) => ({
    type: 'userMessage',
    id: 'u1',
    content: [{ type: 'text', text: content }],
    details: { source: 'task-notification', ...details },
    meta: { at: 5, ext: { execution: { id: 't0', surface: 'agent', status: 'completed' } } },
  });
  const rows = rowsOf(item({ consumedExecutionIds: ['t0', 't1', 't2'], completions }));
  assert.equal(rows.length, 3, 'one card per completion');
  assert.equal(toolWorkSummary(mergeToolRows(rows)), '2 agent replies, 1 command finished');
  // The same row without the data is cut at the quoted envelope: the first card ends early and the quoted one stands as t1's.
  const old = rowsOf(item({ consumedExecutionIds: ['t0', 't1', 't2'] }));
  assert.notDeepEqual(old, rows);
});

test('a live tool call that fails with empty output stays visible instead of vanishing once stored', async () => {
  const { projectSettledTranscriptRows } = await import('./transcript-rows.ts');
  const prompt = { kind: 'user', id: 'u-fail', text: 'run check' };
  const running = { kind: 'tool', id: 'call-fail-empty', name: 'shell', args: { command: 'false' }, status: 'running' };
  const failedEmpty = {
    kind: 'tool',
    id: 'call-fail-empty',
    name: 'shell',
    args: { command: 'false' },
    status: 'error',
    isError: true,
    completedAt: 100,
    count: 1,
    completedCount: 1,
    errorCount: 1,
    result: '',
  };
  const liveRows = projectSettledTranscriptRows({
    sessionKey: 's-empty-fail',
    items: [prompt, running],
    turnKeys: ['t1', 't1'],
    failedTurns: new Set(),
  }).rows;
  const storedRows = projectSettledTranscriptRows({
    sessionKey: 's-empty-fail',
    items: [prompt, failedEmpty],
    turnKeys: ['t1', 't1'],
    failedTurns: new Set(),
  }).rows;
  assert.equal(liveRows.filter((row) => row._tag === 'ToolActivity').length, 1);
  assert.equal(
    storedRows.filter((row) => row._tag === 'ToolActivity').length,
    1,
    'failed tool call with no output keeps its row instead of vanishing'
  );
  assert.equal(storedRows.length, liveRows.length);
});
