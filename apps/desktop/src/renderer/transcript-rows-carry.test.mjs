// What a pane derives from the lane's rows is carried on from what it derived before: a frame's unchanged rows are not
// read again, and what is carried on is what a derivation from nothing gives.
import assert from 'node:assert/strict';
import test from 'node:test';

import { createTurnIndexer } from './conversation-turn-index.ts';
import { noteCarried } from './list-carry.ts';
import { transcriptTurnKeys } from './renderer-logic.mjs';
import { appendLiveTranscriptRows, createSettledProjector, projectSettledTranscriptRows } from './transcript-rows.ts';
import { turnFailuresOf } from './turn-failures.ts';

// The pane's own indexer is not exported as a map (a reader names its rows on every read); this one stands for it.
const { turnIndexOf } = createTurnIndexer();

function randomOf(seed) {
  let state = seed;
  const next = () => {
    state = (Math.imul(state, 1664525) + 1013904223) >>> 0;
    return state / 0x100000000;
  };
  return { next, pick: (list) => list[Math.floor(next() * list.length)], chance: (odds) => next() < odds };
}

/** Transcripts that change the way a session's do: rows land, a tool finishes in place, an early prompt is shown again,
 *  a turn ends (and is closed again under the same checkpoint), a rewind takes the tail, a window is replaced. */
function sessionOf(seed) {
  const random = randomOf(seed);
  let serial = 0;
  const id = (prefix) => `${prefix}${++serial}`;
  const checkpoints = [];
  const make = () => {
    const roll = random.next();
    if (roll < 0.14) {
      const checkpointId = random.chance(0.3) ? id('cp') : undefined;
      if (checkpointId) checkpoints.push(checkpointId);
      return {
        id: id('u'),
        kind: 'user',
        text: `prompt ${serial}`,
        at: serial,
        ...(checkpointId ? { checkpointId } : {}),
      };
    }
    if (roll < 0.34) {
      const text = random.chance(0.1)
        ? ' '
        : random.chance(0.3)
          ? `see [file](src/file-${serial % 7}.ts)`
          : `reply ${serial}`;
      return { id: id('a'), kind: 'assistant', text, at: serial };
    }
    if (roll < 0.72) {
      const visualize = random.chance(0.2);
      const done = random.chance(0.7);
      return {
        id: id('t'),
        kind: 'tool',
        name: visualize ? 'visualize' : random.pick(['read', 'grep', 'edit', 'agent']),
        args: visualize
          ? { action: 'open', input: { targets: [`out/page-${serial % 5}.html`] } }
          : { file_path: `src/file-${serial % 9}.ts` },
        startedAt: serial,
        ...(done ? { completedAt: serial, result: visualize ? `Opened as tab v${serial % 4}` : 'ok' } : {}),
      };
    }
    if (roll < 0.8)
      return random.chance(0.5)
        ? { id: id('n'), kind: 'notice', text: 'notice' }
        : { kind: 'notice', text: `note ${serial}` };
    if (roll < 0.84) return { id: id('s'), kind: 'statusdone', status: random.pick(['', 'compacted']) };
    const status = random.pick(['', '', 'completed', 'failed', 'cancelled']);
    return {
      id: id('d'),
      kind: 'turndone',
      status,
      ...(random.chance(0.35) && checkpoints.length ? { checkpointId: random.pick(checkpoints) } : {}),
      ...(random.chance(0.1) ? { attemptId: id('att') } : {}),
      ...(random.chance(0.05) ? { archived: true } : {}),
    };
  };
  const change = (item) => {
    if (item.kind === 'tool') return { ...item, completedAt: ++serial, result: 'done' };
    if (item.kind === 'turndone') return { ...item, status: random.pick(['', 'failed', 'cancelled']) };
    return { ...item, text: `${item.text ?? ''} (again)` };
  };
  let items = [];
  const step = () => {
    const roll = random.next();
    if (items.length === 0 || roll < 0.6) {
      const landed = Array.from({ length: 1 + Math.floor(random.next() * 3) }, make);
      items = [...items, ...landed];
    } else if (roll < 0.82) {
      // Mostly near the end (a tool finishing), sometimes anywhere (an early prompt shown again).
      const at = random.chance(0.6)
        ? Math.max(0, items.length - 1 - Math.floor(random.next() * 4))
        : Math.floor(random.next() * items.length);
      items = [...items.slice(0, at), change(items[at]), ...items.slice(at + 1)];
    } else if (roll < 0.9) {
      items = items.slice(0, Math.floor(random.next() * (items.length + 1)));
    } else if (roll < 0.95) {
      const at = Math.floor(random.next() * (items.length + 1));
      items = random.chance(0.5)
        ? [...items.slice(0, at), make(), ...items.slice(at)]
        : [...items.slice(0, at), ...items.slice(at + 1)];
    } else if (roll < 0.98) {
      items = items.slice(Math.floor(random.next() * items.length));
    } else {
      items = items.slice();
    }
    return items;
  };
  return { step, random };
}

/** A row list as a from-nothing projection under another session key would name it. */
const underKey = (rows, from, to) =>
  rows.map((row) => ({
    ...row,
    key: row.key.startsWith(`${from}:`) ? `${to}:${row.key.slice(from.length + 1)}` : row.key,
  }));

const turnsOf = (index) =>
  [...index].map(([turnKey, turn]) => ({
    turnKey,
    replyText: turn.replyText,
    endedAt: turn.endedAt,
    changes: turn.changes,
    toolItems: [...turn.toolItems()],
    lastRow: turn.lastRow,
    running: turn.running,
  }));

test('the rows, turn keys, failed turns and turn index carried on through a session are the ones made from nothing', () => {
  for (const seed of [1, 7, 42, 2026, 90210]) {
    const { step, random } = sessionOf(seed);
    const projector = createSettledProjector();
    let failures;
    let shown;
    let extraFailed = [];
    for (let frame = 0; frame < 400; frame += 1) {
      const items = step();
      const where = `seed ${seed} frame ${frame} (${items.length} items)`;
      failures = turnFailuresOf(failures, items);
      const whole = turnFailuresOf(undefined, items);
      assert.deepEqual(failures.turnKeys, transcriptTurnKeys(items), `turn keys, ${where}`);
      assert.deepEqual(failures.failedTurnKeys, whole.failedTurnKeys, `failed turns, ${where}`);
      assert.equal(failures.chars, whole.chars, `key characters, ${where}`);
      // A turn the host marks failed on other grounds, now and then.
      if (random.chance(0.05)) extraFailed = random.chance(0.5) ? [] : [random.pick(failures.turnKeys) ?? ''];
      const failedTurns = new Set([...failures.failedTurnKeys, ...extraFailed]);
      const input = { items, turnKeys: failures.turnKeys, failedTurns };
      const carried = projector.project({ sessionKey: 'carried', ...input });
      const fresh = projectSettledTranscriptRows({ sessionKey: 'fresh', ...input });
      // A carried group keeps the key it had as items arrived and left; from nothing it takes its own.
      const groupsUnkeyed = (rows) => rows.map((row) => (row._tag === 'ToolActivity' ? { ...row, key: 'group' } : row));
      assert.deepEqual(
        groupsUnkeyed(carried.rows),
        groupsUnkeyed(underKey(fresh.rows, 'fresh', 'carried')),
        `rows, ${where}`
      );
      assert.deepEqual(
        [carried.currentTurnKey, carried.previousRowWasUser, carried.itemCount, carried.endsWithFoldedCompletion],
        [fresh.currentTurnKey, fresh.previousRowWasUser, fresh.itemCount, fresh.endsWithFoldedCompletion],
        `projection state, ${where}`
      );
      for (const probe of [items.at(-1)?.id, items[0]?.id, 'u1', 't2', 'absent']) {
        assert.equal(carried.hasSettledItem(probe), fresh.hasSettledItem(probe), `settled id ${probe}, ${where}`);
      }
      for (const row of fresh.rows.slice(-3)) {
        const key = `carried:${row.key.slice('fresh:'.length)}`;
        assert.equal(carried.hasRowKey(key), fresh.hasRowKey(row.key), `row key ${key}, ${where}`);
      }
      const live = random.chance(0.3) ? { id: 'live', kind: 'assistant', text: 'streaming', streaming: true } : null;
      shown = appendLiveTranscriptRows({
        sessionKey: 'carried',
        settled: carried,
        liveItem: live,
        thinking: random.chance(0.5),
        turnRunning: random.chance(0.5),
        prior: shown,
      });
      assert.deepEqual(
        turnsOf(turnIndexOf(shown)),
        turnsOf(createTurnIndexer().turnIndexOf(shown)),
        `turn index, ${where}`
      );
    }
  }
});

/** A session of few prompts and many agents: each turn a prompt, then rounds of tool calls with a reply after each. The
 *  arguments of every call count how often they are read. */
function watchedSession(turns = 3, rounds = 40) {
  const reads = new Map();
  const watched = (id, args) =>
    new Proxy(args, {
      get(target, key, receiver) {
        reads.set(id, (reads.get(id) ?? 0) + 1);
        return Reflect.get(target, key, receiver);
      },
    });
  const tool = (id, extra = {}) => ({
    id,
    kind: 'tool',
    name: 'read',
    args: watched(id, { file_path: `src/${id}.ts` }),
    startedAt: 1,
    ...extra,
  });
  const items = [];
  for (let turn = 0; turn < turns; turn += 1) {
    items.push({ id: `p${turn}`, kind: 'user', text: `prompt ${turn}` });
    for (let round = 0; round < rounds; round += 1) {
      items.push(tool(`t${turn}-${round}-a`, { completedAt: 2, result: 'ok' }), tool(`t${turn}-${round}-b`));
      items.push({ id: `a${turn}-${round}`, kind: 'assistant', text: `reply ${turn}-${round}` });
    }
    if (turn < turns - 1) items.push({ id: `d${turn}`, kind: 'turndone', status: 'completed' });
  }
  return { items, reads, tool };
}

/** The pane's derivations of one frame, each carried on from the frame before. */
function paneOf() {
  const projector = createSettledProjector();
  let failures;
  let shown;
  let lane;
  return (items, kept) => {
    // The lane says which rows it left in place (session-lane-store.ts).
    if (lane && kept !== undefined) noteCarried(items, lane, kept);
    lane = items;
    failures = turnFailuresOf(failures, items, kept);
    const settled = projector.project({
      sessionKey: 'pane',
      items,
      turnKeys: failures.turnKeys,
      failedTurns: new Set(failures.failedTurnKeys),
    });
    shown = appendLiveTranscriptRows({ sessionKey: 'pane', settled, thinking: true, turnRunning: true, prior: shown });
    turnIndexOf(shown);
    return shown;
  };
}

test('a frame that changes one row derives that row alone: every other row model is the one held, and no other call is read', () => {
  const { items, reads, tool } = watchedSession();
  const frame = paneOf();
  const before = frame(items);
  const changedRows = (rows) => rows.flatMap((row, at) => (row === before[at] ? [] : [at]));

  // A call in the middle of the second turn finishes.
  const at = items.findIndex((item) => item.id === 't1-20-b');
  reads.clear();
  const finished = [...items.slice(0, at), tool('t1-20-b', { completedAt: 3, result: 'ok' }), ...items.slice(at + 1)];
  const after = frame(finished, at);
  assert.equal(after.length, before.length);
  const changed = changedRows(after);
  assert.equal(changed.length, 1, 'one row model is made');
  assert.deepEqual(
    after[changed[0]].items.map((item) => item.id),
    ['t1-20-a', 't1-20-b']
  );
  assert.deepEqual(
    [...reads.keys()].filter((id) => id !== 't1-20-b'),
    [],
    'no call but the one that changed is read'
  );

  // The first prompt is shown again (a bot reacted to it): no list tells the pane which rows were left in place.
  reads.clear();
  const amended = [{ ...finished[0], text: 'prompt 0 (amended)' }, ...finished.slice(1)];
  const again = frame(amended);
  assert.deepEqual(
    again.flatMap((row, index) => (row === after[index] ? [] : [index])),
    [0],
    'the prompt row is the only one made again'
  );
  assert.equal(again[0].item.text, 'prompt 0 (amended)');
  assert.deepEqual([...reads.keys()], [], 'no call is read');

  // A row lands at the end of the running turn.
  reads.clear();
  const landed = [...amended, tool('t-new')];
  const grown = frame(landed, amended.length);
  assert.equal(grown.length, again.length + 1, 'its round is a row of its own, above the live band');
  assert.deepEqual(
    grown.flatMap((row, index) => (row === again[index] ? [] : [index])),
    [again.length - 1, again.length],
    'the new round, and the live band moved below it'
  );
  assert.equal(grown.at(-1).key, again.at(-1).key, 'the live band is the row it was');
  assert.equal(grown.at(-1).work, grown.at(-2), 'and names the new round');
  assert.deepEqual(
    [...reads.keys()].filter((id) => id !== 't-new'),
    []
  );
});
