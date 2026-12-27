// Where a model's thoughts stand in the transcript as its turn runs, from the core's own notifications to the rows drawn:
// every row in the order it happened, in its place for good, and the same rows once the conversation is read again.
import assert from 'node:assert/strict';
import test from 'node:test';
import { transcriptTurnKeys } from './renderer-logic.mjs';
import { useConversationRetry } from './use-conversation-retry.ts';

test('a retry of a turn that failed with thoughts alone sends its message again', async () => {
  const items = [
    { kind: 'user', id: 'u1', text: 'Fix it', checkpointId: 'cp1' },
    { kind: 'thought', id: 'r1', text: 'First I look.' },
    { kind: 'turndone', id: 'd1', status: 'error', attemptId: 'att1', checkpointId: 'cp1' },
  ];
  const retry = async (all) => {
    const keys = transcriptTurnKeys(all);
    const done = [];
    const { retryTurn } = useConversationRetry(
      all,
      keys,
      async (text) => done.push(`sent ${text}`) > 0,
      async () => done.push('resumed') > 0
    );
    assert.equal(await retryTurn(keys[0]), true);
    return done;
  };
  assert.deepEqual(await retry(items), ['sent Fix it']);
  const answered = items.toSpliced(2, 0, { kind: 'assistant', id: 'a1', text: 'It is' });
  assert.deepEqual(await retry(answered), ['resumed'], 'a turn that wrote something goes on from there');
});
