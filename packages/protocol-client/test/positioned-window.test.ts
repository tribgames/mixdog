// A positioned subscription's window: the fold of its snapshot, units and window changes, the moves a reader asks the core
// for, and the client that sends them over the mock transport. Inputs are inline.
import assert from 'node:assert/strict';
import { readFileSync } from 'node:fs';
import { test } from 'node:test';
import type { Json } from '../src/api.ts';
import { connect } from '../src/client.ts';
import { MockNetwork } from '../src/mock.ts';
import { desktopSessionState, sessionReducer, sessionStateOf } from '../src/session-state.ts';
import type { SessionFold } from '../src/session-state.ts';
import { moveTranscriptWindow, WINDOW_VIEW_MAX_ROWS, windowOwes, windowWant } from '../src/transcript-window.ts';
import { at, cont, end, pos } from './positioned-fixtures.ts';

type O = Record<string, any>;
const options = JSON.parse(readFileSync(new URL('../conformance/options.json', import.meta.url), 'utf8'));

const user = (id: string, text = id) => ({
  type: 'userMessage',
  id,
  content: [{ type: 'text', text }],
  meta: { ext: { historyPosition: pos(id) } },
});
const reply = (id: string, text = id) => ({
  type: 'agentMessage',
  id,
  text,
  meta: { ext: { historyPosition: pos(id) } },
});
const unit = (item: O) => ({ position: pos(item.id), items: [item] });
const units = (ids: string[]) => ids.map((id, at) => unit(at % 2 ? reply(id) : user(id)));
const ids = (rows: readonly O[]) => rows.map((row) => row.id);
const snapshot = (tail: string[], loose: O[] = [], older = true) =>
  sessionReducer.initial({
    thread: { id: 't' },
    state: {},
    items: loose,
    hasOlder: older,
    window: {
      windowVersion: 10,
      lineage: 1,
      ranges: [{ id: 'tail', older: older ? cont(pos(tail[0]!)) : end, newer: end }],
      added: [{ range: 'tail', units: units(tail) }],
      followTail: true,
    },
  } as unknown as Json);
const state = (s: SessionFold) => desktopSessionState(s, []) as O;

test('a positioned snapshot shows the tail records it carries, then the rows no record holds yet', () => {
  const s = snapshot(['r5', 'r6', 'r7'], [{ type: 'agentMessage', id: 'live', text: 'working', meta: {} }]);
  assert.deepEqual(ids(s.items), ['r5', 'r6', 'r7', 'live']);
  const shown = state(s);
  assert.equal(shown.transcriptPositioned, true);
  assert.equal(shown.transcriptHistory, 'older');
  assert.equal(shown.transcriptHasOlder, true);
  assert.equal(shown.transcriptWindowStart, pos('r5'));
  assert.equal(shown.transcriptViewItems, null);
});

test('a positioned window states the records it holds, also those that draw no row', () => {
  const wait = (id: string) => ({
    type: 'toolCall',
    id,
    name: 'task',
    input: { action: 'wait', task_id: 't1' },
    output: 'done',
    meta: { status: 'completed', ext: { historyPosition: pos(id) } },
  });
  const s = sessionReducer.initial({
    thread: { id: 't' },
    state: {},
    items: [],
    hasOlder: true,
    window: {
      windowVersion: 10,
      lineage: 1,
      ranges: [{ id: 'tail', older: cont(pos('w1')), newer: end }],
      added: [{ range: 'tail', units: ['w1', 'w2', 'w3'].map((id) => unit(wait(id))) }],
      followTail: true,
    },
  } as unknown as Json);
  const shown = state(s);
  assert.equal(shown.transcriptHeldRecords, 3);
  assert.equal(shown.transcriptHistory, 'older');
});

test('a stored record joins the followed tail and takes the place of the rows shown for it', () => {
  let s = snapshot(['r1', 'r2']);
  s = at(s, 'item/started', {
    turnId: 'x',
    item: { type: 'agentMessage', id: 'r3', text: '', meta: { status: 'inProgress' } },
  });
  s = at(s, 'item/agentMessage/delta', { itemId: 'r3', delta: 'stream' });
  // The record's own `item/completed` reaches a positioned subscription as a change with no row.
  s = at(s, 'thread/transcript/changed', { lineage: 1 });
  // The reply stays shown as it streamed until its record arrives: the turn's last output is told before its end.
  assert.deepEqual(ids(s.items), ['r1', 'r2']);
  assert.equal(state(s).streamingPartial?.text ?? state(s).streamingTail?.text, 'stream');
  const frames = s.frames ?? 0;
  s = at(s, 'thread/transcript/changed', {
    lineage: 1,
    change: { op: 'insert', after: pos('r2'), unit: unit(reply('r3', 'stored')) },
    atFeedPosition: { epoch: 'e', seq: 4 },
  });
  assert.deepEqual(
    s.items.map((row) => [row.id, row.text]),
    [
      ['r1', 'r1'],
      ['r2', 'r2'],
      ['r3', 'stored'],
    ]
  );
  assert.equal(s.frames, frames + 1, 'a unit is a publication of its own');
  assert.equal(s.live, null, 'the record takes the place of the reply streamed');
  // The turn's end, told after its last output, leaves no row of the client's making.
  s = at(s, 'turn/completed', { turnId: 'x' });
  assert.deepEqual(ids(s.items), ['r1', 'r2', 'r3']);
  assert.deepEqual(s.loose ?? [], []);
  // Another lineage's change, and a replace of a record not held, change nothing.
  assert.equal(
    at(s, 'thread/transcript/changed', { lineage: 2, change: { op: 'replace', unit: unit(reply('r3', 'x')) } }),
    s
  );
  assert.equal(
    at(s, 'thread/transcript/changed', { lineage: 1, change: { op: 'replace', unit: unit(reply('r9')) } }),
    s
  );
  s = at(s, 'thread/transcript/changed', { lineage: 1, change: { op: 'replace', unit: unit(reply('r2', 'amended')) } });
  assert.equal(s.items[1]!.text, 'amended');
});

test('a page read above the tail joins it; letting go of the rows next to the tail shows the reader a stretch of its own', () => {
  let s = snapshot(['r20', 'r21']);
  s = at(s, 'thread/window/changed', {
    subscriptionId: 'sub',
    requestId: 'q1',
    windowVersion: 11,
    lineage: 1,
    atFeedPosition: { epoch: 'e', seq: 3 },
    ranges: [
      { id: 'tail', older: cont(pos('r20')), newer: end },
      { id: 'q:q1:0', older: cont(pos('r17')), newer: cont(pos('r20')) },
    ],
    removed: [],
    added: [{ range: 'q:q1:0', units: units(['r17', 'r18', 'r19', 'r20']) }],
    followTail: true,
  });
  assert.deepEqual(ids(s.items), ['r17', 'r18', 'r19', 'r20', 'r21']);
  assert.equal(state(s).transcriptViewItems, null);
  s = at(s, 'thread/window/changed', {
    subscriptionId: 'sub',
    requestId: 'q2',
    windowVersion: 12,
    lineage: 1,
    atFeedPosition: { epoch: 'e', seq: 3 },
    ranges: [
      { id: 'tail', older: cont(pos('r20')), newer: end },
      { id: 'q:q2:0', older: cont(pos('r14')), newer: cont(pos('r17')) },
    ],
    removed: ['q:q1:0'],
    added: [{ range: 'q:q2:0', units: units(['r14', 'r15', 'r16', 'r17']) }],
    followTail: true,
  });
  assert.deepEqual(ids(s.items), ['r20', 'r21']);
  const shown = state(s);
  assert.deepEqual(ids(shown.transcriptViewItems), ['r14', 'r15', 'r16', 'r17']);
  assert.deepEqual([shown.transcriptHistoryBefore, shown.transcriptHistoryAfter], [true, true]);
  assert.deepEqual([...s.held!.units.keys()].sort(), ['r14', 'r15', 'r16', 'r17', 'r20', 'r21'].map(pos).sort());
  // The same stretch reads as the same rows while a change elsewhere lands.
  const after = at(s, 'thread/transcript/changed', { lineage: 1, change: { op: 'insert', unit: unit(user('r22')) } });
  assert.equal(state(after).transcriptViewItems, shown.transcriptViewItems);
});

test('a rewind cuts what follows its boundary and a clear leaves nothing', () => {
  let s = snapshot(['r1', 'r2', 'r3', 'r4']);
  s = at(s, 'thread/historyReset', { reason: 'rewind', fromItemId: 'r2', hasOlder: true });
  assert.deepEqual(ids(s.items), ['r1', 'r2']);
  assert.equal(s.generation, 1);
  assert.equal(s.history, 'older');
  assert.equal(state(s).transcriptClears, undefined, 'a rewind begins no new conversation');
  s = at(s, 'thread/historyReset', { reason: 'clear', hasOlder: false });
  assert.equal(state(s).transcriptClears, 1, 'a clear begins the conversation again');
  assert.deepEqual(ids(s.items), []);
  assert.equal(s.held!.units.size, 0);
  assert.equal(s.history, 'held');
  assert.equal(state(s).transcriptHistory, 'held');
  assert.equal(state(s).transcriptHasOlder, undefined);
});

test('a followed tail past its bound is read anew, each reader in its stretch keeping the rows in view and a page on each side', () => {
  const ids = (count: number) => Array.from({ length: count }, (_, i) => `g${String(i).padStart(4, '0')}`);
  const long = snapshot(ids(2_348));
  const owed = (move: Parameters<typeof windowWant>[1]) => windowWant(long.held!, move, [], true);
  const anew = { ranges: [], followTail: true, pinned: [] };
  assert.deepEqual(owed({ kind: 'follow' }), anew, 'no tail range is retained: the core reads the newest records');
  // A reader at the end keeps what it is shown, however many records its view spans.
  assert.deepEqual(owed({ kind: 'read', first: 'g2300', last: 'g2347', end: true }), {
    ranges: [{ at: 'around', position: pos('g2300'), before: 96, after: 48 + 96 }],
    followTail: true,
    pinned: [],
  });
  assert.deepEqual(owed({ kind: 'read', first: 'g1000', last: 'g1010' }), {
    ranges: [{ at: 'around', position: pos('g1000'), before: 96, after: 11 + 96 }],
    followTail: true,
    pinned: [],
  });
  // A record opened elsewhere brings the tail anew beside it.
  assert.deepEqual(owed({ kind: 'at', position: pos('a3') })?.ranges, [
    { at: 'around', position: pos('a3'), before: 96, after: 96 },
  ]);
});

test('following keeps a tail within its bound and the pages joined to it, and asks for nothing', () => {
  const grownIds = Array.from({ length: 1_948 }, (_, i) => `g${String(i).padStart(4, '0')}`);
  let s = snapshot(grownIds);
  assert.equal(windowWant(s.held!, { kind: 'follow' }), null, 'a tail within its bound is not read anew');
  // A page read above it is one stretch with it: sending a prompt from there (a follow) lets none of it go.
  s = at(s, 'thread/window/changed', {
    windowVersion: 11,
    lineage: 1,
    ranges: [
      { id: 'tail', older: cont(pos(grownIds[0]!)), newer: end },
      { id: 'q:above', older: cont(pos('f0')), newer: cont(pos(grownIds[0]!)) },
    ],
    removed: [],
    added: [{ range: 'q:above', units: units(['f0', 'f1', grownIds[0]!]) }],
    followTail: true,
  });
  assert.equal(windowWant(s.held!, { kind: 'follow' }), null);
  // A hit opened elsewhere keeps the tail as it is: no tail is read beside the range asked for.
  assert.deepEqual(windowWant(s.held!, { kind: 'at', position: pos('a3') })?.ranges, [
    { at: 'retain', id: 'tail' },
    { at: 'around', position: pos('a3'), before: 96, after: 96 },
  ]);
  // The stretch opened there is what a reader back on the tail lets go: the tail's run stays, and that is all it asks.
  s = at(s, 'thread/window/changed', {
    windowVersion: 12,
    lineage: 1,
    ranges: [
      { id: 'tail', older: cont(pos(grownIds[0]!)), newer: end },
      { id: 'q:above', older: cont(pos('f0')), newer: cont(pos(grownIds[0]!)) },
      { id: 'q:hit', older: cont(pos('a1')), newer: cont(pos('a5')) },
    ],
    removed: [],
    added: [{ range: 'q:hit', units: units(['a1', 'a2', 'a3', 'a4', 'a5']) }],
    followTail: true,
  });
  const back = windowWant(s.held!, { kind: 'follow' });
  assert.deepEqual(
    back?.ranges.map((range) => (range as O).id).sort(),
    ['q:above', 'tail'],
    'only the stretch apart from the tail is let go'
  );
  assert.equal(back?.followTail, true);
});

test('the moves a reader asks for: a page above, a bounded stretch, a hit opened', () => {
  const s = snapshot(['r20', 'r21']);
  // Fewer rows than the lead lie above the reader's view: the page above is asked for. A row no record holds stands at
  // the newest end.
  assert.deepEqual(windowWant(s.held!, { kind: 'read', first: 'r20', last: 'not-stored-yet' }), {
    ranges: [
      { at: 'retain', id: 'tail' },
      { at: 'before', position: pos('r20'), rows: 96 },
    ],
    followTail: true,
    pinned: [],
  });
  assert.equal(windowWant(s.held!, { kind: 'follow' }), null, 'the followed tail alone is what following holds');
  assert.equal(
    windowWant(snapshot(['r1', 'r2'], [], false).held!, { kind: 'read', first: 'r1', last: 'r2' }),
    null,
    'the transcript starts there'
  );
  assert.equal(windowWant(s.held!, { kind: 'at', position: pos('r21') }), null);
  assert.deepEqual(windowWant(s.held!, { kind: 'at', position: pos('r3') })?.ranges, [
    { at: 'retain', id: 'tail' },
    { at: 'around', position: pos('r3'), before: 96, after: 96 },
  ]);
  // Pages above the tail. The way back down shows the rows held: nothing is asked for, and nothing let go, while the
  // reader's view has the lead on both sides or the stretch is within its bound.
  let paged = snapshot(['p9999']);
  let next = 10000;
  const oldest: string[] = [];
  const grow = (page: number) => {
    const first = paged.held!.ranges.flatMap((range) => range.positions).sort()[0]!;
    const id = `q:${page}`;
    const rows = Array.from({ length: 96 }, () => `p${--next - 1}`).reverse();
    oldest.push(rows[0]!);
    paged = at(paged, 'thread/window/changed', {
      windowVersion: 20 + page,
      lineage: 1,
      ranges: [
        ...paged.held!.ranges.map((range) => ({ id: range.id, older: cont(range.positions[0]!), newer: end })),
        { id, older: cont(pos(rows[0]!)), newer: cont(first) },
      ],
      removed: [],
      added: [{ range: id, units: units([...rows, first.slice(5)]) }],
      followTail: true,
    });
  };
  const keptAt = (row: string): string[] | null => {
    const want = windowWant(paged.held!, { kind: 'read', first: row, last: row });
    return want?.ranges.filter((range) => range.at === 'retain').map((range) => (range as O).id) ?? null;
  };
  for (let page = 0; page < 6; page++) grow(page);
  assert.equal(keptAt(oldest[2]!), null, 'in the middle of the rows held, nothing is asked for');
  assert.deepEqual(
    keptAt(oldest[5]!),
    ['tail', 'q:0', 'q:1', 'q:2', 'q:3', 'q:4', 'q:5'],
    'at the top, everything read stays'
  );
  // Past the bound, the pages farthest from the reader's view are let go; those within its lead and a page stay.
  for (let page = 6; page < 24; page++) grow(page);
  const kept = keptAt(oldest[23]!)!;
  assert.ok(kept.includes('tail'));
  assert.ok(!kept.includes('q:0'), 'the page next to the tail is let go first');
  assert.ok(
    ['q:21', 'q:22', 'q:23'].every((id) => kept.includes(id)),
    'the pages around the reader are kept'
  );
});

test('a positioned client resumes with positionedWindow, takes window frames at the position they stand at, and sends the moves', async () => {
  const net = new MockNetwork();
  const connecting = connect<SessionFold>({
    target: { id: 'local' },
    connector: net,
    clientInfo: options.clientInfo,
    capabilities: options.capabilities,
    threadReducer: sessionReducer,
    positionedTranscripts: true,
    clock: { sleep: () => Promise.resolve() },
    random: () => 0,
  });
  const conn = await net.accept();
  const init = JSON.parse(await conn.nextSent());
  conn.serverSend({ id: init.id, result: { ...options.initializeResult, serverInstanceId: 's1' } });
  await conn.nextSent(); // initialized
  const client = await connecting;
  const settle = async () => {
    for (let i = 0; i < 30; i++) await new Promise((r) => setImmediate(r));
  };
  let seq = 0;
  const feed = (method: string, params: unknown, stamp = ++seq) =>
    conn.serverSend({ method, params, feed: { id: 't', epoch: 'e1', seq: stamp } });

  const resumed = client.resumeThread('t', { lastItems: 32 });
  const resume = JSON.parse(await conn.nextSent());
  assert.equal(resume.params.positionedWindow, true);
  conn.serverSend({
    id: resume.id,
    result: { thread: { id: 't' }, subscription: { id: 'sub-1', mode: 'snapshot', epoch: 'e1', startSeq: 1 } },
  });
  await resumed;
  assert.equal(client.threadSubscription('t').subscriptionId, 'sub-1');
  feed('thread/snapshot', {
    thread: { id: 't' },
    state: {},
    items: [],
    hasOlder: true,
    window: {
      windowVersion: 1,
      lineage: 0,
      ranges: [{ id: 'tail', older: cont(pos('r8')), newer: end }],
      added: [{ range: 'tail', units: units(['r8', 'r9']) }],
      followTail: true,
    },
  });
  // A unit at the position the feed reached: no gap, no seq of its own.
  feed(
    'thread/transcript/changed',
    { threadId: 't', lineage: 0, change: { op: 'insert', unit: unit(user('r10')) } },
    seq
  );
  feed('thread/runtime/updated', { threadId: 't', value: { busy: true } });
  await settle();
  assert.deepEqual(ids((sessionStateOf(client, 't') as O).items), ['r8', 'r9', 'r10']);

  const moved = moveTranscriptWindow(client, 't', { kind: 'read', first: 'r8', last: 'r10' });
  const set = JSON.parse(await conn.nextSent());
  assert.equal(set.method, 'thread/window/set');
  assert.deepEqual(
    [set.params.subscriptionId, set.params.baseWindowVersion, set.params.want.ranges[1]],
    ['sub-1', 1, { at: 'before', position: pos('r8'), rows: 96 }]
  );
  conn.serverSend({ id: set.id, result: { requestId: set.params.requestId } });
  feed(
    'thread/window/changed',
    {
      threadId: 't',
      subscriptionId: 'sub-1',
      requestId: set.params.requestId,
      windowVersion: 2,
      lineage: 0,
      atFeedPosition: { epoch: 'e1', seq },
      ranges: [
        { id: 'tail', older: cont(pos('r8')), newer: end },
        { id: 'q', older: end, newer: cont(pos('r8')) },
      ],
      removed: [],
      added: [{ range: 'q', units: units(['r6', 'r7', 'r8']) }],
      followTail: true,
    },
    seq
  );
  assert.equal(await moved, true);
  const shown = sessionStateOf(client, 't') as O;
  assert.deepEqual(ids(shown.items), ['r6', 'r7', 'r8', 'r9', 'r10']);
  assert.equal(shown.transcriptHistory, 'held');
  await client.close();
});

test('a held record sent again with a compaction divider shows the divider after it, before the rows of the running turn', () => {
  let s = snapshot(['r1', 'r2']);
  s = at(s, 'item/started', {
    turnId: 'x',
    item: { type: 'agentMessage', id: 'live', text: '', meta: { status: 'inProgress' } },
  });
  s = at(s, 'item/agentMessage/delta', { itemId: 'live', delta: 'working' });
  // The divider's own event reaches a positioned subscription with no row.
  s = at(s, 'thread/transcript/changed', { lineage: 1 });
  const divided = {
    ...reply('r2'),
    meta: {
      ext: { historyPosition: pos('r2'), dividersAfter: [{ type: 'contextCompaction', id: 'divider:c1', meta: {} }] },
    },
  };
  s = at(s, 'thread/transcript/changed', {
    lineage: 1,
    change: { op: 'replace', unit: { position: pos('r2'), items: [divided] } },
  });
  assert.deepEqual(ids(s.items), ['r1', 'r2', 'divider:c1']);
  assert.equal(s.live?.id, 'live', 'the reply still streams under it');
  // A snapshot taken then carries the divider twice: on the record it follows and as the core's live row. It is shown once.
  const again = sessionReducer.initial({
    thread: { id: 't' },
    state: {},
    items: [{ type: 'contextCompaction', id: 'divider:c1', meta: {} }],
    hasOlder: false,
    window: {
      windowVersion: 11,
      lineage: 1,
      ranges: [{ id: 'tail', older: end, newer: end }],
      added: [{ range: 'tail', units: [unit(user('r1')), { position: pos('r2'), items: [divided] }] }],
      followTail: true,
    },
  } as unknown as Json);
  assert.deepEqual(ids(again.items), ['r1', 'r2', 'divider:c1']);
});

test('a live reply completed blank ends its live row and folds to no row, in a positioned fold and a plain one', () => {
  const plain = sessionReducer.initial({
    thread: { id: 't' },
    state: {},
    items: [],
    hasOlder: false,
  } as unknown as Json);
  for (const [name, start] of [
    ['positioned', snapshot(['r1', 'r2'])],
    ['plain', plain],
  ] as const) {
    const blank = (text: string) => ({ type: 'agentMessage', id: 'blank', text, meta: { status: 'inProgress' } });
    let s = at(start, 'item/started', { turnId: 'x', item: blank('') });
    s = at(s, 'item/agentMessage/delta', { itemId: 'blank', delta: '\n' });
    assert.equal(s.live?.id, 'blank', name);
    const rows = ids(s.items);
    s = at(s, 'item/completed', { turnId: 'x', item: blank('\n') });
    assert.equal(s.live, null, `${name}: the live row ends`);
    assert.equal(state(s).streamingTail ?? null, null, name);
    assert.deepEqual(ids(s.items), rows, `${name}: whitespace is no row`);
  }
});

test('small initial positioned snapshots fold synchronously in initialState without multi-tick pacing yields', async () => {
  const net = new MockNetwork();
  let now = 0;
  let yields = 0;
  const connecting = connect<SessionFold>({
    target: { id: 'local' },
    connector: net,
    clientInfo: options.clientInfo,
    capabilities: options.capabilities,
    threadReducer: sessionReducer,
    positionedTranscripts: true,
    clock: { sleep: () => Promise.resolve() },
    random: () => 0,
    turn: {
      budgetMs: 0,
      now: () => {
        now += 10;
        return now;
      },
      yieldTurn: async () => {
        yields += 1;
        await new Promise((r) => setImmediate(r));
      },
    },
  });
  const conn = await net.accept();
  const init = JSON.parse(await conn.nextSent());
  conn.serverSend({ id: init.id, result: { ...options.initializeResult, serverInstanceId: 's1' } });
  await conn.nextSent();
  const client = await connecting;
  const resumed = client.resumeThread('t-sync', { lastItems: 50 });
  const resume = JSON.parse(await conn.nextSent());
  conn.serverSend({
    id: resume.id,
    result: { thread: { id: 't-sync' }, subscription: { id: 'sub-sync', mode: 'snapshot', epoch: 'e1', startSeq: 1 } },
  });
  await resumed;
  await new Promise((r) => setImmediate(r));
  yields = 0;
  const tailIds = Array.from({ length: 40 }, (_, i) => `m${i}`);
  conn.serverSend({
    method: 'thread/snapshot',
    params: {
      thread: { id: 't-sync' },
      state: {},
      items: [],
      hasOlder: true,
      window: {
        windowVersion: 1,
        lineage: 0,
        ranges: [{ id: 'tail', older: cont(pos(tailIds[0]!)), newer: end }],
        added: [{ range: 'tail', units: units(tailIds) }],
        followTail: true,
      },
    },
    feed: { id: 't-sync', epoch: 'e1', seq: 1 },
  });
  await new Promise((r) => setImmediate(r));
  assert.equal(ids((sessionStateOf(client, 't-sync') as O).items).length, 40);
  assert.equal(yields, 0, 'small positioned snapshot folds without pacing yields');
  await client.close();
});

test('carryShown purges superseded and removed unit IDs from shown.ids without fallback scans', async () => {
  const { countFoldWork, shownAt, transcriptChanged } = await import('../src/positioned.ts');
  const s = snapshot(['r1', 'r2', 'r3']);
  let held = s.held!;
  // Prime shown index on the window.
  assert.equal(shownAt(held, 'r2'), pos('r2'));
  const work = { placed: 0, copied: 0, merged: 0 };
  countFoldWork(work);
  try {
    // Replace unit at pos('r2') with a different item id.
    const replaced = transcriptChanged(
      held,
      { op: 'replace', unit: { position: pos('r2'), items: [reply('r2-new', 'updated')] } },
      (row) => row
    );
    assert.ok(replaced);
    held = replaced.window;
    work.copied = 0;
    assert.equal(shownAt(held, 'r2'), undefined, 'superseded id is purged from shown.ids');
    assert.equal(work.copied, 0, 'lookup of purged id does not scan all units');
    assert.equal(shownAt(held, 'r2-new'), pos('r2'));

    // Remove unit at pos('r3').
    const removed = transcriptChanged(held, { op: 'remove', position: pos('r3') }, (row) => row);
    assert.ok(removed);
    held = removed.window;
    work.copied = 0;
    assert.equal(shownAt(held, 'r3'), undefined, 'removed unit id is purged from shown.ids');
    assert.equal(work.copied, 0, 'lookup of removed id does not scan all units');
  } finally {
    countFoldWork(null);
  }
});

const settle = async () => {
  for (let i = 0; i < 30; i++) await new Promise((r) => setImmediate(r));
};

async function openPositionedClient(positionedReplayOwner?: (threadId: string) => object | undefined) {
  const net = new MockNetwork();
  const connecting = connect<SessionFold>({
    target: { id: 'local' },
    connector: net,
    clientInfo: options.clientInfo,
    capabilities: options.capabilities,
    threadReducer: sessionReducer,
    positionedTranscripts: true,
    ...(positionedReplayOwner ? { positionedReplayOwner } : {}),
    clock: { sleep: () => Promise.resolve() },
    random: () => 0,
  });
  const handshake = async () => {
    const conn = await net.accept();
    const init = JSON.parse(await conn.nextSent());
    conn.serverSend({ id: init.id, result: { ...options.initializeResult, serverInstanceId: 's1' } });
    await conn.nextSent(); // initialized
    return conn;
  };
  const conn1 = await handshake();
  const client = await connecting;
  const resumed = client.resumeThread('t', { lastItems: 32 });
  const resume1 = JSON.parse(await conn1.nextSent());
  assert.equal(resume1.params.positionedWindow, true);
  assert.equal(resume1.params.resumeFrom, undefined);
  conn1.serverSend({
    id: resume1.id,
    result: {
      thread: { id: 't' },
      subscription: { id: 'sub-1', mode: 'snapshot', epoch: 'e1', startSeq: 1, replayTail: 0 },
    },
  });
  await resumed;
  conn1.serverSend({
    method: 'thread/snapshot',
    params: {
      thread: { id: 't' },
      state: {},
      items: [],
      hasOlder: true,
      window: {
        windowVersion: 1,
        lineage: 0,
        ranges: [{ id: 'tail', older: cont(pos('r8')), newer: end }],
        added: [{ range: 'tail', units: units(['r8', 'r9']) }],
        followTail: true,
      },
    },
    feed: { id: 't', epoch: 'e1', seq: 1 },
  });
  await settle();
  return { client, conn1, handshake };
}

test('a released window returns from its confirmed position without publishing the detached fold before the reply', async (t) => {
  let owner = {};
  const { client, conn1 } = await openPositionedClient(() => owner);
  t.after(() => client.close());
  const leave = async () => {
    const leaving = client.unsubscribeThread('t');
    const release = JSON.parse(await conn1.nextSent());
    assert.equal(release.method, 'thread/unsubscribe');
    conn1.serverSend({ id: release.id, result: {} });
    await leaving;
    assert.equal(client.store.thread('t'), undefined);
    assert.equal(client.threadSubscription('t').followed, false);
  };
  const original = client.store.thread('t')?.state.items;
  await leave();
  const back = client.resumeThread('t', { lastItems: 32 });
  const request = JSON.parse(await conn1.nextSent());
  assert.deepEqual(request.params.resumeFrom, {
    epoch: 'e1',
    seq: 1,
    window: { lastItems: 32 },
    subscriptionId: 'sub-1',
    windowVersion: 1,
  });
  assert.equal(client.store.thread('t'), undefined);
  conn1.serverSend({
    id: request.id,
    result: { subscription: { id: 'sub-2', mode: 'replay', epoch: 'e1', startSeq: 2, liveSeq: 2, replayTail: 0 } },
  });
  await back;
  const returned = client.store.thread('t');
  assert.equal(returned?.state.items, original);
  assert.equal(returned?.order, client.feedPosition('t')?.order);
  assert.equal(client.threadSubscription('t').subscriptionId, 'sub-2');
  await leave();
  const edited = client.resumeThread('t', { lastItems: 32 });
  const second = JSON.parse(await conn1.nextSent());
  assert.equal(second.params.resumeFrom.subscriptionId, 'sub-2');
  conn1.serverSend({
    id: second.id,
    result: { subscription: { id: 'sub-3', mode: 'replay', epoch: 'e1', startSeq: 2, liveSeq: 2, replayTail: 1 } },
  });
  await edited;
  assert.equal(client.threadSubscription('t').replayPending, true, 'a replacement at the same seq is still owed');
  conn1.serverSend({
    method: 'thread/transcript/changed',
    params: { threadId: 't', lineage: 0, change: { op: 'replace', unit: unit(user('r8', 'updated')) } },
    feed: { id: 't', epoch: 'e1', seq: 1 },
  });
  assert.equal(await client.whenThreadSettled('t'), true);
  assert.equal(client.store.thread('t')?.state.items[0]?.text, 'updated');
  await leave();
  owner = {};
  const evicted = client.resumeThread('t', { lastItems: 32 });
  const fresh = JSON.parse(await conn1.nextSent());
  assert.equal(fresh.params.resumeFrom, undefined);
  conn1.serverSend({
    id: fresh.id,
    result: { subscription: { id: 'sub-4', mode: 'snapshot', epoch: 'e2', startSeq: 1 } },
  });
  await evicted;
  assert.equal(client.store.thread('t'), undefined);
});

test('eviction during a positioned revisit requires a fresh snapshot, and a later unsubscribe wins over its reply', async (t) => {
  let owner: object | undefined = {};
  const { client, conn1 } = await openPositionedClient(() => owner);
  t.after(() => client.close());
  const left = client.unsubscribeThread('t');
  conn1.serverSend({ id: JSON.parse(await conn1.nextSent()).id, result: {} });
  await left;
  const back = client.resumeThread('t', { lastItems: 32 });
  const request = JSON.parse(await conn1.nextSent());
  assert.equal(request.params.resumeFrom.subscriptionId, 'sub-1');
  owner = undefined;
  conn1.serverSend({
    id: request.id,
    result: { subscription: { id: 'sub-2', mode: 'replay', epoch: 'e1', startSeq: 2, liveSeq: 2, replayTail: 0 } },
  });
  const fresh = JSON.parse(await conn1.nextSent());
  assert.equal(fresh.params.resumeFrom, undefined);
  assert.equal(client.store.thread('t'), undefined);
  const cancelled = assert.rejects(back, { detail: { kind: 'requestTimeout', method: 'thread/resume', sent: true } });
  const release = client.unsubscribeThread('t');
  const leave = JSON.parse(await conn1.nextSent());
  conn1.serverSend({
    id: fresh.id,
    result: { subscription: { id: 'sub-3', mode: 'snapshot', epoch: 'e2', startSeq: 1 } },
  });
  conn1.serverSend({ id: leave.id, result: {} });
  await Promise.all([cancelled, release]);
  assert.equal(client.threadSubscription('t').followed, false);
  assert.equal(client.store.thread('t'), undefined);
});

test('a recovery snapshot replaces the positioned replay tail but still owes catch-up frames', async (t) => {
  const { client, conn1, handshake } = await openPositionedClient();
  t.after(() => client.close());
  conn1.serverClose(1006, 'drop');
  const conn = await handshake();
  const resume = JSON.parse(await conn.nextSent());
  const folds: [number, boolean, boolean][] = [];
  const caughtUp = new Promise<void>((resolve) => {
    const off = client.store.subscribe((change) => {
      if (change.type !== 'thread' || change.threadId !== 't') return;
      const seq = client.store.thread('t')!.feed.seq;
      folds.push([seq, client.threadSubscription('t').replayPending, change.replayComplete === true]);
      if (seq === 3) {
        off();
        resolve();
      }
    });
  });
  conn.serverSend({
    id: resume.id,
    result: { subscription: { id: 'sub-2', mode: 'replay', epoch: 'e1', startSeq: 2, liveSeq: 4, replayTail: 1 } },
  });
  conn.serverSend({
    method: 'thread/snapshot',
    params: { thread: { id: 't' }, state: {}, items: [], hasOlder: false },
    feed: { id: 't', epoch: 'e1', seq: 2 },
  });
  conn.serverSend({
    method: 'thread/runtime/updated',
    params: { threadId: 't', value: { busy: false } },
    feed: { id: 't', epoch: 'e1', seq: 3 },
  });
  await caughtUp;
  assert.deepEqual(folds, [
    [2, true, false],
    [3, false, true],
  ]);
});

const streaming = (id: string, text: string) => ({ type: 'agentMessage', id, text, meta: { status: 'inProgress' } });

test('a phone back from an absence folds the snapshot sent for what it missed, and still resumes from there on a drop', async (t) => {
  const { client, conn1, handshake } = await openPositionedClient();
  t.after(() => client.close());
  const feed = (method: string, params: unknown, seq: number, conn = conn1) =>
    conn.serverSend({ method, params, feed: { id: 't', epoch: 'e1', seq } });
  feed('item/started', { turnId: 'x', item: streaming('live', '') }, 2);
  feed('item/agentMessage/delta', { itemId: 'live', delta: 'Before ' }, 3);
  conn1.serverSend({
    id: 9,
    method: 'item/commandExecution/requestApproval',
    params: { threadId: 't', turnId: 'x', itemId: 'cmd', command: 'ls' },
  });
  await settle();
  const store = [...client.pendingServerRequests()].map((request) => request.id);
  // The phone was away: the core sends one snapshot at the head on the same subscription, and the frames after it.
  const recovery = {
    thread: { id: 't' },
    state: {},
    items: [streaming('live', 'Before and after ')],
    hasOlder: true,
    window: {
      windowVersion: 40,
      lineage: 0,
      ranges: [{ id: 'tail', older: cont(pos('r9')), newer: end }],
      added: [{ range: 'tail', units: units(['r9', 'r10']) }],
      followTail: true,
    },
  };
  feed('thread/snapshot', recovery, 40);
  feed('item/agentMessage/delta', { itemId: 'live', delta: 'more' }, 41);
  await settle();
  const state = sessionStateOf(client, 't') as O;
  assert.deepEqual(ids(state.items), ['r9', 'r10']);
  assert.equal(state.streamingPartial?.text, 'Before and after more', 'the state now, then what follows');
  assert.equal(state.transcriptHasOlder, true, 'the conversation above is still to be read');
  assert.deepEqual(
    [...client.pendingServerRequests()].map((request) => request.id),
    store,
    'an open approval stays open'
  );

  conn1.serverClose(1006, 'drop');
  const conn = await handshake();
  const resume = JSON.parse(await conn.nextSent());
  assert.deepEqual(resume.params.resumeFrom, {
    epoch: 'e1',
    seq: 41,
    window: { lastItems: 32 },
    subscriptionId: 'sub-1',
    windowVersion: 40,
  });
  // Attached by a replay, a later snapshot leaves the position as good.
  conn.serverSend({
    id: resume.id,
    result: { subscription: { id: 'sub-2', mode: 'replay', epoch: 'e1', startSeq: 42, liveSeq: 42, replayTail: 0 } },
  });
  feed('thread/snapshot', { ...recovery, window: { ...recovery.window, windowVersion: 60 } }, 60, conn);
  await settle();
  conn.serverClose(1006, 'drop');
  const again = JSON.parse(await (await handshake()).nextSent());
  assert.deepEqual(
    [again.params.resumeFrom?.seq, again.params.resumeFrom?.subscriptionId, again.params.resumeFrom?.windowVersion],
    [60, 'sub-2', 60]
  );
});

test('a batch of texts that stands for the frame marks between them folds as every frame does', async (t) => {
  const every = await openPositionedClient();
  const batched = await openPositionedClient();
  t.after(() => Promise.all([every.client.close(), batched.client.close()]));
  const shown = ({ client }: typeof every) => {
    const state = sessionStateOf(client, 't') as O;
    return { text: state.streamingPartial?.text, items: ids(state.items), at: client.feedPosition('t')?.seq };
  };
  const send = ({ conn1 }: typeof every, method: string, params: unknown, seq: number, from?: number) =>
    conn1.serverSend({ method, params, feed: { id: 't', epoch: 'e1', seq, ...(from === undefined ? {} : { from }) } });
  const mark = { threadId: 't', structureChanged: false };
  for (const side of [every, batched]) {
    send(side, 'item/started', { turnId: 'x', item: streaming('live', '') }, 2);
    send(side, 'thread/frame', { threadId: 't', structureChanged: true }, 3);
    send(side, 'item/agentMessage/delta', { itemId: 'live', delta: 'first' }, 4);
    send(side, 'thread/frame', mark, 5);
  }
  for (const [seq, delta] of [
    [6, ' second'],
    [8, ' third'],
    [10, ' fourth'],
  ] as const) {
    send(every, 'item/agentMessage/delta', { itemId: 'live', delta }, seq);
    send(every, 'thread/frame', mark, seq + 1);
  }
  send(batched, 'item/agentMessage/delta', { itemId: 'live', delta: ' second third fourth' }, 10, 6);
  send(batched, 'thread/frame', mark, 11);
  await settle();
  assert.equal(shown(every).text, 'first second third fourth');
  assert.deepEqual(shown(batched), shown(every));
  assert.equal(batched.conn1.clientClose, undefined, 'no gap');
});

test('a positioned client reconnects by replaying missed frames and records, preserving scrolled ranges and continuing window moves', async () => {
  const { client, conn1, handshake } = await openPositionedClient();

  // Page up so the client holds a scrolled range at windowVersion 2.
  const moved1 = moveTranscriptWindow(client, 't', { kind: 'read', first: 'r8', last: 'r9' });
  const set1 = JSON.parse(await conn1.nextSent());
  conn1.serverSend({ id: set1.id, result: { requestId: set1.params.requestId } });
  conn1.serverSend({
    method: 'thread/window/changed',
    params: {
      threadId: 't',
      subscriptionId: 'sub-1',
      requestId: set1.params.requestId,
      windowVersion: 2,
      lineage: 0,
      atFeedPosition: { epoch: 'e1', seq: 1 },
      ranges: [
        { id: 'tail', older: cont(pos('r8')), newer: end },
        { id: 'q:1', older: cont(pos('r6')), newer: cont(pos('r8')) },
      ],
      removed: [],
      added: [{ range: 'q:1', units: units(['r6', 'r7', 'r8']) }],
      followTail: true,
    },
    feed: { id: 't', epoch: 'e1', seq: 1 },
  });
  assert.equal(await moved1, true);
  conn1.serverSend({
    method: 'thread/runtime/updated',
    params: { threadId: 't', value: { busy: true } },
    feed: { id: 't', epoch: 'e1', seq: 2 },
  });
  await settle();

  // Drop connection 1; reconnect 2 should send subscriptionId + windowVersion and replay without snapshot.
  conn1.serverClose(1006, 'drop');
  const conn2 = await handshake();
  const resume2 = JSON.parse(await conn2.nextSent());
  assert.equal(resume2.method, 'thread/resume');
  assert.equal(resume2.params.positionedWindow, true);
  assert.deepEqual(resume2.params.resumeFrom, {
    epoch: 'e1',
    seq: 2,
    window: { lastItems: 32 },
    subscriptionId: 'sub-1',
    windowVersion: 2,
  });
  conn2.serverSend({
    id: resume2.id,
    result: {
      thread: { id: 't' },
      subscription: { id: 'sub-2', mode: 'replay', epoch: 'e1', startSeq: 3, liveSeq: 5 },
    },
  });
  // Replay missed record standing at seq 2, progress frame at seq 3, runtime update at seq 4, and replace at seq 4.
  conn2.serverSend({
    method: 'thread/transcript/changed',
    params: { threadId: 't', lineage: 0, change: { op: 'insert', unit: unit(user('r10')) } },
    feed: { id: 't', epoch: 'e1', seq: 2 },
  });
  conn2.serverSend({
    method: 'thread/transcript/changed',
    params: { threadId: 't', lineage: 0 },
    feed: { id: 't', epoch: 'e1', seq: 3 },
  });
  conn2.serverSend({
    method: 'thread/runtime/updated',
    params: { threadId: 't', value: { busy: false } },
    feed: { id: 't', epoch: 'e1', seq: 4 },
  });
  conn2.serverSend({
    method: 'thread/transcript/changed',
    params: { threadId: 't', lineage: 0, change: { op: 'replace', unit: unit(user('r6', 'amended')) } },
    feed: { id: 't', epoch: 'e1', seq: 4 },
  });
  await settle();

  assert.equal(client.threadSubscription('t').subscriptionId, 'sub-2');
  const afterReplay = sessionStateOf(client, 't') as O;
  assert.deepEqual(ids(afterReplay.items), ['r6', 'r7', 'r8', 'r9', 'r10']);
  assert.equal(afterReplay.items[0].text, 'amended');
  assert.equal(client.store.thread('t')?.state.held?.version, 2);

  // Drop connection 2; reconnect 3 must carry the replayed subscriptionId `sub-2` and version 2.
  conn2.serverClose(1006, 'drop-2');
  const conn3 = await handshake();
  const resume3 = JSON.parse(await conn3.nextSent());
  assert.deepEqual(resume3.params.resumeFrom, {
    epoch: 'e1',
    seq: 4,
    window: { lastItems: 32 },
    subscriptionId: 'sub-2',
    windowVersion: 2,
  });
  conn3.serverSend({
    id: resume3.id,
    result: {
      thread: { id: 't' },
      subscription: { id: 'sub-3', mode: 'replay', epoch: 'e1', startSeq: 5, liveSeq: 5 },
    },
  });
  await settle();

  // Subsequent window move uses the new subscriptionId `sub-3` and preserved baseWindowVersion 2.
  const moved2 = moveTranscriptWindow(client, 't', { kind: 'read', first: 'r6', last: 'r10' });
  const set2 = JSON.parse(await conn3.nextSent());
  assert.equal(set2.method, 'thread/window/set');
  assert.deepEqual([set2.params.subscriptionId, set2.params.baseWindowVersion], ['sub-3', 2]);
  conn3.serverSend({ id: set2.id, result: { requestId: set2.params.requestId } });
  conn3.serverSend({
    method: 'thread/window/changed',
    params: {
      threadId: 't',
      subscriptionId: 'sub-3',
      requestId: set2.params.requestId,
      windowVersion: 3,
      lineage: 0,
      atFeedPosition: { epoch: 'e1', seq: 4 },
      ranges: [
        { id: 'tail', older: cont(pos('r8')), newer: end },
        { id: 'q:1', older: cont(pos('r6')), newer: cont(pos('r8')) },
        { id: 'q:2', older: end, newer: cont(pos('r6')) },
      ],
      removed: [],
      added: [{ range: 'q:2', units: units(['r4', 'r5', 'r6']) }],
      followTail: true,
    },
    feed: { id: 't', epoch: 'e1', seq: 4 },
  });
  assert.equal(await moved2, true);
  assert.deepEqual(ids((sessionStateOf(client, 't') as O).items), ['r4', 'r5', 'r6', 'r7', 'r8', 'r9', 'r10']);
  await client.close();
});

test('a positioned client falls back to a fresh snapshot when reconnect is not covered and tracks the new grant', async () => {
  const { client, conn1, handshake } = await openPositionedClient();

  // Drop 1: core falls back to snapshot on sub-2, then drop 2 happens before sub-2's snapshot folds.
  conn1.serverClose(1006, 'drop-1');
  const conn2 = await handshake();
  const resume2 = JSON.parse(await conn2.nextSent());
  assert.deepEqual(resume2.params.resumeFrom, {
    epoch: 'e1',
    seq: 1,
    window: { lastItems: 32 },
    subscriptionId: 'sub-1',
    windowVersion: 1,
  });
  conn2.serverSend({
    id: resume2.id,
    result: {
      thread: { id: 't' },
      subscription: { id: 'sub-2', mode: 'snapshot', epoch: 'e1', startSeq: 10, liveSeq: 10 },
    },
  });
  await settle();
  conn2.serverClose(1006, 'drop-before-snapshot');

  // Reconnect 3 must still claim the folded grant (sub-1, v1), never the unfolded sub-2.
  const conn3 = await handshake();
  const resume3 = JSON.parse(await conn3.nextSent());
  assert.deepEqual(resume3.params.resumeFrom, {
    epoch: 'e1',
    seq: 1,
    window: { lastItems: 32 },
    subscriptionId: 'sub-1',
    windowVersion: 1,
  });
  conn3.serverSend({
    id: resume3.id,
    result: {
      thread: { id: 't' },
      subscription: { id: 'sub-3', mode: 'snapshot', epoch: 'e1', startSeq: 10, liveSeq: 10 },
    },
  });
  conn3.serverSend({
    method: 'thread/snapshot',
    params: {
      thread: { id: 't' },
      state: {},
      items: [],
      hasOlder: true,
      window: {
        windowVersion: 10,
        lineage: 0,
        ranges: [{ id: 'tail', older: cont(pos('r15')), newer: end }],
        added: [{ range: 'tail', units: units(['r15', 'r16']) }],
        followTail: true,
      },
    },
    feed: { id: 't', epoch: 'e1', seq: 10 },
  });
  await settle();
  assert.deepEqual(ids((sessionStateOf(client, 't') as O).items), ['r15', 'r16']);
  assert.equal(client.store.thread('t')?.state.held?.version, 10);

  // Reconnect 4 claims the newly folded sub-3 and windowVersion 10.
  conn3.serverClose(1006, 'drop-after-snapshot');
  const conn4 = await handshake();
  const resume4 = JSON.parse(await conn4.nextSent());
  assert.deepEqual(resume4.params.resumeFrom, {
    epoch: 'e1',
    seq: 10,
    window: { lastItems: 32 },
    subscriptionId: 'sub-3',
    windowVersion: 10,
  });
  await client.close();
});

test('a positioned clear drops stale older history so the cleared window sends no requests while idle', () => {
  let s = snapshot(['r1', 'r2', 'r3'], [], true);
  assert.equal(state(s).transcriptHasOlder, true);
  s = at(s, 'thread/historyReset', { reason: 'clear', hasOlder: false });
  assert.deepEqual(ids(s.items), []);
  assert.equal(s.history, 'held');
  assert.equal(state(s).transcriptHasOlder, undefined);
  assert.equal(windowOwes(s.held!, 0), false);
  assert.equal(windowWant(s.held!, { kind: 'read', first: '', last: '', end: true, older: true }), null);
});

test('an explicit older read requests a page above 96+ held rows while staying within WINDOW_VIEW_MAX_ROWS', () => {
  const many = Array.from({ length: 128 }, (_, i) => `h${String(i).padStart(3, '0')}`);
  const withOlder = snapshot(many, [], true);
  assert.equal(
    windowWant(withOlder.held!, { kind: 'read', first: 'h127', last: 'h127', end: true }),
    null,
    'normal read stops once 96+ rows sit above the reader'
  );
  assert.deepEqual(
    windowWant(withOlder.held!, { kind: 'read', first: 'h127', last: 'h127', end: true, older: true }),
    {
      ranges: [
        { at: 'retain', id: 'tail' },
        { at: 'before', position: pos('h000'), rows: 96 },
      ],
      followTail: true,
      pinned: [],
    },
    'explicit older read from the real reader position pages past 96+ hidden rows'
  );
  const atStart = snapshot(many, [], false);
  assert.equal(
    windowWant(atStart.held!, { kind: 'read', first: 'h127', last: 'h127', end: true, older: true }),
    null,
    'stops once the thread start is reached'
  );

  // Retention bound: a tail run already at WINDOW_VIEW_MAX_ROWS non-tail rows stops instead of dropping and oscillating.
  const total = WINDOW_VIEW_MAX_ROWS + 32;
  const all = Array.from({ length: total }, (_, i) => `k${String(i).padStart(4, '0')}`);
  const tailSlice = all.slice(total - 32);
  let longFold = snapshot(tailSlice, [], true);
  const ranges: Array<{ id: string; older: unknown; newer: unknown }> = [
    { id: 'tail', older: cont(pos(tailSlice[0]!)), newer: end },
  ];
  const added: Array<{ range: string; units: ReturnType<typeof units> }> = [];
  let cursor = total - 32;
  let seq = 0;
  while (cursor > 0) {
    const from = Math.max(0, cursor - 96);
    const slice = all.slice(from, cursor + 1);
    const id = `q:${++seq}`;
    ranges.push({ id, older: cont(pos(slice[0]!)), newer: cont(pos(slice.at(-1)!)) });
    added.push({ range: id, units: units(slice) });
    cursor = from;
  }
  longFold = at(longFold, 'thread/window/changed', {
    windowVersion: 2,
    lineage: 1,
    ranges,
    removed: [],
    added,
    followTail: true,
  });
  assert.equal(
    windowWant(longFold.held!, { kind: 'read', first: all.at(-1)!, last: all.at(-1)!, end: true, older: true }),
    null,
    'explicit older read from the tail stops at WINDOW_VIEW_MAX_ROWS without evicting the oldest edge'
  );
  // Scrolled up to the top of that same stretch: drops far bottom ranges and keeps paging upward within the bound.
  const scrolledUp = windowWant(longFold.held!, { kind: 'read', first: all[0]!, last: all[0]!, older: true });
  assert.ok(scrolledUp, 'explicit older read near the top edge still pages older');
  const retained = scrolledUp.ranges.filter((r) => r.at === 'retain').map((r) => (r as { id: string }).id);
  assert.ok(retained.includes(`q:${seq}`), 'top edge range stays retained');
  assert.ok(!retained.includes('q:1'), 'far bottom ranges are released to stay within WINDOW_VIEW_MAX_ROWS');
  assert.deepEqual(scrolledUp.ranges.at(-1), { at: 'before', position: pos(all[0]!), rows: 96 });
});
