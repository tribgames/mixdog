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
const rows = (s: SessionFold): O[] => state(s).items.map((row: O) => [row.kind, row.id, row.text]);
const thinks = (s: SessionFold, id: string, ...deltas: string[]): SessionFold =>
  deltas.reduce(
    (fold, delta) => at(fold, 'item/reasoning/textDelta', { turnId, itemId: id, delta }),
    at(s, 'item/started', { turnId, item: thinking(id) })
  );
const cut = (id: string, whole: string, kept: number): O =>
  thinking(id, [whole.slice(0, kept)], {
    at: 5,
    ext: { remoteOutputTruncated: Array.from(whole).length, remoteOutputOnRequest: true },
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
  });
}

test('a record told alone ends the thought it holds, with the text it streamed', () => {
  const whole = `${'word '.repeat(40)}end`;
  const live = thinks(folds.positioned!(), 'r1', whole);
  const unit = { position: pos('m1'), ordinal: 2, items: [cut('r1', whole, 12)] };
  const stored = at(live, 'thread/transcript/changed', { lineage: 1, change: { op: 'insert', unit } });
  assert.equal(state(stored).streamingThought, undefined);
  assert.deepEqual(rows(stored).at(-1), ['thought', 'r1', whole]);
});
