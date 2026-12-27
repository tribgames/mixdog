// A positioned fold joins live and stored rows by identity alone and places a record by the ordinal it states: the rows no
// record shows yet stand at the transcript's newest end, in whichever stretch reaches it; a hole in the followed tail is
// stated and read; one reader's move keeps the stretch another stands in. Inputs are inline.
import assert from 'node:assert/strict';
import { test } from 'node:test';
import type { Json, ProtocolClient } from '../src/api.ts';
import { desktopSessionState, sessionReducer } from '../src/session-state.ts';
import type { SessionFold } from '../src/session-state.ts';
import { at, cont, end, pos } from './positioned-fixtures.ts';
import { TRANSCRIPT_WINDOW_TIMEOUT_MS } from '../src/request-limits.ts';
import {
  keepTranscriptWindow,
  moveTranscriptWindow,
  TranscriptWindowUnanswered,
  windowWant,
  type WindowWant,
  WINDOW_PAGE_ROWS,
} from '../src/transcript-window.ts';

type Obj = Record<string, unknown>;
type Unit = { position: string; items: Obj[]; ordinal?: number };
type ShownState = {
  transcriptViewItems: readonly Obj[] | null;
  transcriptViews: readonly { items: readonly Obj[]; before: boolean; after: boolean }[];
};

const reply = (id: string, text = id): Obj => ({
  type: 'agentMessage',
  id,
  text,
  meta: { ext: { historyPosition: pos(id) } },
});
const call = (id: string, more: Obj = {}): Obj => ({
  type: 'toolCall',
  id,
  name: 'read',
  input: { path: id },
  meta: { ...more },
});
const unit = (id: string, ordinal?: number, ...more: Obj[]): Unit => ({
  position: pos(id),
  items: [reply(id), ...more],
  ...(ordinal === undefined ? {} : { ordinal }),
});
const ids = (rows: readonly { id?: unknown }[]) => rows.map((row) => row.id);
const state = (s: SessionFold) => desktopSessionState(s, []) as unknown as ShownState;
const insert = (s: SessionFold, u: Obj, after?: string) =>
  at(s, 'thread/transcript/changed', {
    lineage: 1,
    change: { op: 'insert', ...(after ? { after: pos(after) } : {}), unit: u },
  });
const changed = (version: number, ranges: Obj[], added: Obj[]) => ({
  subscriptionId: 'sub',
  requestId: `q${version}`,
  windowVersion: version,
  lineage: 1,
  atFeedPosition: { epoch: 'e', seq: version },
  ranges,
  removed: [],
  added,
  followTail: true,
});
const snapshot = (tail: readonly Unit[], loose: readonly Obj[] = [], older = true) => {
  const firstTail = tail[0];
  const tailRange: Obj[] = [];
  if (firstTail) tailRange.push({ id: 'tail', older: older ? cont(firstTail.position) : end, newer: end });
  return sessionReducer.initial({
    thread: { id: 't' },
    state: {},
    items: loose,
    hasOlder: older,
    window: {
      windowVersion: 10,
      lineage: 1,
      ranges: tailRange,
      added: tail.length ? [{ range: 'tail', units: tail }] : [],
      followTail: true,
    },
  } as unknown as Json);
};

test('a record that joins the tail stands where its ordinal says, whatever order the frames arrive in', () => {
  let s = snapshot([unit('r1', 10), unit('r2', 20)]);
  s = insert(s, unit('r4', 40), 'r2');
  s = insert(s, unit('r3', 30), 'r2');
  assert.deepEqual(ids(s.items), ['r1', 'r2', 'r3', 'r4']);
  assert.equal(s.held!.gap, undefined, 'each stands after a record held');
  // The same record told again as an insert is the record held: one row.
  s = insert(s, unit('r4', 40), 'r3');
  assert.deepEqual(ids(s.items), ['r1', 'r2', 'r3', 'r4']);
});

test('a row shown ahead of its record is the same row once the record is told: joined by identity, never placed twice', () => {
  let s = snapshot([unit('r1', 10)], [call('c1', { status: 'inProgress' })]);
  assert.deepEqual(ids(s.items), ['r1', 'c1'], 'a row in progress stands at the end');
  s = at(s, 'item/completed', { turnId: 'x', item: call('c1', { status: 'completed' }) });
  s = at(s, 'item/started', { turnId: 'x', item: call('c2', { status: 'inProgress' }) });
  assert.deepEqual(ids(s.items), ['r1', 'c1', 'c2']);
  // The record that shows c1 is stored: the row shown for it gives way, the one still in progress stays last.
  s = insert(s, { position: pos('c1'), ordinal: 20, items: [call('c1', { status: 'completed' })] }, 'r1');
  assert.deepEqual(ids(s.items), ['r1', 'c1', 'c2']);
  assert.deepEqual(ids(s.loose ?? []), ['c2']);
  // A row sent again for an item a record holds changes nothing.
  assert.equal(at(s, 'item/completed', { turnId: 'x', item: call('c1', { status: 'completed' }) }), s);
});

test('a record that joins the tail past one the tail does not hold states the hole, and a tail read anew closes it', () => {
  let s = snapshot([unit('r1', 10), unit('r2', 20)]);
  s = insert(s, unit('r5', 50), 'r4');
  assert.equal(s.held!.gap, pos('r2'), 'the records between r2 and r5 are still to be read');
  assert.deepEqual(ids(s.items), ['r1', 'r2', 'r5'], 'nothing is put in their place');
  s = insert(s, unit('r6', 60), 'r5');
  assert.equal(s.held!.gap, pos('r2'), 'the hole stays stated');
  s = at(
    s,
    'thread/window/changed',
    changed(
      11,
      [{ id: 'tail', older: cont(pos('r3')), newer: end }],
      [{ range: 'tail', units: [unit('r3', 30), unit('r4', 40), unit('r5', 50), unit('r6', 60)] }]
    )
  );
  assert.equal(s.held!.gap, undefined);
  assert.deepEqual(ids(s.items), ['r3', 'r4', 'r5', 'r6']);
});

/** A client that holds one fold and records the windows asked of it. */
function fakeClient(fold: SessionFold) {
  const wants: WindowWant[] = [];
  const listeners = new Set<(change: Obj) => void>();
  const client = {
    fold,
    wants,
    store: {
      thread: () => ({ state: client.fold }),
      subscribe: (listener: (change: Obj) => void) => {
        listeners.add(listener);
        return () => void listeners.delete(listener);
      },
    },
    on: () => () => undefined,
    threadSubscription: () => ({ subscriptionId: 'sub' }),
    fail: false,
    call: async (_method: string, params: { want: WindowWant; requestId: string }) => {
      wants.push(params.want);
      if (client.fail) throw new Error('the read failed');
      return { requestId: params.requestId };
    },
    land(next: SessionFold) {
      client.fold = next;
      for (const listener of [...listeners]) listener({ type: 'thread', threadId: 't' });
    },
  };
  return client;
}
const settled = () => new Promise((resolve) => setTimeout(resolve, 0));

test('a window the core let go is asked for again by the next thing that needs it', async () => {
  let s = snapshot([unit('r1', 10), unit('r2', 20)]);
  // A read of the core's own failed: the subscription is left holding nothing, and following nothing.
  s = at(s, 'thread/window/changed', { ...changed(11, [], []), followTail: false });
  assert.deepEqual(ids(s.items), []);
  const anew = { ranges: [], followTail: true, pinned: [] };
  assert.deepEqual(
    windowWant(s.held!, { kind: 'read', first: 'r1', last: 'r2', end: true }),
    anew,
    "a follower's next move"
  );
  assert.deepEqual(windowWant(s.held!, { kind: 'follow' }), anew);
  const client = fakeClient(s);
  void keepTranscriptWindow(client as unknown as ProtocolClient<SessionFold>, 't');
  await settled();
  assert.deepEqual(client.wants, [anew], 'and the next change of the thread');
  // That read failing leaves an idle thread with nothing to grow: no change asks again, and a reader that needs
  // the rows does.
  const failing = fakeClient(s);
  const sent = failing as unknown as ProtocolClient<SessionFold>;
  failing.fail = true;
  assert.equal(await keepTranscriptWindow(sent, 't'), false);
  assert.equal(await keepTranscriptWindow(sent, 't'), false);
  assert.equal(failing.wants.length, 1, 'not for every change');
  failing.fail = false;
  void moveTranscriptWindow(sent, 't', { kind: 'read', first: 'r1', last: 'r2', end: true, reader: 'A' }).catch(
    () => undefined
  );
  await settled();
  assert.deepEqual(failing.wants, [anew, anew], 'a pane showing the session asks');
});

test("a move whose request goes unanswered fails once its bound passes, and the thread's next move goes out", async (t) => {
  const client = fakeClient(snapshot([unit('r1', 10), unit('r2', 20)]));
  const sent = client as unknown as ProtocolClient<SessionFold>;
  // The core takes the request and never answers it.
  const deadlines: unknown[] = [];
  client.call = async (
    _method: string,
    params: { want: WindowWant; requestId: string },
    options?: { timeoutMs?: number }
  ) => {
    client.wants.push(params.want);
    deadlines.push(options?.timeoutMs);
    return new Promise<never>(() => undefined);
  };
  t.mock.timers.enable({ apis: ['setTimeout'] });
  const flush = () => new Promise((resolve) => setImmediate(resolve));
  const waiting = Symbol('waiting');
  const outcome = moveTranscriptWindow(sent, 't', { kind: 'at', position: pos('r9'), reader: 'A' }).then(
    () => 'answered',
    (error: unknown) => error
  );
  const now = () => Promise.race([outcome, flush().then(() => waiting)]);
  await flush();
  assert.equal(client.wants.length, 1, 'the read around the record is asked');
  assert.deepEqual(
    deadlines,
    [TRANSCRIPT_WINDOW_TIMEOUT_MS],
    'the request carries the bound, so the client retires it'
  );
  t.mock.timers.tick(TRANSCRIPT_WINDOW_TIMEOUT_MS - 1);
  assert.equal(await now(), waiting, 'within its bound the move waits');
  t.mock.timers.tick(1);
  assert.ok((await now()) instanceof TranscriptWindowUnanswered, 'past it the move fails');
  void moveTranscriptWindow(sent, 't', { kind: 'at', position: pos('r8'), reader: 'A' }).catch(() => undefined);
  await flush();
  assert.equal(client.wants.length, 2, "the thread's next move is asked at once");
});

test('a read of what the window owes that fails is asked again by one rule: another window, or a page more held', async () => {
  const s = insert(snapshot([unit('r1', 10), unit('r2', 20)]), unit('r5', 50), 'r4');
  const client = fakeClient(s);
  const sent = client as unknown as ProtocolClient<SessionFold>;
  client.fail = true;
  assert.equal(await keepTranscriptWindow(sent, 't'), false);
  // The reads of the tail anew (they retain no tail range); a page a reader asks for is another matter.
  const anew = () =>
    client.wants.filter((want) => !want.ranges.some((range) => range.at === 'retain' && range.id === 'tail'));
  assert.equal(anew().length, 1);
  // Records keep arriving on the same window: none of them asks again.
  for (let n = 0; n < 5; n += 1) {
    client.fold = insert(client.fold, unit(`n${n}`, 100 + n));
    assert.equal(await keepTranscriptWindow(sent, 't'), false);
  }
  assert.equal(anew().length, 1, 'no retry per record');
  // A reader's move follows the same rule: it asks nothing of what failed, before its own want or as it.
  await moveTranscriptWindow(sent, 't', { kind: 'read', first: 'n4', last: 'n4', end: true, reader: 'A' }).catch(
    () => false
  );
  await moveTranscriptWindow(sent, 't', { kind: 'follow', reader: 'A' }).catch(() => false);
  assert.equal(anew().length, 1, 'no retry per move');
  // What is held grew by a page: the read owed is asked again, once.
  for (let n = 5; n < 5 + WINDOW_PAGE_ROWS; n += 1) {
    client.fold = insert(client.fold, unit(`n${n}`, 100 + n));
    await keepTranscriptWindow(sent, 't');
  }
  assert.equal(anew().length, 2, 'asked again by the change that grew the tail a page');
  // Another window (a restore, a change the core made) can make it succeed: it is asked of that one.
  client.fail = false;
  client.fold = { ...client.fold, held: { ...client.fold.held!, version: client.fold.held!.version + 1 } };
  void keepTranscriptWindow(sent, 't');
  await settled();
  assert.equal(anew().length, 3);
});

test('the tail is bounded by the rows the core last gave it, however large: read anew past twice those, and bounded by that read from then on', async () => {
  // Thirty-two records of a hundred rows each: the tail the core gave.
  const big = (id: string, ordinal: number) => ({
    position: pos(id),
    ordinal,
    items: Array.from({ length: 100 }, (_, k) => reply(k === 0 ? id : `${id}.${k}`)),
  });
  const client = fakeClient(snapshot(Array.from({ length: 32 }, (_, n) => big(`f${n}`, 1_000 + n))));
  const sent = client as unknown as ProtocolClient<SessionFold>;
  assert.equal(await keepTranscriptWindow(sent, 't'), true, 'the window first held is what the core gave');
  for (let n = 0; n < 32; n += 1) {
    client.fold = insert(client.fold, big(`m${n}`, 2_000 + n));
    await keepTranscriptWindow(sent, 't');
  }
  assert.equal(client.wants.length, 0, 'no read for the records that arrive within twice what it was given');
  client.fold = insert(client.fold, big('m32', 2_032));
  void keepTranscriptWindow(sent, 't');
  await settled();
  assert.equal(client.wants.length, 1, 'read anew past twice the rows it was given');
  // The core gives its newest four records: they are the bound from here on.
  const read = snapshot(Array.from({ length: 4 }, (_, n) => big(`m${29 + n}`, 2_029 + n)));
  client.land({ ...read, held: { ...read.held!, version: 11 } });
  await settled();
  for (let n = 33; n < 37; n += 1) {
    client.fold = insert(client.fold, big(`m${n}`, 2_000 + n));
    await keepTranscriptWindow(sent, 't');
  }
  assert.equal(client.wants.length, 1, 'within twice what the read gave');
  client.fold = insert(client.fold, big('m37', 2_037));
  void keepTranscriptWindow(sent, 't');
  await settled();
  assert.equal(client.wants.length, 2, 'read anew past twice what the read gave');
});

test("two readers of one window: one's move never lets go of the stretch the other stands in", async () => {
  const many = Array.from({ length: 2_348 }, (_, i) => unit(`g${String(i).padStart(4, '0')}`, 1_000 + i));
  let s = snapshot(many);
  s = at(
    s,
    'thread/window/changed',
    changed(
      11,
      [
        { id: 'tail', older: cont(pos('g0000')), newer: end },
        { id: 'q:hit', older: cont(pos('a1')), newer: cont(pos('a3')) },
      ],
      [{ range: 'q:hit', units: [unit('a1', 1), unit('a2', 2), unit('a3', 3)] }]
    )
  );
  const held = s.held!;
  const inHit = { kind: 'read', first: 'a1', last: 'a3', reader: 'left' } as const;
  const inTail = { kind: 'read', first: 'g1000', last: 'g1010', reader: 'right' } as const;
  const retained = (want: WindowWant | null) =>
    want?.ranges.flatMap((range) => (range.at === 'retain' ? [range.id] : [])) ?? null;
  // The tail is past its bound.
  const owed = (move: Parameters<typeof windowWant>[1], others: Parameters<typeof windowWant>[2] = []) =>
    windowWant(held, move, others, true);
  // A reader off the end of a tail past its bound keeps its own rows and the other's stretch.
  const offEnd = owed(inTail, [inHit]);
  assert.deepEqual(retained(offEnd), ['q:hit']);
  assert.equal(offEnd?.ranges.at(-1)?.at, 'around');
  // Alone, the stretch apart is nobody's: it goes with the tail read anew.
  assert.deepEqual(retained(owed(inTail)), []);
  // The mirror: a reader following the end reads the tail anew, and the one who stands in its stretch off the end,
  // however long it stands there, keeps the rows around its view and nothing more. A reader at the end keeps its own.
  const theirs = { at: 'around', position: pos('g1000'), before: 96, after: 11 + 96 };
  assert.deepEqual(owed({ kind: 'follow', reader: 'left' }, [inTail]), {
    ranges: [theirs],
    followTail: true,
    pinned: [],
  });
  assert.deepEqual(owed({ kind: 'read', first: 'g2340', last: 'g2347', end: true, reader: 'left' }, [inTail]), {
    ranges: [{ at: 'around', position: pos('g2340'), before: 96, after: 8 + 96 }, theirs],
    followTail: true,
    pinned: [],
  });
  // A record opened by one keeps the other's stretch, and the rows the other reads.
  assert.deepEqual(retained(owed({ kind: 'at', position: pos('z9'), reader: 'right' }, [inHit])), ['q:hit']);
  assert.deepEqual(owed({ kind: 'at', position: pos('z9'), reader: 'left' }, [inTail])?.ranges, [
    { at: 'around', position: pos('z9'), before: 96, after: 96 },
    theirs,
  ]);
  // Both stretches are stated, each for the reader it shows.
  const more = at(
    s,
    'thread/window/changed',
    changed(
      12,
      [
        { id: 'tail', older: cont(pos('g0000')), newer: end },
        { id: 'q:hit', older: cont(pos('a1')), newer: cont(pos('a3')) },
        { id: 'q:z', older: cont(pos('z8')), newer: cont(pos('z9')) },
      ],
      [{ range: 'q:z', units: [unit('z8', 8), unit('z9', 9)] }]
    )
  );
  assert.deepEqual(
    state(more).transcriptViews.map((view) => ids(view.items)),
    [
      ['a1', 'a2', 'a3'],
      ['z8', 'z9'],
    ]
  );
  // The moves sent say who stands where: the second reader's page keeps the first one's stretch. The core gave a
  // thousand rows of the tail; it has grown past twice that since.
  const client = fakeClient(snapshot(many.slice(0, 1_000)));
  const sent = client as unknown as ProtocolClient<SessionFold>;
  await keepTranscriptWindow(sent, 't');
  client.fold = more;
  void moveTranscriptWindow(sent, 't', { kind: 'read', first: 'a1', last: 'a3', reader: 'left' }).catch(
    () => undefined
  );
  await settled();
  for (const version of [13, 14]) {
    client.land({ ...more, held: { ...more.held!, version } });
    await settled();
  }
  // The tail, past its bound and with no reader off its end, is read anew beside the stretch a reader stands in.
  assert.deepEqual(retained(client.wants[0]!), ['q:hit']);
  void moveTranscriptWindow(sent, 't', { kind: 'read', first: 'z8', last: 'z9', reader: 'right' }).catch(
    () => undefined
  );
  await settled();
  // The second reader's page keeps the first one's stretch, its own and the tail the core gave.
  assert.deepEqual(retained(client.wants.at(-1)!)?.sort(), ['q:hit', 'q:z', 'tail']);
});

test('aborted or withdrawn provisional tool calls are removed on positioned and non-positioned folds without dropping committed ones', () => {
  // 1. Positioned fold: withdrawn item/completed removes provisional row immediately; turn/completed strips leftovers while keeping committed units.
  let posFold = snapshot([unit('r1', 10)]);
  posFold = at(posFold, 'item/started', {
    turnId: 't1',
    item: call('call:aborted', { status: 'inProgress', ext: { provisional: true } }),
  });
  posFold = at(posFold, 'item/started', {
    turnId: 't1',
    item: call('call:leftover', { status: 'inProgress', ext: { provisional: true } }),
  });
  posFold = at(posFold, 'item/started', {
    turnId: 't1',
    item: call('call:committed', { status: 'inProgress', ext: { provisional: true } }),
  });
  assert.deepEqual(ids(posFold.items), ['r1', 'call:aborted', 'call:leftover', 'call:committed']);

  // Commit call:committed as a stored unit; it must survive turn/completed.
  posFold = insert(
    posFold,
    { position: pos('u-commit'), ordinal: 20, items: [call('call:committed', { status: 'completed' })] },
    'r1'
  );
  // Withdraw call:aborted explicitly via item/completed { ext: { withdrawn: true } }.
  posFold = at(posFold, 'item/completed', {
    turnId: 't1',
    item: call('call:aborted', { status: 'interrupted', ext: { withdrawn: true } }),
  });
  assert.deepEqual(ids(posFold.items), ['r1', 'call:committed', 'call:leftover']);
  // turn/completed clears remaining uncommitted provisional call:leftover from loose.
  posFold = at(posFold, 'turn/completed', { turnId: 't1' });
  assert.deepEqual(ids(posFold.items), ['r1', 'call:committed']);
  assert.deepEqual(ids(posFold.loose ?? []), []);

  // 2. Non-positioned fold: same cleanup on withdrawn item/completed and turn/completed.
  let flatFold = sessionReducer.initial({
    thread: { id: 't-flat' },
    state: {},
    items: [reply('r1'), call('call:snap', { status: 'inProgress', ext: { provisional: true } })],
  } as unknown as Json);
  flatFold = at(flatFold, 'item/started', {
    turnId: 't2',
    item: call('call:aborted2', { status: 'inProgress', ext: { provisional: true } }),
  });
  flatFold = at(flatFold, 'item/started', {
    turnId: 't2',
    item: call('call:committed2', { status: 'inProgress', ext: { provisional: true } }),
  });
  flatFold = at(flatFold, 'item/completed', {
    turnId: 't2',
    item: call('call:committed2', { status: 'completed' }),
  });
  flatFold = at(flatFold, 'item/completed', {
    turnId: 't2',
    item: call('call:aborted2', { status: 'interrupted', ext: { withdrawn: true } }),
  });
  assert.deepEqual(ids(flatFold.items), ['r1', 'call:snap', 'call:committed2']);
  flatFold = at(flatFold, 'turn/completed', { turnId: 't2' });
  assert.deepEqual(ids(flatFold.items), ['r1', 'call:committed2']);
  assert.ok(!flatFold.coreItems?.includes('call:aborted2'));
  assert.ok(!flatFold.coreItems?.includes('call:snap'));
});
