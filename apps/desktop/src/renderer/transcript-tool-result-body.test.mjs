import test from 'node:test';
import assert from 'node:assert/strict';

import { desktopToolActivityItemPresentation } from './TranscriptView.tsx';

test('desktop activity tags structured bodies with a highlighting language', () => {
  const replacement = desktopToolActivityItemPresentation({
    kind: 'tool',
    id: 'edit',
    name: 'edit',
    args: { file_path: 'src/theme.css', old_string: 'a', new_string: 'b' },
    result: 'updated',
    completedAt: 1,
  });
  assert.equal(replacement.replacementLanguage, 'css');

  const payload = desktopToolActivityItemPresentation({
    kind: 'tool',
    id: 'payload',
    name: 'unknown_tool',
    args: { q: 'x' },
    result: '{"a":1}',
    rawResult: '{"a":1}',
    completedAt: 1,
  });
  assert.equal(payload.outputLanguage, 'json');
  assert.equal(payload.outputText, '{\n  "a": 1\n}');

  const readRows = desktopToolActivityItemPresentation({
    kind: 'tool',
    id: 'read-rows',
    name: 'read',
    args: { file_path: 'src/a.js' },
    result: '[lines 1-2]\nconst a = 1;\n  b();\n[lines 1-2 of 2]',
    completedAt: 1,
  });
  assert.equal(readRows.outputText, '1→const a = 1;\n2→  b();\n[lines 1-2 of 2]');

  const log = desktopToolActivityItemPresentation({
    kind: 'tool',
    id: 'log',
    name: 'unknown_tool',
    args: { q: 'x' },
    result: 'plain log line',
    rawResult: 'plain log line',
    completedAt: 1,
  });
  assert.equal(log.outputLanguage, '');
});

test('desktop activity cuts a read result into a numbered section', () => {
  const read = desktopToolActivityItemPresentation({
    kind: 'tool',
    id: 'read-gutter',
    name: 'read',
    args: { file_path: 'src/app/a.ts', offset: 7, limit: 2 },
    result: '[lines 7-8]\nconst a = 1;\n\n[lines 7-8 of 20]',
    completedAt: 1,
  });
  assert.equal(read.subject, 'src/app/a.ts:7-8');
  assert.equal(read.headerSubject, 'a.ts:7-8');
  assert.equal(read.subjectKind, 'target');
  assert.deepEqual(read.sections, [
    {
      title: '',
      path: 'src/app/a.ts',
      line: 7,
      meta: '7–8',
      language: 'ts',
      rows: [
        { line: 7, text: 'const a = 1;' },
        { line: 8, text: '' },
      ],
    },
  ]);
  assert.equal(read.sectionCopyText, 'const a = 1;\n');

  const tabbed = desktopToolActivityItemPresentation({
    kind: 'tool',
    id: 'read-gutter-tab',
    name: 'read',
    args: { file_path: 'src/app/a.ts', offset: 7, limit: 2 },
    result: '7\tconst a = 1;\n8\t\n[lines 7-8 of 20]',
    completedAt: 1,
  });
  assert.equal(tabbed.subject, read.subject);
  assert.equal(tabbed.outputText, read.outputText);
  assert.deepEqual(tabbed.sections, read.sections);
});

test('desktop activity cuts a batch read result into one section per file', () => {
  const batch = desktopToolActivityItemPresentation({
    kind: 'tool',
    id: 'read-batch-sections',
    name: 'read',
    args: { file_path: ['a.ts', 'b.css'] },
    result: 'read 2\na.ts [ok]\n[lines 1-1]\nconst a = 1;\n\nb.css [ok]\n[lines 4-5]\n.a {\n}',
    completedAt: 1,
  });
  assert.deepEqual(
    batch.sections.map(({ path, meta, language, rows }) => ({ path, meta, language, rows: rows.length })),
    [
      { path: 'a.ts', meta: '1', language: 'ts', rows: 1 },
      { path: 'b.css', meta: '4–5', language: 'css', rows: 2 },
    ]
  );
});

test('desktop activity cuts a grep result into per-file sections', () => {
  const grep = desktopToolActivityItemPresentation({
    kind: 'tool',
    id: 'grep-sections',
    name: 'grep',
    args: { pattern: 'x', path: 'src' },
    result: '# grep src/a.ts\n74:  x: true,\n\nsrc/b.ts (2 hits)\n  3: x()\n  9: x()\n\n(no matches) paths=["c.ts"]',
    completedAt: 1,
  });
  assert.equal(grep.subjectKind, 'code');
  assert.deepEqual(
    grep.sections.map(({ path, meta, rows }) => ({ path, meta, rows: rows.map((row) => row.line) })),
    [
      { path: 'src/a.ts', meta: '1 match', rows: [74] },
      { path: 'src/b.ts', meta: '2 matches', rows: [3, 9, null, null] },
    ]
  );

  const tabbed = desktopToolActivityItemPresentation({
    kind: 'tool',
    id: 'grep-sections-tab',
    name: 'grep',
    args: { pattern: 'x', path: 'src' },
    result: '# grep src/a.ts\n74\t  x: true,\n\nsrc/b.ts (2 hits)\n3\tx()\n9\tx()\n\n(no matches) paths=["c.ts"]',
    completedAt: 1,
  });
  assert.deepEqual(
    tabbed.sections.map(({ path, meta, rows }) => ({ path, meta, rows })),
    [
      { path: 'src/a.ts', meta: '1 match', rows: [{ line: 74, text: '  x: true,' }] },
      {
        path: 'src/b.ts',
        meta: '2 matches',
        rows: [
          { line: 3, text: 'x()' },
          { line: 9, text: 'x()' },
          { line: null, text: '' },
          { line: null, text: '(no matches) paths=["c.ts"]' },
        ],
      },
    ]
  );
});

test('desktop activity keeps a final empty tab row of a grep result as a numbered row', () => {
  const grep = desktopToolActivityItemPresentation({
    kind: 'tool',
    id: 'grep-empty-last-row',
    name: 'grep',
    args: { pattern: 'x', path: 'src' },
    result: '# grep src/a.ts\n8\tx\n9\t\n',
    completedAt: 1,
  });
  assert.deepEqual(
    grep.sections.map(({ rows }) => rows),
    [
      [
        { line: 8, text: 'x' },
        { line: 9, text: '' },
      ],
    ]
  );
});

test('desktop activity numbers code_graph body rows in the tab and colon forms alike', () => {
  const graph = (result) =>
    desktopToolActivityItemPresentation({
      kind: 'tool',
      id: 'graph-body',
      name: 'code_graph',
      args: { mode: 'find_symbol', symbols: 'f' },
      result,
      completedAt: 1,
    }).sections.map(({ path, rows }) => ({ path, rows }));
  const expected = [
    {
      path: 'src/a.js',
      rows: [
        { line: 8, text: 'function f() {' },
        { line: 9, text: '  return 1;' },
      ],
    },
  ];
  assert.deepEqual(graph('src/a.js:8-9:1 (javascript)\n8: function f() {\n9:   return 1;'), expected);
  assert.deepEqual(graph('src/a.js:8-9:1 (javascript)\n8\tfunction f() {\n9\t  return 1;'), expected);
});

test('desktop activity does not section a result with no numbered rows', () => {
  const failed = desktopToolActivityItemPresentation({
    kind: 'tool',
    id: 'read-missing',
    name: 'read',
    args: { file_path: 'src/missing.ts' },
    result: 'Error: file not found',
    isError: true,
    completedAt: 1,
  });
  assert.deepEqual(failed.sections, []);
});

test('desktop activity lists found files as rows and renders git diff as a patch', () => {
  const list = desktopToolActivityItemPresentation({
    kind: 'tool',
    id: 'list',
    name: 'list',
    args: { path: 'data', limit: 80 },
    result: 'agents\tdir\ncache.json\tfile',
    completedAt: 1,
  });
  assert.equal(list.subject, 'data');
  assert.deepEqual(list.entries, [
    { path: 'data/agents', name: 'agents', dir: '', kind: 'dir' },
    { path: 'data/cache.json', name: 'cache.json', dir: '', kind: 'file' },
  ]);
  assert.equal(list.fieldsInline, true);

  const find = desktopToolActivityItemPresentation({
    kind: 'tool',
    id: 'find',
    name: 'find',
    args: { query: 'a' },
    result: 'src/app/a.ts\nsrc/a.css',
    completedAt: 1,
  });
  assert.deepEqual(
    find.entries.map(({ name, dir }) => `${dir}|${name}`),
    ['src/app|a.ts', 'src|a.css']
  );

  const git = desktopToolActivityItemPresentation({
    kind: 'tool',
    id: 'git-diff',
    name: 'git',
    args: { command: 'git diff' },
    result: 'diff --git a/a.ts b/a.ts\n@@ -1 +1 @@\n-old\n+new',
    completedAt: 1,
  });
  assert.equal(git.diffPatch.startsWith('diff --git'), true);
  assert.equal(git.outputText, '');
});

test('desktop activity renders a shell git run that printed a whole patch as the git row did', () => {
  const patch = 'diff --git a/a.ts b/a.ts\n--- a/a.ts\n+++ b/a.ts\n@@ -1,2 +1,2 @@\n-old\n+new\n keep';
  const shell = (id, command, result) =>
    desktopToolActivityItemPresentation({ kind: 'tool', id, name: 'shell', args: { command }, result, completedAt: 1 });

  const diff = shell('sh-diff', 'git diff -- a.ts', `[exit code: 0]\n\n${patch}\n`);
  assert.equal(diff.diffPatch, patch);
  assert.equal(diff.outputText, '');
  assert.deepEqual(diff.diffCounts, { additions: 1, deletions: 1 });
  assert.equal(diff.command, 'git diff -- a.ts', 'the heading keeps the command');
  assert.equal(diff.resultLabel, '');

  const cut = shell(
    'sh-cut',
    'git show HEAD',
    `[exit code: 0]\n\n${patch}\n[… 40 lines, 2.0 KB omitted — read with offset/limit or grep, full log: /l]\n${patch}`
  );
  assert.equal(cut.diffPatch, '', 'output cut at the limit stays terminal text');
  assert.equal(cut.diffCounts, null);
  const wide = patch.replace('+new', '+new … [500 chars cut] … end');
  assert.equal(shell('sh-wide', 'git diff', `[exit code: 0]\n\n${wide}`).diffPatch, '', 'a line cut at its width');
  assert.equal(shell('sh-stat', 'git diff --stat', '[exit code: 0]\n\n a.ts | 2 +-\n').diffPatch, '');
  assert.equal(shell('sh-cat', 'cat a.patch', `[exit code: 0]\n\n${patch}`).diffPatch, '', 'only a git run');

  // A rename-only head, the shell's omission marker, then a whole tail section.
  const marker = '[… 900 lines, 80.0 KB omitted — read with offset/limit or grep, full log: /l]';
  const renamed = 'diff --git a/old.ts b/new.ts\nsimilarity index 100%\nrename from old.ts\nrename to new.ts';
  const truncated = shell('sh-trunc', 'git diff -M', `[exit code: 0]\n\n${renamed}\n${marker}\n${patch}`);
  assert.equal(truncated.diffPatch, '', 'an omission marker before the first hunk is still a cut');
  assert.equal(truncated.diffCounts, null);
  const gitTool = desktopToolActivityItemPresentation({
    kind: 'tool',
    id: 'git-trunc',
    name: 'git',
    args: { command: 'git diff -M' },
    result: `${renamed}\n${marker}\n${patch}`,
    completedAt: 1,
  });
  assert.equal(gitTool.diffPatch, '');

  // A binary file's section is part of a patch, before or after the text hunks.
  const binary =
    'diff --git a/logo.png b/logo.png\nindex 1111111..2222222 100644\nBinary files a/logo.png and b/logo.png differ';
  for (const [id, whole] of [
    ['binary-first', `${binary}\n${patch}`],
    ['binary-last', `${patch}\n${binary}`],
  ]) {
    const oldRow = desktopToolActivityItemPresentation({
      kind: 'tool',
      id: `git-${id}`,
      name: 'git',
      args: { command: 'git diff' },
      result: whole,
      completedAt: 1,
    });
    assert.equal(oldRow.diffPatch, whole, `old git row: ${id}`);
    const shellRow = shell(`sh-${id}`, 'git diff', `[exit code: 0]\n\n${whole}`);
    assert.equal(shellRow.diffPatch, whole, `shell row: ${id}`);
    assert.deepEqual(shellRow.diffCounts, { additions: 1, deletions: 1 });
  }
  assert.equal(
    shell('sh-binary-cut', 'git diff', `[exit code: 0]\n\n${binary}\n${marker}\n${patch}`).diffPatch,
    '',
    'a marker beside a binary section is still a cut'
  );
});

test('desktop activity finds the git run of a cd chain and the patch after git show / log -p headers', () => {
  const patch = (name) => `diff --git a/${name} b/${name}\n--- a/${name}\n+++ b/${name}\n@@ -1 +1 @@\n-old\n+new`;
  const commit = (sha, subject) =>
    `commit ${sha} (HEAD -> main)\nAuthor: A <a@example.com>\nDate:   Mon Jan 1 00:00:00 2024 +0000\n\n    ${subject}\n\n    body line\n`;
  const shell = (id, command, output) =>
    desktopToolActivityItemPresentation({
      kind: 'tool',
      id,
      name: 'shell',
      args: { command },
      result: `[exit code: 0]\n\n${output}`,
      completedAt: 1,
    });

  for (const command of [
    'cd C:\\repo && git diff',
    'cd "C:\\My Repo"; git diff',
    'Set-Location repo\ngit --no-pager diff 2>&1',
    'git -C sub diff',
  ]) {
    assert.equal(shell(`chain-${command}`, command, patch('a.ts')).diffPatch, patch('a.ts'), command);
  }
  for (const command of [
    'echo hi && git diff',
    'git diff && echo done',
    'git diff | head -40',
    'git diff > out.patch',
  ]) {
    assert.equal(shell(`mixed-${command}`, command, patch('a.ts')).diffPatch, '', command);
  }

  const show = shell('show', 'cd repo && git show HEAD', `${commit('abc1234def', 'Fix login')}\n${patch('a.ts')}`);
  assert.equal(show.diffPatch, patch('a.ts'));
  assert.equal(show.outputText.startsWith('commit abc1234def'), true, 'the commit header stays as text');
  assert.equal(show.outputText.includes('    Fix login'), true);
  assert.deepEqual(show.diffCounts, { additions: 1, deletions: 1 });

  const log = shell(
    'log',
    'git log -p -2',
    `${commit('abc1234def', 'Second')}\n${patch('a.ts')}\n\n${commit('0123456789', 'First')}\n${patch('b.ts')}`
  );
  assert.deepEqual(log.diffCounts, { additions: 2, deletions: 2 });
  assert.equal(log.diffPatch.includes('b/b.ts'), true);

  const stat = shell('stat', 'git show --stat HEAD', `${commit('abc1234def', 'x')}\n a.ts | 2 +-\n\n${patch('a.ts')}`);
  assert.equal(stat.diffPatch, '', 'a stat block is neither header nor patch');
  const cutLog = shell(
    'cut-log',
    'git log -p',
    `${commit('abc1234def', 'x')}\n${patch('a.ts').replace(/\n\+new$/, '')}`
  );
  assert.equal(cutLog.diffPatch, '');
  assert.equal(
    shell('diff-meta', 'git diff', `${commit('abc1234def', 'x')}\n${patch('a.ts')}`).diffPatch,
    '',
    'only show and log print headers'
  );

  for (const command of [
    'git -C "C:\\My Repo" show HEAD',
    "git -C 'C:\\My Repo' log -p -1",
    'git -c "core.pager=less -R" show',
    'git -C "C:\\My `"Repo`"" show',
  ]) {
    const quoted = shell(`quoted-${command}`, command, `${commit('abc1234def', 'Fix login')}\n${patch('a.ts')}`);
    assert.equal(quoted.diffPatch, patch('a.ts'), command);
  }
});

test('desktop activity draws a lone git diff --no-index patch under the shell differs status line, with no exit note', () => {
  const patch =
    'diff --git a/x.txt b/y.txt\nindex 1111111..2222222 100644\n--- a/x.txt\n+++ b/y.txt\n@@ -1 +1 @@\n-x\n+y';
  const row = (id, result) =>
    desktopToolActivityItemPresentation({
      kind: 'tool',
      id,
      name: 'shell',
      args: { command: 'git diff --no-index x.txt y.txt' },
      result,
      completedAt: 1,
    });
  const differs = row('no-index', `[exit code: 1]\n[outcome: differs]\n\n${patch}\n`);
  assert.equal(differs.diffPatch, patch);
  assert.equal(differs.outputText, '');
  assert.equal(differs.outputNote, '');
  assert.deepEqual(differs.diffCounts, { additions: 1, deletions: 1 });
  const marker = '[… 9 lines, 1.0 KB omitted — read with offset/limit or grep, full log: /l]';
  const cut = row('no-index-cut', `[exit code: 1]\n[outcome: differs]\n\n${patch}\n${marker}\n`);
  assert.equal(cut.diffPatch, '', 'the truncation rule stays');
  const printed = row('no-index-printed', `[exit code: 1]\n\n[outcome: differs]\n\n${patch}\n`);
  assert.equal(printed.diffPatch, '', 'a line a program printed is no status line');
  assert.equal(printed.outputNote, 'Exit code 1');
});

test('desktop activity keeps a hunk that ends in a blank context line whole, for old git rows and shell rows', () => {
  const patch = 'diff --git a/a.ts b/a.ts\n--- a/a.ts\n+++ b/a.ts\n@@ -1,3 +1,3 @@\n-old\n+new\n context\n ';
  const row = (id, name, command, result) =>
    desktopToolActivityItemPresentation({ kind: 'tool', id, name, args: { command }, result, completedAt: 1 });
  const oldRow = row('git-blank', 'git', 'git diff', `${patch}\n`);
  assert.equal(oldRow.diffPatch, patch);
  const shellRow = row('sh-blank', 'shell', 'git diff', `[exit code: 0]\n\n${patch}\n`);
  assert.equal(shellRow.diffPatch, patch);
  assert.deepEqual(shellRow.diffCounts, { additions: 1, deletions: 1 });
  const short = patch.replace(/\n $/, '\n');
  assert.equal(
    row('sh-short', 'shell', 'git diff', `[exit code: 0]\n\n${short}`).diffPatch,
    '',
    'a missing context line is a cut'
  );
  assert.equal(
    row(
      'sh-blank-marked',
      'shell',
      'git diff',
      `[exit code: 0]\n\n${patch}\n[… 9 lines, 1.0 KB omitted — read with offset/limit or grep, full log: /l]\n`
    ).diffPatch,
    '',
    'nor does the blank line let an omission marker through'
  );
});

test('desktop activity gives a worktree tool row the old git worktree identity', () => {
  const row = (name, args) =>
    desktopToolActivityItemPresentation({
      kind: 'tool',
      id: `${name}-row`,
      name,
      args,
      result: '{"ok":true}',
      completedAt: 1,
    });
  const snapshot = row('worktree', { action: 'snapshot' });
  const old = row('git', { action: 'worktree', worktree_action: 'enter' });
  assert.equal(snapshot.category, 'Git');
  assert.equal(snapshot.category, old.category);
  assert.equal(snapshot.verb, old.verb);
  assert.equal(snapshot.subject, 'Create read-only snapshot');
  assert.equal(old.subject, 'Enter worktree');
  const failed = row('worktree', { action: 'enter', name: 'x' });
  assert.equal(
    failed.fields.some((field) => field.key === 'action'),
    false,
    'the operation is the subject'
  );
  assert.equal(
    failed.fields.some((field) => field.key === 'name'),
    true
  );

  const answered = (id, result) =>
    desktopToolActivityItemPresentation({
      kind: 'tool',
      id,
      name: 'worktree',
      args: { action: 'remove' },
      result,
      completedAt: 1,
    });
  const refused = answered(
    'wt-refused',
    '{"ok":false,"code":"WORKTREE_UNMERGED","error":"The worktree branch has commits that are not merged."}'
  );
  assert.equal(refused.tone, 'error');
  assert.match(refused.resultLabel, /not merged/);
  const asked = answered(
    'wt-asked',
    '{"ok":false,"code":"WORKTREE_LARGE_REPO_CONFIRM","error":"The repository is large; confirm before creating a worktree."}'
  );
  assert.equal(asked.tone, 'neutral', 'a question for the user is no failure');
  assert.equal(asked.resultLabel, 'The repository is large; confirm before creating a worktree.');
});

test('desktop activity treats only parseable output as JSON', () => {
  const log = desktopToolActivityItemPresentation({
    kind: 'tool',
    id: 'bracket-log',
    name: 'unknown_tool',
    args: { q: 'x' },
    result: '[warn] retrying\n[info] done',
    completedAt: 1,
  });
  assert.equal(log.outputLanguage, '');
});

test('desktop activity surfaces the agent prompt', () => {
  const spawn = desktopToolActivityItemPresentation({
    kind: 'tool',
    id: 'agent-prompt',
    name: 'agent',
    args: { type: 'spawn', agent: 'worker', prompt: 'Review the diff.' },
    completedAt: 1,
  });
  assert.equal(spawn.promptText, 'Review the diff.');
  assert.equal(spawn.hasDetails, true);
});

test('desktop activity shows a write that already carries a diff as the diff alone', () => {
  const write = desktopToolActivityItemPresentation({
    kind: 'tool',
    id: 'write-diff',
    name: 'write',
    args: { file_path: 'src/a.ts', content: 'export const a = 1;\n' },
    uiDiff: 'diff --git a/src/a.ts b/src/a.ts\n@@\n+export const a = 1;',
    result: 'written',
    completedAt: 1,
  });
  assert.deepEqual(write.sections, []);
  assert.equal(write.diffPatch.includes('src/a.ts'), true);
});

test('desktop activity shows an edit in a batch its own file patch and counts', () => {
  // An edit landing in a batch can carry the whole batch's patch: its body
  // shows its own file, matched by relative or absolute path.
  const batchPatch = [
    'diff --git a/C:/tmp/out/outside-note.txt b/C:/tmp/out/outside-note.txt',
    'new file mode 100644',
    '--- /dev/null',
    '+++ b/C:/tmp/out/outside-note.txt',
    '@@ -0,0 +1,1 @@',
    '+Single line of text',
    'diff --git a/note.txt b/note.txt',
    'new file mode 100644',
    '--- /dev/null',
    '+++ b/note.txt',
    '@@ -0,0 +1,1 @@',
    '+First line',
  ].join('\n');
  const edit = (filePath) =>
    desktopToolActivityItemPresentation({
      kind: 'tool',
      id: `edit-${filePath}`,
      name: 'edit',
      args: { file_path: filePath, old_string: '', new_string: 'x' },
      uiDiff: batchPatch,
      result: 'Created',
      completedAt: 1,
    });
  const outside = edit('C:\\tmp\\out\\outside-note.txt').diffPatch;
  assert.equal(outside.includes('outside-note.txt'), true);
  assert.equal(outside.includes('b/note.txt'), false);
  const note = edit('note.txt').diffPatch;
  assert.equal(note.startsWith('diff --git a/note.txt b/note.txt'), true);
  assert.equal(note.includes('outside-note.txt'), false);
  // No section for the target: the patch stays whole.
  assert.equal(edit('other.txt').diffPatch, batchPatch);
  // A change counts the lines its own diff adds and removes.
  assert.deepEqual(edit('note.txt').diffCounts, { additions: 1, deletions: 0 });
});

test('desktop activity picks a patch by exact path identity', () => {
  // Exact path identity: `x.ts` never keeps `nested/x.ts`, in either direction.
  const nested = ['x.ts', 'nested/x.ts']
    .map((name) => `diff --git a/${name} b/${name}\n--- a/${name}\n+++ b/${name}\n@@ -1 +1 @@\n-1\n+2`)
    .join('\n');
  const pick = (filePath, extra = {}) =>
    desktopToolActivityItemPresentation({
      kind: 'tool',
      id: `twin-${filePath}`,
      name: 'edit',
      args: { file_path: filePath, old_string: '1', new_string: '2', ...extra },
      uiDiff: nested,
      result: 'ok',
      completedAt: 1,
    }).diffPatch;
  assert.equal(pick('x.ts').includes('nested/x.ts'), false);
  assert.equal(pick('x.ts').includes('a/x.ts'), true);
  assert.equal(pick('./nested\\x.ts').includes('a/x.ts'), false);
  assert.equal(pick('nested/x.ts').includes('nested/x.ts'), true);
  assert.equal(pick('C:\\repo\\x.ts', { cwd: 'C:\\repo' }).includes('nested/x.ts'), false);
  assert.equal(pick('C:/repo/nested/x.ts', { cwd: 'C:/repo' }).includes('a/x.ts'), false);
  // Relative `..`/`.` segments resolve without a root.
  assert.equal(pick('a/../x.ts').includes('nested/x.ts'), false);
  assert.equal(pick('a/../x.ts').includes('a/x.ts'), true);
  assert.equal(pick('nested/./sub/../x.ts').includes('a/x.ts'), false);
});

test('desktop activity matches Windows-style patch paths ignoring case and POSIX paths exactly', () => {
  const win = (name, filePath, cwd) =>
    desktopToolActivityItemPresentation({
      kind: 'tool',
      id: `win-${filePath}`,
      name: 'edit',
      args: { file_path: filePath, old_string: '1', new_string: '2', cwd },
      uiDiff: [name, 'other.ts']
        .map((n) => `diff --git a/${n} b/${n}\n--- a/${n}\n+++ b/${n}\n@@ -1 +1 @@\n-1\n+2`)
        .join('\n'),
      result: 'ok',
      completedAt: 1,
    }).diffPatch;
  assert.equal(win('C:/Repo/X.ts', 'c:\\repo\\x.ts').includes('other.ts'), false);
  assert.equal(win('src/X.ts', 'SRC\\x.ts').includes('other.ts'), false);
  assert.equal(win('src/X.ts', 'SRC/x.ts', 'C:\\Repo').includes('other.ts'), false);
  // POSIX paths compare exactly, so differing case never merges.
  const posix = (filePath) => win('/Repo/x.ts', filePath);
  assert.equal(posix('/Repo/x.ts').includes('other.ts'), false);
  assert.equal(posix('/repo/x.ts').includes('other.ts'), true);
});

test('a clean empty command run shows its command alone; a failed one keeps what it printed', () => {
  const run = (rawResult, extra = {}) =>
    desktopToolActivityItemPresentation({
      kind: 'tool',
      id: `shell-${rawResult}`,
      name: 'shell',
      args: { command: 'python make.py' },
      result: rawResult,
      rawResult,
      completedAt: 1,
      ...extra,
    });
  const clean = run('(no output)');
  assert.equal(clean.outputText, '');
  assert.equal(clean.command, 'python make.py');
  assert.equal(clean.hasDetails, true);
  const failed = run('[exit code: 2]\n(no output)', { isError: true });
  assert.equal(failed.tone, 'error');
  assert.notEqual(failed.outputNote, '');
});
