import test from 'node:test';
import assert from 'node:assert/strict';
import { projectSettledTranscriptRows } from './transcript-rows.ts';
import { desktopToolActivityItemPresentation } from './transcript-tool-model.ts';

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

test("a restored turn whose core row carries its completions is cut by them even when a result quotes the next task's envelope", async () => {
  const { rowsOf, mergeToolRows } = await import('../../../../packages/protocol-client/src/rows.ts');
  const { toolActivitySummaryParts } = await import('./transcript-tool-core.ts');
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
  assert.equal(toolActivitySummaryParts(mergeToolRows(rows)).label, '2 agent replies, 1 command finished');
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
