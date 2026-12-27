import assert from 'node:assert/strict';
import test from 'node:test';
import { adoptTranscriptIdentity, createTranscriptIdentityReconciler } from './transcript-identity.ts';

// Four rows per turn; the texts are never prefixes of each other.
const turnRow = (index, prefix) => {
  const turn = Math.floor(index / 4);
  const kind = ['user', 'tool', 'assistant', 'turndone'][index % 4];
  return {
    id: `${prefix}${index}`,
    kind,
    ...(kind === 'user' ? { text: `question ${turn}.` } : {}),
    ...(kind === 'assistant' ? { text: `answer ${turn}.` } : {}),
    ...(kind === 'tool' ? { name: 'read' } : {}),
    ...(kind === 'turndone' ? { status: 'done', label: `Worked ${turn}s` } : {}),
  };
};
const turnRows = (from, to, prefix = 'h') => Array.from({ length: to - from }, (_, i) => turnRow(from + i, prefix));

test('an older page that starts at an arbitrary row keeps its own ids and the displayed ones', () => {
  // The displayed window ends on a turn-completion row; the page's first row
  // is another turn-completion row. That lone weak match used to give the
  // page's first row the newest row's id.
  const previous = turnRows(64, 128);
  const incoming = turnRows(3, 128);
  const result = adoptTranscriptIdentity({ items: previous, tail: null }, incoming, null);
  assert.equal(result.items, undefined, 'every row keeps the id it arrived with');
  assert.equal(result.offset, 0);

  const reconciler = createTranscriptIdentityReconciler();
  reconciler.reconcile({ sessionId: 's', items: previous });
  const paged = reconciler.reconcile({ sessionId: 's', items: incoming });
  const ids = paged.items.map((item) => item.id);
  assert.equal(new Set(ids).size, ids.length, 'no id appears twice');
  assert.deepEqual(
    ids,
    incoming.map((item) => item.id)
  );
  // The page became the baseline: the next live append aligns against it.
  const appended = reconciler.reconcile({ sessionId: 's', items: [...incoming, turnRow(128, 'h')] });
  assert.deepEqual(
    appended.items.map((item) => item.id),
    [...ids, 'h128']
  );
});

test('a repeated tail window retains the displayed row ids across source namespaces', () => {
  const previous = Array.from({ length: 2000 }, (_, index) => ({
    kind: 'statusdone',
    id: `old-${index}`,
    status: 'done',
  }));
  const incoming = previous.slice(-500).map((item, index) => ({ ...item, id: `disk-${index}` }));
  const result = adoptTranscriptIdentity({ items: previous, tail: null }, incoming, null);
  assert.equal(result.offset, 1500);
  assert.deepEqual(
    result.items.map((item) => item.id),
    previous.slice(-500).map((item) => item.id)
  );
});
