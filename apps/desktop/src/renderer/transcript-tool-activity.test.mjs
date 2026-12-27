import test from 'node:test';
import assert from 'node:assert/strict';
import { projectSettledTranscriptRows } from './transcript-rows.ts';
import { lineCountsOf } from './tool-line-counts.tsx';
import { runningCallWords, toolWorkSummary } from './transcript-tool-core.ts';
import { desktopToolActivityItemPresentation } from './transcript-tool-model.ts';
import { changedPart } from './transcript-word-change.tsx';
import { callsTogether, paceFoldedWords, paceWords } from './working-line.ts';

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

test('a group says what was done by kind, in a fixed order, three kinds and then the rest', () => {
  const read = (...files) => call('read', { file_path: files.length > 1 ? files : files[0] });
  const shell = () => call('shell', { command: 'npm test' });
  const calls = [read('a.ts'), read('a.ts', 'b.ts'), shell(), edit('a.ts', 1, 1), edit('a.ts', 1, 0), read('c.ts')];
  assert.equal(toolWorkSummary(calls), 'Edited 1 file, ran 1 command, read 3 files', 'a file counts once');
  const more = [...calls, call('grep', { pattern: ['x', 'y'] }), call('web_search', { query: 'x' }), shell()];
  assert.equal(
    toolWorkSummary(more),
    'Edited 1 file, ran 2 commands, read 3 files and made 2 more tool calls',
    'what comes later joins its kind in its place'
  );
  const failed = call('shell', { command: 'x' }, { isError: true, result: 'Error: no' });
  assert.equal(toolWorkSummary([failed, call('grep', { pattern: ['x', 'y'] })]), 'Ran 1 command, searched code once');
  const connected = [call('mcp__gmail__search', { query: 'x' }), call('browser', { action: 'open' })];
  assert.equal(toolWorkSummary(connected), 'Used MCP Gmail once, used the browser once', 'the others as they came');
  const waits = call('task', { action: 'wait', task_id: 't1' });
  assert.equal(toolWorkSummary([shell(), waits]), 'Ran 1 command and made 1 more tool call', 'a wait is not told of');
  assert.equal(toolWorkSummary([waits, call('load_tool', { names: 'x' })]), '2 tools used');
  assert.equal(toolWorkSummary([shell()], { total: 4 }), 'Ran 1 command and made 3 more tool calls');
  const imported = (name, count) =>
    call(name, undefined, { count, completedCount: count, imported: true, result: undefined });
  const taken = [imported('read', 5), imported('edit', 3), imported('shell', 2), imported('grep', 4)];
  assert.equal(
    toolWorkSummary(taken),
    'Edited 3 files, ran 2 commands, read 5 files and made 4 more tool calls',
    'a row of an imported conversation stands for all its calls'
  );
  assert.equal(
    toolWorkSummary([...taken, read('a.ts'), read('a.ts')], { total: 6 }).match(/read \d+ files/)[0],
    'read 6 files'
  );
});

test('the line over the work names a file, an address or a description, never a pattern or a command as it was typed', () => {
  const said = (name, args) => {
    const running = call(name, args, { result: undefined, completedAt: undefined });
    const { text, detail, after } = runningCallWords([running], (item) => desktopToolActivityItemPresentation(item));
    return [text, detail, after].filter(Boolean).join(' ');
  };
  assert.equal(said('grep', { pattern: '(?i)(tok/s|first token)', path: 'src' }), 'Searching code');
  assert.equal(said('grep', { pattern: 'observe::', path: ['src', 'tests'] }), 'Searching code');
  assert.equal(said('grep', { pattern: ['a', 'b'], path: 'src' }), 'Searching for 2 patterns');
  assert.equal(said('glob', { pattern: '**/*.{css,css.br}' }), 'Finding files');
  assert.equal(said('find', { query: 'core select' }), 'Finding files');
  assert.equal(said('shell', { command: 'git log --oneline | head' }), 'Running a command');
  assert.equal(said('terminal', { action: 'run', command: 'npm run dev | tee log' }), 'Terminal');
  assert.equal(said('shell', { command: 'git log', description: 'Read the history' }), 'Read the history');
  assert.equal(said('read', { file_path: 'src/main.ts' }), 'Reading main.ts');
  assert.equal(said('web_search', { query: 'electron release notes' }), 'Searching for electron release notes');
});

test('calls made together are told of together until the last of them ends', () => {
  const pace = {};
  const said = (calls) => {
    const running = calls.filter((item) => item.completedAt === undefined);
    const together = callsTogether(pace, running, calls);
    return running.length > 0
      ? runningCallWords(together, (item) => desktopToolActivityItemPresentation(item)).text
      : '';
  };
  const runs = (item) => ({ ...item, result: undefined, completedAt: undefined });
  const before = call('edit', { file_path: 'z.ts' }, { id: 'e' });
  const [read, one, two] = [
    call('read', { file_path: 'a.ts' }, { id: 'r' }),
    call('shell', { command: 'x' }, { id: 'c1' }),
    call('shell', { command: 'y' }, { id: 'c2' }),
  ];
  const all = 'Running 2 commands, reading 1 file';
  assert.equal(said([before]), '');
  assert.equal(said([before, runs(read), runs(one), runs(two)]), all);
  assert.equal(said([before, read, runs(one), runs(two)]), all);
  assert.equal(said([before, read, one, runs({ ...two, id: 'm', rowId: 'c2' })]), all, 'by the row it stands for');
  assert.equal(said([before, read, one, two]), '');
  const next = call('grep', { pattern: 'x' }, { id: 'g', provisional: true });
  assert.equal(said([before, read, one, two, runs(next)]), 'Searching code', 'the next answer begins anew');
  assert.equal(said([before, read, one, two, next]), '');
  const later = runs(call('shell', { command: 'z' }, { id: 'c3', provisional: true }));
  assert.equal(
    said([before, read, one, two, next, later]),
    'Running 1 command, running 1 search',
    'one that ended while the answer was still written'
  );
  const timed = (item, startedAt, completedAt) => ({ ...item, startedAt, completedAt });
  const seenLate = [timed(before, 1, 9), timed(read, 10, 14), timed(one, 13, 20), runs({ ...two, startedAt: 15 })];
  delete pace.together;
  assert.equal(said(seenLate), all, 'and those that had ended before the line was seen');
});

test('calls that end while the words before still stand are told of after them', () => {
  const one = { text: 'Reading a.ts' };
  const four = { text: 'Reading 4 files', kind: 'many' };
  const folded = { shown: undefined, since: 0, silentSince: 0 };
  const says = (told, now, rest) => {
    const wait = paceFoldedWords(folded, { told, rest, writing: false, thoughtAt: 0 }, now);
    return [folded.shown?.text, wait > 0];
  };
  assert.deepEqual(says(one, 1000), ['Reading a.ts', false]);
  assert.deepEqual(says(four, 1100), ['Reading a.ts', true]);
  assert.deepEqual(says(null, 1200), ['Reading a.ts', true]);
  assert.deepEqual(says(null, 1650), ['Reading 4 files', true]);
  assert.deepEqual(says(null, 7000), [undefined, false], 'then the model thinks');
  says(one, 8000);
  says(four, 8100);
  assert.deepEqual(says(null, 8700, { text: 'Read 4 files' }), ['Read 4 files', true], 'what is over says so itself');

  const open = { shown: undefined, since: 0, silentSince: 0 };
  const line = (told, now) => [paceWords(open, told, now) > 0, open.shown?.text];
  assert.deepEqual(line(one, 1000), [false, 'Reading a.ts']);
  assert.deepEqual(line(four, 1100), [true, 'Reading a.ts']);
  assert.deepEqual(line(null, 1200), [true, 'Reading a.ts']);
  assert.deepEqual(line(null, 1650), [true, 'Reading 4 files']);
  assert.deepEqual(line(null, 2300), [false, undefined]);
});

test('the total of a group adds up each of its edits once, as their rows have them', () => {
  const failed = edit('c.ts', 9, 9, { isError: true, result: 'Error: no' });
  const running = edit('d.ts', 9, 9, { completedAt: undefined, result: undefined });
  const calls = [edit('a.ts', 2, 1), edit('a.ts', 3, 0), edit('b.ts', 7, 2), failed, running];
  assert.deepEqual(lineCountsOf(calls), { additions: 12, deletions: 3 });
  assert.equal(lineCountsOf([call('read', { file_path: 'a.ts' }), failed]), null);
});

test('of words that change only what differs is changed, a number and a word whole', () => {
  const parts = (was, now) => Object.values(changedPart(was, now));
  assert.deepEqual(parts('Running 19 commands', 'Running 20 commands'), ['Running ', '19', '20', ' commands']);
  assert.deepEqual(parts('파일 3개 읽는 중', '파일 4개 읽는 중'), ['파일 ', '3', '4', '개 읽는 중']);
  assert.deepEqual(parts('Reading 3 files', 'Read 3 files'), ['', 'Reading', 'Read', ' 3 files']);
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
