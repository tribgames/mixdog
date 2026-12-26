// The thinking a model is at is published as it grows (`streamingThought`) and becomes a row of the transcript when it ends,
// for a fold of a positioned window and of none alike. Inputs are inline.
import assert from 'node:assert/strict';
import { test } from 'node:test';
import type { Json } from '../src/api.ts';
import { textDigest } from '../src/rows/cut-output.ts';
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
const cut = (id: string, whole: string, kept: number): O =>
  thinking(id, [whole.slice(0, kept)], {
    at: 5,
    ext: {
      remoteOutputTruncated: Array.from(whole).length,
      remoteOutputOnRequest: true,
      remoteOutputDigest: textDigest(whole),
    },
  });

// The same text and mark as in tool_output_cut.rs.
test("a text's digest is the one the core says of it", () => {
  assert.equal(textDigest('So: 생각 🙂'), '47dc664246629386');
});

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

  test(`a thought begun after a text stands after it, and the text after it after both (a fold ${name})`, () => {
    const says = (s: SessionFold, id: string, delta: string): SessionFold =>
      at(s, 'item/agentMessage/delta', { turnId, itemId: id, delta });
    const order = (s: SessionFold): unknown[] => {
      const { items, streamingThought, streamingPartial } = state(s);
      const live = streamingPartial ? [streamingPartial.id] : [];
      return [...items.slice(1).map((row: O) => row.id), ...live, ...(streamingThought ? [streamingThought.id] : [])];
    };
    const said = says(opened(), 'm1', 'Reading.');
    const thinking1 = thinks(said, 'r1', 'So');
    assert.equal(state(thinking1).streamingPartial ?? null, null, 'the text before it streams no more');
    assert.equal(rows(thinking1).at(-1)?.[2], 'Reading.');
    const ended = at(thinking1, 'item/completed', { turnId, item: thinking('r1', ['So']) });
    const goesOn = says(ended, 'm2', 'Done.');
    assert.deepEqual(order(thinking1), ['m1', 'r1']);
    assert.deepEqual(order(ended), ['m1', 'r1']);
    assert.deepEqual(order(goesOn), ['m1', 'r1', 'm2']);

    const text = { type: 'agentMessage', id: 'm1', text: 'Reading.', meta: { status: 'inProgress', turnId } };
    const read = opened([text, thinking('r1', ['So'], { status: 'inProgress', turnId })]);
    assert.deepEqual(order(read), ['m1', 'r1'], 'read while the thought streams');

    const older = says(ended, 'm1', ' And on.');
    assert.deepEqual(order(older), ['r1', 'm1'], 'an older core goes on with the text it began: one row of it');
    assert.equal(state(older).streamingPartial.text, 'Reading. And on.');
  });

  test(`words that come late join the thought begun before the text, which goes on whole (a fold ${name})`, () => {
    const says = (s: SessionFold, delta: string): SessionFold =>
      at(s, 'item/agentMessage/delta', { turnId, itemId: 'm1', delta });
    const settled = (s: SessionFold): unknown[] =>
      rows(s)
        .slice(1)
        .map(([, id, text]) => [id, text]);
    const late = (s: SessionFold): SessionFold =>
      at(s, 'item/reasoning/textDelta', { turnId, itemId: 'r1', delta: 'So' });
    const read = opened([
      thinking('r1', [], { status: 'inProgress', turnId }),
      { type: 'agentMessage', id: 'm1', text: 'Read', meta: { status: 'inProgress', turnId } },
    ]);
    for (const begun of [says(thinks(opened(), 'r1'), 'Read'), read]) {
      assert.equal(state(late(begun)).streamingPartial?.text, 'Read', 'the text is not over');
      const told = says(late(begun), 'ing.');
      assert.deepEqual(settled(told), [], 'neither is over');
      assert.equal(state(told).streamingThought.text, 'So');
      assert.equal(state(told).streamingPartial.text, 'Reading.');
      const ended = at(told, 'item/completed', { turnId, item: thinking('r1', ['So'], { at: 5 }) });
      assert.deepEqual(settled(ended), [['r1', 'So']]);
      assert.equal(state(ended).streamingPartial.text, 'Reading.');
      const text = { type: 'agentMessage', id: 'm1', text: 'Reading.', meta: {} };
      const over = at(ended, 'item/completed', { turnId, item: text });
      assert.deepEqual(settled(over), [
        ['r1', 'So'],
        ['m1', 'Reading.'],
      ]);
    }
  });

  test(`a thought whose words are kept from the reader is a row that says how long it took (a fold ${name})`, () => {
    const item = thinking('r1', [], { at: 5_000, ext: { startedAt: 2_000, redacted: true } });
    const row = state(at(thinks(opened(), 'r1'), 'item/completed', { turnId, item })).items.at(-1);
    assert.deepEqual([row.kind, row.id, row.text], ['thought', 'r1', '']);
    assert.deepEqual([row.redacted, row.startedAt, row.at], [true, 2_000, 5_000]);
  });

  test(`a thought ends with its turn, and one read mid-stream goes on (a fold ${name})`, () => {
    const live = opened([thinking('r1', ['So'], { status: 'inProgress', turnId })]);
    assert.equal(state(live).streamingThought.text, 'So');
    const next = at(live, 'item/reasoning/textDelta', { turnId, itemId: 'r1', delta: ' far.' });
    assert.equal(state(next).streamingThought.text, 'So far.');
    for (const method of ['turn/completed', 'thread/historyReset'])
      assert.equal(state(at(next, method, { turnId })).streamingThought, undefined, method);
  });

  test(`a thought that streamed whole keeps its text when its row comes cut (a fold ${name})`, () => {
    const whole = `A long thought 🙂 ${'word '.repeat(40)}`;
    const live = thinks(opened(), 'r1', whole);
    const ended = at(live, 'item/completed', { turnId, item: cut('r1', whole, 12) });
    const row = state(ended).items.at(-1);
    assert.equal(row.text, whole);
    assert.equal('remoteOutputTruncated' in row, false);
    const other = at(opened(), 'item/completed', { turnId, item: cut('r1', whole, 12) });
    assert.equal(state(other).items.at(-1).text, whole.slice(0, 12), 'a reader that never held it shows the cut');
    assert.equal(state(other).items.at(-1).remoteOutputOnRequest, true);
    // The value taken out of what is stored is as long as its mark: length and beginning are the same, the text is not.
    const secret = whole.replace('word word ', 'hunter2abc');
    const redacted = whole.replace('word word ', '[redacted]');
    assert.equal(redacted.length, secret.length);
    const told = at(thinks(opened(), 'r1', secret), 'item/completed', { turnId, item: cut('r1', redacted, 12) });
    assert.equal(state(told).items.at(-1).text, redacted.slice(0, 12), 'what was redacted is not brought back');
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

test('a record told alone ends the thought it holds, with the text it streamed', () => {
  const whole = `${'word '.repeat(40)}end`;
  const live = thinks(folds.positioned!(), 'r1', whole);
  const unit = { position: pos('m1'), ordinal: 2, items: [cut('r1', whole, 12)] };
  const stored = at(live, 'thread/transcript/changed', { lineage: 1, change: { op: 'insert', unit } });
  assert.equal(state(stored).streamingThought, undefined);
  assert.deepEqual(rows(stored).at(-1), ['thought', 'r1', whole]);
});
