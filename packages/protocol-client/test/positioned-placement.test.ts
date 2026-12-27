// The rows a positioned fold shows around a turn's end and a compaction are a function of what it holds: the stored
// units in their order, then the rows no record shows yet. Inputs are inline, in the shapes the core's frames carry.
import assert from 'node:assert/strict';
import { test } from 'node:test';
import type { Json } from '../src/api.ts';
import * as state from '../src/session-state.ts';
import type { SessionFold } from '../src/session-state.ts';
import { countFoldWork } from '../src/positioned.ts';
import { at, cont, end, pos } from './positioned-fixtures.ts';

const { sessionReducer, desktopSessionState } = state;

type O = Record<string, any>;

const ext = (id: string, more: O = {}) => ({ historyPosition: pos(id), ...more });
const call = (id: string, more: O = {}) => ({
  type: 'toolCall',
  id,
  name: 'read',
  input: { path: `${id}.rs` },
  run: { callId: id, result: 'ok' },
  meta: { status: 'completed', ext: ext(id, more) },
});
const reply = (id: string) => ({ type: 'agentMessage', id, text: id, meta: { ext: ext(id) } });
const storedEnd = (of: string) => ({
  type: 'turnEnd',
  id: `${of}:2`,
  status: 'done',
  elapsedMs: 1_000,
  finalAssistantId: of,
  meta: { at: 2_000, ext: ext(of, { attemptId: `att-${of}` }) },
});
const unit = (...items: O[]) => ({ position: pos(items[0]!.id), items });
const finished = (of: string) => unit(reply(of), storedEnd(of));
const ids = (s: SessionFold) => s.items.map((row) => row.id);
const insert = (s: SessionFold, after: string, u: O) =>
  at(s, 'thread/transcript/changed', { lineage: 1, change: { op: 'insert', after: pos(after), unit: u } });
const replace = (s: SessionFold, u: O) =>
  at(s, 'thread/transcript/changed', { lineage: 1, change: { op: 'replace', unit: u } });
const snapshot = (units: O[], loose: O[] = [], older: string | null = null) =>
  sessionReducer.initial({
    thread: { id: 't' },
    state: {},
    items: loose,
    hasOlder: older !== null,
    window: {
      windowVersion: 10,
      lineage: 1,
      ranges: [{ id: 'tail', older: older === null ? end : cont(pos(older)), newer: end }],
      added: [{ range: 'tail', units }],
      followTail: true,
    },
  } as unknown as Json);

test('a frame at the tail places what it changed: the rows laid out do not grow with the rows held', () => {
  /** What a turn's last frames cost on a window of `records` records: rows laid out, and entries copied or walked. */
  const cost = (records: number): { placed: number[]; copied: number[]; merged: number[] } => {
    const units: O[] = [];
    for (let n = 0; n < records; n += 1) units.push(n % 4 === 0 ? unit(reply(`a${n}`)) : unit(call(`t${n}`)));
    let s = snapshot(units);
    desktopSessionState(s, []);
    const last = units.at(-1)!.items[0].id as string;
    const spent = { placed: [] as number[], copied: [] as number[], merged: [] as number[] };
    const frame = (next: () => SessionFold) => {
      const work = { placed: 0, copied: 0, merged: 0 };
      countFoldWork(work);
      s = next();
      desktopSessionState(s, []);
      countFoldWork(null);
      spent.placed.push(work.placed);
      spent.copied.push(work.copied);
      spent.merged.push(work.merged);
    };
    // The running turn: a call in progress, a record stored at the tail, that record read again, the turn's end.
    frame(() =>
      at(s, 'item/started', {
        turnId: 'turn',
        item: { type: 'toolCall', id: 'live', name: 'read', input: {}, meta: {} },
      })
    );
    frame(() => insert(s, last, unit(call('live'))));
    frame(() => replace(s, unit(call('live', { archived: true }))));
    frame(() => insert(s, 'live', finished('fin')));
    frame(() =>
      at(s, 'item/started', {
        turnId: 'next',
        item: { type: 'toolCall', id: 'more', name: 'read', input: {}, meta: {} },
      })
    );
    assert.deepEqual(ids(s).slice(-4), ['live', 'fin', 'fin:2', 'more']);
    assert.equal(s.items.length, records + 4);
    // A record far from the end read again (a compaction reads every one): the same rows, told anew.
    frame(() => replace(s, unit(call('t50', { archived: true }))));
    frame(() => replace(s, unit(reply('a48'))));
    return spent;
  };
  const small = cost(100);
  const large = cost(1_600);
  assert.deepEqual(large.placed, small.placed);
  assert.ok(
    small.placed.every((rows) => rows > 0 && rows < 16),
    `${small.placed}`
  );
  // The merge reads the rows that changed and those up to the marks around them, wherever in the window they are: a
  // record read again in the middle costs what one at the end does, at any size.
  assert.deepEqual(large.merged, small.merged);
  assert.ok(
    small.merged.every((rows) => rows < 16),
    `${small.merged}`
  );
  // What stays linear in the rows held are whole-array copies (the row list, the merged list, the tail's positions on
  // an insert, the id index when first read): counted, at most four of them a frame, and two for a record read again.
  assert.ok(
    large.copied.every((entries) => entries <= 4 * 1_606 + 128),
    `${large.copied}`
  );
  assert.ok(
    small.copied.every((entries) => entries <= 4 * 106 + 128),
    `${small.copied}`
  );
  assert.ok(
    large.copied.slice(-2).every((entries) => entries <= 2 * 1_606 + 128),
    `${large.copied.slice(-2)}`
  );
});
