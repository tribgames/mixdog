import assert from 'node:assert/strict';
import test from 'node:test';
import { createSnapshotDeltaDecoder, createSnapshotDeltaEncoder, isNoDelta, markCompactWire } from './state-delta.ts';
import { viewResumeLane } from '../shared/remote-view-resume.ts';

for (const compact of [false, true]) {
  for (const changeBusy of [false, true]) {
    test(`cancelled suffixes and empty transcripts survive the wire (compact=${compact}, busy change=${changeBusy})`, () => {
      const encoder = createSnapshotDeltaEncoder({ compact });
      const decoder = createSnapshotDeltaDecoder();
      const retained = { id: 'retained', kind: 'assistant', text: 'previous answer' };
      const cancelled = { id: 'cancelled', kind: 'user', text: 'restore this prompt' };
      const nextPrompt = { id: 'next', kind: 'user', text: 'new request' };
      const deliver = (snapshot) => {
        const encoded = encoder.encode(snapshot);
        assert.equal(isNoDelta(encoded), false, 'a transcript change must be delivered');
        const wire = JSON.parse(JSON.stringify(encoded));
        if (compact && !Object.hasOwn(wire, '__itemsRevision')) markCompactWire(wire);
        const decoded = decoder.decode(wire);
        assert.equal(decoded.ok, true);
        assert.deepEqual(decoded.snapshot.items, snapshot.items);
      };
      const first = { sessionId: 'session', items: [retained, cancelled], busy: true };
      deliver(first);
      const restored = { ...first, items: [retained], busy: !changeBusy };
      deliver(restored);
      deliver({ ...restored, items: [retained, nextPrompt], busy: true });
      deliver({ ...restored, items: [] });
      // A new turn after clearing must not splice onto the cancelled history.
      deliver({ ...restored, items: [nextPrompt], busy: true });
    });
  }
}

const row = (id) => ({ id, kind: 'assistant', text: `row ${id} `.repeat(40) });
const received = (encoded, compact) => {
  const wire = JSON.parse(JSON.stringify(encoded));
  if (compact && !Object.hasOwn(wire, '__itemsRevision')) markCompactWire(wire);
  return wire;
};

for (const compact of [false, true]) {
  test(`a peer that never announced prepend keeps receiving the whole list (compact=${compact})`, () => {
    const encoder = createSnapshotDeltaEncoder({ compact });
    const decoder = createSnapshotDeltaDecoder();
    const held = ['r0', 'r1'].map(row);
    decoder.decode(received(encoder.encode({ sessionId: 'session', items: held }), compact));
    const paged = { sessionId: 'session', items: [row('h0'), ...held] };
    const encoded = encoder.encode(paged);
    const patch = compact ? encoded.ip : encoded.__itemsPatch;
    assert.equal(compact ? patch.p : patch.prefix, 0);
    assert.equal((compact ? patch.a : patch.append).length, 3);
    assert.equal(Object.hasOwn(patch, compact ? 'h' : 'prepend'), false);
    assert.deepEqual(decoder.decode(received(encoded, compact)).snapshot.items, paged.items);
  });
}

// A realistic capped history: 50 newest-first prompts of ~1.3KB each, about
// the 68KB field the relay meter caught riding every submit.
const prompt = (index) => `prompt ${index}: ${'please look at the remote relay traffic again '.repeat(28)}`.trim();
const HISTORY_CAP = 50;
const fullHistory = Array.from({ length: HISTORY_CAP }, (_, index) => prompt(index));
const historyItems = [row('r0')];
const historySnapshot = (promptHistoryList, extra = {}) => ({
  sessionId: 'session',
  items: historyItems,
  streamingTail: null,
  busy: false,
  promptHistoryList,
  ...extra,
});
const resumeDigestsMatch = async (encoder, decoder) => {
  const [sent, held] = await Promise.all([
    viewResumeLane(encoder.resumePoint()),
    viewResumeLane(decoder.resumePoint()),
  ]);
  return sent !== null && held !== null && sent.revision === held.revision && sent.digest === held.digest;
};

for (const compact of [false, true]) {
  const statePatchOf = (encoded) => (compact ? { changed: encoded.sc, lists: encoded.sl } : encoded.__statePatch);

  test(`rewind, abort, truncation and reorder decode exactly, patched or whole (compact=${compact})`, async () => {
    const encoder = createSnapshotDeltaEncoder({ compact, historyPatch: true });
    const decoder = createSnapshotDeltaDecoder();
    decoder.decode(received(encoder.encode(historySnapshot(fullHistory)), compact));
    const changes = [
      ['rewind drops the newest prompt', (list) => list.slice(1)],
      ['abort hands a middle prompt back to the draft', (list) => [...list.slice(0, 3), ...list.slice(4)]],
      // Keeping the newest entry in place and cutting the rest is exactly a
      // "held index 0 moved to the front" patch, so it need not fall back.
      ['truncation with nothing new', (list) => list.slice(0, 20), (list) => ({ h: [list[0]], k: 19, x: 0 })],
      ['two held prompts swap places', (list) => [list[0], list[1], list[3], list[2], ...list.slice(4)]],
      [
        'two held prompts move to the front at once',
        (list) => [list[4], list[7], ...list.filter((_, i) => i !== 4 && i !== 7)],
      ],
      ['truncation to a single entry', (list) => list.slice(0, 1)],
      ['a new project swaps the whole list', () => ['other project prompt']],
      ['an emptied history', () => []],
      ['a history rebuilt from nothing', () => fullHistory.slice(0, 4)],
    ];
    let history = fullHistory;
    for (const [label, change, expectedPatch] of changes) {
      history = change(history);
      const next = historySnapshot(history);
      const encoded = encoder.encode(next);
      const patch = statePatchOf(encoded);
      if (expectedPatch) {
        assert.deepEqual(patch.lists.promptHistoryList, expectedPatch(history), `${label}: exact head patch`);
      } else if (patch.lists) {
        assert.ok(patch.lists.promptHistoryList.r, `${label}: only a runs patch replaces the field`);
        assert.equal(Object.hasOwn(patch.changed ?? {}, 'promptHistoryList'), false, label);
      } else {
        assert.deepEqual(patch.changed.promptHistoryList, history, `${label}: the whole field travels`);
      }
      const decoded = decoder.decode(received(encoded, compact));
      assert.equal(decoded.ok, true, label);
      assert.deepEqual(decoded.snapshot, next, label);
      assert.ok(await resumeDigestsMatch(encoder, decoder), `${label}: resume digest`);
    }
  });
}

test('a head patch that does not fit the held history is refused, never mis-applied', () => {
  for (const sl of [
    { promptHistoryList: { h: ['x'], k: 3 } },
    { promptHistoryList: { h: [], k: 1 } },
    { promptHistoryList: { h: ['x'], k: 0 } },
    // A removed index outside the held list, not an integer, or leaving too
    // few held entries for `k`.
    { promptHistoryList: { h: ['x'], k: 1, x: 2 } },
    { promptHistoryList: { h: ['x'], k: 1, x: -1 } },
    { promptHistoryList: { h: ['x'], k: 1, x: 0.5 } },
    { promptHistoryList: { h: ['x'], k: 1, x: '0' } },
    { promptHistoryList: { h: ['x'], k: 2, x: 0 } },
    { promptHistoryList: ['x'] },
    { busy: { h: ['x'], k: 1 } },
    // Runs past the held list, empty, fractional, or empty new entries.
    { promptHistoryList: { r: [[1, 5]] } },
    { promptHistoryList: { r: [] } },
    { promptHistoryList: { r: [[0, 0.5]] } },
    { promptHistoryList: { r: [[-1, 1]] } },
    { promptHistoryList: { r: [{ v: [] }] } },
    { promptHistoryList: { r: [[0, 1, 2]] } },
  ]) {
    const encoder = createSnapshotDeltaEncoder({ compact: true, historyPatch: true });
    const decoder = createSnapshotDeltaDecoder();
    decoder.decode(received(encoder.encode(historySnapshot(['b', 'a'])), true));
    const wire = { r: 2, sl, __v: 2 };
    assert.equal(decoder.decode(wire).ok, false, JSON.stringify(sl));
    // The held state is untouched: the next valid patch still applies.
    const next = historySnapshot(['c', 'b', 'a']);
    const decoded = decoder.decode(received(encoder.encode(next), true));
    assert.equal(decoded.ok, true);
    assert.deepEqual(decoded.snapshot, next);
  }
});
