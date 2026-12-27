// Tool-card labels follow the ACTIVE UI language: they are resolved when read,
// never frozen at module load, and a composed label is a catalog template.
import assert from 'node:assert/strict';
import { readFileSync } from 'node:fs';
import test from 'node:test';
import React from 'react';
import { renderToStaticMarkup } from 'react-dom/server';
import i18n from './i18n';
import { toolWorkSummary } from './transcript-tool-core.ts';
import { toolActivityStripInstructions } from './transcript-tool-result.ts';
import { desktopToolActivityItemPresentation } from './transcript-tool-model.ts';
import { toolActivityMetaLine, toolActivityOutcomeText, ToolRowOutcome } from './transcript-tool-ui.tsx';

i18n.addResourceBundle(
  'ko',
  'translation',
  JSON.parse(readFileSync(new URL('./locales/ko.json', import.meta.url), 'utf8')),
  true,
  false
);
const JOB = 'job_1790959235138_971b88';
const toolItem = (name, args, result) => ({ kind: 'tool', id: name, name, args, result, completedAt: 1 });

async function inKorean(run) {
  try {
    await i18n.changeLanguage('ko');
    run();
  } finally {
    await i18n.changeLanguage('en');
  }
}

const completion = (id, status, exit, command, lead, body, error = '') => ({
  kind: 'tool',
  id: `row-${id}`,
  name: 'shell',
  args: { type: 'result', status, task_id: id, surface: 'shell', ...(error ? { error } : {}) },
  result: `${lead}\n${body}`,
  rawResult: [
    '<task-notification>',
    `<task-id>${id}</task-id>`,
    `<status>${status}</status>`,
    `<exit-code>${exit}</exit-code>`,
    `<summary>Shell task ${status === 'cancelled' ? 'was cancelled' : status} (exit ${exit}): ${command}</summary>`,
    `<output-file>C:/jobs/${id}.stdout.log</output-file>`,
    `<result>\n${lead}\n${body}\n</result>`,
    ...(error ? [`<error>${error}</error>`] : []),
    '</task-notification>',
  ].join('\n'),
  isError: status !== 'completed',
  completedAt: 1,
});
/** The closed row, left to right, and what opening it shows. */
const cardOf = (item) => {
  const presentation = desktopToolActivityItemPresentation(item);
  const outcome = renderToStaticMarkup(React.createElement(ToolRowOutcome, { presentation })).replace(/<[^>]*>/g, '');
  return {
    row: [presentation.verb, presentation.headerSubject, outcome].filter(Boolean).join(' | '),
    opened: presentation.hasDetails ? [presentation.command, presentation.outputText].filter(Boolean) : null,
  };
};

test("a program's own output is never taken for a word or a head of the app", () => {
  for (const said of ['(no output)', '(no new output)']) {
    assert.deepEqual(
      cardOf(completion('task-call_8', 'completed', 0, 'x', 'exit code: 0, duration: 4.6s', `[stdout]\n${said}\n`))
        .opened,
      ['x', said]
    );
    const read = toolItem(
      'task',
      { action: 'read', task_id: 'bf8cjx5' },
      `background task\ntask_id: task-call_11\nsurface: shell\nstatus: completed\n\n[stdout]\n${said}\n`
    );
    assert.equal(desktopToolActivityItemPresentation(read).outputText, said);
    const waited = { ...toolItem('shell', { command: 'x' }, `${said}\n`), rawResult: `[exit code: 0]\n\n${said}\n` };
    assert.equal(desktopToolActivityItemPresentation(waited).outputText, said);
  }
  assert.deepEqual(
    cardOf(completion('task-call_8', 'completed', 1, 'boom', 'exit code: 1, duration: 4.6s', '[stdout]\nboom\n'))
      .opened,
    ['boom', 'boom']
  );
});

test('payload positions keep guidance-looking lines and only a trailing runtime paragraph is dropped', () => {
  const fenced = 'Example output:\n```\nJob still running; 1 new line.\n```\nDone.';
  assert.equal(toolActivityStripInstructions(fenced), fenced);
  const stdout = 'build ok\nJob still running; 1 new line.\nnext step';
  assert.equal(toolActivityStripInstructions(stdout), stdout);
  const sentence =
    'auto-backgrounded after 15s; still running. Completion arrives automatically; call task wait (not task read polling) when the result is due.';
  const quoted = `Docs say:\n${sentence}\nend`;
  assert.equal(toolActivityStripInstructions(quoted), quoted);
  // Output is never filtered, whatever follows it or how its fence is written.
  assert.equal(toolActivityStripInstructions(`real output\n\n${sentence}`), `real output\n\n${sentence}`);
  const retrieve = `Retrieve output with task read (task_id: ${JOB}) only if it has not already been received.`;
  for (const fence of ['~~~', '````']) {
    const text = `Example:\n${fence}\nlog\n\n${retrieve}`;
    assert.equal(toolActivityStripInstructions(text), text, fence);
    const nested = `${fence}\ncode\n\`\`\`\n\n${retrieve}\n${fence}`;
    assert.equal(toolActivityStripInstructions(nested), nested, fence);
  }
  const section = `[stdout]\nDocumented message:\n\n${retrieve}`;
  assert.equal(toolActivityStripInstructions(section), section);
});

test('what a group did is said in the order and with the comma of the language', async () => {
  const calls = [
    toolItem('grep', { pattern: 'x' }, 'ok'),
    toolItem('edit', { file_path: 'a.ts' }, 'ok'),
    toolItem('shell', { command: 'x' }, 'ok'),
    toolItem('shell', { command: 'y' }, 'ok'),
    toolItem('todo', { op: 'view' }, 'ok'),
  ];
  await inKorean(() => {
    assert.equal(toolWorkSummary(calls), '파일 1개 편집, 커맨드 2개 실행, 코드 검색 1번 외 1개');
  });
  try {
    i18n.addResourceBundle(
      'ru',
      'translation',
      JSON.parse(readFileSync(new URL('./locales/ru.json', import.meta.url), 'utf8')),
      true,
      false
    );
    await i18n.changeLanguage('ru');
    assert.equal(
      toolWorkSummary(calls),
      'Изменён 1 файл, выполнены 2 команды, 1 поиск в коде и ещё 1 вызов инструментов'
    );
  } finally {
    await i18n.changeLanguage('en');
  }
});

test('a failed task keeps its error detail, its signal and a single outcome', async () => {
  await inKorean(() => {
    const present = (name, args, text) => desktopToolActivityItemPresentation(toolItem(name, args, text));
    const read = (fields, body) =>
      present(
        'task',
        { action: 'read', task_id: JOB },
        `background task\ntask_id: ${JOB}\nstatus: completed\n${fields}\n\n${body}`
      );
    const denied = read('exit_code: 2', 'fatal: permission denied');
    assert.equal(denied.outputText, 'fatal: permission denied');
    assert.equal(denied.resultLabel, '실패 · 종료 2');
    // The outcome span shows 실패 · 종료 2: nothing repeats.
    assert.equal(toolActivityMetaLine(denied), '');
    const killed = read('signal: SIGKILL', 'stopped');
    assert.equal(killed.resultLabel, '실패 · SIGKILL');
    assert.equal(killed.tone, 'error');
    assert.equal(read('timed_out: true', 'stopped').resultLabel, '시간 초과');
    const withError = present(
      'task',
      { action: 'read', task_id: JOB },
      `background task\ntask_id: ${JOB}\nstatus: failed\nerror: spawn ENOENT\n\n`
    );
    assert.equal(withError.outputText, 'spawn ENOENT');
    const notice = (extra, result) =>
      `<task-notification>\n<task-id>${JOB}</task-id>\n<status>failed</status>\n<exit-code>2</exit-code>\n<summary>Shell task failed (exit 2): make</summary>\n${result}${extra}</task-notification>`;
    const shell = present('shell', { command: 'make' }, notice('', '<result>\nfatal: permission denied\n</result>\n'));
    assert.equal(shell.outputText, 'fatal: permission denied');
    assert.equal(shell.resultLabel, '실패 · 종료 2');
    assert.equal(toolActivityOutcomeText(shell), '실패 · 종료 2');
    assert.equal(toolActivityMetaLine(shell), '');
    assert.equal(shell.taskId, '971b88', 'the id stands in the opened row alone');
    const summaryOnly = present('shell', { command: 'make' }, notice('', ''));
    assert.deepEqual([summaryOnly.subject, summaryOnly.outputText], ['make', ''], 'the row names the command');
    const explicit = present('shell', { command: 'make' }, notice('<error>disk full</error>\n', ''));
    assert.match(explicit.outputText, /disk full/);
    assert.equal(explicit.resultLabel, '실패 · disk full');
    assert.equal(toolActivityOutcomeText(explicit), '실패 · disk full');
  });
});
