import test from 'node:test';
import assert from 'node:assert/strict';

import { transcriptTurnKeys } from '../shared/core-src/runtime/shared/transcript-turn-keys.mjs';
import { appendLiveTranscriptRows, projectSettledTranscriptRows } from './transcript-rows.ts';
import { createTurnFolder, repliesWith, searchedRows, shownIndex, silentEndsOf } from './turn-fold.ts';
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
  if (row._tag === 'Thinking') return 'band';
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
const fold = (rows, input) => createTurnFolder()(rows, { folds: true, chosen: NONE, waits: false, ...input });

test('a finished turn is one line over its last words, and opens in order', () => {
  const items = [
    user('u'),
    read('t0'),
    said('a1'),
    read('t1'),
    read('t2'),
    said('a2'),
    thought('r1'),
    read('t3'),
    said('a3'),
  ];
  items.push(done('d', { finalAssistantId: 'a3', toolCount: 14 }));
  const rows = rowsOf(items);
  const shown = fold(rows);
  assert.deepEqual(shape(shown), ['u', 'line 14', 'a3']);
  assert.equal(shown[2].completion.id, 'd');
  assert.equal(shown[2].toolless, undefined, 'the reply says how long the turn worked');
  const key = shown[1].rows[0].key;
  assert.deepEqual(shape(fold(rows, { chosen: new Map([[key, true]]) })), [
    'u',
    'line 14 open',
    '|t0',
    '|a1',
    '|t1+t2',
    '|a2',
    '|r1',
    '|t3',
    'a3',
  ]);
  assert.equal(fold(rows, { folds: false }), rows, 'and nothing folds in a chat');
});

test('where every text shows, each stands under the line of its own work', () => {
  const items = [user('u'), thought('r1'), said('a1'), read('t1'), thought('r2'), said('a2'), read('t2'), read('t3')];
  items.push(said('a3'));
  const each = (rows, input) => fold(rows, { each: 'collapsed', ...input });
  const running = (count) => shape(each(rowsOf(items.slice(0, count), { live: true })));
  assert.deepEqual(running(2), ['u', 'at work thoughts', 'band']);
  assert.deepEqual(running(3), ['u', 'at work over thoughts', 'a1', 'band']);
  assert.deepEqual(running(4), ['u', 'at work', 'a1', 'band'], 'a call goes to the line over its text');
  assert.deepEqual(running(5), ['u', 'at work', 'a1', 'band']);
  assert.deepEqual(
    running(6),
    ['u', 'line 1', 'a1', 'at work over thoughts', 'a2', 'band'],
    'a thought goes with its text'
  );
  assert.deepEqual(running(9), ['u', 'line 1', 'a1', 'line 2', 'a2', 'a3', 'band'], 'none over a text alone');
  items.push(done('d', { toolCount: 3 }));
  const rows = rowsOf(items);
  const shown = each(rows);
  assert.deepEqual(shape(shown), ['u', 'line 1', 'a1', 'line 2', 'a2', 'a3']);
  assert.equal(shown[5], rows.at(-2), 'the last text is copied with the ones over it');
  const lineOver2 = each(rowsOf(items.slice(0, 6), { live: true }))[3];
  assert.equal(lineOver2.key, shown[3].key, 'the line is the same row all along');
  const opened = each(rows, { chosen: new Map(shown[3].rows.map(({ key }) => [key, true])) });
  assert.deepEqual(shape(opened), ['u', 'line 1', 'a1', 'line 2 open', '|r2', '|t2+t3', 'a2', 'a3']);
  const shut = new Map(shown[3].rows.map(({ key }) => [key, false]));
  assert.deepEqual(
    shape(each(rows, { each: 'all', chosen: shut })),
    ['u', 'line 1 open', '|r1', '|t1', 'a1', 'line 2', 'a2', 'a3'],
    'open where all calls start open, but the one shut by hand'
  );

  const steered = [
    user('u'),
    said('c1'),
    user('m', { steered: true }),
    report('r'),
    thought('r4'),
    said('c2'),
    read('t5'),
  ];
  for (const count of [6, 7]) {
    const [, , , , line, ...rest] = each(rowsOf(steered.slice(0, count), { live: true }));
    assert.deepEqual(
      [line._tag, ...shape(rest)],
      ['TurnWork', 'c2', 'band'],
      'one line over the first text, whatever led to it'
    );
  }
  const [asked, words, call] = [user('u'), said('c1'), read('t6')];
  const folder = createTurnFolder();
  const line = (list) =>
    folder(rowsOf(list, { live: true }), { folds: true, chosen: NONE, waits: false, each: 'collapsed' })[1];
  const stood = line([asked, words, call]);
  const under = line([asked, report('late'), words, call]);
  assert.deepEqual(
    [under._tag, under.key, under.rows.length],
    ['TurnWork', stood.key, 3],
    'a report over it joins the line that stands'
  );

  const woken = [
    user('u'),
    read('t'),
    said('b1'),
    report('r'),
    read('t4'),
    said('b2'),
    done('e'),
    report('r3'),
    done('f'),
  ];
  assert.deepEqual(shape(each(rowsOf(woken))).slice(1), [
    'line 1',
    'b1',
    'line woke 1/0/0 1',
    'b2',
    'gap',
    'line woke 1/0/0 0',
    'f',
  ]);
});

test('a turn has one line and one text under it from its first words on', () => {
  const items = [user('u'), thought('r1'), said('a1'), thought('r2'), read('t1'), said('a2'), read('t2'), said('a3')];
  const running = (count) => shape(fold(rowsOf(items.slice(0, count), { live: true })));
  assert.deepEqual(running(3), ['u', 'at work over thoughts', 'a1', 'band']);
  assert.deepEqual(running(4), ['u', 'at work thoughts', 'a1', 'band']);
  assert.deepEqual(running(5), ['u', 'at work', 'a1', 'band']);
  assert.deepEqual(running(7), ['u', 'at work', 'a2', 'band']);
  assert.deepEqual(running(8), ['u', 'at work over', 'a3', 'band']);
  items.push(done('d', { toolCount: 9 }));
  const rows = rowsOf(items);
  const shown = fold(rows);
  assert.deepEqual(shape(shown), ['u', 'line 9', 'a3']);
  assert.deepEqual(
    repliesWith(shown, shown.length - 1).map(({ id }) => id),
    ['a3']
  );
  const opened = shape(fold(rows, { chosen: new Map([[shown[1].rows[0].key, true]]) }));
  assert.deepEqual(opened, ['u', 'line 9 open', '|r1', '|a1', '|r2', '|t1', '|a2', '|t2', 'a3']);
});

test('a message sent meanwhile stands outside, and so does a question', () => {
  const items = [user('u'), read('t1'), said('a1'), read('t2'), user('m', { steered: true }), said('a2'), read('t3')];
  items.push(said('a3'), done('d', { toolCount: 3 }));
  const shown = fold(rowsOf(items));
  assert.deepEqual(shape(shown), ['u', 'line 2', 'a1', 'gap', 'm', 'line 1', 'a3']);
  const copied = repliesWith(shown, shown.length - 1).map(({ id }) => id);
  assert.deepEqual(copied, ['a3'], 'copied without the words the work came after');
  const running = (count) => shape(fold(rowsOf(items.slice(0, count), { live: true })));
  assert.deepEqual(running(6), ['u', 'line 2', 'a1', 'gap', 'm', 'a2', 'band']);
  assert.deepEqual(running(7), ['u', 'line 2', 'a1', 'gap', 'm', 'at work', 'a2', 'band']);
  assert.deepEqual(running(8), ['u', 'line 2', 'a1', 'gap', 'm', 'at work over', 'a3', 'band']);
  const asked = [user('u'), read('t1'), ask('q'), read('t2'), said('a'), done('d')];
  assert.deepEqual(shape(fold(rowsOf(asked))), ['u', 'line 1', 'q', 'line 1', 'a']);
  const waiting = [user('u'), read('t1')];
  const queued = rowsOf(waiting, { live: true, steerItems: [user('later', { steer: 'pending' })] });
  assert.deepEqual(shape(fold(queued)), ['u', 'at work', 'gap', 'later', 'band'], 'one not read yet ends no stretch');
});

test('a reply a report came after stands as it would had the report come once the turn was over', () => {
  const items = [user('u'), read('t1'), said('a1'), read('t2'), said('a2'), report('r1'), report('r2', 'shell')];
  const running = (count) => shape(fold(rowsOf(items.slice(0, count), { live: true })));
  assert.deepEqual(running(7), ['u', 'at work over', 'a2', 'band'], 'the turn may end before it takes the reports up');
  const heardLive = rowsOf(items, { live: true });
  const [, line] = fold(heardLive);
  assert.deepEqual(shape(line.rows), ['t1', 'a1', 't2', 'a2'], 'nor are they counted in its line');
  const opened = shape(fold(heardLive, { chosen: new Map([[line.rows[0].key, true]]) }));
  assert.deepEqual(opened, ['u', 'at work over open', '|t1', '|a1', '|t2', 'a2', 'band'], 'or shown as it is open');
  items.push(thought('h'), read('t3'));
  assert.deepEqual(running(8), ['u', 'line 2', 'a2', 'at work woke 1/1/0', 'band']);
  assert.deepEqual(running(9), ['u', 'line 2', 'a2', 'at work woke 1/1/0', 'band']);
  items.push(said('a3'), read('t4'), said('a4'), report('r3'), said('a5'), done('d', { toolCount: 4 }));
  const rows = rowsOf(items);
  const shown = fold(rows);
  assert.deepEqual(shape(shown), ['u', 'line 2', 'a2', 'line woke 1/1/0 2', 'a4', 'line woke 1/0/0 0', 'a5']);
  assert.deepEqual(
    repliesWith(shown, shown.length - 1).map(({ id }) => id),
    ['a5']
  );
  const second = shown[3].rows[0].key;
  assert.deepEqual(shape(fold(rows, { chosen: new Map([[second, true]]) })).slice(1, 4), [
    'line 2',
    'a2',
    'line woke 1/1/0 2 open',
  ]);
  const quiet = [user('u'), said('a1'), report('r'), said('a2', '.'), done('d')];
  const left = fold(rowsOf(quiet));
  assert.deepEqual(shape(left), ['u', 'a1', 'line woke 1/0/0 0', 'a2']);
  assert.deepEqual([left[3].item.text, left[3].completion.id], ['', 'd'], 'the end alone, over a reply of no words');
  const divider = { kind: 'statusdone', id: 'c', status: 'compacted', label: 'Conversation compacted', at: at() };
  const heard = [user('u'), read('t1'), said('a1'), report('r')];
  for (const [what, act, stands] of [
    ['a question', ask('q'), 'q'],
    ['an error', done('d', { status: 'failed' }), 'error'],
    ['a compaction', divider, 'c'],
  ]) {
    const woken = [...heard, act];
    const shape1 = shape(fold(rowsOf(woken, { failed: stands === 'error' ? [transcriptTurnKeys(woken)[0]] : [] })));
    assert.deepEqual(shape1, ['u', 'line 1', 'a1', 'line woke 1/0/0 0', stands], `${what} is what the report led to`);
  }
  const written = [...heard, user('m', { steered: true }), said('a2'), done('d')];
  assert.deepEqual(shape(fold(rowsOf(written))), ['u', 'line 1', 'a1', 'gap', 'm', 'a2'], 'a message woke nothing');
});

test('a divider stands outside the work, which goes on under it', () => {
  const divider = { kind: 'statusdone', id: 'c', status: 'compacted', label: 'Conversation compacted' };
  const items = [user('u'), read('t1'), said('a1')];
  const running = rowsOf(items, { live: true });
  assert.deepEqual(shape(fold(running)), ['u', 'at work over', 'a1', 'band']);
  const compacting = fold(running, { compacting: true });
  assert.deepEqual(shape(compacting), ['u', 'line 1', 'a1', 'band'], 'its band stands under what was done');
  items.push({ ...divider, at: at() });
  assert.deepEqual(shape(fold(rowsOf(items, { live: true }))), ['u', 'line 1', 'a1', 'c', 'band']);
  items.push(read('t2'));
  assert.deepEqual(shape(fold(rowsOf(items, { live: true }))), ['u', 'line 1', 'a1', 'c', 'at work', 'band']);
  items.push(said('a2'), done('d'));
  const rows = rowsOf(items);
  assert.deepEqual(shape(fold(rows)), ['u', 'line 1', 'a1', 'c', 'line 1', 'a2']);
  const first = fold(rows)[1].rows[0].key;
  assert.deepEqual(shape(fold(rows, { chosen: new Map([[first, true]]) })).slice(0, 5), [
    'u',
    'line 1 open',
    '|t1',
    '|a1',
    'c',
  ]);
  const last = rowsOf([user('u'), read('t1'), said('a'), done('d'), { ...divider, at: at() }]);
  assert.deepEqual(shape(fold(last)), ['u', 'line 1', 'a', 'gap', 'c'], 'one after the end leaves the turn as it is');
});

test('thoughts alone have a line, unless the person has no word of them', () => {
  const items = [user('u'), thought('r1')];
  assert.deepEqual(shape(fold(rowsOf(items, { live: true }))), ['u', 'at work thoughts', 'band']);
  items.push(said('a1'));
  assert.deepEqual(shape(fold(rowsOf(items, { live: true }))), ['u', 'at work over thoughts', 'a1', 'band']);
  items.push(done('d'));
  assert.deepEqual(shape(fold(rowsOf(items))), ['u', 'line thoughts 0', 'a1']);
  const kept = [user('u'), thought('r1', { redacted: true, text: '' }), said('a1')];
  assert.deepEqual(shape(fold(rowsOf(kept, { live: true }))), ['u', 'a1', 'band'], 'one kept from the person has none');
  assert.deepEqual(shape(fold(rowsOf([...kept, done('d')]))), ['u', 'a1']);
});

test('a stopped or failed turn stays folded, its last words over its end', () => {
  const stopped = [user('u'), read('t1'), said('a1'), done('d', { status: 'cancelled' })];
  assert.deepEqual(shape(fold(rowsOf(stopped))), ['u', 'line 1', 'a1', 'd']);
  const items = [user('u'), read('t1'), said('a1'), read('t2'), done('d', { status: 'failed' })];
  const failed = rowsOf(items, { failed: [transcriptTurnKeys(items)[0]] });
  assert.deepEqual(shape(fold(failed)), ['u', 'line 2', 'a1', 'error']);
});

test('what was made for the person stands under the line', () => {
  const page = read('p', { name: 'browser', args: { action: 'open', url: 'https://x.dev' }, result: { tabId: 'b1' } });
  const rows = rowsOf([user('u'), page, read('t1'), said('a'), done('d')]);
  const shown = fold(rows);
  assert.deepEqual(shape(shown), ['u', 'line 2', '!p+t1', 'a']);
  assert.equal(shown[2].key, rows[1].key);
});

test('what calls after a text made for the person stands under it, whether the line over it is open', () => {
  const page = read('p', { name: 'browser', args: { action: 'open', url: 'https://x.dev' }, result: { tabId: 'b1' } });
  const rows = rowsOf([user('u'), read('t1'), said('a1'), page, thought('r'), said('a2'), done('d')]);
  const shown = (chosen) => fold(rows, { each: 'collapsed', chosen });
  const shut = shown(NONE);
  assert.deepEqual(shape(shut), ['u', 'line 2', 'a1', '!p', 'line thoughts 0', 'a2']);
  const open = shown(new Map([[shut[1].rows[0].key, true]]));
  assert.deepEqual(shape(open), ['u', 'line 2 open', '|t1', '|p', 'a1', '!p', 'line thoughts 0', 'a2']);
  assert.equal(open[5], shut[3], 'the same row, which stands where it stood');
  assert.equal(open[3].cardless, true, 'and shows no second time over the text');
  assert.equal(new Set(open.map(({ key }) => key)).size, open.length);
  for (const list of [shut, open]) {
    const read = searchedRows(list).rows.filter((row) => row._tag === 'ToolActivity' && row.items[0]?.id === 'p');
    assert.equal(read.length, 1, 'a find reads it once');
    const whole = rows.findIndex((row) => row.items?.[0]?.id === 'p');
    assert.equal(shape(list)[shownIndex(list, whole)], '!p', 'and what stands with the calls stands with it');
  }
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
