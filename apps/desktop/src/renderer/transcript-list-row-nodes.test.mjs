import assert from 'node:assert/strict';
import test from 'node:test';
import { createTranscriptRowNodes } from './transcript-list-row-nodes.ts';

const rowsOf = (paints) => paints.map((paint, index) => ({ _tag: 'AssistantPart', key: String(index), paint }));

test('painted neighbours skip blank rows and each row renders at most once', () => {
  const rows = rowsOf([true, false, false, true, false, true, false]);
  const calls = [];
  const nodes = createTranscriptRowNodes(rows, (row, index) => {
    calls.push(index);
    return row.paint ? `row-${index}` : null;
  });
  assert.equal(nodes.paintedAbove(3), 0);
  assert.equal(nodes.paintedBelow(0), 3);
  assert.equal(nodes.paintedAbove(5), 3);
  assert.equal(nodes.paintedBelow(5), 7);
  assert.equal(nodes.paintedAbove(0), -1);
  // Blank rows inside an already walked run reuse its answer.
  assert.equal(nodes.paintedAbove(2), 0);
  assert.equal(nodes.paintedBelow(1), 3);
  assert.equal(nodes.paintedBelow(6), 7);
  assert.equal(nodes.nodeAt(3), 'row-3');
  assert.equal(new Set(calls).size, calls.length, 'no row rendered twice');
  assert.ok(!calls.includes(5), 'a row is rendered only when something reads it');
});

test('a run walked from below agrees with a fresh walk', () => {
  const paints = [false, true, false, false, false, true, false, false, true];
  const rows = rowsOf(paints);
  const render = (row) => (row.paint ? 'x' : false);
  const cached = createTranscriptRowNodes(rows, render);
  for (let index = rows.length - 1; index >= 0; index -= 1) cached.paintedAbove(index);
  for (let index = 0; index < rows.length; index += 1) {
    const fresh = createTranscriptRowNodes(rows, render);
    assert.equal(cached.paintedAbove(index), fresh.paintedAbove(index), `above ${index}`);
    assert.equal(cached.paintedBelow(index), fresh.paintedBelow(index), `below ${index}`);
    let above = index - 1;
    while (above >= 0 && !paints[above]) above -= 1;
    let below = index + 1;
    while (below < rows.length && !paints[below]) below += 1;
    assert.equal(fresh.paintedAbove(index), above);
    assert.equal(fresh.paintedBelow(index), below);
  }
});

test('retain bounds cached nodes to the committed window and pins while preserving blank neighbours', () => {
  // Blank runs at [1, 2] and [5, 6] separate painted rows across disjoint windows.
  const rows = rowsOf([true, false, false, true, true, false, false, true, true, false, true, true]);
  let serial = 0;
  const calls = [];
  const nodes = createTranscriptRowNodes(rows, (row, index) => {
    calls.push(index);
    return row.paint ? { index, serial: ++serial } : null;
  });

  // Initial window [0..3] with pinned [10]; row 3 probes boundary neighbour 4, pin 10 probes 9 and 11.
  const row0 = nodes.nodeAt(0);
  const row3 = nodes.nodeAt(3);
  const pin10 = nodes.nodeAt(10);
  assert.equal(nodes.paintedBelow(0), 3);
  assert.equal(nodes.paintedBelow(3), 4);
  assert.equal(nodes.paintedAbove(10), 8);
  assert.equal(nodes.paintedBelow(10), 11);
  nodes.retain({ start: 0, end: 3, pinnedOutside: [10] });
  nodes.retain({ start: 0, end: 3, pinnedOutside: [10] });

  // Uncommitted probe of disjoint row 8 must not evict committed [0..3] or pin 10.
  const spec8 = nodes.nodeAt(8);
  assert.equal(nodes.nodeAt(0), row0);
  assert.equal(nodes.nodeAt(3), row3);
  assert.equal(nodes.nodeAt(10), pin10);

  // Overlapping window [3..4] with pin 10 keeps surviving row 3 and pin 10 without re-rendering.
  const callsBeforeOverlap = calls.length;
  assert.equal(nodes.nodeAt(3), row3);
  assert.equal(nodes.nodeAt(10), pin10);
  assert.equal(calls.length, callsBeforeOverlap);
  const row4 = nodes.nodeAt(4);
  assert.equal(nodes.paintedBelow(4), 7);
  nodes.retain({ start: 3, end: 4, pinnedOutside: [10] });

  // Disjoint window [8..11] evicts [3..4] and boundary neighbour 7, while keeping pin 10's identity.
  const row8 = nodes.nodeAt(8);
  assert.notEqual(row8, spec8, 'uncommitted probe 8 was evicted on prior commit');
  assert.equal(nodes.nodeAt(10), pin10, 'pinned row keeps identity across windows');
  nodes.retain({ start: 8, end: 11, pinnedOutside: [] });

  // Evicted rows and blank runs still resolve paints/neighbours without re-rendering.
  const callsBeforeLookup = calls.length;
  assert.equal(nodes.paints(0), true);
  assert.equal(nodes.paints(5), false);
  assert.equal(nodes.paintedBelow(0), 3);
  assert.equal(nodes.paintedAbove(7), 4);
  assert.equal(nodes.paintedBelow(4), 7);
  assert.equal(calls.length, callsBeforeLookup, 'blank-neighbour lookups do not re-render evicted rows');

  // Re-visiting scrolled-away rows and boundary neighbours yields fresh elements.
  assert.notEqual(nodes.nodeAt(0), row0, 'scrolled-away row 0 was evicted');
  assert.notEqual(nodes.nodeAt(4), row4, 'scrolled-away row 4 was evicted');
  const callsBefore7 = calls.length;
  nodes.nodeAt(7);
  assert.equal(calls.length, callsBefore7 + 1, 'materialized boundary neighbour 7 was evicted');

  // Empty range with only pinnedOutside keeps pinned row and evicts normal window.
  nodes.retain({ start: -1, end: -1, pinnedOutside: [10] });
  assert.equal(nodes.nodeAt(10), pin10);
  assert.notEqual(nodes.nodeAt(8), row8);
});

test('a row that stays is drawn among those that stay, one easing shut where it stands', () => {
  const rows = rowsOf([true, true, true, true]);
  const seen = [];
  const nodes = createTranscriptRowNodes(
    rows,
    (row, index, among) => seen.push([row.key, index, among.map(({ key }) => key).join('')]),
    new Set(['1'])
  );
  for (const index of [0, 1, 3]) nodes.nodeAt(index);
  assert.deepEqual(seen, [
    ['0', 0, '023'],
    ['1', 1, '0123'],
    ['3', 2, '023'],
  ]);
});
