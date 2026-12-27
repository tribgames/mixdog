import assert from 'node:assert/strict';
import test from 'node:test';

import {
  TRANSCRIPT_WINDOW_MAX_CHARS,
  TRANSCRIPT_WINDOW_MAX_ITEMS,
  TranscriptHistoryPager,
} from './transcript-history.ts';

/** A daemon's historical-position reads over `rows` (oldest first). */
function historyHost(rows, pageRows = Number.POSITIVE_INFINITY) {
  const reads = [];
  const read = async (_sessionId, request) => {
    reads.push(request);
    const older = request.before !== undefined;
    const limit = Math.min(request.limit, pageRows);
    const at = rows.findIndex((row) => row.id === (older ? request.before : request.after));
    if (at < 0) return { items: [], hasOlder: false, hasNewer: false, reset: true };
    if (older) {
      const start = Math.max(0, at - limit);
      return { items: rows.slice(start, at), hasOlder: start > 0, hasNewer: true };
    }
    const end = Math.min(rows.length, at + 1 + limit);
    return { items: rows.slice(at + 1, end), hasOlder: true, hasNewer: end < rows.length };
  };
  return { read, reads };
}

test('scrolling a 70,000-row session to its first row and back keeps the window within its item bound', async () => {
  const rows = Array.from({ length: 70_000 }, (_, i) => ({ id: `row_${i}`, kind: 'assistant', text: `r${i}` }));
  const live = { items: rows.slice(-64), hasOlder: true };
  const { read, reads } = historyHost(rows);
  let changes = 0;
  const pager = new TranscriptHistoryPager(
    's',
    () => read,
    () => live,
    () => (changes += 1)
  );
  let maxItems = live.items.length;
  while ((pager.window ?? live).hasOlder) {
    assert.equal(await pager.earlier(), 'paged');
    maxItems = Math.max(maxItems, pager.window.items.length);
  }
  assert.equal(pager.window.items[0].id, 'row_0', 'the first row is reached');
  assert.ok(maxItems <= TRANSCRIPT_WINDOW_MAX_ITEMS, `${maxItems} items held`);
  assert.equal(pager.window.hasNewer, true, 'the newest rows were evicted');
  assert.ok(reads.every((request) => request.limit <= 512));
  // Back down: newer rows page in from the window's bottom, the oldest go.
  while (pager.window?.hasNewer) {
    await pager.atBottom();
    maxItems = Math.max(maxItems, pager.window.items.length);
  }
  assert.ok(maxItems <= TRANSCRIPT_WINDOW_MAX_ITEMS);
  assert.equal(pager.window.items.at(-1).id, 'row_69999');
  // At the bottom with nothing held back: the live tail takes over again.
  await pager.atBottom();
  assert.equal(pager.window, null);
  assert.ok(changes > 0);
});

test('a row larger than the whole bound never traps paging in either direction', async () => {
  const rows = Array.from({ length: 100 }, (_, i) =>
    i === 50 ? { id: 'r50', text: 'z'.repeat(TRANSCRIPT_WINDOW_MAX_CHARS + 1) } : { id: `r${i}`, text: `r${i}` }
  );
  const live = { items: rows.slice(50, 56), hasOlder: true };
  const { read } = historyHost(rows, 5);
  const pager = new TranscriptHistoryPager(
    's',
    () => read,
    () => live,
    () => {}
  );
  const total = (items) => items.reduce((sum, item) => sum + JSON.stringify(item).length, 0);
  for (let pages = 0; (pager.window ?? live).hasOlder; pages += 1) {
    assert.ok(pages < 50, 'older pages advance');
    assert.equal(await pager.earlier(), 'paged');
    const items = pager.window.items;
    assert.ok(items.length === 1 || total(items) <= TRANSCRIPT_WINDOW_MAX_CHARS);
  }
  assert.equal(pager.window.items[0].id, 'r0', 'the first row is reached past the oversized one');
  for (let pages = 0; pager.window?.hasNewer; pages += 1) {
    assert.ok(pages < 50, 'newer pages advance');
    assert.equal(await pager.later(), 'paged');
    const items = pager.window.items;
    assert.ok(items.length === 1 || total(items) <= TRANSCRIPT_WINDOW_MAX_CHARS, 'only a lone oversized row exceeds');
  }
  assert.equal(pager.window.items.at(-1).id, 'r99', 'and the newest, past it again');
});

test('a page still on its way when the reader jumps to the latest reply is dropped', async () => {
  const rows = Array.from({ length: 100 }, (_, i) => ({ id: `r${i}` }));
  const live = { items: rows.slice(-10), hasOlder: true };
  let release;
  const gate = new Promise((resolve) => (release = resolve));
  const { read } = historyHost(rows);
  const pager = new TranscriptHistoryPager(
    's',
    () =>
      async (...args) => {
        await gate;
        return read(...args);
      },
    () => live,
    () => {}
  );
  const pending = pager.earlier();
  pager.toLive();
  release();
  assert.equal(await pending, 'idle');
  assert.equal(pager.window, null, 'the late page did not recreate the window');
  assert.equal(await pager.earlier(), 'paged', 'paging resumes afterwards');
});

test('a host without positional reads, or a vanished boundary row, never strands the reader', async () => {
  const live = { items: [{ id: 'a' }, { id: 'b' }], hasOlder: true };
  const without = new TranscriptHistoryPager(
    's',
    () => undefined,
    () => live,
    () => {}
  );
  assert.equal(await without.earlier(), 'unsupported');
  const rejecting = new TranscriptHistoryPager(
    's',
    () => async () => {
      throw new Error('unknown method');
    },
    () => live,
    () => {}
  );
  assert.equal(await rejecting.earlier(), 'unsupported');
  const old = new TranscriptHistoryPager(
    's',
    () => async () => ({ items: [], hasOlder: false, hasNewer: false, unsupported: true }),
    () => live,
    () => {}
  );
  assert.equal(await old.earlier(), 'unsupported');
  const { read } = historyHost([{ id: 'x' }, { id: 'a' }, { id: 'b' }]);
  const pager = new TranscriptHistoryPager(
    's',
    () => read,
    () => live,
    () => {}
  );
  assert.equal(await pager.earlier(), 'paged');
  assert.deepEqual(
    pager.window.items.map((item) => item.id),
    ['x', 'a', 'b']
  );
  // Compaction removed the row: back to the live tail.
  const gone = new TranscriptHistoryPager(
    's',
    () => historyHost([]).read,
    () => live,
    () => {}
  );
  assert.equal(await gone.earlier(), 'idle');
  assert.equal(gone.window, null);
});

// The client holds the newest 32 of 96 rows and reads the 64 older ones; the movement is made while the read is in flight.
const row = (i) => ({ id: `row_${i}`, kind: 'assistant', text: `r${i}` });
const allRows = Array.from({ length: 96 }, (_, i) => row(i));
const olderPage = allRows.slice(0, 64);

async function pagedWhile(move) {
  const live = { items: allRows.slice(64), hasOlder: true };
  let release;
  const gate = new Promise((resolve) => (release = resolve));
  const pager = new TranscriptHistoryPager(
    'sess_page_host',
    () => async () => {
      await gate;
      return { items: olderPage, hasOlder: false, hasNewer: true };
    },
    () => live,
    () => {}
  );
  const reading = pager.earlier();
  move(live);
  release();
  return { outcome: await reading, pager };
}

test('held rows that move while the page is in flight drop the page and read the window again', async () => {
  // The held copy loses its first row.
  const { outcome, pager } = await pagedWhile((live) => (live.items = live.items.slice(1)));
  assert.equal(outcome, 'moved');
  assert.equal(pager.window, null, 'the window is the live tail again, which the caller grows');
  assert.equal(pager.movedFrom, 32, 'from the 32 rows held when the page was asked, not the 31 held after');
});
