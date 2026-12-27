// The thinking a model is at is published as it grows (`streamingThought`) and becomes a row of the transcript when it ends,
// for a fold of a positioned window and of none alike. Inputs are inline.
import assert from 'node:assert/strict';
import { test } from 'node:test';
import type { Json } from '../src/api.ts';
import { desktopSessionState, sessionReducer } from '../src/session-state.ts';
import type { SessionFold } from '../src/session-state.ts';
import { at, end, pos } from './positioned-fixtures.ts';

type O = Record<string, any>;
const turnId = 'turn1';
const user: O = { type: 'userMessage', id: 'prompt', content: [{ type: 'text', text: 'prompt' }], meta: {} };
const thinking = (id: string, content: string[] = [], meta: O = {}): O => ({
  type: 'reasoning',
  id,
  summary: [],
  content,
  meta,
});
const folds: Record<string, (items?: O[]) => SessionFold> = {
  positioned: (items = []) =>
    sessionReducer.initial({
      thread: { id: 't' },
      state: {},
      items,
      hasOlder: false,
      window: {
        windowVersion: 1,
        lineage: 1,
        ranges: [{ id: 'tail', older: end, newer: end }],
        added: [{ range: 'tail', units: [{ position: pos('prompt'), ordinal: 1, items: [user] }] }],
        followTail: true,
      },
    } as unknown as Json),
  'of no window': (items = []) =>
    sessionReducer.initial({
      thread: { id: 't' },
      state: {},
      items: [user, ...items],
      hasOlder: false,
    } as unknown as Json),
};
const state = (s: SessionFold): O => desktopSessionState(s, []) as O;
const rows = (s: SessionFold): unknown[][] => state(s).items.map((row: O) => [row.kind, row.id, row.text]);
const thinks = (s: SessionFold, id: string, ...deltas: string[]): SessionFold =>
  deltas.reduce(
    (fold, delta) => at(fold, 'item/reasoning/textDelta', { turnId, itemId: id, delta }),
    at(s, 'item/started', { turnId, item: thinking(id) })
  );

for (const [name, opened] of Object.entries(folds)) {
  test(`a thought is published as it grows and is a row once it ends (a fold ${name})`, () => {
    const begun = thinks(opened(), 'r1');
    assert.equal(state(begun).streamingThought, undefined, 'a provider that tells nothing shows nothing');
    const grown = thinks(opened(), 'r1', '**Look', 'ing**\n\n', 'I read.');
    assert.deepEqual(state(grown).streamingThought, {
      kind: 'thought',
      id: 'r1',
      text: '**Looking**\n\nI read.',
      streaming: true,
      turnId,
    });
    assert.equal(rows(grown).length, 1);
    const ended = at(grown, 'item/completed', { turnId, item: thinking('r1', ['**Looking**\n\nI read.']) });
    assert.equal(state(ended).streamingThought, undefined);
    assert.deepEqual(rows(ended).at(-1), ['thought', 'r1', '**Looking**\n\nI read.']);
    const blank = at(begun, 'item/completed', { turnId, item: thinking('r1') });
    assert.equal(rows(blank).length, 1, 'thinking with no word has no row');
    assert.equal(blank.thought ?? null, null);
  });

}

test('a window opened among the texts, calls and thoughts of a reply shows them in order, and once as its record comes', () => {
  const text = (id: string, said: string, meta: O = {}): O => ({ type: 'agentMessage', id, text: said, meta });
  const thought = thinking('r1', ['So'], { at: 5 });
  const call = (id: string, ext: O = {}): O => ({
    type: 'toolCall',
    id,
    name: 'read',
    input: {},
    run: { callId: id, count: 1, completedCount: 0, live: true },
    meta: { status: 'inProgress', ext },
  });
  const read = folds.positioned!([
    text('m1', 'Reading.'),
    call('c1', { provisional: true }),
    call('c2', { provisional: true }),
    thought,
    call('c3', { provisional: true }),
    text('m2', 'Do', { status: 'inProgress', turnId }),
  ]);
  const ids = (s: SessionFold): unknown[] =>
    rows(s)
      .slice(1)
      .map((row) => row[1]);
  assert.deepEqual(ids(read), ['m1', 'c1', 'r1', 'c3'], 'calls in a row are one card');
  assert.equal(state(read).streamingPartial.id, 'm2');
  const unit = {
    position: pos('m1'),
    ordinal: 2,
    items: [text('m1', 'Reading.'), call('c1'), call('c2'), thought, call('c3'), text('m2', 'Done.')],
  };
  const stored = at(read, 'thread/transcript/changed', { lineage: 1, change: { op: 'insert', unit } });
  assert.deepEqual(ids(stored), ['m1', 'c1', 'r1', 'c3', 'm2']);
  assert.equal(rows(at(read, 'turn/completed', { turnId })).at(-1)?.[1], 'r1', 'a text no record came for goes');
});
