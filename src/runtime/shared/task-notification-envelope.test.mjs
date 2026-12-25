import assert from 'node:assert/strict';
import test from 'node:test';
import {
  parseTaskNotification,
  renderAgentCompletionEnvelope,
  renderShellCompletionEnvelope,
  shownTaskStart,
} from './task-notification-envelope.mjs';
import {
  isBracketedShellNotificationEnvelope,
  modelVisibleToolCompletionMessage,
  shouldPersistModelVisibleToolCompletion,
} from './tool-execution-contract.mjs';

test('failure without a result carries its error, not a synthetic result or usage', () => {
  const text = renderAgentCompletionEnvelope({ id: 'task_agent_2', status: 'failed', error: 'quota <limit> & retry' });
  assert.equal(
    text,
    [
      '<task-notification>',
      '<task-id>task_agent_2</task-id>',
      '<status>failed</status>',
      '<summary>Agent "task_agent_2" failed</summary>',
      '<error>quota &lt;limit&gt; &amp; retry</error>',
      '</task-notification>',
    ].join('\n')
  );
  assert.equal(parseTaskNotification(text).error, 'quota <limit> & retry');
  assert.equal(text.split('quota &lt;limit&gt; &amp; retry').length - 1, 1);
  assert.equal(shouldPersistModelVisibleToolCompletion(text), true);
  assert.equal(modelVisibleToolCompletionMessage(text, { model_visible: false }), '');
  const cancelled = renderAgentCompletionEnvelope({
    id: 'task_agent_3',
    tag: 'review',
    status: 'cancelled',
    error: 'cancelled',
  });
  assert.match(cancelled, /<summary>Agent "review" was cancelled<\/summary>/);
  assert.doesNotMatch(cancelled, /<(?:result|error|usage)>/);
});

test('shell non-zero exit remains a completed command result, with log and preview sections', () => {
  const text = renderShellCompletionEnvelope({
    jobId: 'job_1',
    status: 'completed',
    exitCode: 2,
    command: 'npm\n  test',
    outputFile: 'C:/logs/job_1.stdout.log',
    summary: '1 failing test',
    stdoutPreview: 'out',
    stderrPreview: 'err',
  });
  assert.equal(
    text,
    [
      '<task-notification>',
      '<task-id>job_1</task-id>',
      '<status>completed</status>',
      '<exit-code>2</exit-code>',
      '<summary>Shell task completed (exit 2): npm test</summary>',
      '<output-file>C:/logs/job_1.stdout.log</output-file>',
      '<result>',
      'Summary: 1 failing test',
      '',
      '[stdout preview]',
      'out',
      '',
      '[stderr preview]',
      'err',
      '</result>',
      '</task-notification>',
    ].join('\n')
  );
  assert.equal(isBracketedShellNotificationEnvelope(text), true);
  assert.equal(modelVisibleToolCompletionMessage(text), text);
  assert.equal(parseTaskNotification(text).exitCode, 2);
  const empty = renderShellCompletionEnvelope({ jobId: 'job_empty', status: 'completed', exitCode: 0 });
  assert.equal(modelVisibleToolCompletionMessage(empty), empty);
});

test('a summary that only names the task reads as the whole sentence', () => {
  const read = (status, exit, summary) =>
    parseTaskNotification(
      `<task-notification>\n<task-id>t1</task-id>\n<status>${status}</status>\n${exit ? `<exit-code>${exit}</exit-code>\n` : ''}<summary>${summary}</summary>\n</task-notification>`
    );
  const facts = ({ summary, tag, exitCode, surface }) => [summary, tag, exitCode, surface];
  assert.deepEqual(facts(read('completed', '', 'Shell task "npm test"')), [
    'Shell task completed (exit 0): npm test',
    '',
    0,
    'shell',
  ]);
  assert.deepEqual(facts(read('completed', 'n/a', 'Shell task "x"')), [
    'Shell task completed (exit n/a): x',
    '',
    null,
    'shell',
  ]);
  assert.deepEqual(facts(read('failed', '124', 'Shell task "x"')), [
    'Shell task failed (exit 124): x',
    '',
    124,
    'shell',
  ]);
  assert.deepEqual(facts(read('cancelled', '', 'Agent "rev" (closed)')), [
    'Agent "rev" was cancelled (closed)',
    'rev',
    null,
    'agent',
  ]);
  assert.deepEqual(facts(read('completed', '', 'Tool call "media"')), [
    'Tool call "media" completed',
    '',
    null,
    'tool',
  ]);
  assert.deepEqual(facts(read('completed', '', 'Agent "rev" completed')), ['Agent "rev" completed', '', null, 'agent']);
});

test('a tag that holds a quote comes back exactly', () => {
  for (const [tag, detail] of [
    ['a"b', ''],
    ['a" (b', ' (closed)'],
    ['t1', ''],
  ]) {
    const parsed = parseTaskNotification(
      `<task-notification>\n<task-id>t1</task-id>\n<tag>${tag}</tag>\n<status>cancelled</status>\n<summary>Agent "${tag}"${detail}</summary>\n</task-notification>`
    );
    assert.deepEqual([parsed.tag, parsed.summary], [tag, `Agent "${tag}" was cancelled${detail}`]);
  }
});

test('a start note shows its whole sentences, and output that reads like one stays as it is', () => {
  const short =
    'background task\ntask_id: t1\nstatus: running\nlogs: L\nmoved to background after the 60s hold\n\n[progress] 1 KB\n\n[stdout]\nstarted in the background';
  const whole =
    'background task\ntask_id: t1\nlabel: npm test\nstatus: running\nstarted: 1970-01-01T00:00:01.000Z\nlogs: L\nmoved to background after the 60s hold; still running. Its result is delivered automatically when it finishes.\n\n[progress] 1 KB — still running, not an error\n\n[stdout]\nstarted in the background';
  const call = { command: 'npm\n test', startedAt: 1000 };
  assert.equal(shownTaskStart(short, call), whole);
  const tool = 'background task\ntask_id: t1\nsurface: tool\ntool: media\nstatus: running\n\nstarted in the background';
  assert.equal(
    shownTaskStart(`${tool}\n\nUnder way.`),
    `${tool}; still running. Its result is delivered automatically when it finishes.\n\nUnder way.`
  );
  assert.equal(
    shownTaskStart('agent task: t9\nstatus: running\nnotification: on completion'),
    'agent task: t9\nstatus: running\nnotification: completion will be delivered automatically.'
  );
  for (const same of [
    'started in the background',
    whole,
    'background task\ntask_id: t1\nstatus: completed\n\nstarted in the background',
  ])
    assert.equal(shownTaskStart(same, call), same);
});
