import assert from 'node:assert/strict';
import { readdirSync, readFileSync } from 'node:fs';
import test from 'node:test';
import React, { act } from 'react';

import i18n from './i18n';
import { installTestDom } from './test-support/test-dom.mjs';
import { projectSettledTranscriptRows } from './transcript-rows.ts';
import { desktopToolActivitySummary } from './transcript-tool-core.ts';
import { desktopToolActivityItemPresentation } from './transcript-tool-model.ts';
import { ToolActivityGroup } from './TranscriptView.tsx';

const LOCALES = new URL('./locales/', import.meta.url);
const CATALOGS = readdirSync(LOCALES)
  .filter((file) => file.endsWith('.json'))
  .map((file) => [file.slice(0, -'.json'.length), JSON.parse(readFileSync(new URL(file, LOCALES), 'utf8'))]);
for (const [language, catalog] of CATALOGS) i18n.addResourceBundle(language, 'translation', catalog, true, false);
const LANGUAGES = ['en', ...CATALOGS.map(([language]) => language)];

const running = (name, args, id = `${name}-${JSON.stringify(args)}`) => ({ kind: 'tool', id, name, args, at: 1 });
const finished = (name, args, id) => ({ ...running(name, args, id), result: 'ok', completedAt: 2 });
const failed = (name, args, id) => ({ ...finished(name, args, id), result: `Error: ${name} failed`, isError: true });
const stopped = (name, args, id) => ({ ...finished(name, args, id), result: 'Cancelled', isError: true });
// The runtime's bare stop body, without the error flag.
const halted = (name, args, id) => ({ ...finished(name, args, id), result: 'Cancelled' });
const answered = (name, args, result, id) => ({ ...finished(name, args, id), result });

/** The line a group reads while its calls run, then once they end. */
async function summaries(items) {
  const lines = {};
  try {
    for (const lng of ['en', 'ko']) {
      await i18n.changeLanguage(lng);
      lines[lng] = [
        desktopToolActivitySummary(items.map((item) => ({ ...item, result: undefined, completedAt: undefined }))),
        desktopToolActivitySummary(items),
      ];
    }
  } finally {
    await i18n.changeLanguage('en');
  }
  return lines;
}

const EXPLORE = { query: ['q1', 'q2', 'q3'] };
// What the runtime's glob writes when its patterns match no file.
const EMPTY_GLOB = '(no files found) pattern="*.zz" path=.; .: path exists (dir)';
const CASES = [
  ['explore reads like every other group', [finished('explore', EXPLORE)], 'Explore code 3 times', '3개 항목 탐색'],
  [
    'git and shell commands',
    [finished('git', { command: ['git status', 'git diff'] }), finished('shell', { command: 'npm test' })],
    'Run 2 Git commands, Run 1 command',
    'Git 커맨드 2회 실행, 커맨드 1회 실행',
  ],
  [
    'a viewed image and a read resource are files read, one phrase',
    [
      finished('read', { file_path: 'a.ts' }, 'r1'),
      finished('view_image', { path: 'a.png' }),
      finished('read_mcp_resource', { uri: 'mcp://x' }),
    ],
    'Read 3 files',
    '파일 3개 읽기',
  ],
  [
    'handing work to an agent is one unit, by spawn or send, and a task call says what it does',
    [
      finished('agent', { type: 'spawn', agent: 'worker', prompt: 'p' }, 'a1'),
      finished('agent', { type: 'send', tag: 'worker-1', prompt: 'q' }, 'a2'),
      finished('task', { action: 'read', task_id: 'bvonu4i' }, 't1'),
      finished('task', { action: 'read', task_id: 'rev' }, 't2'),
      finished('task', { action: 'cancel', task_id: 'bvonu4i' }, 't3'),
      finished('task', { action: 'cancel', task_id: 'builder' }, 't4'),
      finished('task', { action: 'list' }, 't5'),
    ],
    '2 agent calls, Check result ×2, Stop background task ×2, Check running tasks',
    '에이전트 호출 2회, 결과 확인 2회, 백그라운드 작업 중단 2회, 진행 중인 작업 확인',
  ],
  [
    'stopping an agent is not calling it',
    [finished('agent', { type: 'cancel', task_id: 'task_agent_1' })],
    'Stop agent',
    '에이전트 중단',
  ],
  [
    'closing an agent and cancelling its work are one unit',
    [finished('agent', { type: 'close', tag: 'worker-a' }), finished('agent', { type: 'cancel', tag: 'worker-b' })],
    'Stop agent ×2',
    '에이전트 중단 2회',
  ],
  [
    'every report of an agent is a reply, however its work ended',
    [
      finished('agent', { type: 'result', tag: 'a', status: 'completed' }, 'r1'),
      failed('agent', { type: 'result', tag: 'b', status: 'failed' }, 'r2'),
      stopped('agent', { type: 'result', tag: 'c', status: 'cancelled' }, 'r3'),
    ],
    '3 agent replies',
    '에이전트 응답 3개',
  ],
  [
    'looking after agents is no call to one',
    [
      finished('agent', { type: 'list' }),
      finished('agent', { type: 'status', tag: 'a' }),
      finished('agent', { type: 'read', tag: 'a' }),
      finished('agent', { type: 'cleanup' }),
      finished('agent', { type: 'integrate', tag: 'a' }),
    ],
    'List agents, Check agent status, Check agent result, Clean up agents, Merge agent changes',
    '에이전트 목록, 에이전트 상태 확인, 에이전트 결과 확인, 에이전트 정리, 에이전트 변경 사항 병합',
  ],
  [
    'git worktree operations',
    [finished('git', { action: 'worktree', worktree_action: 'enter', worktree: 'x' })],
    'Worktree management',
    '워크트리 관리',
  ],
  [
    'worktree tool operations join the old git worktree unit',
    [
      finished('worktree', { action: 'snapshot' }, 'wt1'),
      finished('git', { action: 'worktree', worktree_action: 'enter' }, 'wt2'),
    ],
    'Worktree management ×2',
    '워크트리 관리 2회',
  ],
  [
    'session create is not a project check',
    [finished('session', { action: 'create', project: 'mixdog', title: 'UI 테스트', worktree: { mode: 'branch' } })],
    'Session',
    '세션',
  ],
  [
    'session send, report, rename and status',
    [
      finished('session', { action: 'send', session_id: 'sess_a', prompt: 'hi' }),
      finished('session', { action: 'report', prompt: 'done' }),
      finished('session', { action: 'rename', title: 'T' }),
      finished('session', { action: 'status' }),
    ],
    'Session ×4',
    '세션 4회',
  ],
  [
    'a unit without a count phrase shows its count as ×N, in Korean N회 like the other labels',
    [
      finished('session', { action: 'create', title: 'a' }, 's1'),
      finished('session', { action: 'create', title: 'b' }, 's2'),
    ],
    'Session ×2',
    '세션 2회',
  ],
  [
    'repeated worktree operations count in 회',
    [
      finished('git', { action: 'worktree', worktree_action: 'remove', branch: 'a' }, 'w1'),
      finished('git', { action: 'worktree', worktree_action: 'remove', branch: 'b' }, 'w2'),
      finished('git', { action: 'worktree', worktree_action: 'remove', branch: 'c' }, 'w3'),
      finished('git', { action: 'worktree', worktree_action: 'remove', branch: 'd' }, 'w4'),
    ],
    'Worktree management ×4',
    '워크트리 관리 4회',
  ],
  [
    'directory listings count the same way running and finished',
    [finished('list', { path: ['apps', 'src'] })],
    'List 2 directories',
    '폴더 목록 2회 조회',
  ],
  [
    'browser and computer actions both count in 회',
    [
      finished('browser', { action: 'click' }, 'b1'),
      finished('browser', { action: 'fill' }, 'b2'),
      finished('computer', { action: 'act' }, 'c1'),
      finished('computer', { action: 'capture' }, 'c2'),
    ],
    'Browser 2 actions, Computer 2 actions',
    '브라우저 작업 2회, 컴퓨터 조작 2회',
  ],
  [
    'a failed edit, glob, git command or search keeps the line it ran under',
    [
      failed('edit', { file_path: 'a.css', old_string: 'x', new_string: 'y' }, 'e'),
      failed('glob', { pattern: ['*.ts', '*.tsx', '*.css', '*.md', '*.json', '*.rs'] }, 'g'),
      failed('git', { command: 'git push' }, 'p'),
      failed('grep', { pattern: 'x' }, 's'),
    ],
    'Edit 1 file, Find files for 6 patterns, Run Git command, Search code',
    '파일 1개 편집, 패턴 6개로 파일 찾기, Git 커맨드 1회 실행, 코드 검색 1회',
  ],
  [
    'a change keeps counting a file whose edit failed',
    [
      finished('edit', { file_path: 'a.css', old_string: 'x', new_string: 'y' }, 'e1'),
      finished('edit', { file_path: 'a.css', old_string: 'y', new_string: 'z' }, 'e2'),
      failed('edit', { file_path: 'b.css', old_string: 'x', new_string: 'y' }, 'e3'),
      finished('read', { file_path: 'a.css' }, 'r'),
    ],
    'Edit 2 files, Read file',
    '파일 2개 편집, 파일 1개 읽기',
  ],
  [
    'a stopped change keeps the line it ran under',
    [stopped('tidy', { action: 'fix', apply: true }, 't')],
    'Code Tidy',
    '코드 정리',
  ],
  [
    'glob counts its patterns, not files',
    [finished('glob', { pattern: ['*.ts', '*.tsx', '*.css', '*.md', '*.json', '*.rs', '*.mjs', '*.toml', '*.yml'] })],
    'Find files for 9 patterns',
    '패턴 9개로 파일 찾기',
  ],
  [
    'one todo call is one plan update, whatever steps it carries',
    [finished('todo', { op: 'set', items: ['a', 'b', 'c', 'd', 'e', 'f', 'g'] })],
    'Plan',
    '계획',
  ],
  [
    'goal, reaction, handoff and a terminal run are their own units',
    [
      finished('goal', { action: 'complete' }),
      finished('react', { emoji: '👍' }),
      finished('handoff_user', { handoff: { kind: 'takeover', surface: 'computer', need: 'sign_in' } }),
      finished('terminal', { action: 'run', command: 'npm run dev' }),
    ],
    'Goal, Reaction, Hand off to user, Terminal',
    '목표, 반응, 사용자에게 넘기기, 터미널',
  ],
  [
    'closing a session and listing worktrees are not a project check',
    [finished('session', { action: 'close' }), finished('session', { action: 'list-worktrees' })],
    'Session ×2',
    '세션 2회',
  ],
  [
    'a stopped edit keeps its line, even without an error flag',
    [halted('edit', { file_path: 'a.css', old_string: 'x', new_string: 'y' }, 'e')],
    'Edit 1 file',
    '파일 1개 편집',
  ],
  [
    'a cancel action that did its work is not a stop',
    [answered('task', { action: 'cancel', task_id: 'bvonu4i' }, 'Cancelled')],
    'Stop background task',
    '백그라운드 작업 중단',
  ],
  [
    'a failure and a stop of the same unit add nothing to the line',
    [
      failed('edit', { file_path: 'a.css', old_string: 'x', new_string: 'y' }, 'e1'),
      halted('edit', { file_path: 'b.css', old_string: 'x', new_string: 'y' }, 'e2'),
    ],
    'Edit 2 files',
    '파일 2개 편집',
  ],
  [
    'a failed read still counts in the line',
    [finished('read', { file_path: 'a.ts' }, 'r1'), failed('read', { file_path: 'b.ts' }, 'r2')],
    'Read 2 files',
    '파일 2개 읽기',
  ],
  [
    'an empty lookup and a stopped one keep the line they ran under',
    [answered('glob', { pattern: '*.zz' }, EMPTY_GLOB, 'g1'), halted('glob', { pattern: '*.yy' }, 'g2')],
    'Find files for 2 patterns',
    '패턴 2개로 파일 찾기',
  ],
  [
    'a stopped command still counts in the line',
    [finished('shell', { command: 'a' }, 's1'), stopped('shell', { command: 'b' }, 's2')],
    'Run 2 commands',
    '커맨드 2회 실행',
  ],
  [
    'commands that exited failing or never started still count in the line',
    [
      finished('shell', { command: 'a' }, 's1'),
      { ...finished('shell', { command: 'b' }, 's2'), result: 'boom', exitErrorCount: 1 },
      { ...failed('shell', { command: 'c' }, 's3'), callErrorCount: 1 },
    ],
    'Run 3 commands',
    '커맨드 3회 실행',
  ],
  [
    'an interrupted cancel action keeps its line',
    [answered('task', { action: 'cancel', task_id: 'bvonu4i' }, 'Interrupted by process restart')],
    'Stop background task',
    '백그라운드 작업 중단',
  ],
  [
    'a path lookup and a symbol search that matched nothing keep their lines',
    [
      answered('find', { query: 'zzz' }, '(no fuzzy match for "zzz")'),
      answered(
        'code_graph',
        { mode: 'find_symbol', symbols: 'zzz' },
        '(no symbol matches in cwd=C:/repo)\ngraph: nodes=12'
      ),
    ],
    'Find path, Code graph',
    '경로 1개 찾기, 코드 그래프',
  ],
  [
    'a patch counts each file it names, a path with spaces included',
    [
      finished('apply_patch', {
        patch:
          'diff --git a/a b/a\n--- a/a\n+++ b/a\n@@ -1 +1 @@\n-x\n+y\n' +
          'diff --git a/b b b/b b\n--- a/b b\n+++ b/b b\n@@ -1 +1 @@\n-x\n+y\n',
      }),
    ],
    'Edit 2 files',
    '파일 2개 편집',
  ],
  [
    'viewing the plan and scanning or checking code change nothing',
    [
      finished('todo', { op: 'view' }),
      finished('tidy', { action: 'scan', paths: ['.'] }),
      finished('tidy', { action: 'check' }),
    ],
    'Plan, Code Tidy ×2',
    '계획, 코드 정리 2회',
  ],
  [
    'a web search reads the same running and finished',
    [finished('web_search', { query: ['a', 'b', 'c'] })],
    'Search web 3 times',
    '웹 검색 3회',
  ],
  [
    'a session report counts apart from agent calls and responses',
    [
      finished('agent', { type: 'spawn', agent: 'worker', prompt: 'p' }, 'a1'),
      finished('session', { action: 'report', prompt: 'one' }, 'r1'),
      finished('agent', { type: 'result', agent: 'worker', status: 'completed' }, 'a2'),
      finished('session', { action: 'report', prompt: 'two' }, 'r2'),
    ],
    'Agent call, Session ×2, Agent reply',
    '에이전트 호출, 세션 2회, 에이전트 응답',
  ],
];

for (const [name, items, en, ko] of CASES) {
  test(`group label: ${name}`, async () => {
    const lines = await summaries(items);
    assert.deepEqual(lines.en, [en, en], 'English [running, finished]');
    assert.deepEqual(lines.ko, [ko, ko], 'Korean [running, finished]');
  });
}

const ONE_LINE_CALLS = [
  ['read', { file_path: 'a.ts' }],
  ['view_image', { path: 'a.png' }],
  ['grep', { pattern: 'x' }],
  ['glob', { pattern: '*.ts' }],
  ['explore', { query: 'q' }],
  ['shell', { command: 'npm test' }],
  ['git', { command: 'git status' }],
  ['agent', { type: 'spawn', agent: 'worker', prompt: 'p' }],
  ['web_fetch', { url: 'https://a.example' }],
  ['media', { action: 'generate', kind: 'image', prompt: 'p' }],
  ['tidy', { action: 'fix', apply: true }],
  ['browser', { action: 'click' }],
  ['computer', { action: 'act' }],
  ['edit', { file_path: 'a.css', old_string: 'x', new_string: 'y' }],
  ['write', { file_path: 'n.ts', content: 'x' }],
  ['apply_patch', { patch: '*** Begin Patch\n*** Add File: n.ts\n+x\n*** End Patch' }],
  ['apply_patch', { patch: '*** Begin Patch\n*** Delete File: n.ts\n*** End Patch' }],
  ['apply_patch', { patch: '*** Begin Patch\n*** Update File: n.ts\n@@\n-a\n+b\n*** End Patch', dry_run: true }],
  ['task', { action: 'cancel', task_id: 't1' }],
  ['terminal', { action: 'run', command: 'npm run dev' }],
  ['web_search', { query: 'x' }],
  ['todo', { op: 'set', items: ['a'] }],
];

test('a call keeps the line it ran under whether it finishes, fails or stops, in every language', async () => {
  try {
    for (const lng of LANGUAGES) {
      await i18n.changeLanguage(lng);
      for (const [name, args] of ONE_LINE_CALLS) {
        const line = desktopToolActivitySummary([running(name, args)]);
        const where = `${lng} ${name}`;
        for (const ended of [finished, failed, stopped]) {
          assert.equal(desktopToolActivitySummary([ended(name, args)]), line, `${where} ${ended.name}`);
        }
        const rows = [running(name, args), finished(name, args), failed(name, args), stopped(name, args)].map((item) =>
          desktopToolActivityItemPresentation(item)
        );
        assert.equal(new Set(rows.map((row) => row.title)).size, 1, `${where}: one row title`);
        assert.equal(new Set(rows.map((row) => row.verb)).size, 1, `${where}: one row verb`);
      }
    }
  } finally {
    await i18n.changeLanguage('en');
  }
});

test('a task call drawn before its command was loaded takes its name once it is', async () => {
  const dom = installDom();
  const scope = 'late-start';
  const cancel = finished('task', { action: 'cancel', task_id: 'bf8cjx5' });
  const start = answered(
    'shell',
    { command: 'npm run dev' },
    'background task\ntask_id: task-call_11\nstatus: running'
  );
  const show = (items) =>
    act(async () =>
      dom.root.render(
        items.map((item) =>
          React.createElement(ToolActivityGroup, { key: item.id, items: [item], disclosureScope: scope })
        )
      )
    );
  const groups = () => [...document.querySelectorAll('.tool-activity')];
  try {
    await show([cancel]);
    const toggle = () => groups().at(-1).querySelector('.tool-activity-header');
    await act(async () => toggle().click());
    assert.match(groups()[0].textContent, /Stop background task/);
    await show([start, cancel]);
    const shown = groups().at(-1);
    assert.equal(shown.querySelector('.tool-activity-title').title, 'Stop command');
    assert.match(shown.querySelector('.tool-activity-item').textContent, /^Stop command.*npm run dev/);
  } finally {
    await act(async () => dom.root.unmount());
    dom.close();
  }
});

test('calls of a turn share one group; narration and a new turn start another', () => {
  const git = (id) => ({ ...finished('git', { command: ['git status'] }, id) });
  const items = [
    { kind: 'user', id: 'u1', text: 'go' },
    git('g1'),
    // Control tools never show, so they never split a group.
    finished('todo', { todos: [] }, 'todo1'),
    finished('load_tool', { names: 'session' }, 'lt1'),
    git('g2'),
    { kind: 'assistant', id: 'a1', text: 'Checked both; now the tests.' },
    git('g3'),
    { kind: 'user', id: 'u2', text: 'again' },
    git('g4'),
  ];
  const turnKeys = ['t1', 't1', 't1', 't1', 't1', 't1', 't1', 't2', 't2'];
  const { rows } = projectSettledTranscriptRows({ sessionKey: 's', items, turnKeys, failedTurns: new Set() });
  assert.deepEqual(
    rows
      .filter((row) => row._tag !== 'TurnGap')
      .map((row) => `${row._tag}${row.items ? `:${row.items.map((item) => item.id).join('+')}` : ''}`),
    ['UserMessage', 'ToolActivity:g1+g2', 'AssistantPart', 'ToolActivity:g3', 'UserMessage', 'ToolActivity:g4']
  );
});

test('an agent report that lands as a turn winds down joins the calls of the wake it starts', async () => {
  const { transcriptTurnKeys } = await import('./renderer-logic.mjs');
  const card = {
    kind: 'tool',
    id: 'card1',
    name: 'agent',
    args: { type: 'result', status: 'completed', task_id: 'task_1', surface: 'agent' },
    result: '<task-notification>\n<task-id>task_1</task-id>\n<status>completed</status>\n</task-notification>',
    count: 1,
    completedCount: 1,
  };
  const visualize = (id) => finished('visualize', { action: 'open' }, id);
  const project = (items) =>
    projectSettledTranscriptRows({
      sessionKey: 's',
      items,
      turnKeys: transcriptTurnKeys(items),
      failedTurns: new Set(),
    }).rows.map((row) => `${row._tag}${row.items ? `:${row.items.map((item) => item.id).join('+')}` : ''}`);
  const before = [
    { kind: 'user', id: 'u1', text: 'go' },
    { kind: 'assistant', id: 'a1', text: 'Sent it to a worker.' },
    // The report is recorded after the turn's last reply but before its end.
    card,
    { kind: 'turndone', id: 'd1', status: 'done', attemptId: 'att1' },
  ];
  const wake = [
    visualize('v1'),
    visualize('v2'),
    { kind: 'assistant', id: 'a2', text: 'Opened the mockup.' },
    { kind: 'turndone', id: 'd2', status: 'done', attemptId: 'att2' },
  ];
  assert.deepEqual(project([...before, ...wake]), [
    'UserMessage',
    'AssistantPart',
    'TurnGap',
    'ToolActivity:card1+v1+v2',
    'AssistantPart',
  ]);
  // From the end on the report stands under the turn gap, whatever the wake does next.
  assert.deepEqual(project(before), ['UserMessage', 'AssistantPart', 'TurnGap', 'ToolActivity:card1']);
  assert.deepEqual(project([...before, ...wake.slice(2)]), [
    'UserMessage',
    'AssistantPart',
    'TurnGap',
    'ToolActivity:card1',
    'AssistantPart',
  ]);
  // A prompt after the end opens a turn of its own below the report.
  assert.deepEqual(project([...before, { kind: 'user', id: 'u2', text: 'next' }]), [
    'UserMessage',
    'AssistantPart',
    'TurnGap',
    'ToolActivity:card1',
    'TurnGap',
    'UserMessage',
  ]);
  // Reports a restore merged into one card are reports too.
  const merged = {
    kind: 'tool',
    id: 'card1',
    name: '__aggregate__',
    aggregate: true,
    args: { categoryOrder: ['Shell'] },
    count: 2,
    completedCount: 2,
    toolMembers: ['task_1', 'task_2'].map((task_id) => ({
      kind: 'tool',
      name: 'shell',
      args: { type: 'result', status: 'completed', task_id, surface: 'shell' },
      count: 1,
      completedCount: 1,
    })),
  };
  assert.deepEqual(project([...before.slice(0, 2), merged, before[3], ...wake]), [
    'UserMessage',
    'AssistantPart',
    'TurnGap',
    'ToolActivity:card1+v1+v2',
    'AssistantPart',
  ]);
  // The ended turn's own calls never join the next turn's.
  const own = [
    { kind: 'user', id: 'u1', text: 'go' },
    visualize('v0'),
    { kind: 'turndone', id: 'd1', status: 'done', attemptId: 'att1' },
  ];
  assert.deepEqual(project([...own, ...wake]), [
    'UserMessage',
    'ToolActivity:v0',
    'AssistantPart',
    'TurnGap',
    'ToolActivity:v1+v2',
    'AssistantPart',
  ]);
});

function installDom() {
  const { window, root, restore } = installTestDom(null, {
    jsdom: { url: 'http://localhost/' },
    expose: ['navigator'],
    rootId: 'root',
  });
  return { window, root, close: restore };
}

test('a provisional lookup leaves known counts in place until its own patterns arrive', async () => {
  const dom = installDom();
  const show = async (items) => {
    await act(async () => dom.root.render(React.createElement(ToolActivityGroup, { items })));
    return document.querySelector('.tool-activity-title').title;
  };
  try {
    await i18n.changeLanguage('ko');
    const preview = ['a', 'b'].map((id) => ({ ...running('glob', { path: 'src' }, id), provisional: true }));
    const full = preview.map(({ id }) => running('glob', { pattern: ['a', 'b', 'c', 'd', 'e'] }, id));
    const shell = running('shell', { command: 'pwd' });
    assert.equal(await show([...preview, shell]), '패턴 1개로 파일 찾기, 커맨드 1회 실행');
    assert.equal(await show([full[0], preview[1], shell]), '패턴 5개로 파일 찾기, 커맨드 1회 실행');
    assert.equal(await show([...full, shell]), '패턴 10개로 파일 찾기, 커맨드 1회 실행');
    const pending = { ...running('glob', {}, 'c'), provisional: true };
    assert.equal(await show([...full, shell, pending]), '패턴 10개로 파일 찾기, 커맨드 1회 실행');
    assert.equal(
      await show([...full, shell, running('glob', { pattern: 'src/**' }, 'c')]),
      '패턴 11개로 파일 찾기, 커맨드 1회 실행'
    );
  } finally {
    await i18n.changeLanguage('en');
    dom.close();
  }
});

const REPORT = '설정 페이지가 잘 뜹니다.\n\n- 주소: `http://localhost:5173/settings`\n- 콘솔 오류는 없습니다.';
const REPORT_ARGS = { action: 'report', prompt: REPORT };
const RECEIPT = '{"action":"report","reported":true,"sendIds":["send_1"]}';

test('an opened session report reads its sent text in the body of an agent response', async () => {
  const dom = installDom();
  const open = async (item) => {
    await act(async () =>
      dom.root.render(React.createElement(ToolActivityGroup, { key: item.id, disclosureScope: item.id, items: [item] }))
    );
    const label = document.querySelector('.tool-activity-title').title;
    for (const toggle of ['.tool-activity-header', '.tool-activity-item-toggle']) {
      if (!document.querySelector('.tool-activity-item-body')) {
        await act(async () => document.querySelector(toggle).click());
      }
    }
    return {
      label,
      header: document.querySelector('.tool-activity-item-title').textContent,
      body: document.querySelector('.tool-activity-item-body'),
      output: document.querySelector('.tool-activity-item-result-block')?.outerHTML,
    };
  };
  try {
    await i18n.changeLanguage('ko');
    const report = await open(answered('session', REPORT_ARGS, RECEIPT, 'report'));
    assert.equal(report.label, '세션');
    assert.equal(report.header, '세션결과 전달');
    assert.match(report.body.textContent, /콘솔 오류는 없습니다\./);
    assert.doesNotMatch(report.body.textContent, /report|sendIds|프롬프트|인수/);
    assert.equal(report.body.querySelector('dl'), null);
    const reportOutput = report.output;
    const response = await open(answered('agent', { type: 'result', agent: 'worker' }, REPORT, 'response'));
    assert.equal(response.label, '에이전트 응답');
    assert.ok(reportOutput);
    assert.equal(reportOutput, response.output);
  } finally {
    await i18n.changeLanguage('en');
    dom.close();
  }
});

test('a session report shows its text while it runs and once it is sent, and its error when it was not', () => {
  for (const item of [running('session', REPORT_ARGS), answered('session', REPORT_ARGS, RECEIPT)]) {
    const row = desktopToolActivityItemPresentation(item);
    assert.deepEqual([row.verb, row.subject, row.tone], ['Session', 'Result delivery', 'neutral']);
    assert.deepEqual([row.outputText, row.resultLabel, row.fields], [REPORT, '', []]);
  }
  const error = 'Error: this session has no send to report on';
  const unsent = desktopToolActivityItemPresentation({ ...answered('session', REPORT_ARGS, error), isError: true });
  assert.deepEqual([unsent.verb, unsent.subject, unsent.tone], ['Session', 'Result delivery', 'error']);
  assert.equal(unsent.resultLabel, 'this session has no send to report on');
  assert.match(unsent.outputText, /no send to report on/);
  assert.deepEqual(
    unsent.fields.map((field) => field.value),
    [REPORT]
  );
});

test('the other session actions keep their rows beside a report', () => {
  const row = (action, args = {}) => {
    const { verb, subject, fields, outputText } = desktopToolActivityItemPresentation(
      answered('session', { action, ...args }, '{"ok":true}')
    );
    assert.match(outputText, /"ok": true/, action);
    return [verb, subject, fields.map((field) => field.key)];
  };
  assert.deepEqual(row('send', { prompt: 'hi' }), ['Session', 'Send', ['prompt']]);
  assert.deepEqual(row('create', { title: 'UI', prompt: 'hi' }), ['Session', 'Create · UI', ['prompt']]);
  assert.deepEqual(row('status'), ['Session', 'Status', []]);
  assert.deepEqual(row('rename', { title: 'T' }), ['Session', 'Rename session: T', []]);
  assert.deepEqual(row('close'), ['Session', 'Close', []]);
  assert.deepEqual(row('fork'), ['Session', 'Fork into new session', []]);
  assert.deepEqual(row('cancel'), ['Session', 'Cancel', []]);
});

test('a running explore group copies as its one summary line', async () => {
  const dom = installDom();
  try {
    const style = document.createElement('style');
    style.textContent = readFileSync(new URL('./desktop/13-tool-cards.css', import.meta.url), 'utf8');
    document.head.append(style);
    await act(async () => {
      dom.root.render(
        React.createElement(ToolActivityGroup, {
          disclosureScope: 'explore-running',
          items: [{ kind: 'tool', id: 'x', name: 'explore', args: EXPLORE, at: Date.now() - 27_000 }],
        })
      );
    });
    const header = document.querySelector('.tool-activity-header');
    assert.equal(header.querySelector('.tool-activity-title b').textContent, 'Explore code 3 times');
    // Every other piece of the header (the screen-reader status, the elapsed
    // time) is a flex item of its own: copied, each became a line.
    const extras = [...header.querySelectorAll('.sr-only, .tool-working')];
    assert.equal(extras.length, 2, 'status and elapsed time are both present');
    const unselectable = (element) =>
      [...style.sheet.cssRules].some(
        (rule) =>
          rule.selectorText &&
          element.matches(rule.selectorText) &&
          rule.style.getPropertyValue('user-select') === 'none'
      );
    for (const element of extras) assert.equal(unselectable(element), true, element.className);
    assert.equal(unselectable(header.querySelector('.tool-activity-title b')), false);
  } finally {
    await act(async () => dom.root.unmount());
    dom.close();
  }
});

test('a group counts a stopped agent and command as the answers tell them, whatever their names are spelled like', () => {
  const told = (name, surface) => `status: completed\ntask_id: ${name}\ncancelled: ${surface}`;
  const items = [
    answered('task', { action: 'cancel', task_id: 'builder' }, told('builder', 'agent/spawn'), 't1'),
    answered('task', { action: 'cancel', task_id: 'bvonu4i' }, told('task-call_9', 'shell/shell'), 't2'),
  ];
  assert.equal(desktopToolActivitySummary(items), 'Stop agent, Stop command');
});
