import assert from 'node:assert/strict';
import { test } from 'node:test';
import type { Obj } from '../src/obj.ts';
import {
  hiddenPositionsAfter,
  hiddenPositionsBefore,
  historyPositionOf,
  mergeToolRows,
  rowOf,
  rowsOf,
} from '../src/rows.ts';
import { desktopSessionState, sessionReducer } from '../src/session-state.ts';
const project = (items: Obj[]): Obj[] => mergeToolRows(items.map(rowOf).filter((row): row is Obj => row !== null));

test('a tool call still running is its own card, never part of an aggregate; thinking with no word has no row', () => {
  const call = (id: string, status: string, output?: string): Obj => ({
    type: 'toolCall',
    id,
    name: 'read',
    input: { path: id },
    ...(output === undefined ? {} : { output }),
    meta: { status, at: 1 },
  });
  const rows = project([
    call('a', 'completed', 'one'),
    call('b', 'completed', 'two'),
    call('c', 'inProgress'),
    { type: 'reasoning', id: 'r', summary: [], content: ['  \n'], meta: {} },
  ]);
  assert.deepEqual(
    rows.map((r) => [r.id, r.name]),
    [
      ['a', '__aggregate__'],
      ['c', 'read'],
    ]
  );
  assert.equal(rows[1]?.completedCount, 0);
  assert.equal('result' in (rows[1] ?? {}), false);
});

test('every record the merge draws nothing for stands at a row: before the next row, inside a card, or after the last row', () => {
  const at = (id: string): Obj => ({ ext: { historyPosition: `h1:0:${id}` } });
  const prompt = (id: string): Obj => ({
    type: 'userMessage',
    id,
    content: [{ type: 'text', text: id }],
    meta: at(id),
  });
  const call = (id: string, name: string, input: Obj, output: string): Obj => ({
    type: 'toolCall',
    id,
    name,
    input,
    output,
    meta: { status: 'completed', at: 1, ...at(id) },
    run: { callId: id },
  });
  const load = (id: string): Obj => call(id, 'Skill', { name: 'pdf' }, 'Loaded built-in skill: pdf');
  const merged = mergeToolRows(
    [
      prompt('u1'),
      call('todo', 'todo', { op: 'set', items: [] }, 'ok'),
      call('wait', 'task', { action: 'wait', task_id: 't1' }, 'done'),
      prompt('u2'),
      call('read1', 'read', { path: 'a' }, 'one'),
      load('inside'),
      call('read2', 'read', { path: 'b' }, 'two'),
      prompt('u3'),
      load('last'),
    ].flatMap(rowsOf)
  );
  assert.deepEqual(
    merged.map((row) => historyPositionOf(row)),
    ['h1:0:u1', 'h1:0:u2', 'h1:0:read1', 'h1:0:u3'],
    'the plan update, the wait and the loads have no row; the reads are one card'
  );
  assert.equal(merged[2]?.name, '__aggregate__');
  assert.deepEqual(
    hiddenPositionsBefore(merged[1]),
    ['h1:0:todo', 'h1:0:wait'],
    'a control tool and a wait stand at the row after them'
  );
  assert.deepEqual(hiddenPositionsBefore(merged[2]), ['h1:0:inside'], 'a load between two reads stands at their card');
  assert.deepEqual(hiddenPositionsAfter(merged[3]), ['h1:0:last'], 'a load after the last row stands after it');
  assert.deepEqual(hiddenPositionsAfter(merged[2]), []);
});

test('provisional live tool calls take their rows as they start, keep them through the commit, and a withdrawn one leaves', () => {
  const liveCall = (id: string, name: string, input: Obj, provisional: boolean, status = 'inProgress'): Obj => ({
    type: 'toolCall',
    id,
    name,
    input,
    meta: { status, at: 1, ...(provisional ? { ext: { provisional: true } } : {}) },
    run: { live: true, callId: id },
  });
  const prompt: Obj = { type: 'userMessage', id: 'u1', content: [{ type: 'text', text: 'check' }], meta: { at: 1 } };
  const provRead = liveCall('c-read', 'read', { file_path: 'a.ts' }, true);
  const provEdit = liveCall('c-edit', 'edit', { file_path: 'a.ts' }, true);
  const provShell = liveCall('c-shell', 'shell', { command: 'pwd' }, true);
  const members = (rows: Obj[]) =>
    rows
      .filter((row) => row.kind === 'tool')
      .flatMap((row) => (row.toolMembers as Obj[] | undefined) ?? [row])
      .map((member) => `${member.id}${member.provisional === true ? '*' : ''}`);

  // Through the real rowsOf -> mergeToolRows path, provisional calls are the card's calls, marked as such.
  const merged = mergeToolRows([prompt, provRead, provEdit, provShell].flatMap(rowsOf));
  assert.deepEqual(members(merged), ['c-read*', 'c-edit*', 'c-shell*']);

  const streaming = {
    ...provEdit,
    meta: { ...(provEdit.meta as Obj), ext: { provisional: true, inputStreaming: true } },
  };
  const writing = (edit: Obj) =>
    mergeToolRows([prompt, provRead, edit].flatMap(rowsOf))
      .flatMap((row) => (row.toolMembers as Obj[] | undefined) ?? [row])
      .filter((row) => row.inputStreaming)
      .map((row) => row.id);
  assert.deepEqual(writing(streaming), ['c-edit']);
  assert.deepEqual(writing(provEdit), [], 'a ready call may still be provisional');

  // Through sessionReducer + desktopSessionState: started calls show, a withdrawn one leaves, the commit keeps the card.
  let fold = sessionReducer.initial({ thread: { id: 't-prov' }, state: {}, items: [prompt] });
  fold = sessionReducer.apply(fold, { method: 'item/started', params: { turnId: 't1', item: provRead } });
  fold = sessionReducer.apply(fold, { method: 'item/started', params: { turnId: 't1', item: provShell } });
  const started = desktopSessionState(fold, []).items as Obj[];
  assert.deepEqual(members(started), ['c-read*', 'c-shell*']);
  fold = sessionReducer.apply(fold, {
    method: 'item/completed',
    params: { turnId: 't1', item: { ...provShell, meta: { status: 'interrupted', at: 2, ext: { withdrawn: true } } } },
  });
  fold = sessionReducer.apply(fold, {
    method: 'item/completed',
    params: { turnId: 't1', item: liveCall('c-read', 'read', { file_path: 'a.ts' }, false) },
  });
  const committed = desktopSessionState(fold, []).items as Obj[];
  assert.deepEqual(members(committed), ['c-read'], 'the withdrawn call left; the committed one is the same call');
  assert.equal(committed.find((row) => row.kind === 'tool')?.id, started.find((row) => row.kind === 'tool')?.id);
});

test('a stored call with no result that ended with its turn is marked stopped; one with a result, or live, is not', () => {
  const call = (status: string, run: Obj, output?: string): Obj => ({
    type: 'toolCall',
    id: 'a',
    name: 'read',
    input: { path: 'x' },
    ...(output === undefined ? {} : { output }),
    run: { callId: 'c1', ...run },
    meta: { status, at: 1000 },
  });
  const unanswered = rowOf(call('interrupted', {}));
  assert.deepEqual([unanswered?.stopped, unanswered?.isError, unanswered?.completedCount], [true, false, 1]);
  assert.equal(rowOf(call('completed', { result: '' }))?.stopped, undefined);
  assert.equal(rowOf(call('interrupted', { result: 'Error: aborted' }))?.stopped, undefined);
  assert.equal(rowOf(call('interrupted', { live: true, isError: true }, 'Error: aborted'))?.stopped, undefined);
});

test("a turn end is the turndone row, with the live end's counters from ext and the typed message id on prompt, reply and end", () => {
  const rows = project([
    { type: 'userMessage', id: 'u', content: [{ type: 'text', text: 'go' }], meta: { at: 1, messageId: 'msg_u' } },
    {
      type: 'agentMessage',
      id: 'a',
      text: 'done',
      meta: { at: 2, messageId: 'msg_a', model: 'M', modelId: 'm', provider: 'p', agent: 'Default' },
    },
    {
      type: 'turnEnd',
      id: 'e',
      status: 'done',
      elapsedMs: 40,
      verb: 'Mapped',
      checkpointId: 'u',
      finalAssistantId: 'a',
      meta: {
        at: 3,
        model: 'M',
        modelId: 'm',
        provider: 'p',
        agent: 'Default',
        ext: { outputTokens: 48, thinkingElapsedMs: 0, toolCount: 1, attemptId: 't1', completionVerb: 'Mapped' },
      },
    },
  ]);
  assert.deepEqual(rows, [
    { kind: 'user', id: 'u', text: 'go', messageId: 'msg_u', at: 1 },
    {
      kind: 'assistant',
      id: 'a',
      text: 'done',
      messageId: 'msg_a',
      at: 2,
      modelId: 'm',
      model: 'M',
      provider: 'p',
      agent: 'Default',
    },
    {
      kind: 'turndone',
      id: 'e',
      checkpointId: 'u',
      elapsedMs: 40,
      status: 'done',
      finalAssistantId: 'a',
      verb: 'Mapped',
      at: 3,
      modelId: 'm',
      model: 'M',
      provider: 'p',
      agent: 'Default',
      outputTokens: 48,
      thinkingElapsedMs: 0,
      toolCount: 1,
      attemptId: 't1',
      completionVerb: 'Mapped',
    },
  ]);
});

test('a user row carries the stored attachments the core states, which its pasted-text and file chips read from the store', () => {
  const paste = {
    id: 'a'.repeat(64),
    attachmentRef: 'a'.repeat(64),
    kind: 'text',
    name: 'Pasted text #1',
    mimeType: 'text/plain',
    size: 40,
  };
  const file = {
    id: 'b'.repeat(64),
    attachmentRef: 'b'.repeat(64),
    kind: 'file',
    name: 'notes.pdf',
    mimeType: 'application/pdf',
    size: 9,
  };
  const [row] = project([
    {
      type: 'userMessage',
      id: 'u',
      content: [{ type: 'text', text: 'see [Pasted text #1 +3 lines]' }],
      details: { attachments: [paste, file] },
      meta: { at: 1 },
    },
  ]);
  assert.deepEqual(row?.attachments, [paste, file]);
});

const envelope = (id: string, status: string, summary: string, result = ''): string =>
  [
    '<task-notification>',
    `<task-id>${id}</task-id>`,
    `<status>${status}</status>`,
    `<summary>${summary}</summary>`,
    ...(result ? ['<result>', result, '</result>'] : []),
    '</task-notification>',
  ].join('\n');

// Three mixed completions; the first one's result quotes the envelopes of the others and of itself (a result is not escaped).
const quoted = envelope('t-bad', 'failed', 'Agent "fix" failed: boom');
const okEnvelope = envelope(
  't-ok',
  'completed',
  'Agent "rev" completed',
  `see 한글 😀\n${quoted}\n${envelope('t-sh', 'completed', 'Shell task completed (exit 0): npm test')}`
);
const badEnvelope = quoted;
const shellEnvelope = envelope('t-sh', 'completed', 'Shell task completed (exit 0): npm test');
const texts = [okEnvelope, badEnvelope, shellEnvelope];
const joined = texts.join('\n');
const located = (() => {
  let at = 0;
  return texts.map((t, k) => {
    const start = at;
    at += t.length + 1; // UTF-16 units, as JavaScript counts them
    return {
      executionId: ['t-ok', 't-bad', 't-sh'][k],
      surface: ['agent', 'agent', 'shell'][k],
      status: ['completed', 'failed', 'completed'][k],
      start,
      end: start + t.length,
    };
  });
})();
const batchItem = (details: Obj, text = joined): Obj => ({
  type: 'userMessage',
  id: 'u1',
  content: [{ type: 'text', text }],
  details: { source: 'task-notification', ...details },
  meta: { at: 5, ext: { execution: { id: 't-ok', surface: 'agent', status: 'completed' } } },
});
const shown = (rows: Obj[]) =>
  rows.map((r) => [
    r.id,
    r.kind,
    r.name,
    (r.args as Obj).task_id,
    (r.args as Obj).status,
    r.isError,
    r.count,
    String(r.result).length,
  ]);
const wantCards = [
  ['u1', 'tool', 'agent', 't-ok', 'completed', false, 1, okEnvelope.length],
  ['u1:1', 'tool', 'agent', 't-bad', 'failed', true, 1, badEnvelope.length],
  ['u1:2', 'tool', 'shell', 't-sh', 'completed', false, 1, shellEnvelope.length],
];

test('a batch of three completions the core wrote with its entries shows three cards, cut by the entries and not by the text', () => {
  const rows = rowsOf(batchItem({ consumedExecutionIds: ['t-ok', 't-bad', 't-sh'], completions: located }));
  assert.deepEqual(shown(rows), wantCards);
  assert.equal(
    mergeToolRows(rows).flatMap((card) => (Array.isArray(card.toolMembers) ? (card.toolMembers as Obj[]) : [card]))
      .length,
    3
  );
});

test('a batch stored before the entries existed is located by its execution ids; a result quoting other envelopes is not cut', () => {
  const other = envelope('t-other', 'completed', 'Agent "o" completed', 'quoted');
  const quoting = envelope('t-ok', 'completed', 'Agent "rev" completed', `${other}\n${other}`);
  const rows = rowsOf(
    batchItem({ consumedExecutionIds: ['t-ok', 't-bad', 't-sh'] }, [quoting, badEnvelope, shellEnvelope].join('\n'))
  );
  assert.deepEqual(shown(rows), [
    ['u1', 'tool', 'agent', 't-ok', 'completed', false, 1, quoting.length],
    ['u1:1', 'tool', 'agent', 't-bad', 'failed', true, 1, badEnvelope.length],
    ['u1:2', 'tool', 'shell', 't-sh', 'completed', false, 1, shellEnvelope.length],
  ]);
});

test('imported prose and counted tools interleave without replacing edited markers or duplicating rows on replay', () => {
  const prefix = '😀 First.\n\n';
  const marker = '[ran tools: read ×2, grep ×1]';
  const between = '\n\n[ran tools: shell ×99]\n\n';
  const lastMarker = '[ran tools: shell ×1]';
  const lastStart = prefix.length + marker.length + between.length;
  const item = {
    type: 'agentMessage',
    id: 'imported',
    text: `${prefix}${marker}${between}${lastMarker}\n\nDone.`,
    importedToolRuns: [
      {
        start: prefix.length,
        end: prefix.length + marker.length,
        tools: [
          { name: 'read', count: 2 },
          { name: 'grep', count: 1 },
        ],
      },
      { start: prefix.length + marker.length + 2, end: lastStart - 2, tools: [{ name: 'shell', count: 1 }] },
      { start: lastStart, end: lastStart + lastMarker.length, tools: [{ name: 'shell', count: 1 }] },
    ],
    meta: { at: 42, messageId: 'msg_imported', provider: 'p' },
  };
  const prose = (id: string, text: string) => ({
    kind: 'assistant',
    id,
    text,
    at: 42,
    messageId: 'msg_imported',
    provider: 'p',
  });
  const tool = (id: string, name: string, count: number) => ({
    kind: 'tool',
    id,
    name,
    count,
    completedCount: count,
    imported: true,
    expanded: false,
    at: 42,
    startedAt: 42,
    completedAt: 42,
  });
  const expected = [
    prose('imported', '😀 First.'),
    tool('imported:import:1', 'read', 2),
    tool('imported:import:2', 'grep', 1),
    prose('imported:import:3', '[ran tools: shell ×99]'),
    tool('imported:import:4', 'shell', 1),
    prose('imported:import:5', 'Done.'),
  ];
  assert.deepEqual(rowsOf(item), expected, 'history page');
  const tail = { type: 'agentMessage', id: 'imported:1', text: 'Later.' };
  const fold = sessionReducer.initial({ thread: { id: 't' }, items: [item, tail], state: {} });
  const replayed = sessionReducer.apply(fold, { method: 'item/completed', params: { item } } as never);
  assert.deepEqual(desktopSessionState(replayed, []).items, [
    ...expected,
    { kind: 'assistant', id: tail.id, text: tail.text },
  ]);
});

test('completed tools preserve only validated metadata, including ownership on each grouped preview', () => {
  const call = (id: string, toolMeta: Obj): Obj => ({
    type: 'toolCall',
    id,
    name: 'visualize',
    input: {},
    meta: { status: 'completed' },
    run: { result: 'opened', toolMeta },
  });
  const valid = call('one', {
    code: 'visualize_owner',
    missing: ['display', '', 5],
    ownerSessionId: 'room:owner-1',
    extra: 'ignored',
  });
  const invalid = call('two', { code: 'visualize_owner', ownerSessionId: '../other/session' });
  const expected = { code: 'visualize_owner', missing: ['display'], ownerSessionId: 'room:owner-1' };
  assert.deepEqual(rowOf(valid)?.toolMeta, expected);
  const [group] = project([valid, invalid]);
  assert.deepEqual(
    (group?.toolMembers as Obj[] | undefined)?.map((row) => row.toolMeta),
    [expected, { code: 'visualize_owner', missing: [] }]
  );
  assert.equal(rowOf(call('three', { ownerSessionId: 'valid-shape' }))?.toolMeta, undefined);
});

test("a runtime-written user message is marked synthetic; a person's prompt, an import and a routine fire are not", () => {
  const user = (details: Obj, ext: Obj = {}): Obj | null =>
    rowOf({
      type: 'userMessage',
      id: 'u',
      content: [{ type: 'text', text: 'Keep going.' }],
      details,
      meta: { at: 1, ext },
    });
  assert.equal(user({ source: 'goal-continuation' })?.synthetic, true);
  assert.equal(user({ source: 'max-output-recovery' })?.synthetic, true);
  assert.equal(user({}, { retryContinuation: true })?.synthetic, true);
  assert.equal(user({}, { synthetic: true })?.synthetic, true);
  assert.equal(user({})?.synthetic, undefined);
  assert.equal(user({ source: 'import' })?.synthetic, undefined);
  assert.equal(
    user({ source: 'routine-trigger', routineTrigger: { kind: 'schedule', name: 'n' } })?.synthetic,
    undefined
  );
  assert.equal(user({ source: 'goal-continuation', typed: true })?.synthetic, undefined);
  assert.equal(user({ source: 'steering' })?.synthetic, undefined);
});

test('a recovered outcome-unknown tool call is neither a row error nor counted as completed in an aggregate', () => {
  const body =
    '[status: outcome-unknown]\nNo result was saved before the restart. Changes may already have taken effect.';
  const shell = {
    type: 'toolCall',
    id: 's1',
    name: 'shell',
    input: { command: 'echo once >> a.txt' },
    output: body,
    run: { callId: 'c1', isError: true },
    meta: { status: 'failed', at: 100 },
  };
  const row = rowOf(shell);
  assert.equal(row?.isError, false);
  assert.equal(row?.errorCount, 0);
  assert.equal(row?.callErrorCount, 0);
  assert.equal(row?.exitErrorCount, 0);

  const okRead = {
    type: 'toolCall',
    id: 'r1',
    name: 'read',
    input: { path: 'a.txt' },
    output: 'line 1',
    run: { callId: 'c2' },
    meta: { status: 'completed', at: 101 },
  };
  const recoveredRead = {
    type: 'toolCall',
    id: 'r2',
    name: 'read',
    input: { path: 'b.txt' },
    output: body,
    run: { callId: 'c3', isError: true },
    meta: { status: 'failed', at: 102 },
  };
  const [group] = project([okRead, recoveredRead]);
  assert.equal(group?.name, '__aggregate__');
  assert.equal(group?.isError, false);
  assert.equal(group?.errorCount, 0);
  assert.equal(group?.unknownCount, 1);
  assert.equal(group?.result, '1 Ok · 1 Interrupted');
});
