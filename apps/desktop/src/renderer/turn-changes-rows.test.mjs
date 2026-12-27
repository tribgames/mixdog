import assert from 'node:assert/strict';
import test from 'node:test';
import { projectSettledTranscriptRows } from './transcript-rows.ts';
import { transcriptRowNode } from './conversation-support.tsx';

/** Turn keys follow the prompt that opened each turn, like transcriptTurnKeys. */
function project(items, failed = []) {
  let turn = '';
  const turnKeys = items.map((item) => {
    if (item.kind === 'user') turn = `turn:${item.id}`;
    return turn;
  });
  return projectSettledTranscriptRows({ sessionKey: 's', items, turnKeys, failedTurns: new Set(failed) }).rows;
}
const cards = (rows) =>
  rows.flatMap((row) => (row.turnChanges ? [{ tag: row._tag, key: row.key, ...row.turnChanges }] : []));

test('one card per checkpoint, on the row holding its last turndone', () => {
  const rows = project([
    { kind: 'user', id: 'u1', text: 'one', checkpointId: 'cp-1' },
    { kind: 'assistant', id: 'a1', text: 'done' },
    { kind: 'turndone', id: 'd1', status: 'complete' },
    { kind: 'user', id: 'u2', text: 'two' },
    { kind: 'assistant', id: 'a2', text: 'done' },
    { kind: 'turndone', id: 'd2', status: 'complete' },
  ]);
  assert.deepEqual(cards(rows), [
    { tag: 'AssistantPart', key: 's:a1', checkpointId: 'cp-1', boundary: 'd1', trailing: false },
    // Without a checkpointId the prompt's own id names the checkpoint.
    { tag: 'AssistantPart', key: 's:a2', checkpointId: 'u2', boundary: 'd2', trailing: true },
  ]);
});

test('a running turn (no turndone yet) has no card; a failed turn keeps its card on the error row', () => {
  assert.deepEqual(
    cards(
      project([
        { kind: 'user', id: 'u1', text: 'one' },
        { kind: 'assistant', id: 'a1', text: 'working' },
      ])
    ),
    []
  );
  const failed = project(
    [
      { kind: 'user', id: 'u1', text: 'one' },
      { kind: 'turndone', id: 'd1', status: 'failed' },
    ],
    ['turn:u1']
  );
  assert.deepEqual(cards(failed), [
    { tag: 'Error', key: 's:failed:turn:u1', checkpointId: 'u1', boundary: 'd1', trailing: true },
  ]);
});

test('a sign-in-expired failure offers Sign in again and a retry for after signing in', () => {
  const items = [
    { kind: 'user', id: 'u1', text: 'one' },
    { kind: 'turndone', id: 'd1', status: 'failed', message: 'Sign-in expired.', errorKind: 'reauth' },
  ];
  const row = project(items, ['turn:u1']).find((candidate) => candidate._tag === 'Error');
  const retried = [];
  const node = transcriptRowNode(row, {
    disclosureScope: 's',
    optimisticActivityStartedAt: 0,
    readOnly: false,
    renderAssistantRow: () => 'assistant',
    retryDisabled: false,
    settledItems: items,
    settledTurnKeys: items.map(() => 'turn:u1'),
    snapshot: { sessionId: 's' },
    onRetryTurn(key) {
      retried.push(key);
    },
    onOpenSettings() {},
  });
  const notice = row.turnChanges ? node.props.children[0] : node;
  assert.ok(notice.props.action, 'Sign in again stays');
  assert.equal(typeof notice.props.onRetry, 'function');
  notice.props.onRetry();
  assert.deepEqual(retried, ['turn:u1']);
});
