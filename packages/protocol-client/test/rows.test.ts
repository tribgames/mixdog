import assert from 'node:assert/strict';
import { test } from 'node:test';
import type { Obj } from '../src/obj.ts';
import {
  batchEntries,
  countMergedRows,
  hiddenPositionsAfter,
  hiddenPositionsBefore,
  historyPositionOf,
  itemRows,
  mergeToolRows,
  mergeToolRowsFrom,
  rowOf,
  rowsOf,
} from '../src/rows.ts';
import { toolCallDisplayIdentity } from '../src/rows/index.mjs';
// @ts-expect-error Plain ESM without a declaration file.
import { deriveToolCardModel } from '../src/rows/tool-card-model.mjs';
import { desktopSessionState, sessionReducer } from '../src/session-state.ts';
import { windowDrawsFrom } from '../src/transcript-window.ts';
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

test('a thought is a row of its own in the order it happened: its whole text, else its summary', () => {
  const thought = (id: string, said: Obj): Obj => ({
    type: 'reasoning',
    id,
    summary: [],
    content: [],
    meta: {},
    ...said,
  });
  const rows = project([
    finishedCall('a', 'read', { path: 'a' }, 'one'),
    thought('t1', { content: ['**Look**\n\nFirst.', 'Second.'], summary: ['short'], meta: { at: 5, turnId: 'u1' } }),
    finishedCall('b', 'read', { path: 'b' }, 'two'),
    thought('t2', { summary: ['short'] }),
  ]);
  assert.deepEqual(
    rows.map((row) => [row.kind, row.id]),
    [
      ['tool', 'a'],
      ['thought', 't1'],
      ['tool', 'b'],
      ['thought', 't2'],
    ]
  );
  assert.deepEqual(rows[1], { kind: 'thought', id: 't1', text: '**Look**\n\nFirst.\n\nSecond.', at: 5, turnId: 'u1' });
  assert.equal(rows[3]?.text, 'short');
});

const finishedCall = (id: string, name: string, input: Obj, output: string, live = false): Obj => ({
  type: 'toolCall',
  id,
  name,
  input,
  output,
  meta: { status: 'completed', at: 1 },
  ...(live ? { run: { live: true, callId: id } } : {}),
});

test('a call_tool bridge of a hidden tool is hidden as its direct form; string arguments reach the bridged tool', () => {
  const bridged = (id: string, name: string, args: unknown, output = 'ok'): Obj =>
    finishedCall(id, 'call_tool', { name, arguments: args as Obj }, output);
  const rows = project([
    bridged('todo', 'todo', { items: [] }),
    bridged('goal', 'goal', {}),
    bridged('load', 'load_tool', '{"names":"browser"}'),
    bridged('wait', 'task', '{"action":"wait"}'),
    bridged('skill', 'Skill', { name: 'pdf' }, 'Loaded built-in skill: pdf'),
    bridged('grep', 'grep', '{"pattern":"needle"}'),
  ]);
  assert.deepEqual(
    rows.map((row) => row.id),
    ['grep']
  );
  assert.deepEqual(toolCallDisplayIdentity('call_tool', rows[0]?.args), {
    name: 'grep',
    args: { pattern: 'needle' },
    via: 'call_tool',
  });
});

test('a Skill call hides while pending or unanswered, hides on built-in load, and shows on user skill or failure', () => {
  const skill = (output?: string, status?: string, live = true): Obj => ({
    type: 'toolCall',
    id: 's',
    name: 'Skill',
    input: { name: 'pdf' },
    ...(output === undefined ? {} : { output }),
    meta: { status: status ?? (output === undefined ? 'inProgress' : 'completed'), at: 1 },
    ...(live ? { run: { live: true, callId: 's' } } : { run: { callId: 's' } }),
  });
  assert.deepEqual(project([skill()]), [], 'pending Skill call adds no row');
  assert.deepEqual(project([skill('Loaded built-in skill: pdf')]), [], 'built-in skill load stays hidden');
  assert.deepEqual(
    project([skill(undefined, 'interrupted', false)]),
    [],
    'unanswered Skill call from an interrupted turn stays hidden'
  );
  assert.deepEqual(
    project([
      {
        type: 'toolCall',
        id: 'b',
        name: 'call_tool',
        input: { name: 'Skill', arguments: { name: 'pdf' } },
        meta: { status: 'inProgress', at: 1 },
        run: { live: true, callId: 'b' },
      },
    ]),
    [],
    'pending bridged Skill call adds no row'
  );
  const shown = project([skill('Loaded skill: mine')]);
  assert.equal(shown.length, 1);
  assert.equal(shown[0]?.count, 1);
  const failed = project([skill('Error: unknown skill', 'failed')]);
  assert.equal(failed.length, 1);
  assert.equal(failed[0]?.isError, true);
});

test("a user skill's card stands in its place from the call on; its result adds, cuts and moves no card", () => {
  const live = (id: string, name: string, input: Obj, output?: string, ext: Obj = {}): Obj => ({
    type: 'toolCall',
    id,
    name,
    input,
    ...(output === undefined ? {} : { output }),
    meta: { ...(output === undefined ? {} : { status: 'completed' }), at: 1, ext },
    run: { live: true, callId: id },
  });
  const batch = (loaded?: string, ext: Obj = {}): Obj[] =>
    project([
      live('r1', 'read', { file_path: 'a' }, 'one'),
      live('s', 'Skill', { name: 'mine' }, loaded, ext),
      live('r2', 'read', { file_path: 'b' }, 'two'),
    ]);
  const ids = (rows: Obj[]): unknown[] => rows.map((row) => row.id);
  const told = { skillShown: true };
  assert.deepEqual(ids(batch(undefined, told)), ['r1', 's', 'r2']);
  assert.deepEqual(ids(batch('Loaded skill: mine', told)), ids(batch(undefined, told)));
  const card = batch(undefined, told)[1];
  assert.equal((card?.toolMembers as Obj[] | undefined)?.[0]?.skillShown, true, 'the card draws the call it holds');
  // A built-in load is told as none: the reads around it are one card before and after its result.
  assert.deepEqual(ids(batch()), ['r1']);
  assert.deepEqual(ids(batch('Loaded built-in skill: pdf')), ['r1']);
  assert.deepEqual(ids(batch('Loaded built-in skill: pdf', told)), ['r1'], 'the result decides over the mark');
});

test('the records a merge draws nothing for stand at the row merged after them', () => {
  const at = (id: string): Obj => ({ ext: { historyPosition: `h1:0:${id}` } });
  const prompt = (id: string): Obj => ({
    type: 'userMessage',
    id,
    content: [{ type: 'text', text: id }],
    meta: at(id),
  });
  const skill = (id: string): Obj => ({
    type: 'toolCall',
    id,
    name: 'Skill',
    input: { name: 'pdf' },
    output: 'Loaded built-in skill: pdf',
    meta: { status: 'completed', at: 1, ...at(id) },
    run: { callId: id },
  });
  const merged = mergeToolRows([prompt('u1'), skill('s1'), skill('s2'), prompt('u2'), skill('s3')].flatMap(rowsOf));
  assert.deepEqual(
    merged.map((row) => historyPositionOf(row)),
    ['h1:0:u1', 'h1:0:u2'],
    'the built-in skill loads have no row'
  );
  assert.deepEqual(hiddenPositionsBefore(merged[0]), []);
  assert.deepEqual(hiddenPositionsBefore(merged[1]), ['h1:0:s1', 'h1:0:s2'], 'the row after them stands for them');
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

test('a window draws from a record when a row stands at or after it in its stretch, and from none hidden last', () => {
  const at = (id: string): Obj => ({ ext: { historyPosition: `h1:0:${id}` } });
  const records: Obj[] = [
    { type: 'userMessage', id: 'u1', content: [{ type: 'text', text: 'u1' }], meta: at('u1') },
    {
      type: 'toolCall',
      id: 'mid',
      name: 'todo',
      input: { op: 'set', items: [] },
      output: 'ok',
      meta: { status: 'completed', ...at('mid') },
    },
    { type: 'agentMessage', id: 'r1', text: 'r1', meta: at('r1') },
    {
      type: 'toolCall',
      id: 'last',
      name: 'Skill',
      input: { name: 'pdf' },
      output: 'Loaded built-in skill: pdf',
      meta: { status: 'completed', ...at('last') },
    },
  ];
  const fold = sessionReducer.initial({
    thread: { id: 't' },
    state: {},
    items: [],
    hasOlder: false,
    window: {
      windowVersion: 1,
      lineage: 1,
      ranges: [{ id: 'tail', older: { kind: 'end' }, newer: { kind: 'end' } }],
      added: [{ range: 'tail', units: records.map((item) => ({ position: `h1:0:${item.id}`, items: [item] })) }],
      followTail: true,
    },
  } as never);
  const held = (fold as { held?: Parameters<typeof windowDrawsFrom>[0] }).held;
  assert.ok(held);
  assert.equal(windowDrawsFrom(held, 'h1:0:mid'), true, 'a control tool with a reply after it');
  assert.equal(windowDrawsFrom(held, 'h1:0:r1'), true);
  assert.equal(windowDrawsFrom(held, 'h1:0:last'), false, 'a load with nothing drawn after it');
  assert.equal(windowDrawsFrom(held, 'h1:0:gone'), false, 'a record the window does not hold');
});

test('an imported Skill run, finished and counted with no result body, stays shown', () => {
  const marker = '[ran tools: Skill ×1]';
  const item = {
    type: 'agentMessage',
    id: 'imported',
    text: marker,
    importedToolRuns: [{ start: 0, end: marker.length, tools: [{ name: 'Skill', count: 1 }] }],
    meta: { at: 1 },
  };
  assert.deepEqual(
    mergeToolRows(rowsOf(item)).map((row) => [row.name, row.completedCount]),
    [['Skill', 1]]
  );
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

test('a run notice or compaction marker inside a run of calls stays in chronological emission order', () => {
  const notice = {
    type: 'statusRow',
    id: 'n',
    kind: 'notice',
    meta: { ext: { text: 'Prompt cache expired', tone: 'info' } },
  };
  const marker = { type: 'statusRow', id: 'm', kind: 'statusdone', meta: { label: 'Compact checked' } };
  for (const live of [false, true]) {
    const rows = project([
      finishedCall('a', 'read', { path: 'a' }, 'one', live),
      notice,
      marker,
      finishedCall('b', 'read', { path: 'b' }, 'two', live),
    ]);
    assert.deepEqual(
      rows.map((row) => [row.id, row.name ?? row.kind]),
      [
        ['a', live ? '__aggregate__' : 'read'],
        ['n', 'notice'],
        ['m', 'statusdone'],
        ['b', live ? '__aggregate__' : 'read'],
      ],
      live ? 'live' : 'restored'
    );
    assert.equal(rows[0]?.count, 1);
    assert.equal(rows[3]?.count, 1);
  }
});

test("a live card completes at its result's time (aggregate-result.mjs completedAt: Date.now()); a restored one reads its message time", () => {
  const call = (run: Obj): Obj => ({
    type: 'toolCall',
    id: 'a',
    name: 'read',
    input: { path: 'a' },
    output: 'one',
    run,
    meta: { status: 'completed', at: 1000 },
  });
  const live = rowOf(call({ live: true, completedAt: 1015 }));
  assert.deepEqual([live?.startedAt, live?.completedAt], [1000, 1015]);
  const restored = rowOf(call({ completedAt: 1015 }));
  assert.deepEqual([restored?.startedAt, restored?.completedAt], [1000, 1000]);
});

test('a live card the Stop ended carries the cancelled marker; one that failed does not', () => {
  const call = (status: string): Obj => ({
    type: 'toolCall',
    id: 'a',
    name: 'read',
    input: { path: 'x' },
    output: 'raw',
    run: { live: true, callId: 'c1', isError: true, completedAt: 1015 },
    meta: { status, at: 1000 },
  });
  const [stopped] = project([call('interrupted')]);
  assert.deepEqual(
    [stopped?.result, stopped?.text, stopped?.isError],
    ['[status: cancelled]\n1 Failed', '[status: cancelled]\n1 Failed', true]
  );
  assert.equal(stopped?.headerFinalized, true);
  const [failed] = project([call('failed')]);
  assert.deepEqual([failed?.result, failed?.text, failed?.isError], ['1 Failed', '1 Failed', true]);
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

test('an aggregate card keeps a stopped member: the card and that member say stopped, the others do not', () => {
  const call = (id: string, status: string, run: Obj): Obj => ({
    type: 'toolCall',
    id,
    name: 'read',
    input: { path: id },
    run: { callId: `c-${id}`, ...run },
    meta: { status, at: 1000 },
  });
  const [card, ...rest] = project([call('a', 'completed', { result: 'one' }), call('b', 'interrupted', {})]);
  assert.deepEqual([card?.name, rest.length, card?.stopped], ['__aggregate__', 0, true]);
  const members = card?.toolMembers as Obj[];
  assert.deepEqual(
    members.map((member) => member.stopped),
    [undefined, true]
  );
  const [answered] = project([call('a', 'completed', { result: 'one' }), call('b', 'completed', { result: 'two' })]);
  assert.equal(answered?.stopped, undefined);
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

test('turnEndRow forwards sealed changes onto turndone and omits it when absent', () => {
  const changes = {
    root: '/repo',
    files: [
      { path: 'src/a.ts', status: 'M', additions: 3, deletions: 1, state: 'reverted' },
      { path: 'src/renamed.ts', oldPath: 'src/old.ts', status: 'R', additions: 0, deletions: 0, state: 'applied' },
      {
        path: 'gen.txt',
        status: 'A',
        additions: 1,
        deletions: 0,
        outsideTools: true,
        state: 'applied',
        reason: 'changed during this turn, outside file tools',
      },
      { path: 'dist/out.bin', status: 'A', additions: 0, deletions: 0, binary: true, ignored: true, state: 'applied' },
      {
        path: '/elsewhere/note.md',
        status: 'A',
        additions: 2,
        deletions: 0,
        outside: true,
        unmeasured: true,
        state: 'applied',
      },
    ],
  };
  const [withChanges, withoutChanges] = project([
    {
      type: 'turnEnd',
      id: 'e1',
      status: 'done',
      elapsedMs: 12,
      checkpointId: 'cp1',
      changes,
      meta: { at: 1 },
    },
    {
      type: 'turnEnd',
      id: 'e2',
      status: 'done',
      elapsedMs: 5,
      checkpointId: 'cp2',
      meta: { at: 2 },
    },
  ]);
  assert.deepEqual(withChanges?.changes, changes);
  assert.equal('changes' in (withoutChanges ?? {}), false);
});

test('a user row carries the stored original of each image line the core states, so the transcript chip can draw the picture', () => {
  const ref = 'e'.repeat(64);
  const line = '[Image: source: image.png, 893x258, displayed at 893x258]';
  const [row] = project([
    {
      type: 'userMessage',
      id: 'u',
      content: [{ type: 'text', text: `look\n${line}` }],
      details: { imageRefs: [{ line, ref }] },
      meta: { at: 1 },
    },
  ]);
  assert.deepEqual(row?.imageRefs, [{ line, ref }]);
  const [plain] = project([{ type: 'userMessage', id: 'p', content: [{ type: 'text', text: 'hi' }], meta: {} }]);
  assert.equal('imageRefs' in (plain ?? {}), false);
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

test('a user row keeps one record per name identical bytes were sent under, a repeat in the newest place', () => {
  const id = 'c'.repeat(64);
  const record = (name: string) => ({ id, attachmentRef: id, kind: 'text', name, mimeType: 'text/markdown', size: 7 });
  const [row] = project([
    {
      type: 'userMessage',
      id: 'u',
      content: [{ type: 'text', text: 'see [File #1: a.md] [File #2: b.md] [File #3: a.md]' }],
      details: { attachments: [record('a.md'), record('b.md'), record('a.md')] },
      meta: { at: 1 },
    },
  ]);
  assert.deepEqual(row?.attachments, [record('b.md'), record('a.md')]);
});

test('rows carry the product row model only: no protocol member names, compaction keeps status and label', () => {
  const rows = project([
    {
      type: 'toolCall',
      id: 'x',
      name: 'shell',
      input: { command: 'ls' },
      output: '[exit code: 0]\nfile',
      meta: { status: 'completed' },
    },
    { type: 'contextCompaction', id: 'k', summary: 'long text', meta: { status: 'completed', at: 9 } },
    { type: 'agentMessage', id: 'm', text: 'hi', meta: { status: 'completed' } },
  ]);
  for (const row of rows)
    for (const leaked of ['type', 'meta', 'exitCode', 'durationMs', 'output', 'summary'])
      assert.equal(leaked in row, false, `${leaked} on ${row.id}`);
  assert.deepEqual(rows[1], {
    kind: 'statusdone',
    id: 'k',
    status: 'compacted',
    label: 'Conversation compacted',
    at: 9,
  });
  assert.equal('status' in (rows[2] ?? {}), false);
});

test('a history page row shows the compaction dividers the core says follow it, and never as an attribute of its own', async () => {
  const { rowsOf } = await import('../src/rows.ts');
  const divider: Obj = { type: 'contextCompaction', id: 'divider:k1', meta: { at: 5 } };
  const item: Obj = {
    type: 'agentMessage',
    id: 'a1',
    text: 'done',
    meta: { at: 4, ext: { archived: true, dividersAfter: [divider] } },
  };
  const rows = JSON.parse(JSON.stringify(rowsOf(item)));
  assert.deepEqual(rows, [
    { kind: 'assistant', id: 'a1', text: 'done', at: 4, archived: true },
    { kind: 'statusdone', id: 'divider:k1', status: 'compacted', label: 'Conversation compacted', at: 5 },
  ]);
  assert.deepEqual(JSON.parse(JSON.stringify(rowOf(item))), rows[0], 'the row alone carries no divider list');
  assert.deepEqual(rowsOf({ type: 'agentMessage', id: 'a2', text: 'x', meta: {} }).length, 1);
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

test("a stored batch's shell check-in keeps the check-in status its delivery carried; another running envelope has none", () => {
  const checkIn = envelope(
    't-ci',
    'running',
    'Check-in, not a completion: background shell task t-ci wrote no output for 5m: npm run dev',
    'This is a check-in; the task is still running.'
  );
  const running = envelope('t-run', 'running', 'Shell task running: npm run dev', 'still going');
  const rows = rowsOf(
    batchItem({ consumedExecutionIds: ['t-ok', 't-ci', 't-run'] }, [okEnvelope, checkIn, running].join('\n'))
  );
  assert.deepEqual(
    rows.map((r) => [r.name, (r.args as Obj).task_id, (r.args as Obj).status, (r.args as Obj).surface, r.isError]),
    [
      ['agent', 't-ok', 'completed', 'agent', false],
      ['shell', 't-ci', 'check-in', 'shell', false],
      ['task', undefined, undefined, 'task', false],
    ]
  );
});

/** The row an unloaded session keeps of a background tool call's end: the notification as it was queued. */
const callEnded = (status: string, text: string): Obj => ({
  type: 'userMessage',
  id: 'u1',
  content: [{ type: 'text', text }],
  details: { source: 'task-notification', consumedExecutionIds: ['task_call_1'] },
  meta: { at: 5, ext: { execution: { id: 'task_call_1', surface: 'tool', status } } },
});

test('a tool call that ended while its session was unloaded shows the card one that ended while loaded shows', () => {
  const picture = JSON.stringify({ ok: true, status: 'done', kind: 'image', output: 'C:/work/a.png', assetId: 'a' });
  const text = envelope('task_call_1', 'completed', 'Tool call "media" completed', picture);
  const args = { type: 'result', status: 'completed', task_id: 'task_call_1', surface: 'tool' };
  const [row] = rowsOf(callEnded('completed', text));
  assert.deepEqual(
    [row?.name, row?.args, row?.result, row?.rawResult, row?.isError],
    ['task', { ...args, tool: 'media' }, picture, text, false]
  );

  const failure = `Error: {"ok":false,"error":"no"}`;
  const failedText = envelope('task_call_1', 'failed', 'Tool call "media" failed').replace(
    '\n</task-notification>',
    `\n<error>${failure}</error>\n</task-notification>`
  );
  const [failed] = rowsOf(callEnded('failed', failedText));
  assert.deepEqual(
    [failed?.name, failed?.args, failed?.result, failed?.isError],
    ['task', { ...args, status: 'failed', error: failure, tool: 'media' }, failure, true]
  );

  const [search] = rowsOf(callEnded('completed', envelope('task_call_1', 'completed', 'Tool call "web_search" completed', 'hits')));
  assert.deepEqual([search?.name, search?.result], ['web_search', 'hits']);
});

test('a batch row whose entries cannot all be located stays one card; a single completion is never split', () => {
  assert.equal(rowsOf(batchItem({ consumedExecutionIds: ['t-ok', null, 't-sh'] })).length, 1);
  assert.equal(rowsOf(batchItem({ consumedExecutionIds: ['t-ok', 'restart:t-bad', 't-sh'] })).length, 1);
  const lone = batchItem({ consumedExecutionIds: ['t-ok'] }, okEnvelope);
  assert.deepEqual(
    itemRows(lone).map((r) => r.id),
    ['u1']
  );
  assert.deepEqual(batchEntries(okEnvelope, { consumedExecutionIds: ['t-ok'] }), []);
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

test('a routine prompt restores the trigger and one reaction per bot', () => {
  const row = rowOf({
    type: 'userMessage',
    id: 'u',
    content: [{ type: 'text', text: 'check' }],
    details: {
      source: 'routine-trigger',
      routineTrigger: { kind: 'webhook', name: ' Checks ', event: ' opened ' },
      reactions: [
        { agentId: 'bot', emoji: '👍', at: 4 },
        { agentId: 'bot', emoji: '👋' },
        { agentId: 'bad/bot', emoji: '👍' },
      ],
    },
  });
  assert.deepEqual(row?.routineTrigger, { kind: 'webhook', name: 'Checks', event: 'opened' });
  assert.deepEqual(row?.reactions, [{ agentId: 'bot', emoji: '👍', at: 4 }]);
});

test('a posted task report restores its typed stamp and downloadable artifact', () => {
  const id = 'a'.repeat(64);
  const attachment = { id, name: 'report.txt', kind: 'file', mimeType: 'text/plain', size: 5 };
  const files = [{ ...attachment, path: '/report.txt' }];
  const routine = { kind: 'task', name: 'Build', status: 'completed', files };
  const row = rowOf({
    type: 'userMessage',
    id: 'notice',
    content: [],
    details: { source: 'schedule-result', attachments: [attachment, attachment] },
    meta: { messageId: 'msg_notice', posted: true, at: 7, ext: { routine, messageId: 'old', posted: false } },
  });
  assert.deepEqual(row, {
    kind: 'notice',
    id: 'notice',
    text: '🛠 Agent task completed · Build',
    tone: 'info',
    messageId: 'msg_notice',
    posted: true,
    at: 7,
    routine,
    attachments: [{ ...attachment, attachmentRef: id }],
  });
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

const SHELL_START = 'background task\ntask_id: task-call_11\nstatus: running\nstarted in the background';
const said = (id: string): Obj => ({ type: 'agentMessage', id, text: 'Now.' });
const foldedRows = (items: Obj[]): Obj[] => items.map(rowOf).filter((row): row is Obj => row !== null);
const taskCard = (rows: Obj[]): unknown[] => {
  const model = deriveToolCardModel(rows.at(-1));
  return [model.labelText, model.summaryText];
};

test('a task card names the command, query or agent whose call started its task', () => {
  const started = [
    finishedCall('s', 'shell', { command: 'npm test' }, SHELL_START),
    finishedCall('f', 'web_fetch', { url: 'https://a.example' }, 'background task\ntask_id: task_call_11'),
    finishedCall('a', 'agent', { type: 'spawn' }, 'agent task: task_agent_1\nstatus: running\ntarget: builder sess_1'),
    said('m'),
  ];
  const card = (input: Obj): unknown[] => taskCard(project([...started, finishedCall('t', 'task', input, 'ok')]));
  assert.deepEqual(card({ action: 'read', task_id: 'bf8cjx5' }), ['Check result', 'npm test']);
  assert.deepEqual(card({ action: 'cancel', task_id: 'bf8cjx5' }), ['Stop command', 'npm test']);
  assert.deepEqual(card({ action: 'cancel', task_id: 'task-call_11' }), ['Stop command', 'npm test']);
  assert.deepEqual(card({ action: 'cancel', task_id: 'c6fgztk' }), ['Stop background task', 'https://a.example']);
  assert.deepEqual(card({ action: 'cancel', task_id: 'builder' }), ['Stop agent', 'builder']);
  assert.deepEqual(card({ action: 'read', task_id: 'task_agent_1' }), ['Check result', 'builder']);
  assert.deepEqual(card({ action: 'cancel', task_id: 'bvonu4i' }), ['Stop background task', '']);
  assert.deepEqual(card({ action: 'list' }), ['Check running tasks', '']);
});

test('the calls of one task card each hold the task they name', () => {
  const [, , card] = project([
    finishedCall('s', 'shell', { command: 'npm test' }, SHELL_START),
    said('m'),
    finishedCall('t1', 'task', { action: 'read', task_id: 'bf8cjx5' }, 'ok'),
    finishedCall('t2', 'task', { action: 'read', task_id: 'bvonu4i' }, 'ok'),
  ]);
  const members = card?.toolMembers as Obj[];
  assert.deepEqual(
    members.map((member) => member.startedTask),
    [{ kind: 'command', label: 'npm test' }, undefined]
  );
});

test('a merge names the task of a new card without reading the transcript before it again', () => {
  const before = foldedRows([
    finishedCall('s', 'shell', { command: 'npm test' }, SHELL_START),
    ...Array.from({ length: 500 }, (_, at) => said(`m${at}`)),
  ]);
  const held = mergeToolRows(before);
  const read = finishedCall('t', 'task', { action: 'cancel', task_id: 'bf8cjx5' }, 'ok');
  const counter = { merged: 0, copied: 0 };
  countMergedRows(counter);
  try {
    assert.deepEqual(taskCard(mergeToolRowsFrom(held, [...before, ...foldedRows([read])], before.length)), [
      'Stop command',
      'npm test',
    ]);
  } finally {
    countMergedRows(null);
  }
  assert.equal(counter.merged, 1);
});

test('a card made before the rows that hold its task’s start takes its name when they are read', () => {
  const tail = foldedRows([
    said('m'),
    finishedCall('t', 'task', { action: 'cancel', task_id: 'bf8cjx5' }, 'ok'),
    said('n'),
  ]);
  const held = mergeToolRows(tail);
  assert.equal(held[1]?.startedTask, undefined);
  const older = foldedRows([said('l'), finishedCall('s', 'shell', { command: 'npm test' }, SHELL_START)]);
  const rows = mergeToolRowsFrom(held, [...older, ...tail], 0, { until: 2, moved: 2 });
  assert.deepEqual(taskCard(rows.slice(0, -1)), ['Stop command', 'npm test']);
  assert.deepEqual(rows, mergeToolRows([...older, ...tail]));
});
