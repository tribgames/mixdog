// A response streams several texts, and the core tells a positioned subscription no row for one that has ended: its record
// brings it. Until then the text stays a row where the record will have it, and it goes with whatever ends it otherwise.
// Inputs are inline.
import assert from 'node:assert/strict';
import { test } from 'node:test';
import type { Json } from '../src/api.ts';
import { desktopSessionState, sessionReducer } from '../src/session-state.ts';
import type { SessionFold } from '../src/session-state.ts';
import { at, end, pos } from './positioned-fixtures.ts';

type O = Record<string, any>;
const turnId = 'turn1';
const user = (id: string): O => ({ type: 'userMessage', id, content: [{ type: 'text', text: id }], meta: {} });
const text = (id: string, said = `${id} says this.`): O => ({ type: 'agentMessage', id, text: said, meta: { at: 5 } });
const call = (id: string): O => ({
  type: 'toolCall',
  id: `call:${id}`,
  name: 'shell',
  input: { command: id },
  run: { callId: id, count: 1, completedCount: 0 },
  meta: {},
});
const inProgress = (item: O, ext: O = {}): O => ({ ...item, meta: { status: 'inProgress', ext } });

const opened = (items: O[] = []): SessionFold =>
  sessionReducer.initial({
    thread: { id: 't' },
    state: {},
    items,
    hasOlder: false,
    window: {
      windowVersion: 1,
      lineage: 1,
      ranges: [{ id: 'tail', older: end, newer: end }],
      added: [{ range: 'tail', units: [{ position: pos('prompt'), ordinal: 1, items: [user('prompt')] }] }],
      followTail: true,
    },
  } as unknown as Json);
const unpositioned = (): SessionFold =>
  sessionReducer.initial({ thread: { id: 't' }, state: {}, items: [user('prompt')], hasOlder: false } as never);

const says = (s: SessionFold, id: string, said = `${id} says this.`): SessionFold => {
  const begun = at(s, 'item/started', { turnId, item: inProgress(text(id, '')) });
  const cut = said.length >> 1;
  const half = at(begun, 'item/agentMessage/delta', { itemId: id, delta: said.slice(0, cut) });
  return at(half, 'item/agentMessage/delta', { itemId: id, delta: said.slice(cut) });
};
const starts = (s: SessionFold, id: string): SessionFold =>
  at(s, 'item/started', { turnId, item: inProgress(call(id), { provisional: true }) });
/** Plays texts and calls in the order named: a call's name begins with `c`. */
const plays = (s: SessionFold, ...names: string[]): SessionFold =>
  names.reduce((fold, name) => (name.startsWith('c') ? starts(fold, name) : says(fold, name)), s);
let ordinal = 10;
/** A stored record as the core tells it. `texts`: the streamed texts it took and shows no row of. */
const unit = (position: string, items: O[], texts: string[] = []): O => ({
  position: pos(position),
  ordinal: ordinal++,
  items,
  ...(texts.length ? { texts } : {}),
});
const stores = (s: SessionFold, position: string, items: O[], texts: string[] = [], op = 'insert'): SessionFold =>
  at(s, 'thread/transcript/changed', { lineage: 1, change: { op, unit: unit(position, items, texts) } });

const rowsOf = (s: SessionFold): O[] => (desktopSessionState(s, []) as O).items;
const live = (s: SessionFold): O | undefined => {
  const { streamingTail, streamingPartial } = desktopSessionState(s, []) as O;
  return streamingTail ?? streamingPartial?.tail;
};
/** The rows drawn, oldest first, the live text where it is drawn: right after the row it follows. */
const drawn = (s: SessionFold): string[] => {
  const ids = rowsOf(s).map((row) => row.id as string);
  const tail = live(s);
  if (tail) ids.splice(ids.indexOf(tail.follows) + 1, 0, tail.id);
  return ids;
};
const textIn = (s: SessionFold, id: string) => rowsOf(s).find((row) => row.id === id)?.text;

for (const [label, names] of [
  ['one text after another', ['a', 'b']],
  ['a text on each side of a call', ['a', 'c1', 'b']],
  ['texts and calls in turns', ['a', 'b', 'c1', 'c2', 'd', 'e', 'c3', 'f']],
  ['a call first', ['c1', 'a', 'b', 'c2']],
] as const)
  test(`${label}: every text stays, in the order its record will have, and the record changes no row's place`, () => {
    let s = opened();
    for (const [n, name] of names.entries()) {
      s = plays(s, name);
      const shown = names.slice(0, n + 1).map((id) => (id.startsWith('c') ? `call:${id}` : id));
      assert.deepEqual(drawn(s), ['prompt', ...shown], `after ${name}`);
      const texts = names.slice(0, n + 1).filter((id) => !id.startsWith('c'));
      assert.equal(live(s)?.id, texts.at(-1), 'the live text is the one streaming now');
      for (const id of texts.slice(0, -1)) assert.equal(textIn(s, id), `${id} says this.`);
    }
    const before = drawn(s);
    s = stores(
      s,
      'm1',
      names.map((name) => (name.startsWith('c') ? call(name) : text(name)))
    );
    assert.deepEqual(drawn(s), before);
    assert.equal(live(s), undefined);
    assert.deepEqual(s.loose, [], 'the record holds every row');
  });

test('a text of only whitespace is held as no row', () => {
  const s = says(says(opened(), 'a', ' \n'), 'b');
  assert.deepEqual(drawn(s), ['prompt', 'b']);
});

/** What ends a text without a record of its own, after a, b, call 1 and d: the rows left. */
const ENDS: Record<string, [(s: SessionFold) => SessionFold, string[]]> = {
  'the turn ends with nothing stored': [(s) => at(s, 'turn/completed', { turnId }), ['prompt']],
  'another turn starts': [(s) => at(s, 'turn/started', { turnId: 'turn2' }), ['prompt']],
  'the history is rewound': [
    (s) => at(s, 'thread/historyReset', { reason: 'rewind', fromItemId: 'prompt', hasOlder: false }),
    ['prompt'],
  ],
  'the history is cleared': [(s) => at(s, 'thread/historyReset', { reason: 'clear', hasOlder: false }), []],
  'a snapshot does not list it': [() => opened([inProgress(text('d'))]), ['prompt', 'd']],
  'the core withdraws it': [
    (s) => at(s, 'item/completed', { turnId, item: { ...text('a'), meta: { ext: { withdrawn: true } } } }),
    ['prompt', 'b', 'call:c1', 'd'],
  ],
  'it completes with no text': [
    (s) => at(s, 'item/completed', { turnId, item: text('a', '') }),
    ['prompt', 'b', 'call:c1', 'd'],
  ],
  'the message is stored without it': [
    (s) => stores(s, 'm1', [text('a'), call('c1'), text('d')], ['b']),
    ['prompt', 'a', 'call:c1', 'd'],
  ],
  'the message is stored as one row of other words': [
    (s) => stores(s, 'm1', [text('a', 'a says ***. b says ***. d says ***.'), call('c1')], ['b', 'd']),
    ['prompt', 'a', 'call:c1'],
  ],
  'the message is stored with no text': [(s) => stores(s, 'm1', [call('c1')], ['a', 'b', 'd']), ['prompt', 'call:c1']],
  'each text is stored with other words': [
    (s) => stores(s, 'm1', [text('a', 'A.'), text('b', 'B.'), call('c1'), text('d', 'D.')]),
    ['prompt', 'a', 'b', 'call:c1', 'd'],
  ],
};
for (const [label, [ends, left]] of Object.entries(ENDS))
  test(`${label}: no text is left behind or shown twice`, () => {
    const s = ends(plays(opened(), 'a', 'b', 'c1', 'd'));
    assert.deepEqual(drawn(s), left);
  });

test('a message stored as one redacted row takes the text still live, and the next text brings none of it back', () => {
  let s = stores(plays(opened(), 'a', 'c1', 'b'), 'm1', [text('a', 'a says ***. b says ***.'), call('c1')], ['b']);
  assert.deepEqual(drawn(s), ['prompt', 'a', 'call:c1']);
  assert.equal(live(s), undefined);
  s = plays(s, 'd', 'e');
  assert.deepEqual(drawn(s), ['prompt', 'a', 'call:c1', 'd', 'e']);
});

test('a live text of only whitespace goes with its message, which shows no row of it', () => {
  const s = says(plays(opened(), 'a', 'c1'), 'b', ' ');
  assert.equal(s.live?.id, 'b');
  assert.equal(stores(s, 'm1', [text('a'), call('c1')], ['b']).live, null);
});

test('a failed attempt stores its texts one by one, redacted or not: each stays until its own record', () => {
  for (const said of [undefined, 'It says ***.']) {
    let s = plays(opened(), 'a', 'b', 'd');
    for (const id of ['a', 'b', 'd']) {
      s = stores(s, id, [text(id, said)]);
      assert.deepEqual(drawn(s), ['prompt', 'a', 'b', 'd'], `once ${id} is stored`);
    }
  }
});

test('a record of the response before, whatever its words, takes no text of the one streaming now', () => {
  const shown = ['prompt', 'a', 'call:c1', 'b', 'e', 'd'];
  // The live text is so far a word the late record says too.
  const s = says(plays(opened(), 'a', 'c1', 'b', 'e'), 'd', 'a');
  for (const [record, items, texts] of [
    ['m1', [text('a', 'a says ***. b says this.'), call('c1')], ['x']],
    ['a', [text('a', 'a says ***. b says this.')], []],
  ] as const) {
    const late = stores(s, record, [...items], [...texts]);
    assert.deepEqual(drawn(late), shown, record);
    assert.equal(live(late)?.id, 'd');
  }
});

test('from a core that names no text, one its message left out stays until the turn ends, and no longer', () => {
  const s = stores(plays(opened(), 'a', 'c1', 'b', 'd'), 'm1', [text('a', 'a says ***. b says ***.'), call('c1')]);
  assert.deepEqual(drawn(s), ['prompt', 'a', 'call:c1', 'b', 'd']);
  assert.deepEqual(drawn(at(s, 'turn/completed', { turnId })), ['prompt', 'a', 'call:c1']);
  assert.deepEqual(drawn(at(s, 'turn/started', { turnId: 'turn2' })), ['prompt', 'a', 'call:c1']);
});

test('a window that holds the message takes its texts, held and live', () => {
  const said = [text('a', 'a says ***. b says ***.'), call('c1')];
  const ranges = [{ id: 'tail', older: end, newer: end }];
  const window = (texts: string[]) => ({
    windowVersion: 2,
    lineage: 1,
    ranges,
    added: [{ range: 'tail', units: [unit('prompt', [user('prompt')]), unit('m1', said, texts)] }],
    followTail: true,
  });
  const s = at(plays(opened(), 'a', 'c1', 'b', 'd'), 'thread/window/changed', window(['b', 'd']));
  assert.deepEqual(drawn(s), ['prompt', 'a', 'call:c1']);
  const next = at(plays(opened(), 'a', 'c1', 'b', 'd'), 'thread/window/changed', window(['b']));
  assert.deepEqual(drawn(next), ['prompt', 'a', 'call:c1', 'd']);
  const items = [inProgress(text('b')), inProgress(text('d'))];
  const snapshot = { thread: { id: 't' }, state: {}, items, hasOlder: false, window: window(['b']) };
  const reopened = sessionReducer.initial(snapshot as unknown as Json);
  assert.deepEqual(drawn(reopened), ['prompt', 'a', 'call:c1', 'd']);
  assert.equal(live(reopened)?.id, 'd');
});

for (const [label, fold] of [
  ['a positioned fold', opened],
  ['a fold of no window', unpositioned],
] as const)
  test(`${label}: a live text keeps its place above the calls after it when the call it followed is withdrawn`, () => {
    const gone = (s: SessionFold, id: string) =>
      at(s, 'item/completed', { turnId, item: { ...call(id), meta: { ext: { withdrawn: true } } } });
    assert.deepEqual(drawn(gone(plays(fold(), 'c1', 'a', 'c2'), 'c1')), ['prompt', 'a', 'call:c2']);
    let s = gone(plays(fold(), 'a', 'c1', 'c2', 'b', 'c3'), 'c2');
    assert.deepEqual(drawn(s), ['prompt', 'a', 'call:c1', 'b', 'call:c3']);
    s = gone(s, 'c1');
    assert.deepEqual(drawn(s), ['prompt', 'a', 'b', 'call:c3']);
    assert.deepEqual(drawn(says(s, 'd')), ['prompt', 'a', 'b', 'call:c3', 'd']);
  });

test('a record that comes late, or is another’s, takes no text of the response streaming now', () => {
  let s = plays(opened(), 'a', 'c1', 'b', 'd', 'c2', 'e');
  const shown = ['prompt', 'a', 'call:c1', 'b', 'd', 'call:c2', 'e'];
  s = stores(s, 'm1', [text('a'), call('c1')]);
  assert.deepEqual(drawn(s), shown);
  s = stores(s, 'm1', [text('a'), { ...call('c1'), output: 'ok' }], [], 'replace');
  assert.deepEqual(drawn(s), shown);
  s = stores(s, 'steer', [user('steer')]);
  assert.deepEqual(drawn(s), ['prompt', 'a', 'call:c1', 'steer', 'b', 'd', 'call:c2', 'e']);
});

test('a snapshot that lists two texts in progress shows both, the last one live', () => {
  const s = opened([inProgress(text('a')), inProgress(call('c1'), { provisional: true }), inProgress(text('b'))]);
  assert.deepEqual(drawn(s), ['prompt', 'a', 'call:c1', 'b']);
  assert.equal(live(s)?.id, 'b');
  assert.deepEqual(drawn(at(s, 'turn/completed', { turnId })), ['prompt']);
});

test('a core that tells the end of each text leaves one row of it', () => {
  let s = plays(opened(), 'a', 'b');
  s = at(s, 'item/completed', { turnId, item: text('a') });
  assert.deepEqual(drawn(s), ['prompt', 'a', 'b']);
  s = stores(s, 'm1', [text('a'), text('b')]);
  assert.deepEqual(drawn(s), ['prompt', 'a', 'b']);
});

test('a fold of no window holds a text whose end is told late, and lets it go with the turn, a rewind or its withdrawal', () => {
  const s = plays(unpositioned(), 'a', 'c1', 'b', 'd');
  assert.deepEqual(drawn(s), ['prompt', 'a', 'call:c1', 'b', 'd']);
  let told = at(s, 'item/completed', { turnId, item: text('a') });
  told = at(told, 'item/completed', { turnId, item: text('b') });
  assert.deepEqual(drawn(told), ['prompt', 'a', 'call:c1', 'b', 'd']);
  assert.deepEqual(drawn(at(told, 'turn/completed', { turnId })), ['prompt', 'a', 'b'], 'the texts told are its rows');
  assert.deepEqual(drawn(at(s, 'turn/completed', { turnId })), ['prompt']);
  const rewound = at(s, 'thread/historyReset', { reason: 'rewind', fromItemId: 'prompt', hasOlder: false });
  assert.deepEqual(drawn(rewound), ['prompt']);
  assert.deepEqual(drawn(at(s, 'item/completed', { turnId, item: text('a', '') })), ['prompt', 'call:c1', 'b', 'd']);
});

test('a fold of no window lets go of the texts a message took and tells no row of, and of no other', () => {
  let s = plays(unpositioned(), 'a', 'c1', 'b', 'e', 'd');
  s = at(s, 'item/completed', { turnId, item: text('b') });
  const told = { turnId, item: text('a', 'a says ***. b says ***.'), texts: ['b', 'd'] };
  assert.deepEqual(drawn(at(s, 'item/completed', told)), ['prompt', 'a', 'call:c1', 'e']);
  assert.deepEqual(drawn(at(s, 'item/completed', { ...told, texts: ['b'] })), ['prompt', 'a', 'call:c1', 'e', 'd']);
  assert.deepEqual(drawn(at(s, 'item/completed', { ...told, texts: undefined })), [
    'prompt',
    'a',
    'call:c1',
    'b',
    'e',
    'd',
  ]);
});
