// What a pane keeps of a transcript besides its rows (the review's turn, the ids that settled, the hand-off lines, the
// seats of cards and peeks) is carried on from the list a frame made it from: it is what a reading from nothing gives, and
// a frame is read from the rows it did not leave in place.
import assert from 'node:assert/strict';
import test from 'node:test';
import { installTestDom } from './test-support/test-dom.mjs';

installTestDom(null, {
  html: '<!doctype html><html><body></body></html>',
  jsdom: { url: 'https://mixdog.test/' },
  expose: ['HTMLElement', 'navigator'],
});

const { handoffLinesAt } = await import('./agent-chat-place.ts');
const { askUserCardKey } = await import('./ask-user-record.tsx');
const { itemPlacesById, pendingPromptTranscriptItems, unsettledQueueEntries } = await import(
  './conversation-prompt-items.ts'
);
const { noteCarried, sharedPrefix } = await import('./list-carry.ts');
const { turnReviewScope } = await import('./turn-review-scope.ts');
const { fileChangeKey, transcriptReviewKey } = await import('./turn-review-model.ts');

function randomOf(seed) {
  let state = seed;
  const next = () => {
    state = (Math.imul(state, 1664525) + 1013904223) >>> 0;
    return state / 0x100000000;
  };
  return { next, pick: (list) => list[Math.floor(next() * list.length)], chance: (odds) => next() < odds };
}

/** Lists that change the way a session's do: entries land, one near the end changes in place, the tail is taken back,
 *  now and then one far up changes or the whole window is replaced. Most frames say which entries they left in place. */
function framesOf(random, make, change) {
  let list = [];
  return () => {
    const roll = random.next();
    let next;
    if (list.length === 0 || roll < 0.6) {
      next = [...list, ...Array.from({ length: 1 + Math.floor(random.next() * 3) }, make)];
    } else if (roll < 0.85) {
      const at = random.chance(0.7)
        ? Math.max(0, list.length - 1 - Math.floor(random.next() * 4))
        : Math.floor(random.next() * list.length);
      next = [...list.slice(0, at), change(list[at]), ...list.slice(at + 1)];
    } else if (roll < 0.93) {
      next = list.slice(0, Math.floor(random.next() * (list.length + 1)));
    } else if (roll < 0.97) {
      const at = Math.floor(random.next() * (list.length + 1));
      next = random.chance(0.5) ? [...list.slice(0, at), make(), ...list.slice(at)] : list.toSpliced(at, 1);
    } else {
      next = list.slice(Math.floor(random.next() * list.length));
    }
    if (random.chance(0.85)) noteCarried(next, list, sharedPrefix(next, list));
    list = next;
    return list;
  };
}

/** The turn a review is of, read from the whole list: the function as it stood before it was carried on. */
function wholeTurnReviewScope(transcript) {
  const keyOf = (item, index) =>
    item?.id !== undefined && item?.id !== null
      ? String(item.id)
      : `${item?.kind || 'item'}:${item?.text || item?.label || item?.status || ''}:${index}`;
  let activeStart = -1;
  let latestStart = -1;
  for (let index = 0; index < transcript.length; index += 1) {
    const item = transcript[index];
    if (item?.kind === 'user' && activeStart < 0) {
      activeStart = index;
      latestStart = index;
    }
    if (item?.kind === 'turndone') activeStart = -1;
  }
  const startIndex = activeStart >= 0 ? activeStart : latestStart;
  let hasActivity = false;
  for (let index = startIndex + 1; index < transcript.length; index += 1) {
    const item = transcript[index];
    if (item && item.kind !== 'user') {
      hasActivity = true;
      break;
    }
  }
  return {
    startIndex,
    key: startIndex >= 0 ? keyOf(transcript[startIndex], startIndex) : 'none',
    hasActivity,
    truncated: startIndex < 0 && transcript.length > 0,
  };
}

function itemMaker(random) {
  let serial = 0;
  const id = (prefix) => `${prefix}${++serial}`;
  const make = () => {
    const roll = random.next();
    if (roll < 0.12) {
      return { ...(random.chance(0.9) ? { id: id('u') } : {}), kind: 'user', text: `prompt ${serial}`, at: ++serial };
    }
    if (roll < 0.3) return { id: id('a'), kind: 'assistant', text: `reply ${serial}` };
    if (roll < 0.36) return { id: id('q'), kind: 'tool', name: 'ask_user', args: { questions: [] } };
    if (roll < 0.8) {
      return {
        id: id('t'),
        kind: 'tool',
        name: random.pick(['read', 'edit', 'write', 'apply_patch']),
        args: { file_path: `src/file-${serial % 9}.ts`, content: 'line\n' },
        ...(random.chance(0.6) ? { completedAt: ++serial, result: 'ok' } : {}),
      };
    }
    if (roll < 0.9) return { id: id('n'), kind: 'notice', text: 'notice' };
    return { id: id('d'), kind: random.pick(['turndone', 'turndone', 'statusdone']), status: 'completed' };
  };
  const change = (item) => {
    if (item.kind === 'tool') return { ...item, completedAt: ++serial, result: 'done' };
    return { ...item, text: `${item.text ?? ''} (again)` };
  };
  return { make, change };
}

test('what a pane keeps of the items carried on through a session is what the items read whole give', () => {
  for (const seed of [3, 19, 77, 2027]) {
    const random = randomOf(seed);
    const { make, change } = itemMaker(random);
    const frame = framesOf(random, make, change);
    for (let step = 0; step < 300; step += 1) {
      const items = frame();
      const whole = items.slice();
      const where = `seed ${seed} frame ${step} (${items.length} items)`;
      assert.deepEqual(turnReviewScope(items), wholeTurnReviewScope(items), `review scope, ${where}`);
      const firsts = new Map();
      items.forEach((item, at) => {
        if (item.id !== undefined && !firsts.has(item.id)) firsts.set(item.id, at);
      });
      assert.deepEqual([...itemPlacesById(items)].sort(), [...firsts].sort(), `item places, ${where}`);
      const waitingId = random.chance(0.5) ? (random.pick(items)?.id ?? 'absent') : 'absent';
      const waiting = [{ id: waitingId, kind: 'user', text: 'sent', submittedAt: 1 }];
      assert.deepEqual(
        pendingPromptTranscriptItems(waiting, items),
        pendingPromptTranscriptItems(waiting, whole),
        `waiting prompts, ${where}`
      );
      const queue = [{ id: waitingId }, { id: 'absent' }, {}];
      assert.deepEqual(unsettledQueueEntries(queue, items), unsettledQueueEntries(queue, whole), `queue, ${where}`);
      assert.equal(askUserCardKey(items, ''), askUserCardKey(whole, ''), `question card, ${where}`);
      assert.equal(fileChangeKey(items), fileChangeKey(whole), `file changes, ${where}`);
      assert.equal(transcriptReviewKey(items), transcriptReviewKey(whole), `review items, ${where}`);
    }
  }
});

/** Entries that count every read of a field, by `name`. */
function watching(reads) {
  return (name, entry) =>
    new Proxy(entry, {
      get(target, field, receiver) {
        if (typeof field === 'string') reads.set(name, (reads.get(name) ?? 0) + 1);
        return Reflect.get(target, field, receiver);
      },
    });
}

/** Three turns of a hundred rounds each, four of them hand-offs left open: every row counts its reads. */
function openHandoffRows(watch) {
  const send = (id, sessionId) => ({
    kind: 'tool',
    id,
    name: 'session',
    args: { action: 'send', session_id: sessionId, prompt: id },
    result: JSON.stringify({ sessionId, accepted: true, sendId: `s-${id}`, reportsBack: true }),
    status: 'done',
  });
  const rows = [];
  for (let turn = 0; turn < 3; turn += 1) {
    const turnKey = `t${turn}`;
    rows.push(
      watch(`u${turn}`, { _tag: 'UserMessage', key: `u${turn}`, turnKey, item: { kind: 'user', id: `u${turn}` } })
    );
    for (let round = 0; round < 100; round += 1) {
      const id = `${turn}-${round}`;
      const items = [
        round % 25 === 0 ? send(`c${id}`, `sess_${id}`) : { kind: 'tool', id: `f${id}`, name: 'read', args: {} },
      ];
      rows.push(watch(`r${id}`, { _tag: 'ToolActivity', key: `r${id}`, turnKey, items }));
      const item = { kind: 'assistant', id: `a${id}`, text: 'Sent' };
      rows.push(watch(`a${id}`, { _tag: 'AssistantPart', key: `a${id}`, turnKey, item }));
    }
  }
  return rows;
}

test('text streaming in the newest turn leaves the hand-off lines of every turn as placed: only the streaming row is read', () => {
  const reads = new Map();
  const watch = watching(reads);
  const rows = openHandoffRows(watch);
  const anchors = [
    rows.findLastIndex((row) => row.turnKey === 't0'),
    rows.findLastIndex((row) => row.turnKey === 't1'),
  ];
  const streaming = (text) =>
    watch('live', {
      _tag: 'AssistantPart',
      key: 'live',
      turnKey: 't2',
      live: true,
      item: { kind: 'assistant', id: 'live', text },
    });
  // The reply opens: the newest turn's lines move under it, the older turns' stay.
  let shown = [...rows, streaming('W')];
  noteCarried(shown, rows, rows.length);
  handoffLinesAt(rows, 0);
  const placed = [...anchors, shown.length - 1].map((at) => handoffLinesAt(shown, at));
  assert.deepEqual(
    placed.map((lines) => lines.length),
    [4, 4, 4]
  );
  for (const text of ['Wo', 'Wor', 'Work', 'Working']) {
    reads.clear();
    const next = [...rows, streaming(text)];
    noteCarried(next, shown, rows.length);
    shown = next;
    [...anchors, shown.length - 1].forEach((at, turn) => {
      assert.equal(
        handoffLinesAt(shown, at),
        placed[turn],
        `the lines of turn ${turn} are the ones placed, at "${text}"`
      );
    });
    // The turn index also reads the row above it, to tell whether the turn goes on there.
    assert.deepEqual(
      [...reads.keys()],
      ['live', 'a2-99'],
      `only the streaming row and the one above it are read, at "${text}"`
    );
    const whole = shown.slice();
    assert.deepEqual(
      shown.map((_, at) => handoffLinesAt(shown, at)),
      whole.map((_, at) => handoffLinesAt(whole, at)),
      `and they are the lines of the rows read whole, at "${text}"`
    );
  }
});
