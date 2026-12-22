import test from 'node:test';
import assert from 'node:assert/strict';

import { carriedFrom } from './list-carry.ts';
import { appendLiveTranscriptRows, projectSettledTranscriptRows } from './transcript-rows.ts';

function project(text) {
  return projectSettledTranscriptRows({
    sessionKey: 'session',
    items: [{ kind: 'user', id: text, text }],
    turnKeys: ['turn'],
    failedTurns: new Set(),
  }).rows;
}

test('a restart marker reads Interrupted, the implicit stop marker reads Cancelled', () => {
  for (const [marker, cause] of [
    ['[Request interrupted by process restart]', 'restart'],
    ['[Request interrupted]', undefined],
  ]) {
    const rows = project(marker);
    assert.equal(rows.length, 1);
    assert.equal(rows[0]._tag, 'AssistantPart');
    assert.equal(rows[0].item.kind, 'turndone');
    assert.equal(rows[0].item.status, 'cancelled');
    assert.equal(rows[0].item.cause, cause);
    assert.equal(rows[0].item.elapsedMs, 0);
  }
});

test('similar human prose remains a user message', () => {
  const rows = project('Please explain [Request interrupted]');
  assert.equal(rows.length, 1);
  assert.equal(rows[0]._tag, 'UserMessage');
});

test('failed turn rows preserve the terminal reason for the retry card', () => {
  const rows = projectSettledTranscriptRows({
    sessionKey: 'session',
    items: [
      { kind: 'user', id: 'u1', text: 'hello' },
      { kind: 'turndone', id: 'd1', status: 'failed', detail: 'Provider is busy at capacity.' },
    ],
    turnKeys: ['turn', 'turn'],
    failedTurns: new Set(['turn']),
  }).rows;
  assert.equal(rows.at(-1)._tag, 'Error');
  assert.equal(rows.at(-1).item.detail, 'Provider is busy at capacity.');
});

test('a delayed live item whose id already settled is not projected twice', () => {
  const settled = projectSettledTranscriptRows({
    sessionKey: 'session',
    items: [{ kind: 'assistant', id: 'a1', text: 'done' }],
    turnKeys: ['turn'],
    failedTurns: new Set(),
  });
  const rows = appendLiveTranscriptRows({
    sessionKey: 'session',
    settled,
    liveItem: { kind: 'assistant', id: 'a1', text: 'late replay' },
  });
  assert.equal(rows.length, 1);
  assert.equal(rows[0].item.text, 'done');
});

test('a failed turn keeps earlier statusdone rows instead of swallowing them when failure lands', () => {
  const beforeItems = [
    { kind: 'user', id: 'u1', text: 'hello' },
    { kind: 'statusdone', id: 's1', status: 'compacted', label: 'Conversation compacted' },
  ];
  const beforeRows = projectSettledTranscriptRows({
    sessionKey: 'session',
    items: beforeItems,
    turnKeys: ['turn', 'turn'],
    failedTurns: new Set(),
  }).rows;
  assert.equal(
    beforeRows.some((row) => row.item?.id === 's1'),
    true,
    'statusdone renders while turn runs'
  );

  const afterItems = [...beforeItems, { kind: 'turndone', id: 'd1', status: 'failed', detail: 'Provider error' }];
  const afterRows = projectSettledTranscriptRows({
    sessionKey: 'session',
    items: afterItems,
    turnKeys: ['turn', 'turn', 'turn'],
    failedTurns: new Set(['turn']),
  }).rows;
  assert.equal(
    afterRows.some((row) => row.item?.id === 's1'),
    true,
    'statusdone stays visible after turn fails'
  );
  assert.equal(afterRows.at(-1)?._tag, 'Error');
  assert.ok(afterRows.length >= beforeRows.length, 'row count does not drop when failure lands');
});

test('the row a stopped or failed turn ends in waits while its reply is still being drawn', () => {
  for (const status of ['cancelled', 'failed']) {
    const settled = projectSettledTranscriptRows({
      sessionKey: 'session',
      items: [
        { kind: 'user', id: 'u1', text: 'hello' },
        { kind: 'assistant', id: 'a1', text: 'an answer' },
        { kind: 'turndone', id: 'd1', status },
      ],
      turnKeys: ['turn', 'turn', 'turn'],
      failedTurns: new Set(status === 'failed' ? ['turn'] : []),
    });
    const drawing = appendLiveTranscriptRows({ sessionKey: 'session', settled, thinking: true, closing: true });
    assert.deepEqual(
      drawing.map((row) => row._tag),
      [...settled.rows.slice(0, -1).map((row) => row._tag), 'Thinking'],
      `${status}: the band stands alone`
    );
    const drawn = appendLiveTranscriptRows({ sessionKey: 'session', settled, prior: drawing });
    assert.deepEqual(drawn, settled.rows, `${status}: its end takes the band's place`);
    assert.equal(carriedFrom(drawn)?.kept, drawing.length - 1, `${status}: only the end is new`);
  }
});
