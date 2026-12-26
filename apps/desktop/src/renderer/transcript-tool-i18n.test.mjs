// Tool-card labels follow the ACTIVE UI language: they are resolved when read,
// never frozen at module load, and a composed label is a catalog template.
import assert from 'node:assert/strict';
import { readFileSync } from 'node:fs';
import test from 'node:test';
import React from 'react';
import { renderToStaticMarkup } from 'react-dom/server';
import i18n, { t } from './i18n';
import { shortTaskId } from '../shared/tool-output-facts.ts';
import {
  TOOL_DETAIL_LABELS,
  shortMachineId,
  toolActivityFieldLabel,
  toolActivityFieldValue,
} from './transcript-tool-format.ts';
import { toolActivityStripInstructions, toolStatusLabel } from './transcript-tool-result.ts';
import { desktopToolActivityItemPresentation, rememberStartedTasks, startedTask } from './transcript-tool-model.ts';
import { toolActivityMetaLine, toolActivityOutcomeText, ToolRowOutcome } from './transcript-tool-ui.tsx';
import { toolActivityItemTone } from './transcript-tool-core.ts';
const live = JSON.parse(readFileSync(new URL('./transcript-tool-live-rows.fixture.json', import.meta.url), 'utf8'));
import { CodeDiff } from './transcript-diff.tsx';
import { desktopToolActivitySummary } from './transcript-tool-core.ts';

i18n.addResourceBundle(
  'ko',
  'translation',
  JSON.parse(readFileSync(new URL('./locales/ko.json', import.meta.url), 'utf8')),
  true,
  false
);

test('tool detail labels resolve in the language active when they are read', async () => {
  try {
    await i18n.changeLanguage('ko');
    assert.equal(TOOL_DETAIL_LABELS.plan, t('Plan'));
    assert.notEqual(TOOL_DETAIL_LABELS.plan, 'Plan');
    assert.equal(TOOL_DETAIL_LABELS.arguments, t('Arguments'));
  } finally {
    await i18n.changeLanguage('en');
  }
});

test('a command that may ask the person says so on its card', async () => {
  try {
    await i18n.changeLanguage('ko');
    assert.equal(toolActivityFieldLabel('interactive', 'shell'), '직접 입력');
  } finally {
    await i18n.changeLanguage('en');
  }
});

test('boolean tool arguments read as translated Yes / No', async () => {
  const hadYes = i18n.exists('Yes', { lng: 'ko' });
  const hadNo = i18n.exists('No', { lng: 'ko' });
  try {
    await i18n.changeLanguage('ko');
    if (!hadYes) i18n.addResource('ko', 'translation', 'Yes', '예');
    if (!hadNo) i18n.addResource('ko', 'translation', 'No', '아니요');
    assert.equal(toolActivityFieldValue('dry_run', true), t('Yes'));
    assert.equal(toolActivityFieldValue('dry_run', false), t('No'));
    assert.notEqual(toolActivityFieldValue('dry_run', true), 'Yes');
  } finally {
    if (!hadYes) i18n.removeResource?.('ko', 'translation', 'Yes');
    if (!hadNo) i18n.removeResource?.('ko', 'translation', 'No');
    await i18n.changeLanguage('en');
  }
});

test('the per-file diff copy label is the interpolated catalog template', async () => {
  const patch = [
    'diff --git a/src/a.ts b/src/a.ts',
    '--- a/src/a.ts',
    '+++ b/src/a.ts',
    '@@ -1 +1 @@',
    '-a',
    '+b',
    '',
  ].join('\n');
  try {
    await i18n.changeLanguage('ko');
    const markup = renderToStaticMarkup(React.createElement(CodeDiff, { patch }));
    const label =
      /class="tool-detail-copy diff-copy"[^>]*aria-label="([^"]*)"|aria-label="([^"]*)"[^>]*class="tool-detail-copy diff-copy"/.exec(
        markup
      );
    const actual = label?.[1] ?? label?.[2];
    assert.ok(actual, markup);
    assert.equal(actual, t('Copy diff for {{value0}}', { value0: 'src/a.ts' }));
    assert.notEqual(actual, 'Copy diff for src/a.ts');
  } finally {
    await i18n.changeLanguage('en');
  }
});

test('desktop tool activity summary translates to natural verb phrases in Korean', async () => {
  const items = [
    { kind: 'tool', id: 'read-1', name: 'read', args: { file_path: 'src/a.ts' } },
    { kind: 'tool', id: 'grep-1', name: 'grep', args: { pattern: 'first' } },
    { kind: 'tool', id: 'grep-2', name: 'grep', args: { pattern: 'second' } },
    { kind: 'tool', id: 'bash-1', name: 'shell', args: { command: 'npm test' } },
    { kind: 'tool', id: 'edit-1', name: 'edit', args: { file_path: 'src/a.ts', old_string: 'a', new_string: 'b' } },
  ];
  try {
    await i18n.changeLanguage('en');
    assert.equal(desktopToolActivitySummary(items), 'Read file, Search code 2 times, Run 1 command, Edit 1 file');

    await i18n.changeLanguage('ko');
    assert.equal(desktopToolActivitySummary(items.slice(0, 2)), '파일 1개 읽기, 코드 검색 1회');
    assert.equal(desktopToolActivitySummary(items), '파일 1개 읽기, 코드 검색 2회, 커맨드 1회 실행, 파일 1개 편집');
  } finally {
    await i18n.changeLanguage('en');
  }
});

test('imported tool use reads as one native activity line with per-kind counts', async () => {
  // An imported conversation keeps no tool results: each kind of call is one row that stands for its calls.
  const calls = [
    { kind: 'tool', id: 'imported-shell', name: 'shell', args: {}, imported: true, count: 2, completedAt: 1 },
    { kind: 'tool', id: 'imported-read', name: 'read', args: {}, imported: true, count: 1, completedAt: 1 },
    { kind: 'tool', id: 'imported-edit', name: 'edit', args: {}, imported: true, count: 1, completedAt: 1 },
  ];
  try {
    await i18n.changeLanguage('en');
    assert.equal(desktopToolActivitySummary(calls), 'Run 2 commands, Read file, Edit 1 file');
    await i18n.changeLanguage('ko');
    assert.equal(desktopToolActivitySummary(calls), '커맨드 2회 실행, 파일 1개 읽기, 파일 1개 편집');
    const row = desktopToolActivityItemPresentation(calls[0]);
    assert.equal(row.outputNote, t('Results were not imported'));
    assert.equal(row.headerSubject, '×2');
    assert.equal(row.hasDetails, true);
    assert.equal(row.pending, false);
  } finally {
    await i18n.changeLanguage('en');
  }
});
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

test('task and tool statuses read as the Korean status words', async () => {
  await inKorean(() => {
    const expected = {
      queued: '대기열',
      running: '실행 중',
      completed: '완료',
      failed: '실패',
      cancelled: '취소됨',
      canceled: '취소됨',
      timeout: '시간 초과',
      timed_out: '시간 초과',
      pending: '대기 중',
    };
    for (const [status, label] of Object.entries(expected)) assert.equal(toolStatusLabel(status), label, status);
    assert.equal(toolStatusLabel('mystery'), 'mystery');
  });
});

test('one formatter shortens machine ids and leaves short ids alone', () => {
  assert.equal(shortMachineId(JOB), '971b88');
  assert.equal(shortMachineId(`wait ${JOB} and a1`), 'wait 971b88 and a1');
  assert.equal(shortMachineId('a1'), 'a1');
});

test('a task goes by the id the model reads, in every place that names it', () => {
  // `short_id` of mixdog-protocol `short_note.rs`, whose own tests hold these two.
  assert.equal(shortTaskId('task-same'), 'bpzv7sn');
  assert.equal(shortTaskId('task-call_11'), 'bf8cjx5');
  assert.equal(shortTaskId('task_call_11'), 'c6fgztk');
  for (const own of ['bf8cjx5', 'a1', 'rev']) assert.equal(shortTaskId(own), own);
  assert.equal(shortTaskId(JOB), '971b88');
  // In a text only what can be nothing but a task's id is one: not a file's name, nor a word of the user's.
  assert.equal(shortMachineId('wait task-call_11, then task-call_11.'), 'wait bf8cjx5, then bf8cjx5.');
  assert.equal(shortMachineId('jobs/task-call_11.stdout.log task-same'), 'jobs/task-call_11.stdout.log task-same');
  assert.equal(toolActivityFieldValue('task_id', 'task-same'), 'bpzv7sn');
});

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

test('a finished command says its command, state, time and id once, on its row, in the UI language', async () => {
  await inKorean(() => {
    assert.deepEqual(
      cardOf(
        completion('task-call_8', 'completed', 0, 'npm run build', 'exit code: 0, duration: 4.6s', '[stdout]\n완료\n')
      ),
      { row: '커맨드 실행 | npm run build | 완료 · 4.6초 · bwjn3ek', opened: ['npm run build', '완료'] }
    );
    assert.deepEqual(
      cardOf(
        completion('task-call_9', 'completed', 3, 'node a.cjs', 'exit code: 3, duration: 2m 5s', '[stderr]\n오류\n')
      ),
      { row: '커맨드 실행 | node a.cjs | 실패 · 종료 3 · 2분 05초 · b69rj9y', opened: ['node a.cjs', '[stderr]\n오류'] }
    );
    assert.deepEqual(
      cardOf(
        completion('task-call_11', 'cancelled', 137, 'node a.cjs', 'exit code: 137, duration: 15.4s', '(no output)')
      ),
      { row: '커맨드 실행 | node a.cjs | 취소됨 · 15.4초 · bf8cjx5', opened: null }
    );
    const late = 'timed out after 2495 ms';
    assert.deepEqual(
      cardOf(
        completion(
          'task-call_10',
          'failed',
          124,
          'node a.cjs',
          'exit code: 124, duration: 2.5s',
          '(no new output)',
          late
        )
      ),
      { row: '커맨드 실행 | node a.cjs | 시간 초과 · 2.5초 · bpk28gf', opened: null }
    );
    // What a program printed stays as it is, whatever it looks like.
    const printed = 'exit code: 5\n[exit code: 5]\n(no output)\ncancelled: shell/shell';
    assert.deepEqual(
      cardOf(completion('task-call_8', 'completed', 0, 'cat log', 'exit code: 0, duration: 4.6s', printed)).opened,
      ['cat log', printed]
    );
  });
});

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

test("only the app's own head tells how a waited command ended, and it is read once", () => {
  const card = (result, rawResult, extra = {}) =>
    desktopToolActivityItemPresentation({ ...toolItem('shell', { command: 'x' }, result), rawResult, ...extra });
  const late =
    'Error: [shell-run-failed] [timeout: 1500ms signal: SIGKILL cause: timeout] — command killed; partial effects may remain\n\n[exit code: 7]\nhalf\n';
  const timedOut = card(late, late, { isError: true });
  assert.equal(timedOut.outputText, '[exit code: 7]\nhalf');
  assert.equal(timedOut.outputNote, timedOut.resultLabel);
  assert.match(timedOut.outputNote, /1\.5/);

  // The live result comes without the head, which only the raw one keeps.
  const clean = card('[exit code: 7]\nfine\n', '[exit code: 0]\n\n[exit code: 7]\nfine\n');
  assert.deepEqual([clean.outputText, clean.outputNote], ['[exit code: 7]\nfine', '']);
  const failed = card('[exit code: 7]\n', '[exit code: 2]\n\n[exit code: 7]\n', { exitErrorCount: 1 });
  assert.equal(failed.outputText, '[exit code: 7]');
  assert.match(failed.resultLabel, /2$/);
  assert.match(failed.outputNote, /2$/);
});

test('a cancel says what it cancelled on its row, and what is left to say in the UI language', async () => {
  await inKorean(() => {
    const cancel = (status, rest) =>
      toolItem('task', { action: 'cancel', task_id: 'bf8cjx5' }, `status: ${status}\ntask_id: task-call_11\n${rest}`);
    const done = desktopToolActivityItemPresentation(cancel('completed', 'cancelled: shell/shell'));
    assert.deepEqual(cardOf(cancel('completed', 'cancelled: shell/shell')), {
      row: '커맨드 중단',
      opened: null,
    });
    assert.equal(done.resultLabel, '');
    const pending = desktopToolActivityItemPresentation(
      cancel(
        'cancel-pending',
        'the kill was sent and the command itself exited, but processes it started are still alive.'
      )
    );
    const unconfirmed = desktopToolActivityItemPresentation(
      cancel('cancel-unconfirmed', 'the cancellation was delivered but the process has not exited yet.')
    );
    assert.equal(
      pending.outputText,
      '커맨드는 끝났지만 커맨드가 실행한 프로세스가 아직 남아 있습니다. 계속 종료하는 중입니다.'
    );
    assert.equal(unconfirmed.outputText, '중지 요청을 보냈지만 커맨드가 아직 끝나지 않았습니다.');
    for (const { resultLabel, outputText } of [pending, unconfirmed])
      assert.doesNotMatch(`${resultLabel} ${outputText}`, /status|task_id|cancel/);
  });
});

test('a run or a read with no output never says so in English', async () => {
  await inKorean(() => {
    const failed = { ...toolItem('shell', { command: 'x' }, '[exit code: 2]\n\n(no output)'), isError: true };
    assert.equal(desktopToolActivityItemPresentation(failed).outputText, '');
    const read = (status, body) =>
      desktopToolActivityItemPresentation(
        toolItem(
          'task',
          { action: 'read', task_id: 'bf8cjx5' },
          `background task\ntask_id: task-call_11\nsurface: shell\nstatus: ${status}\n\n${body}`
        )
      );
    assert.equal(read('running', '(no new output)').outputText, '');
    assert.equal(read('completed', '(no output)').outputText, '');
    assert.equal(read('completed', '(no result body — use read for full output)').outputText, '');
    assert.equal(toolActivityMetaLine(read('completed', '(no output)')), '완료', 'the id is no word of the row');
  });
});

test('a command the app waited for says on its row how it was ended, and keeps its own output alone', async () => {
  await inKorean(() => {
    const ended = (head, printed) => {
      const { row, opened } = cardOf({
        ...toolItem('shell', { command: 'npm test' }, `Error: [shell-run-failed] [${head}\n\n${printed}`),
        isError: true,
      });
      return [row.replace('커맨드 실행 | npm test | ', ''), ...opened.slice(1)];
    };
    const timeout = (ms) =>
      `timeout: ${ms}ms signal: SIGKILL cause: timeout] — command killed; partial effects may remain`;
    assert.deepEqual(ended(timeout(1500), '(no output)'), ['시간 초과 · 1.5초']);
    assert.deepEqual(ended(timeout(120000), '1개 통과'), ['시간 초과 · 2분', '1개 통과']);
    assert.deepEqual(ended('signal: SIGKILL cause: cancellation]', '시작'), ['취소됨', '시작']);
    assert.deepEqual(ended('cause: cancellation; process exit not confirmed]', '(no output)'), [
      '중지 요청을 보냈지만 커맨드가 아직 끝나지 않았습니다.',
    ]);
    assert.deepEqual(ended('signal: SIGSEGV]', '시작'), ['실패 · SIGSEGV', '시작']);
    assert.deepEqual(ended('missing exit status]', '시작'), ['실패', '시작']);
  });
});
test('a task that is not there is said once, in the UI language', async () => {
  await inKorean(() => {
    const missing = desktopToolActivityItemPresentation({
      ...toolItem('task', { action: 'cancel', task_id: 'bf8cjx5' }, 'Error: task not found: bf8cjx5'),
      isError: true,
    });
    assert.deepEqual([missing.subject, missing.resultLabel, missing.outputText], ['', '찾을 수 없음', '']);
  });
});

test('a command that goes on in the background says so once', async () => {
  await inKorean(() => {
    const started = desktopToolActivityItemPresentation(
      toolItem(
        'shell',
        { command: 'npm run dev', background: true },
        'background task\ntask_id: task-call_11\nsurface: shell\nstatus: running'
      )
    );
    assert.equal(started.metaText, '백그라운드 · bf8cjx5');
    assert.deepEqual(started.fields, []);
  });
});

test('a completion names the command its card started, not the file the app ran it from', () => {
  const started = {
    ...toolItem('shell', { command: 'node -e "work()"' }, 'background task\ntask_id: task-call_9\nstatus: running'),
    id: 'start',
  };
  rememberStartedTasks('sess-a', [started]);
  const done = completion(
    'task-call_9',
    'completed',
    0,
    'node "C:/tmp/mixdog-inline-1.cjs"',
    'exit code: 0, duration: 2.0s',
    'ok'
  );
  const shown = (session) =>
    desktopToolActivityItemPresentation(done, undefined, { startedTask: startedTask(session, done) }).subject;
  assert.equal(shown('sess-a'), 'node -e "work()"');
  assert.equal(shown('sess-b'), 'node "C:/tmp/mixdog-inline-1.cjs"', 'another conversation’s task of the same id');
});

test('an agent row says no state beside its words unless the agent failed or was cancelled', async () => {
  const told = (status, rest = '') =>
    `<task-notification>\n<task-id>task_agent_971b88</task-id>\n<tag>rev</tag>\n<status>${status}</status>\n<summary>Agent "rev" (look)</summary>\n${rest}</task-notification>`;
  const row = (args, result) => {
    const shown = desktopToolActivityItemPresentation(toolItem('agent', args, result));
    assert.equal(shown.fields.find((field) => field.key === 'tag')?.value, 'rev');
    const outcome = renderToStaticMarkup(
      React.createElement(ToolRowOutcome, {
        presentation: shown,
        metaBesideVerb: !shown.hasDetails || !shown.headerSubject,
      })
    ).replace(/<[^>]*>/g, '');
    return [shown.verb, outcome].filter(Boolean).join(' · ');
  };
  const reply = { type: 'result', tag: 'rev' };
  await inKorean(() => {
    assert.equal(row(reply, told('completed', '<result>\nReviewed.\n</result>\n')), '에이전트 응답');
    assert.equal(row(reply, told('completed')), '에이전트 응답');
    const started = 'agent task: task_agent_971b88\nstatus: running\ntype: spawn\ntarget: rev sess_1';
    assert.equal(row({ type: 'spawn', agent: 'worker', prompt: 'p' }, started), '에이전트 호출');
    assert.match(row(reply, told('failed', '<error>quota</error>\n')), /^에이전트 응답 · 실패/);
    assert.match(row(reply, told('cancelled')), /^에이전트 응답 · .*취소/);
  });
});

test('a task call says what it did and to which command or agent, and never the id', async () => {
  const shell = 'background task\ntask_id: task-call_11\nstatus: running\nstarted in the background';
  const fetching = 'background task\ntask_id: task_call_11\nsurface: tool\ntool: web_fetch\nstatus: running\n\nMoved.';
  const spawn = 'agent task: task_agent_1\nstatus: running\ntype: spawn\ntarget: builder sess_1';
  rememberStartedTasks('sess-task', [
    toolItem('shell', { command: 'npm run   dev' }, shell),
    toolItem('web_fetch', { url: 'https://a.example/x' }, fetching),
    toolItem('agent', { type: 'spawn', agent: 'worker', prompt: 'p' }, spawn),
  ]);
  const row = (args, result = 'status: completed', extra = {}, session = 'sess-task') => {
    const item = { ...toolItem('task', args, result), ...extra };
    const shown = desktopToolActivityItemPresentation(item, undefined, { startedTask: startedTask(session, item) });
    const outcome = renderToStaticMarkup(
      React.createElement(ToolRowOutcome, { presentation: shown, metaBesideVerb: true })
    ).replace(/<[^>]*>/g, '');
    return [shown.verb, shown.headerSubject, outcome].filter(Boolean).join(' · ');
  };
  await inKorean(() => {
    const failed = 'background task\ntask_id: task-call_11\nsurface: shell\nstatus: failed\nexit_code: 2\n\nboom';
    assert.equal(row({ action: 'read', task_id: 'bf8cjx5' }), '결과 확인 · npm run dev');
    assert.equal(row({ action: 'read', task_id: 'bf8cjx5' }, failed), '결과 확인 · npm run dev · 실패 · 종료 2');
    assert.equal(row({ action: 'read', task_id: 'c6fgztk' }), '결과 확인 · https://a.example/x');
    assert.equal(row({ action: 'read', task_id: 'builder' }), '결과 확인 · builder');
    assert.equal(row({ action: 'read', task_id: 'task_agent_1' }), '결과 확인 · builder');
    assert.equal(row({ action: 'cancel', task_id: 'bf8cjx5' }), '커맨드 중단 · npm run dev');
    assert.equal(row({ action: 'cancel', task_id: 'builder' }), '에이전트 중단 · builder');
    // An agent or a command started before the window: the answer alone tells what it was.
    const told = (name, surface) => `status: completed\ntask_id: ${name}\ncancelled: ${surface}`;
    assert.equal(
      row({ action: 'cancel', task_id: 'backend' }, told('backend', 'agent/spawn')),
      '에이전트 중단 · backend'
    );
    assert.equal(row({ action: 'cancel', task_id: 'bvonu4i' }, told('task-call_9', 'shell/shell')), '커맨드 중단');
    assert.equal(row({ action: 'cancel', task_id: 'backend' }, undefined), '백그라운드 작업 중단');
    const agent =
      'background task\ntask_id: task_agent_9\nsurface: agent\nlabel: backend\nstatus: running\ntag: backend';
    assert.match(row({ action: 'read', task_id: 'backend' }, agent), /^결과 확인 · backend · /);
    assert.equal(row({ action: 'list' }, 'background tasks: 0').split(' · ')[0], '진행 중인 작업 확인');
    // Another conversation, or a transcript whose start is not loaded.
    assert.equal(row({ action: 'read', task_id: 'bf8cjx5' }, undefined, {}, 'sess-other'), '결과 확인');
    assert.equal(row({ action: 'read', task_id: 'bvonu4i' }, failed), '결과 확인 · 실패 · 종료 2');
    const ended = 'Error: task already completed: bvonu4i';
    const refused = row({ action: 'cancel', task_id: 'bvonu4i' }, ended, { isError: true });
    assert.match(refused, /^백그라운드 작업 중단 · /);
    assert.doesNotMatch(refused, /bvonu4i/);
  });
});

test('an open background shell row reads verb, background, short id', async () => {
  await inKorean(() => {
    const started = [
      'background task',
      `task_id: ${JOB}`,
      'label: sleep 100',
      'status: running',
      'started: 2026-10-11T14:00:00.000Z',
      '',
      'auto-backgrounded after 15s; still running. Completion arrives automatically; call task wait (not task read polling) when the result is due.',
    ].join('\n');
    const presentation = desktopToolActivityItemPresentation(toolItem('shell', { command: 'sleep 100' }, started));
    assert.equal(
      [presentation.verb, toolActivityMetaLine(presentation)].join(' · '),
      '커맨드 실행 · 백그라운드 · 971b88'
    );
    assert.equal(presentation.resultLabel, '');
    assert.equal(presentation.outputText, '');
    assert.equal(presentation.outputNote, '백그라운드에서 실행 · 완료되면 알림을 표시합니다');
  });
});

test('a completed task notification row reads verb, completed, short id with no instruction or raw fields', async () => {
  await inKorean(() => {
    const notice = [
      '<task-notification>',
      `<task-id>${JOB}</task-id>`,
      '<status>completed</status>',
      '<exit-code>0</exit-code>',
      '<summary>Shell task completed (exit 0): sleep 1</summary>',
      '<result>',
      `Retrieve output with task read (task_id: ${JOB}) only if it has not already been received.`,
      '</result>',
      '</task-notification>',
    ].join('\n');
    const args = { command: 'sleep 1', type: 'task-notification', status: 'completed', task_id: JOB };
    const presentation = desktopToolActivityItemPresentation(toolItem('shell', args, notice));
    assert.equal([presentation.verb, toolActivityMetaLine(presentation)].join(' · '), '커맨드 실행 · 완료 · 971b88');
    assert.equal(presentation.outputText, '');
    assert.equal(presentation.resultLabel, '');
    assert.doesNotMatch(presentation.subject, /Retrieve/);
    assert.deepEqual(presentation.fields, []);
  });
});

const instructions = [
  `Retrieve output with task read (task_id: ${JOB}) only if it has not already been received.`,
  'auto-backgrounded after 15s; still running. Completion arrives automatically; call task wait (not task read polling) when the result is due.',
  'shell admission wait exceeded 30000ms; queued as background task [task_id: shell_8d84b6b4] that starts when an execution slot frees. Completion arrives automatically; call task wait (not task read polling) when the result is due.',
  'agent task: t1\nstatus: running\nagent: worker',
  'agent result\nstatus: completed',
];

test('instructions written for the model are stripped from the output text', () => {
  for (const text of instructions) assert.equal(toolActivityStripInstructions(text), '', text);
  assert.equal(toolActivityStripInstructions('agent task: t1\nstatus: running\n\nreal answer'), 'real answer');
  assert.equal(toolActivityStripInstructions('plain output\nsecond'), 'plain output\nsecond');
});

test('"Job still running" is a task read\'s label, never a line of a body', () => {
  assert.equal(toolActivityStripInstructions('Job still running; 3 new lines.', true), '');
  assert.equal(toolActivityStripInstructions('Job still running; 3 new lines.'), 'Job still running; 3 new lines.');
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

test('a guidance paragraph after real output is payload, not stripped', () => {
  const cue =
    'Wait ceiling reached; task still running. If periodic reports were requested, write the user-facing report now, then call task wait for the next interval; otherwise continue independent work or end the turn.';
  assert.equal(toolActivityStripInstructions(`[stdout]\nbuilding\n\n${cue}`), `[stdout]\nbuilding\n\n${cue}`);
  const agentAnswer = `Example:\n\`\`\`\nlog\n\n${cue}`;
  assert.equal(toolActivityStripInstructions(agentAnswer), agentAnswer);
});

test('agent-header-looking prose is kept and a real agent result header is stripped', () => {
  const prose = 'Agent task succeeded after retry.\nDiagnosis: temporary timeout\nNo further action needed.';
  assert.equal(toolActivityStripInstructions(prose), prose);
  const lowerProse = 'agent task finished after retry\nstatus: ok\nnotes here';
  assert.equal(toolActivityStripInstructions(lowerProse), lowerProse);
  assert.equal(
    toolActivityStripInstructions('see below\nagent task: t1\nstatus: running'),
    'see below\nagent task: t1\nstatus: running'
  );
  assert.equal(toolActivityStripInstructions('agent result agent=worker tag=x\nstatus: completed\n\nanswer'), 'answer');
});

test('instructions written for the model never reach the row body, result or subject', () => {
  for (const text of instructions) {
    const presentation = desktopToolActivityItemPresentation(toolItem('task', { action: 'read', task_id: JOB }, text));
    const waiting = /^Job still running/.test(text)
      ? t('Running in the background · a notice appears when it completes')
      : '';
    assert.equal(presentation.outputText, '', text);
    assert.equal(presentation.outputNote, waiting, text);
    assert.doesNotMatch(presentation.resultLabel, /Retrieve|auto-backgrounded|queued as|agent task/, text);
    assert.doesNotMatch(presentation.subject, /Retrieve|auto-backgrounded|still running/, text);
  }
});

test('a task read keeps a non-zero exit, timeout or signal visible and exit 0 silent', async () => {
  await inKorean(() => {
    const read = (fields) =>
      desktopToolActivityItemPresentation(
        toolItem(
          'task',
          { action: 'read', task_id: JOB },
          `background task\ntask_id: ${JOB}\nstatus: completed\n${fields}\n\ndone`
        )
      );
    const ok = read('exit_code: 0');
    const bad = read('exit_code: 2');
    assert.equal(ok.tone, 'neutral');
    assert.equal(ok.resultLabel, '');
    assert.equal(bad.tone, 'error');
    assert.equal(bad.resultLabel, '실패 · 종료 2');
    assert.match(bad.metaText, /실패 · 종료 2/);
    assert.equal(read('timed_out: true').resultLabel, '시간 초과');
    assert.equal(read('signal: SIGKILL').tone, 'error');
    const notice = (code) =>
      `<task-notification>\n<task-id>${JOB}</task-id>\n<status>completed</status>\n<exit-code>${code}</exit-code>\n<summary>Shell task completed (exit ${code}): x</summary>\n</task-notification>`;
    assert.equal(desktopToolActivityItemPresentation(toolItem('shell', { command: 'x' }, notice(2))).tone, 'error');
    assert.equal(desktopToolActivityItemPresentation(toolItem('shell', { command: 'x' }, notice(0))).tone, 'neutral');
  });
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
    // The outcome span shows 실패 · 종료 2 and the subject shows the id: nothing repeats.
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
    assert.equal(toolActivityOutcomeText(shell), '실패 · 종료 2 · 971b88');
    assert.equal(toolActivityMetaLine(shell), '');
    const summaryOnly = present('shell', { command: 'make' }, notice('', ''));
    assert.deepEqual([summaryOnly.subject, summaryOnly.outputText], ['make', ''], 'the row names the command');
    const explicit = present('shell', { command: 'make' }, notice('<error>disk full</error>\n', ''));
    assert.match(explicit.outputText, /disk full/);
    assert.equal(explicit.resultLabel, '실패 · disk full');
    assert.equal(toolActivityOutcomeText(explicit), '실패 · disk full · 971b88');
  });
});

test('only the exact runtime guidance lines are hidden, and truncated forms only when 50-80 characters of the sentence remain', () => {
  const guidance = [
    'auto-backgrounded after 15s; still running. Completion arrives automatically; call task wait (not task read polling) when the result is due.',
    'moved to background at timeout after 120s; still running. Completion arrives automatically; call task wait (not task read polling) when the result is due.',
    'auto-backgrounded after 9s; still running — judge from the partial output whether waiting can finish in budget, or diagnose and pursue an alternative.',
    'auto-backgrounded; still running — judge from the partial output whether waiting can finish in budget, or diagnose and pursue an alternative.',
    'shell admission wait exceeded 30000ms; queued as background task [task_id: shell_8d84b6b4] that starts when an execution slot frees. Completion arrives automatically; call task wait (not task read polling) when the result is due.',
    `Retrieve output with task read (task_id: ${JOB}) only if it has not already been received.`,
    'shell admission wait exceeded 30000ms; queued as background task [task_id: shell_8d84b6b4] that starts when an execution slot frees. Completion arrives automatically as a notification that starts your next turn; do not poll it with task read.',
  ];
  for (const line of guidance) {
    assert.equal(toolActivityStripInstructions(line), '', line);
    assert.equal(toolActivityStripInstructions(`${line.slice(0, 80)}...`, true), '', line);
    assert.equal(toolActivityStripInstructions(`${line.slice(0, 80)}...`), `${line.slice(0, 80)}...`, line);
  }
  // The short start note is one only where the app wrote it: a command or an agent may answer the same words.
  const started = 'started in the background';
  const shownOf = (name, args, text) => desktopToolActivityItemPresentation(toolItem(name, args, text));
  assert.equal(toolActivityStripInstructions(started), started);
  const running = shownOf(
    'shell',
    { command: 'x' },
    `background task\ntask_id: ${JOB}\nstatus: running\nlogs: L\n${started}`
  );
  assert.equal(running.outputText, '');
  const answered = shownOf(
    'agent',
    { type: 'result', status: 'completed', task_id: JOB },
    `<task-notification>\n<task-id>${JOB}</task-id>\n<status>completed</status>\n<summary>Agent "rev"</summary>\n<result>\n${started}\n</result>\n</task-notification>`
  );
  assert.equal(answered.resultLabel, started);
  const lookalikes = [
    'The service was queued as background task [task_id: queue-1], then rejected for missing credentials.',
    'auto-backgrounded after 15s; still running, see the log',
    `Retrieve output with task read (task_id: ${JOB}) only if you like.`,
    `${guidance[5].slice(0, 40)}...`,
    'Job still running; many new lines.',
  ];
  for (const line of lookalikes) assert.equal(toolActivityStripInstructions(line, true), line, line);
  const present = (text) =>
    desktopToolActivityItemPresentation(toolItem('task', { action: 'wait', task_id: JOB }, text));
  const fallback = guidance[3];
  assert.equal(present(fallback).outputText, '');
  assert.equal(present(fallback).resultLabel, '');
});

test('ordinary output and subjects that resemble instructions are never stripped', () => {
  const wording =
    'Please explicitly ask for approval before deleting files.\nTo continue independent work, use read for full output.';
  const shell = desktopToolActivityItemPresentation(toolItem('shell', { command: 'cat notes.txt' }, wording));
  assert.equal(shell.outputText, wording);
  const memory = desktopToolActivityItemPresentation(
    toolItem('memory', { action: 'remember', text: 'Please explicitly ask first' }, 'ok')
  );
  assert.match(memory.subject, /explicitly ask/);
  assert.equal(toolActivityStripInstructions(wording), wording);
});

test('task list entries read as short id, localized surface and status', async () => {
  await inKorean(() => {
    const list = `background tasks: 2\n- ${JOB} shell/shell running label=sleep 100\n- agent_1790959235138_aa11bb agent/spawn completed`;
    const presentation = desktopToolActivityItemPresentation(toolItem('task', { action: 'list' }, list));
    assert.deepEqual(presentation.outputText.split('\n').slice(1), [
      '971b88 · 커맨드 · 실행 중 · sleep 100',
      'aa11bb · 에이전트 · 시작 · 완료',
    ]);
  });
});

test('a task row says how its task ended without its id', async () => {
  await inKorean(() => {
    const done = `<task-notification>\n<task-id>${JOB}</task-id>\n<status>completed</status>\n<summary>Task completed</summary>\n<result>ok</result>\n</task-notification>`;
    const presentation = desktopToolActivityItemPresentation(toolItem('task', { action: 'wait', task_id: JOB }, done));
    assert.equal(presentation.subject, '');
    assert.equal(toolActivityMetaLine(presentation), '완료');
  });
});

test('envelope lines are never the result label', () => {
  for (const text of ['background task\ntask_id: t\nsurface: web_search\nstatus: completed', 'surface: web_search']) {
    const presentation = desktopToolActivityItemPresentation(toolItem('task', { action: 'wait', task_id: 't' }, text));
    assert.doesNotMatch(presentation.resultLabel, /background task|surface/, text);
  }
});

test('task subjects, agent titles, fallbacks and result labels are localized', async () => {
  await inKorean(() => {
    const present = (name, args, result) => desktopToolActivityItemPresentation(toolItem(name, args, result));
    assert.equal(present('task', { action: 'read', task_id: JOB }, 'ok').verb, '결과 확인');
    assert.equal(present('task', { action: 'cancel', task_id: 'a1' }, 'cancelled').resultLabel, '취소됨');
    assert.equal(present('task', { action: 'list' }, 'background tasks: 2').resultLabel, '백그라운드 작업 2개');
    assert.equal(present('glob', { pattern: 'x' }, '[]').resultLabel, '파일 1개');
    assert.equal(
      present('agent', { type: 'spawn', role: 'worker', prompt: 'x' }, 'agent task: t\nstatus: running').verb,
      '에이전트 호출'
    );
    assert.equal(present('request_user_input', { questions: [{}] }, 'ok').structuredRows[0].text, '질문 1');
    const asked = present(
      'ask_user',
      { questions: [{ question: 'Which "db"?' }, { question: 'Features?' }, { question: 'Name?' }] },
      'User has answered your questions: "Which \\"db\\"?"="PG"; "Features?"="X" + "own text" (typed); "Name?"=(no answer). You can now continue with these answers in mind.'
    );
    assert.deepEqual(
      asked.structuredRows.map((row) => [row.text, row.answer, row.status]),
      [
        ['Which "db"?', 'PG', 'completed'],
        ['Features?', 'X, own text', 'completed'],
        ['Name?', '', 'pending'],
      ]
    );
    assert.equal(asked.outputText, '');
    // Escaped quotes, a label holding ", " and typed text kept apart from the picks.
    const quoted = present(
      'ask_user',
      { questions: [{ question: 'Q1?' }, { question: 'Q2?' }] },
      'User has answered your questions: "Q1?"="A, B" + "say \\"; \\"hi" (typed); "Q2?"="x". You can now continue with these answers in mind.'
    );
    assert.deepEqual(
      quoted.structuredRows.map((row) => row.answer),
      ['A, B, say "; "hi', 'x']
    );
    assert.equal(present('update_plan', { todos: [{}] }, 'ok').structuredRows[0].text, '할 일 1');
    assert.equal(
      present('browser', { action: 'navigate', url: 'https://example.com/x' }, 'ok').subject,
      '이동 · example.com/x'
    );
    assert.equal(present('media', { action: 'generate_image', prompt: 'cat' }, '{"ok":true}').verb, '미디어');
    const gh = present('github', { action: 'pr.list', state: 'open', repo: 'a/b', meta: true, mode: 'x' }, 'x');
    assert.deepEqual(
      gh.fields.map((field) => field.label),
      ['상태', '저장소']
    );
  });
});

test('the shell completion summary is localized and keeps the command', async () => {
  const note = (code) =>
    `<task-notification>\n<task-id>t</task-id>\n<status>completed</status>\n<exit-code>${code}</exit-code>\n<summary>Shell task completed (exit ${code}): npm test</summary>\n</task-notification>`;
  const present = () => desktopToolActivityItemPresentation(toolItem('shell', { command: 'npm test' }, note(2)));
  await inKorean(() => {
    assert.equal(present().resultLabel, '실패 · 종료 2');
  });
  assert.equal(present().resultLabel, 'Failed · Exit 2');
});

const ko = (run) => async () => {
  try {
    await i18n.changeLanguage('ko');
    await run();
  } finally {
    await i18n.changeLanguage('en');
  }
};
const present = (name, args, text = 'ok') => desktopToolActivityItemPresentation(toolItem(name, args, text));

test(
  'a running background shell shows a quiet placeholder and no empty stdout label',
  ko(() => {
    const running = (body) =>
      `background task\ntask_id: ${JOB}\nstatus: running\nstarted: 2026-10-11T14:00:00.000Z\n\n${body}`;
    for (const body of ['', '[stdout]', '[stdout]\n\n[stderr]\n']) {
      assert.equal(
        present('shell', { command: 'sleep 9' }, running(body)).outputNote,
        '백그라운드에서 실행 · 완료되면 알림을 표시합니다',
        body
      );
    }
    assert.equal(present('shell', { command: 'x' }, running('[stdout]\nbuilding')).outputText, 'building');
    assert.equal(
      present('shell', { command: 'x' }, running('[stdout]\n[stderr]\nwarn: low disk')).outputText,
      '[stderr]\nwarn: low disk'
    );
    assert.equal(
      present('task', { action: 'read', task_id: JOB }, 'Job still running; 0 new lines.').outputNote,
      '백그라운드에서 실행 · 완료되면 알림을 표시합니다'
    );
  })
);

test(
  'a failed row reads status and short reason; the id stays in the meta',
  ko(() => {
    const failed = present(
      'task',
      { action: 'wait', task_id: JOB },
      `background task\ntask_id: ${JOB}\nstatus: failed\nerror: boom\n\n`
    );
    assert.equal(failed.resultLabel, '실패 · boom');
    assert.equal(failed.outputText, 'boom');
    const long = present(
      'task',
      { action: 'wait', task_id: JOB },
      `background task\ntask_id: ${JOB}\nstatus: failed\nerror: ${'e'.repeat(80)}\n\n`
    );
    assert.equal(long.resultLabel, `실패 · ${'e'.repeat(59)}…`);
    assert.equal(long.outputText, 'e'.repeat(80));
    const shell = present(
      'shell',
      { command: 'make' },
      `<task-notification>\n<task-id>${JOB}</task-id>\n<status>failed</status>\n<exit-code>2</exit-code>\n<summary>Shell task failed (exit 2): make</summary>\n</task-notification>`
    );
    assert.equal(shell.resultLabel, '실패 · 종료 2');
    assert.equal(toolActivityOutcomeText(shell), '실패 · 종료 2 · 971b88');
  })
);

test(
  'a body-less failure is a localized line from the parsed parts',
  ko(() => {
    const read = (fields) =>
      present(
        'task',
        { action: 'read', task_id: JOB },
        `background task\ntask_id: ${JOB}\nstatus: completed\n${fields}\n\n`
      );
    assert.equal(read('signal: SIGKILL').outputText, 'SIGKILL 신호로 실패');
    assert.equal(read('timed_out: true').outputText, '시간 초과');
    assert.equal(read('exit_code: 3').outputText, '종료 코드 3으로 실패');
  })
);

test(
  'agent start, field labels and action subjects are localized',
  ko(() => {
    assert.equal(
      present('agent', { type: 'spawn', role: 'worker', prompt: 'x' }, 'agent task: t\nstatus: running').verb,
      '에이전트 호출'
    );
    assert.equal(TOOL_DETAIL_LABELS.completed, '완료');
    const labels = present(
      'github',
      { action: 'pr.list', repo: 'a/b', url: 'https://x.y', task_id: 'a1' },
      'x'
    ).fields.map((field) => field.label);
    assert.deepEqual(labels, ['저장소', '주소', '작업 번호']);
    const subject = (name, action) => present(name, { action }, 'x').subject;
    const expected = [
      ['github', 'list_issues', '이슈 목록'],
      ['github', 'view_issue', '이슈 보기'],
      ['github', 'pr.list', 'PR 목록'],
      ['github', 'list_prs', 'PR 목록'],
      ['github', 'view_pr', 'PR 보기'],
      ['github', 'create_pr', '풀 리퀘스트 만들기'],
      ['github', 'merge', 'PR 병합'],
      ['github', 'comment', '댓글'],
      ['browser', 'click', '클릭'],
      ['browser', 'navigate', '이동'],
      ['browser', 'type', '입력'],
      ['browser', 'screenshot', '스크린샷'],
      ['browser', 'scroll', '스크롤'],
      ['office', 'docx_edit', '문서 편집'],
      ['media', 'generate_image', '이미지 생성'],
      ['github', 'something_new', 'something new'],
    ];
    for (const [name, action, text] of expected) assert.equal(subject(name, action), text, action);
  })
);

test(
  'a row whose only detail is the meta cannot open and shows it beside the verb',
  ko(() => {
    const notice = `<task-notification>\n<task-id>${JOB}</task-id>\n<status>completed</status>\n<exit-code>0</exit-code>\n<summary>Shell task completed (exit 0): sleep 1</summary>\n</task-notification>`;
    const presentation = present('shell', { command: 'sleep 1' }, notice);
    assert.equal(presentation.hasDetails, false);
    assert.equal(presentation.outputText, '');
  })
);

test(
  'live dev-profile row: a shell completion notice reads verb · status · id with no body or chevron',
  ko(() => {
    const row = desktopToolActivityItemPresentation(live.completionRow);
    assert.equal(
      [row.verb, toolActivityMetaLine({ ...row, resultLabel: '', fields: [] })].join(' · '),
      '커맨드 실행 · 완료 · f2e11f'
    );
    assert.equal(row.metaText, '완료 · f2e11f');
    assert.equal(row.outputText, '');
    assert.equal(row.resultLabel, '');
    assert.equal(row.hasDetails, false);
    assert.deepEqual(row.fields, []);
    // The cut summary of the full-id sentence is hidden too, whatever the id's length.
    const cutLong = 'Retrieve output with task read (task_id: job_1791730080304_f2e11f) only if it ha...';
    const cutShort = 'Retrieve output with task read (task_id: f2e11f) only if it ha...';
    for (const text of [cutLong, cutShort]) assert.equal(toolActivityStripInstructions(text, true), '', text);
    // A raw body line is never matched by a truncated prefix.
    for (const text of [cutLong, cutShort]) assert.equal(toolActivityStripInstructions(text), text, text);
  })
);

test(
  'live dev-profile row: a running ping shows no stream label as outcome, and a clean LF body',
  ko(() => {
    const row = desktopToolActivityItemPresentation(live.runningRow);
    assert.equal(row.resultLabel, '');
    assert.equal(row.metaText, '백그라운드 · 552eb2');
    assert.equal(toolActivityMetaLine(row), '백그라운드 · 552eb2');
    assert.doesNotMatch(row.outputText, /\[stdout\]|\r/);
    assert.match(row.outputText, /^Ping 127\.0\.0\.1/);
    assert.equal(row.command, 'ping -n 90 127.0.0.1');
  })
);

test('a shell completion notice is filtered, ordinary shell output never is', () => {
  const sentence = 'Retrieve output with task read (task_id: a1) only if it has not already been received.';
  const notice = present('shell', { type: 'result', status: 'completed', task_id: 'a1', surface: 'shell' }, sentence);
  assert.equal(notice.outputText, '');
  assert.equal(present('shell', { command: 'echo' }, sentence).outputText, sentence);
  assert.equal(present('shell', { command: 'echo' }, `${sentence}\nnext`).outputText, `${sentence}\nnext`);
});

test(
  'an exec check-in card reads as a quiet running status, not the guidance written for the model',
  ko(async () => {
    const { rowOf } = await import('../../../../packages/protocol-client/src/rows.ts');
    // As mixdog-tools `check_in_notification` writes it and its notifier delivers it (status `CHECK_IN_STATUS`).
    const text = [
      '<task-notification>',
      '<task-id>job_a1</task-id>',
      '<status>running</status>',
      '<summary>Check-in, not a completion: background shell task job_a1 wrote no output for 5m: npm run dev</summary>',
      '<result>',
      'This is a check-in; the task is still running. Read its output (task read task_id: job_a1, or its log file) and look at its processes. If it is stuck, cancel it (task cancel) and do the work another way. If it is progressing or meant to keep running (a server, a watcher), leave it and end the turn. The next check-in comes after another 10 minutes without output.',
      '</result>',
      '</task-notification>',
    ].join('\n');
    const card = rowOf({
      type: 'userMessage',
      id: 'n1',
      content: [{ type: 'text', text }],
      details: { source: 'task-notification' },
      meta: { at: 5, ext: { execution: { id: 'job_a1', surface: 'shell', status: 'check-in' } } },
    });
    const row = desktopToolActivityItemPresentation(card);
    assert.equal(row.outputText, '출력 없이 실행 중 · 5분');
    assert.doesNotMatch(JSON.stringify(row), /check-in/i);
  })
);

test(
  'a finished shell whose output quotes the check-in wording shows its output, not the running status',
  ko(async () => {
    const { rowOf } = await import('../../../../packages/protocol-client/src/rows.ts');
    const found = 'state.rs:893: "Check-in, not a completion: background shell task job_x wrote no output for 5m"';
    const text = [
      '<task-notification>',
      '<task-id>job_b2</task-id>',
      '<status>completed</status>',
      '<exit-code>0</exit-code>',
      '<summary>Shell task completed (exit 0): rg check-in</summary>',
      '<result>',
      found,
      '</result>',
      '</task-notification>',
    ].join('\n');
    const card = rowOf({
      type: 'userMessage',
      id: 'n2',
      content: [{ type: 'text', text }],
      details: { source: 'task-notification' },
      meta: { at: 5, ext: { execution: { id: 'job_b2', surface: 'shell', status: 'completed' } } },
    });
    const row = desktopToolActivityItemPresentation(card);
    assert.doesNotMatch(row.outputText, /출력 없이 실행 중/);
    assert.match(row.outputText, /Check-in, not a completion/);
  })
);

test(
  'live dev-profile row: a failed foreground command reads 실패 · its error and keeps stderr and exit in the body',
  ko(() => {
    const row = desktopToolActivityItemPresentation(live.foregroundFailure);
    assert.equal(row.verb, '커맨드 실행');
    assert.equal(row.resultLabel, '실패 · fatal: permission denied');
    // A failed command wears the failure tone like every other failure; the
    // internal tone of the item stays "warning".
    assert.equal(row.tone, 'error');
    assert.equal(toolActivityItemTone(live.foregroundFailure), 'warning');
    assert.equal(row.command, 'cmd /c "echo fatal: permission denied 1>&2 & exit 2"');
    assert.doesNotMatch(row.outputText, /exit code/);
    assert.equal(row.outputNote, '종료 코드 2');
    assert.match(row.outputText, /fatal: permission denied/);
    const silent = desktopToolActivityItemPresentation({
      ...live.foregroundFailure,
      result: '',
      rawResult: '[exit code: 2]\n',
    });
    assert.equal(silent.resultLabel, '실패 · 종료 2');
  })
);

test(
  'live dev-profile row: a background failure notice reads its command and 실패 · 종료 1 · id, with nothing under it',
  ko(() => {
    const row = desktopToolActivityItemPresentation(live.failedNotice);
    assert.equal(row.verb, '커맨드 실행');
    assert.equal(row.tone, 'error');
    assert.equal(row.resultLabel, '실패 · 종료 1');
    assert.equal(row.metaText, '실패 · 종료 1 · 711cd8');
    assert.equal(row.subject, 'powershell -NoProfile -Command "Start-Sleep 20; Write-Error \'boom\'; exit 3"');
    assert.equal(row.outputText, '');
    assert.equal(row.hasDetails, false);
    assert.equal(toolActivityMetaLine(row), '');
    assert.equal(toolActivityOutcomeText(row), '실패 · 종료 1 · 711cd8');
  })
);

test(
  'live dev-profile row: a failed task wait shows the decoded error output',
  ko(() => {
    const row = desktopToolActivityItemPresentation(live.taskWaitFailure);
    assert.equal(row.resultLabel, '실패 · 종료 1');
    assert.match(row.outputText, /^\[stderr\]\nStart-Sleep 20; Write-Error 'boom'; exit 3 : boom/);
    assert.match(row.outputText, /CategoryInfo/);
    assert.doesNotMatch(row.outputText, /<Objs|CLIXML|_x000D_|Preparing modules/);
  })
);

test(
  'live dev-profile row: a running PowerShell job drops the CLIXML marker and its empty stream label',
  ko(() => {
    const row = desktopToolActivityItemPresentation(live.runningPowerShell);
    assert.doesNotMatch(row.outputText, /CLIXML|\[stderr\]/);
    assert.equal(row.outputText, '');
    assert.equal(row.outputNote, '백그라운드에서 실행 · 완료되면 알림을 표시합니다');
    assert.equal(row.resultLabel, '');
  })
);
