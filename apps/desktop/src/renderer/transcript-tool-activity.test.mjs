import test from 'node:test';
import assert from 'node:assert/strict';
import React, { act } from 'react';
import { installTestDom } from './test-support/test-dom.mjs';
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
  for (const task of [report('shell', 'check-in'), report('task')])
    assert.equal(turnWorkLabel(row([task], { line: true })), '1 background task');
  assert.equal(turnWorkLabel(row([], { woke: { agent: 1, shell: 0, other: 0 }, tools: 0 })), '1 agent reply');
  assert.equal(turnWorkLabel(row([], { line: true })), 'Thought');
});

test('the shut line of a turn at work tells of its last response alone, and of all the work once open or over', () => {
  const [first, second] = ['a', 'b'].map((hex) => hex.repeat(32));
  const asked = (response, id, name, args) => call(name, args, { id, rowId: `call:${id}:${response}` });
  const work = [
    asked(first, 'c1', 'read', { file_path: 'a.ts' }),
    asked(first, 'c2', 'grep', { pattern: 'x' }),
    asked(second, 'c3', 'read', { file_path: 'b.ts' }),
    asked(second, 'c4', 'read', { file_path: 'c.ts' }),
  ];
  const thought = { kind: 'thought', id: 't1', text: 'Words.', startedAt: 1_000, at: 4_000 };
  const row = (steps, more) => {
    const items = steps.filter((step) => step !== thought);
    return { rows: [{ _tag: 'ToolActivity', items, steps }], line: true, open: false, ...more };
  };
  assert.equal(turnWorkLabel(row(work.slice(0, 1))), 'Read 1 file');
  assert.equal(turnWorkLabel(row(work.slice(0, 2))), 'Read 1 file, searched code once');
  assert.equal(turnWorkLabel(row([...work.slice(0, 2), thought])), 'Thought for 3s');
  assert.equal(turnWorkLabel(row(work)), 'Read 2 files');
  const all = 'Read 3 files, searched code once';
  assert.equal(turnWorkLabel(row(work, { open: true })), all);
  assert.equal(turnWorkLabel(row(work, { line: undefined, tools: 4 })), all);
});

test('a line says that the model thinks at once as a turn begins, else after 1 s in which nothing else goes on', () => {
  const band = () => {
    const pace = { silentSince: 0 };
    return (now, { busy = false, rests = false, only } = {}) => [
      paceThinking(pace, { busy, rests, only }, now),
      pace.thinks,
    ];
  };
  const turn = band();
  assert.deepEqual(turn(1_000), [1_000, true], 'nothing told yet');
  assert.deepEqual(turn(2_000, { busy: true }), [0, false], 'a call runs or a text is written');
  assert.deepEqual(turn(3_000), [1_000, false]);
  assert.deepEqual(turn(3_999), [1, false], 'a pause between two calls says nothing');
  assert.deepEqual(turn(4_000), [0, true]);
  assert.deepEqual(turn(5_000, { busy: true }), [0, false]);
  const woken = band();
  assert.deepEqual(woken(1_000, { rests: true }), [1_000, false], 'the line over it says what woke the turn');
  assert.deepEqual(woken(2_000, { rests: true }), [0, true]);
  const written = band();
  assert.deepEqual(written(1_000, { busy: true }), [0, false]);
  assert.deepEqual(written(1_100, { only: true })[1], true, 'the thought after a text is all its line has to tell of');
  const since = (pace, told, now) => {
    paceThinking(pace, { busy: false, rests: false, ...told }, now);
    return pace.silentSince;
  };
  const pace = { silentSince: 0 };
  assert.equal(since(pace, { last: 'c1' }, 1_000), 1_000);
  assert.equal(since(pace, { last: 'c1', thoughtSince: 3_000 }, 9_000), 1_000, 'a thought begins no time anew');
  assert.equal(since(pace, { last: 'c2' }, 12_000), 12_000, 'a call too short to be seen at work does');
  assert.equal(since({ silentSince: 0 }, { thoughtSince: 4_000 }, 9_000), 4_000, 'a line that comes during a thought');
});

test('a call that ended before the line saw it run is told of for its beat in place of the thinking', () => {
  const pace = { silentSince: 0 };
  const says = (now, last) => [paceThinking(pace, { busy: false, rests: false, last }, now), pace.thinks];
  assert.deepEqual(says(1_000, 'c1'), [1_000, true]);
  assert.deepEqual(says(3_000, 'c1'), [0, true]);
  assert.deepEqual(says(4_000, 'c2'), [1_000, false]);
  assert.deepEqual(says(4_600, 'c2'), [400, false]);
  assert.deepEqual(says(5_000, 'c2'), [0, true]);
});

test('the header of the group a turn is at says what the model thinks of, by the last heading of its thought', async (t) => {
  const { root, document } = installTestDom(t, { rootId: 'root' });
  const { ToolActivityGroup } = await import('./transcript-tool-ui.tsx');
  const says = async (items, running) => {
    const props = { items, groupKey: `g${items.length}`, disclosureScope: 's', running, key: items.length };
    await act(async () => root.render(React.createElement(ToolActivityGroup, props)));
    return document.querySelector('.tool-activity-title').textContent;
  };
  const thought = (text) => ({ kind: 'thought', id: 'h', text, startedAt: 1_000, at: 4_000 });
  const titled = thought('**Reading the code**\n\nFirst.\n\n**Weighing two ways**\n\nThen.');
  assert.equal(await says([thought('No heading.')], true), 'Thinking');
  assert.equal(await says([thought('No heading.')], false), 'Thought for 3s');
  assert.equal(await says([titled], true), 'Weighing two ways');
  assert.equal(await says([titled], false), 'Thought for 3s');
  const read = call('read', { file_path: 'a.ts' });
  assert.equal(await says([read, titled], true), 'Weighing two ways', 'in place of what was done');
  assert.equal(await says([read, thought('No heading.')], true), 'Read 1 file', 'the working line says that it thinks');
  assert.equal(await says([read, titled], false), 'Read 1 file');
});

test('a thought left open shows all its words once the turn goes on, and the find opens one shut under an earlier search', async (t) => {
  const { root, document } = installTestDom(t, { rootId: 'root' });
  const { ToolActivityGroup } = await import('./transcript-tool-ui.tsx');
  const { ConversationFindQueryContext } = await import('./conversation-find-hint.tsx');
  const { toggleToolActivityExpandAll } = await import('./tool-activity-expansion.ts');
  const thought = { kind: 'thought', id: 'h1', text: 'Here stands a zebra.', startedAt: 1_000, at: 4_000 };
  const draw = (props, query = '') =>
    act(async () =>
      root.render(
        React.createElement(
          ConversationFindQueryContext.Provider,
          { value: query },
          React.createElement(ToolActivityGroup, { key: props.groupKey, disclosureScope: 's', ...props })
        )
      )
    );
  const words = () => document.querySelector('.thought-words');
  const short = () => words().closest('.thought-live') !== null;
  toggleToolActivityExpandAll();
  for (const items of [[thought], [call('grep', { pattern: 'x' }), thought]]) {
    const group = { items, groupKey: `all-${items.length}` };
    await draw({ ...group, running: true });
    assert.ok(short(), 'the turn is at it');
    // jsdom counts no selection that ends inside the node asked about.
    document.getSelection().selectAllChildren(document.body);
    await draw(group);
    assert.ok(short(), 'the reader has text selected in it');
    await act(async () => {
      document.getSelection().removeAllRanges();
      document.dispatchEvent(new window.Event('selectionchange'));
    });
    assert.ok(!short(), 'whole');
  }
  await act(async () => toggleToolActivityExpandAll());
  const group = { items: [thought], groupKey: 'found', bare: true };
  await draw(group, 'zebra');
  const toggle = document.querySelector('.tool-activity-item-toggle');
  const open = () => toggle.getAttribute('aria-expanded');
  assert.equal(open(), 'true');
  await act(async () => toggle.click());
  assert.equal(open(), 'false', 'the reader shuts it');
  await draw(group);
  await draw(group, 'zebra');
  assert.equal(open(), 'true');
});

test('a group opened while the turn is at work in it stays as the reader has it, and opens none of those after it', async (t) => {
  const { root, document } = installTestDom(t, { rootId: 'root' });
  const { ToolActivityGroup } = await import('./transcript-tool-ui.tsx');
  const draw = (...groups) =>
    act(async () =>
      root.render(
        groups.map((props) =>
          React.createElement(ToolActivityGroup, { key: props.groupKey, disclosureScope: 's', ...props })
        )
      )
    );
  const headers = () => [...document.querySelectorAll('button.tool-activity-header')];
  const open = () => headers().map((header) => header.getAttribute('aria-expanded'));
  const first = { items: [call('read', { file_path: 'a.ts' })], groupKey: 'one' };
  const second = { items: [call('grep', { pattern: 'x' })], groupKey: 'two' };
  await draw({ ...first, running: true });
  assert.deepEqual(open(), ['false']);
  await act(async () => headers()[0].click());
  assert.deepEqual(open(), ['true']);
  await draw(first, { ...second, running: true });
  assert.deepEqual(open(), ['true', 'false']);
  await act(async () => headers()[0].click());
  assert.deepEqual(open(), ['false', 'false']);

  const { setToolActivityExpansion } = await import('./tool-activity-expansion.ts');
  await act(async () => setToolActivityExpansion('commands'));
  const third = { ...first, groupKey: 'three' };
  await draw({ ...third, running: true });
  await act(async () => headers()[0].click());
  await draw();
  await draw({ ...third, items: [...first.items, call('shell', { command: 'npm test' })], running: true });
  assert.deepEqual(open(), ['true'], 'a call the setting opens joins it as it is drawn again');
  assert.equal(document.querySelectorAll('.tool-activity-reveal').length, 1);
  await act(async () => headers()[0].click());
  assert.deepEqual(open(), ['false'], 'one press shuts it');
  await act(async () => setToolActivityExpansion('collapsed'));
});

test('the setting opens a group as a press on its line does, each call shut', async (t) => {
  const { root, document } = installTestDom(t, { rootId: 'root' });
  const { ToolActivityGroup } = await import('./transcript-tool-ui.tsx');
  const { setToolActivityExpansion } = await import('./tool-activity-expansion.ts');
  const command = call('shell', { command: 'npm test' }, { result: 'ok' });
  const groups = [[call('read', { file_path: 'a.ts' })], [call('grep', { pattern: 'x' }), command]];
  const elements = groups.map((items, index) =>
    React.createElement(ToolActivityGroup, { key: index, disclosureScope: 's', items, groupKey: `set-${index}` })
  );
  await act(async () => root.render(elements));
  const states = (selector) =>
    [...document.querySelectorAll(selector)].map((button) => button.getAttribute('aria-expanded'));
  for (const [setting, open] of [
    ['commands', ['false', 'true']],
    ['all', ['true', 'true']],
    ['collapsed', ['false', 'false']],
  ]) {
    await act(async () => setToolActivityExpansion(setting));
    assert.deepEqual(states('button.tool-activity-header'), open, setting);
    assert.ok(!states('.tool-activity-item-toggle').includes('true'), 'each call shut');
  }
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
