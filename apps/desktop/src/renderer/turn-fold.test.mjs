import test from 'node:test';
import assert from 'node:assert/strict';

import { transcriptTurnKeys } from '../shared/core-src/runtime/shared/transcript-turn-keys.mjs';
import { appendLiveTranscriptRows, projectSettledTranscriptRows } from './transcript-rows.ts';
import {
  createTurnFolder,
  followsWithin,
  handoffsShown,
  shownIndex,
  silentEndsOf,
  wholeIndex,
  wholeRows,
  workSign,
} from './turn-fold.ts';
import { visualizeCardCalls } from './visualize-card-model.ts';

const NONE = new Map();
let clock = 0;
const at = () => (clock += 1_000);
const user = (id, extra) => ({ kind: 'user', id, text: `ask ${id}`, at: at(), ...extra });
const said = (id, text = `words ${id}`) => ({ kind: 'assistant', id, text, at: at() });
const read = (id, extra) => ({
  kind: 'tool',
  id,
  name: 'read',
  args: { file_path: `${id}.ts` },
  result: 'ok',
  startedAt: at(),
  completedAt: at(),
  ...extra,
});
const thought = (id, extra) => ({ kind: 'thought', id, text: `why ${id}`, startedAt: at(), at: at(), ...extra });
const ask = (id) => read(id, { name: 'ask_user', args: { question: 'Which?', options: ['A', 'B'] }, result: 'A' });
const report = (id, name = 'agent') => ({
  kind: 'tool',
  id,
  name,
  args: { type: 'result', status: 'completed', task_id: id, surface: name },
  result: 'done',
  completedCount: 1,
  at: at(),
  startedAt: clock,
  completedAt: clock,
});
const done = (id, extra) => ({ kind: 'turndone', id, status: 'completed', elapsedMs: 720_000, at: at(), ...extra });

function rowsOf(items, { live, failed = [], prior, ...shown } = {}) {
  const settled = projectSettledTranscriptRows({
    sessionKey: 's',
    items,
    turnKeys: transcriptTurnKeys(items),
    failedTurns: new Set(failed),
  });
  return appendLiveTranscriptRows({
    sessionKey: 's',
    settled,
    rest: !live,
    turnRunning: Boolean(live),
    thinking: Boolean(live),
    ...(live && live !== true ? { liveItem: live } : {}),
    prior,
    ...shown,
  });
}

const flags = (row) => `${row.inside ? '|' : ''}${row.made ? '!' : ''}`;
/** The rows as they read: what each shows, `|` inside an open line, `!` only what its calls made. */
const read1 = (row) => {
  if (row._tag === 'TurnGap') return 'gap';
  if (row._tag === 'BandRest') return 'rest';
  if (row._tag === 'Thinking') return row.above ? 'room' : 'band';
  if (row._tag === 'Error') return 'error';
  if (row._tag === 'TurnWork') {
    const parts = [row.line ? 'at work' : 'line'];
    if (row.over) parts.push('over');
    if (row.thoughts) parts.push('thoughts');
    if (row.woke) parts.push(`woke ${row.woke.agent}/${row.woke.shell}/${row.woke.other}`);
    if (row.tools !== undefined) parts.push(`${row.tools}`);
    if (row.open) parts.push('open');
    return parts.join(' ');
  }
  if (row._tag === 'ToolActivity') return `${flags(row)}${(row.steps ?? row.items).map((item) => item.id).join('+')}`;
  return `${flags(row)}${row.item.id}`;
};
const shape = (rows) => rows.filter((row) => row._tag !== 'BandRest').map(read1);
const fold = (rows, input) => createTurnFolder()(rows, { style: 'concise', chosen: NONE, waits: false, ...input });

test('a finished turn is one line over its last words, and opens in order', () => {
  const items = [user('u'), said('a1'), read('t1'), read('t2'), said('a2'), thought('r1'), read('t3'), said('a3')];
  items.push(done('d', { finalAssistantId: 'a3', toolCount: 14 }));
  const rows = rowsOf(items);
  for (const style of ['concise', 'answer']) {
    const shown = fold(rows, { style });
    assert.deepEqual(shape(shown), ['u', 'line 14', 'a3']);
    assert.equal(shown[1].end.id, 'd', 'the line says how long the turn worked');
    assert.equal(shown[2].toolless, true, 'and the reply does not say it again');
  }
  const key = fold(rows)[1].rows[0].key;
  assert.deepEqual(shape(fold(rows, { chosen: new Map([[key, true]]) })), [
    'u',
    'line 14 open',
    '|a1',
    '|t1+t2',
    '|a2',
    '|r1',
    '|t3',
    'a3',
  ]);
  assert.equal(fold(rows, { style: 'full' }), rows, 'and nothing folds in the third style');
});

test('a reply is copied and quoted by the words under the line, and by all of them where all show', () => {
  const items = [user('u'), said('a1'), read('t1'), said('a2'), read('t2'), said('a3'), done('d')];
  const rows = rowsOf(items);
  const copied = (shown) => shown.findLast((row) => row._tag === 'AssistantPart').copyText;
  const open = new Map([[fold(rows)[1].rows[0].key, true]]);
  for (const style of ['concise', 'answer']) {
    assert.equal(copied(fold(rows, { style })), 'words a3');
    assert.equal(copied(fold(rows, { style, chosen: open })), 'words a3', 'opened, the words over the answer are work');
  }
  assert.equal(copied(fold(rows, { style: 'full' })), 'words a1\n\nwords a2\n\nwords a3');
  const plain = rowsOf([user('u'), said('a1'), said('a2'), done('d')]);
  assert.equal(copied(fold(plain)), 'words a1\n\nwords a2', 'without work nothing folds');
  const answers = [user('u'), read('t1'), user('m', { steered: true }), said('a1'), said('a2'), done('d')];
  assert.equal(copied(fold(rowsOf(answers))), 'words a1\n\nwords a2', 'both stand after the line');
});

test('opened, words are known by the calls they led to, which stand under them', () => {
  const edit = read('e1', { name: 'apply_patch', args: { patch: '*** Update File: a.ts' } });
  const items = [
    user('u'),
    said('a1'),
    read('t1'),
    said('a2'),
    thought('r1'),
    read('t2'),
    edit,
    report('b1'),
    said('a3'),
  ];
  items.push(done('d', { finalAssistantId: 'a3', toolCount: 3 }));
  const rows = rowsOf(items);
  const shown = fold(rows, { chosen: new Map([[fold(rows)[1].rows[0].key, true]]) });
  const signs = shown.map((row, index) => {
    if (!row.inside) return '-';
    return followsWithin(row, shown[index - 1]) ? '' : workSign(row, shown[index + 1]);
  });
  assert.deepEqual(
    shape(shown).map((row, index) => `${row} ${signs[index]}`),
    ['u -', 'line 3 open -', '|a1 read', '|t1 ', '|a2 say', '|r1 think', '|t2+e1+b1 ', 'a3 -']
  );
});

test('at work the line stands over the newest words alone, or over none', () => {
  const items = [user('u'), said('a1')];
  assert.deepEqual(shape(fold(rowsOf(items, { live: true }))), ['u', 'a1', 'band'], 'no line before any work');
  items.push(read('t1'), said('a2'));
  const over = fold(rowsOf(items, { live: true }));
  assert.deepEqual(shape(over), ['u', 'at work over', 'a2', 'room']);
  items.push(read('t2', { result: null, completedAt: undefined }));
  const working = fold(rowsOf(items, { live: true }));
  assert.deepEqual(shape(working), ['u', 'at work', 'a2', 'room']);
  assert.equal(working[1].work.items[0].id, 't2', 'it tells of the calls of this stretch alone');
  assert.equal(working[1].key, over[1].key);
  assert.deepEqual(shape(fold(rowsOf(items, { live: true }), { style: 'answer' })), ['u', 'at work']);
  const live = { kind: 'assistant', id: 'a3', text: 'The end.', streaming: true };
  const writing = fold(rowsOf(items, { live }));
  assert.deepEqual(shape(writing), ['u', 'at work over', 'a3', 'room']);
  assert.equal(writing[1].writing, true);
});

test('a turn with no work has no line; one that only thought says how long', () => {
  assert.deepEqual(shape(fold(rowsOf([user('u'), said('a'), done('d')]))), ['u', 'a']);
  const rows = rowsOf([user('u'), thought('r1'), said('a'), done('d')]);
  assert.deepEqual(shape(fold(rows)), ['u', 'line thoughts 0', 'a']);
  const [, line] = fold(rows);
  const open = fold(rows, { chosen: new Map([[line.rows[0].key, true]]) });
  assert.deepEqual(shape(open), ['u', 'line thoughts 0 open', '|r1', 'a']);
  assert.equal(open[2].bare, true, 'one press reads the thought');
});

test('a message sent meanwhile and the words that answer it stand outside, as does a question', () => {
  const items = [user('u'), read('t1'), said('a1'), read('t2'), user('m', { steered: true }), said('a2'), read('t3')];
  items.push(said('a3'), done('d', { toolCount: 3 }));
  const shown = fold(rowsOf(items));
  assert.deepEqual(shape(shown), ['u', 'line 2', 'gap', 'm', 'a2', 'line 1', 'a3']);
  const [asks, sent] = [0, 4].map((index) => items[index].at);
  assert.equal(shown[1].ms, sent - asks, 'a line stands as the clock of the turn stood when its stretch was over');
  assert.equal(shown[5].end.id, 'd', 'and the last one tells the whole turn');
  const asked = [user('u'), read('t1'), ask('q'), read('t2'), said('a'), done('d')];
  assert.deepEqual(shape(fold(rowsOf(asked), { style: 'answer' })), ['u', 'line 1', 'q', 'line 1', 'a']);
  const waiting = [user('u'), read('t1')];
  const queued = rowsOf(waiting, { live: true, steerItems: [user('later', { steer: 'pending' })] });
  assert.deepEqual(shape(fold(queued)), ['u', 'at work', 'gap', 'later'], 'one not read yet ends no stretch');
});

test('the work a message is answered from goes on under one line until other work follows, and tells the turn’s end', () => {
  const items = [user('u'), read('t1'), user('m', { steered: true }), read('t2')];
  const live = { kind: 'assistant', id: 'a1', text: 'So', streaming: true, at: at() };
  const writing = fold(rowsOf(items, { live }));
  assert.deepEqual(shape(writing), ['u', 'line 1', 'gap', 'm', 'at work over', 'a1', 'room']);
  assert.equal(writing.find((row) => row.line).writing, true);
  items.push(said('a1'), done('d', { finalAssistantId: 'a1', toolCount: 2 }));
  const ended = fold(rowsOf(items));
  assert.deepEqual(shape(ended), ['u', 'line 1', 'gap', 'm', 'line 1', 'a1']);
  assert.deepEqual(
    ended.filter((row) => row._tag === 'TurnWork').map((row) => row.end?.id),
    [undefined, 'd']
  );
  assert.equal(ended.at(-1).toolless ?? ended.at(-2).toolless, true, 'and the reply does not say it again');
  const stopped = fold(rowsOf([...items.slice(0, -1), done('d', { status: 'cancelled' })]));
  assert.equal(shape(stopped).includes('line 1 open'), true, 'stopped, what it did last stands open');
});

test('a stopped or failed turn stands open', () => {
  const stopped = [user('u'), read('t1'), said('a1'), done('d', { status: 'cancelled' })];
  assert.deepEqual(shape(fold(rowsOf(stopped))), ['u', 'line 1 open', '|t1', 'a1', 'd']);
  const items = [user('u'), read('t1'), said('a1'), read('t2'), done('d', { status: 'failed' })];
  const failed = rowsOf(items, { failed: [transcriptTurnKeys(items)[0]] });
  assert.deepEqual(shape(fold(failed)), ['u', 'line 2 open', '|t1', '|a1', '|t2', 'error']);
});

test('what was made for the person stands under the line', () => {
  const page = read('p', { name: 'browser', args: { action: 'open', url: 'https://x.dev' }, result: { tabId: 'b1' } });
  const rows = rowsOf([user('u'), page, read('t1'), said('a'), done('d')]);
  const shown = fold(rows, { style: 'answer' });
  assert.deepEqual(shape(shown), ['u', 'line 2', '!p+t1', 'a']);
  assert.equal(shown[2].key, rows[1].key);
});

test('what the runtime sends is work like a tool, and says what woke a turn', () => {
  const first = [user('u'), read('t0'), report('r0'), read('t1'), said('a1'), done('d1', { toolCount: 2 })];
  assert.deepEqual(
    shape(fold(rowsOf(first))),
    ['u', 'line 2', 'a1'],
    'a report meanwhile is behind the line, not counted'
  );
  const woken = [...first, report('r1'), report('r2', 'shell')];
  assert.deepEqual(shape(fold(rowsOf(woken))), ['u', 'line 2', 'a1'], 'and leaves nothing until its turn runs');
  const working = fold(rowsOf(woken, { live: true }));
  assert.deepEqual(shape(working), ['u', 'line 2', 'a1', 'gap', 'at work woke 1/1/0']);
  const answered = fold(rowsOf([...woken, read('t2'), said('a2'), done('d2', { toolCount: 1 })]));
  assert.deepEqual(shape(answered), ['u', 'line 2', 'a1', 'gap', 'line woke 1/1/0 1', 'a2']);
  assert.equal(answered[4].key, working[4].key);
});

test('a report that comes under the words of a turn at work waits unseen, until the turn goes on from it', () => {
  const items = [user('u'), said('a1'), report('p')];
  assert.deepEqual(shape(fold(rowsOf(items, { live: true }))), ['u', 'a1', 'band']);
  const settled = shape(fold(rowsOf(items.slice(0, 2), { room: true })));
  assert.deepEqual(shape(fold(rowsOf(items, { room: true }))), settled, 'nor while the session rests, its end to come');
  items.push(said('a2'));
  for (const style of ['concise', 'answer'])
    assert.deepEqual(shape(fold(rowsOf(items, { live: true }), { style })), ['u', 'at work over', 'a2', 'room']);
});

test('a turn the runtime woke that says nothing to the person leaves no row', () => {
  const first = [user('u'), said('a1'), done('d1')];
  const silent = [...first, report('r1'), read('t1'), said('a2', '.'), done('d2')];
  const rows = rowsOf(silent);
  const shown = fold(rows);
  assert.deepEqual(shape(shown), ['u', 'a1']);
  assert.equal(shown.at(-1)._tag, 'BandRest');
  assert.equal(shown.at(-1).under, shown.at(-2).key, 'the room under the reply is as it was');
  assert.equal(silentEndsOf(shown).get('d2').id, 'd1', 'what still runs is told under the reply before it');
  const said2 = [...silent, report('r3'), said('a3'), done('d3')];
  assert.deepEqual(shape(fold(rowsOf(said2))), ['u', 'a1', 'gap', 'line woke 1/0/0 0', 'a3']);
});

test('what a woken turn opened or changed is shown, though it says nothing to the person', () => {
  const opened = read('v1', {
    name: 'visualize',
    args: { action: 'open', input: { content: { kind: 'html', source: '<p>hi</p>' } } },
    result: 'Opened it as tab v3 (version 1).',
  });
  const rows = rowsOf([user('u'), said('a1'), done('d1'), report('r1'), opened, said('a2', '.'), done('d2')]);
  assert.equal(
    rows.some((row) => row._tag === 'ToolActivity' && visualizeCardCalls(row.items).length > 0),
    true
  );
  const shown = fold(rows);
  assert.deepEqual(shape(shown), ['u', 'a1', 'gap', 'line woke 1/0/0 1', 'a2']);
  const last = shown.findLast((row) => row._tag === 'AssistantPart');
  assert.equal(last.item.text, '', 'the full stop is not shown');
  assert.equal(last.completion.id, 'd2', 'and the row holds the cards of its turn');
  assert.equal(
    wholeIndex(shown, shown.indexOf(last)),
    rows.findIndex((row) => row.key === last.key)
  );
});

test('a report of a failure stands in a row of its own in every style, one of a stop does not', () => {
  const report2 = (id, status, name) => ({ ...report(id, name), args: { ...report(id, name).args, status } });
  const items = [
    user('u'),
    read('t1'),
    report('ok'),
    report2('bad', 'failed'),
    report2('cut', 'cancelled'),
    read('t2'),
  ];
  items.push(said('a'), done('d'));
  const rows = rowsOf(items);
  assert.deepEqual(shape(rows), ['u', 't1+ok', 'bad', 'cut+t2', 'a']);
  assert.deepEqual(shape(fold(rows)), ['u', 'line 2', 'bad', 'a']);
  const card = { ...report('m1', 'shell'), aggregate: true, count: 3, completedCount: 3 };
  card.toolMembers = [report('m1', 'shell'), report2('m2', 'failed', 'shell'), report('m3', 'shell')];
  const woken = [user('u'), said('a1'), done('d1'), card, said('a2'), done('d2')];
  assert.deepEqual(shape(fold(rowsOf(woken))), ['u', 'a1', 'gap', 'line woke 0/1/0 0', 'm2', 'a2']);
  const alone = [user('u'), said('a1'), done('d1'), report2('bad', 'failed'), said('a2', '.'), done('d2')];
  const quiet = fold(rowsOf(alone));
  assert.deepEqual(shape(quiet), ['u', 'a1', 'gap', 'bad'], 'and stays though the turn it woke says nothing');
  assert.equal(silentEndsOf(quiet).get('d2').id, 'd1');
});

test('words the reader has before him stay while he is above the end', () => {
  const folder = createTurnFolder();
  const items = [user('u'), read('t1'), said('a1')];
  folder(rowsOf(items, { live: true }), { style: 'concise', chosen: NONE, waits: false });
  items.push(read('t2'), said('a2'));
  const away = folder(rowsOf(items, { live: true }), { style: 'concise', chosen: NONE, waits: true });
  assert.deepEqual(shape(away), ['u', 'at work over', 'a1', 'a2', 'room']);
  items.push(done('d'));
  const over = rowsOf(items);
  assert.deepEqual(shape(folder(over, { style: 'concise', chosen: NONE, waits: true })), ['u', 'line 2', 'a1', 'a2']);
  assert.deepEqual(shape(folder(over, { style: 'concise', chosen: NONE, waits: false })), ['u', 'line 2', 'a2']);
});

test('what stays for a reader above the end is known again once older messages come over it, and forgotten with them', () => {
  const folder = createTurnFolder();
  const input = { style: 'concise', chosen: NONE };
  const older = [user('u0'), read('t0'), said('a0'), done('d0', { finalAssistantId: 'a0', toolCount: 1 })];
  const items = [user('u'), read('t1'), said('a1')];
  folder(rowsOf(items, { live: true }), { ...input, waits: false });
  items.push(read('t2'));
  const reads = (rows) => shape(folder(rows, { ...input, waits: true }));
  assert.deepEqual(reads(rowsOf(items, { live: true })), ['u', 'at work', 'a1', 'room']);
  const all = ['u0', 'line 1', 'a0', 'gap', 'u', 'at work', 'a1', 'room'];
  assert.deepEqual(reads(rowsOf([...older, ...items], { live: true })), all);
  items.push(read('t3'));
  assert.deepEqual(reads(rowsOf([...older, ...items], { live: true })), all);
  const other = [user('v'), read('w1'), said('b1'), read('w2'), said('b2'), read('w3')];
  assert.deepEqual(reads(rowsOf(other, { live: true })), ['v', 'at work', 'b2', 'room'], 'nothing of another one');
});

test('rows are carried on: a run that stands is not made again, and each is found among all the rows', () => {
  const folder = createTurnFolder();
  const items = [user('u1'), read('t1'), said('a1'), done('d1'), user('u2'), read('t2')];
  const input = { style: 'concise', chosen: NONE, waits: false };
  const first = rowsOf(items, { live: true });
  const shown = folder(first, input);
  assert.equal(folder(first, input), shown);
  const next = rowsOf([...items, said('a2')], { live: true, prior: first });
  const grown = folder(next, input);
  assert.deepEqual(shape(grown), ['u1', 'line 1', 'a1', 'gap', 'u2', 'at work over', 'a2', 'room']);
  for (let index = 0; index < 5; index += 1) assert.equal(grown[index], shown[index]);
  assert.equal(wholeRows(grown), next);
  assert.equal(wholeIndex(grown, 1), -1);
  assert.equal(next[wholeIndex(grown, 6)], grown[6]);
  const folded = next.findIndex((row) => row._tag === 'ToolActivity');
  assert.equal(shownIndex(grown, folded), 1, 'a folded row is found at its line');
});

test('what a folded row carries is drawn under its line', () => {
  const sent = read('h1', {
    name: 'session_send',
    args: { sessionId: 'other', message: 'Do it' },
    result: { status: 'sent', sessionId: 'other', sendId: 's1' },
  });
  const rows = rowsOf([user('u'), read('t1'), said('a1'), sent, said('a2'), done('d')]);
  const shown = fold(rows);
  for (const at of rows.keys()) assert.ok(shownIndex(shown, at) >= 0, `row ${at} has its place`);
  assert.deepEqual(
    [...handoffsShown(shown).keys()].filter((at) => at < 0),
    []
  );
});
