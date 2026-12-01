import assert from 'node:assert/strict';
import test from 'node:test';

import { resolveAction } from '../src/actions/action-route.mjs';

test('a composer prediction and its cancellation address the bound thread without an op', () => {
  const ctx = { threadId: 'thread-a' };
  assert.deepEqual(resolveAction('predictNextMessage', ['turn-a', 'prediction-a', 'ko'], ctx), {
    method: 'thread/prediction',
    params: { threadId: 'thread-a', afterTurnId: 'turn-a', predictionId: 'prediction-a', locale: 'ko' },
  });
  assert.deepEqual(resolveAction('cancelNextMessagePrediction', ['prediction-a'], ctx), {
    method: 'thread/prediction/cancel',
    params: { threadId: 'thread-a', predictionId: 'prediction-a' },
  });
});
