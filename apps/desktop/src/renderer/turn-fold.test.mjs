import test from 'node:test';
import assert from 'node:assert/strict';

import { transcriptTurnKeys } from '../shared/core-src/runtime/shared/transcript-turn-keys.mjs';
import { appendLiveTranscriptRows, projectSettledTranscriptRows } from './transcript-rows.ts';
import { createTurnFolder, silentEndsOf } from './turn-fold.ts';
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
