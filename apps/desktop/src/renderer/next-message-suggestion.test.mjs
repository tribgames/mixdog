import assert from 'node:assert/strict';
import test from 'node:test';
import { createSuggestionController, NEXT_MESSAGE_PROMPT, usableSuggestion } from './next-message-suggestion.ts';

function harness() {
  const calls = [];
  const pending = [];
  const shown = [];
  const controller = createSuggestionController(
    (request) => {
      calls.push(request);
      if (request.capability === 'cancelSide') return Promise.resolve({ value: {} });
      return new Promise((resolve, reject) => pending.push({ resolve, reject }));
    },
    (text) => shown.push(text)
  );
  return { controller, calls, pending, shown };
}

test('a suggestion is asked in the background and shown once it is one sendable line', async () => {
  const { controller, calls, pending, shown } = harness();
  const asked = controller.request('s1');
  assert.deepEqual(calls, [{ capability: 'askSide', sessionId: 's1', args: [NEXT_MESSAGE_PROMPT, true] }]);
  pending[0].resolve({ value: { text: ' "run the tests" ' } });
  await asked;
  assert.deepEqual(shown, ['run the tests']);
  assert.equal(controller.current(), 'run the tests');
});

test('cancelling stops the running question and a late answer shows nothing', async () => {
  const { controller, calls, pending, shown } = harness();
  const asked = controller.request('s1');
  controller.cancel();
  assert.deepEqual(calls.at(-1), { capability: 'cancelSide', sessionId: 's1' });
  pending[0].resolve({ value: { text: 'run the tests' } });
  await asked;
  assert.deepEqual(shown, []);
  controller.cancel();
  assert.equal(calls.filter((call) => call.capability === 'cancelSide').length, 1);
});

test('dropping for a side question of the user cancels nothing on the runtime', async () => {
  const { controller, calls, pending, shown } = harness();
  const asked = controller.request('s1');
  controller.drop();
  pending[0].reject(new Error('cancelled'));
  await asked;
  assert.deepEqual(
    calls.map((call) => call.capability),
    ['askSide']
  );
  assert.deepEqual(shown, []);
});

test('a shown suggestion is cleared by a drop, and a failed guess shows nothing', async () => {
  const { controller, pending, shown } = harness();
  const first = controller.request('s1');
  pending[0].resolve({ text: 'commit this' });
  await first;
  controller.drop();
  assert.deepEqual(shown, ['commit this', '']);
  const second = controller.request('s1');
  pending[1].reject(new Error('Not asked'));
  await second;
  assert.deepEqual(shown, ['commit this', '']);
});

test('only one line a user would send is a suggestion', () => {
  assert.equal(usableSuggestion('  이제 커밋해줘  '), '이제 커밋해줘');
  assert.equal(usableSuggestion('“push it”'), 'push it');
  assert.equal(usableSuggestion(''), '');
  assert.equal(usableSuggestion('first\nsecond'), '');
  assert.equal(usableSuggestion('(no obvious next message)'), '');
  assert.equal(usableSuggestion('x'.repeat(101)), '');
});
