import assert from 'node:assert/strict';
import test from 'node:test';
import {
  createSuggestionController,
  NEXT_MESSAGE_PROMPT,
  suggestionStep,
  usableSuggestion,
} from './next-message-suggestion.ts';

function harness() {
  const calls = [];
  const pending = [];
  const shown = [];
  const controller = createSuggestionController(
    (request) => {
      calls.push(request);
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

test('a dropped guess shows nothing when its answer arrives, and cancels nothing on the runtime', async () => {
  const { controller, calls, pending, shown } = harness();
  const asked = controller.request('s1');
  controller.drop();
  pending[0].resolve({ value: { text: 'run the tests' } });
  await asked;
  assert.deepEqual(shown, []);
  assert.deepEqual(
    calls.map((call) => call.capability),
    ['askSide']
  );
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

test('a finished turn asks for a suggestion even while the user drafts; a hidden pane, a new turn or the toggle drop it', () => {
  const state = { enabled: true, active: true, turnBusy: false, finished: false, sessionId: 's1' };
  assert.equal(suggestionStep(state), 'keep');
  assert.equal(suggestionStep({ ...state, finished: true }), 'request');
  assert.equal(suggestionStep({ ...state, turnBusy: true }), 'drop');
  assert.equal(suggestionStep({ ...state, enabled: false, finished: true }), 'drop');
  assert.equal(suggestionStep({ ...state, active: false, finished: true }), 'drop');
  assert.equal(suggestionStep({ ...state, finished: true, sessionId: undefined }), 'keep');
});

test('only one line a user would send is a suggestion', () => {
  assert.equal(usableSuggestion('  이제 커밋해줘  '), '이제 커밋해줘');
  assert.equal(usableSuggestion('테스트 돌려줘'), '테스트 돌려줘');
  assert.equal(usableSuggestion('“push it”'), 'push it');
  assert.equal(usableSuggestion('yes'), 'yes');
  assert.equal(usableSuggestion('continue'), 'continue');
  assert.equal(usableSuggestion('fix #123'), 'fix #123');
  assert.equal(usableSuggestion('run_tests -v'), 'run_tests -v');
  assert.equal(usableSuggestion('Sure, go ahead'), 'Sure, go ahead');
  assert.equal(usableSuggestion("I can't reproduce it"), "I can't reproduce it");
  assert.equal(usableSuggestion('Let me see the diff'), 'Let me see the diff');
  assert.equal(usableSuggestion("Here's the error log"), "Here's the error log");
  assert.equal(usableSuggestion('None of these work, try again'), 'None of these work, try again');
  assert.equal(usableSuggestion('fix __init__.py import'), 'fix __init__.py import');
  assert.equal(usableSuggestion('update src/**/*.ts'), 'update src/**/*.ts');
  assert.equal(usableSuggestion('다른 방법 제안할 수 있어?'), '다른 방법 제안할 수 있어?');
  assert.equal(usableSuggestion('더 이상 질문 없습니다'), '더 이상 질문 없습니다');
  assert.equal(usableSuggestion('감사 로그 확인해줘'), '감사 로그 확인해줘');
  assert.equal(usableSuggestion('잘 됐는지 확인해줘'), '잘 됐는지 확인해줘');
  assert.equal(usableSuggestion(''), '');
  assert.equal(usableSuggestion('first\nsecond'), '');
  assert.equal(usableSuggestion('(no obvious next message)'), '');
  assert.equal(usableSuggestion('[none]'), '');
  assert.equal(usableSuggestion('x'.repeat(101)), '');
});

test('a suggestion holds 2 to 12 words under 100 characters; one word only when it is a whole reply', () => {
  assert.equal(
    usableSuggestion('one two three four five six seven eight nine ten eleven twelve'),
    'one two three four five six seven eight nine ten eleven twelve'
  );
  assert.equal(usableSuggestion('one two three four five six seven eight nine ten eleven twelve thirteen'), '');
  assert.equal(usableSuggestion(`run ${'x'.repeat(95)}`), `run ${'x'.repeat(95)}`);
  assert.equal(usableSuggestion(`run ${'x'.repeat(96)}`), '', '100 characters');
  for (const single of ['yes', 'OK', 'push.', 'commit', '네', '응', '커밋해줘', '계속해', '/compact']) {
    assert.equal(usableSuggestion(single), single, `a whole reply in one word: ${single}`);
  }
  for (const single of ['done', 'tests', 'Refactor', '테스트', '완료']) {
    assert.equal(usableSuggestion(single), '', `too little to guess from: ${single}`);
  }
});

test('usableSuggestion rejects errors, labels, several sentences, praise and silence notes', () => {
  for (const sample of [
    'API Error: 529 overloaded',
    'Prompt is too long',
    'Request timed out',
    'Suggestion: run the tests',
    '제안: 테스트 돌려줘',
    'Fixed it. Now push it',
    '고쳤어. 이제 커밋해줘',
    'looks good, push it',
    'thanks, commit this',
    'Perfect, ship it',
    '감사합니다 커밋해줘',
    '잘했어 이제 푸시해',
    'I would stay silent here',
    'silence',
    'Nothing found.',
  ]) {
    assert.equal(usableSuggestion(sample), '', `expected to be rejected: ${sample}`);
  }
});

test('usableSuggestion rejects markdown formatting', () => {
  for (const sample of [
    '`git status`',
    'run `npm test`',
    '# Next step',
    '## Summary',
    '- run the tests',
    '* commit this',
    '1. run the tests',
    '**push it**',
    '__push it__',
  ]) {
    assert.equal(usableSuggestion(sample), '', `expected markdown sample to be rejected: ${sample}`);
  }
});

test('usableSuggestion rejects assistant-voice and meta replies in English and Korean', () => {
  for (const sample of [
    'I can run the tests for you',
    "I'll commit those changes",
    'I’ll check the diff',
    'Let me know if you want me to push',
    'Here is a suggested follow-up',
    "Here's what you can ask next",
    'Would you like me to run the tests?',
    'No obvious next message',
    'Nothing to suggest',
    'None',
    'None.',
    'N/A',
    '도움이 되셨으면 좋겠습니다',
    '추가로 알려드릴까요?',
    '제안할 다음 메시지가 없어요',
    '적절한 다음 메시지가 없네요',
    '없습니다.',
  ]) {
    assert.equal(usableSuggestion(sample), '', `expected assistant/meta sample to be rejected: ${sample}`);
  }
});
