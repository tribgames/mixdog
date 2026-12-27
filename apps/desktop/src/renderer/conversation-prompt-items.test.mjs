import assert from 'node:assert/strict';
import test from 'node:test';
import { pendingPromptTranscriptItems } from './conversation-prompt-items.ts';

test("a group room's user row, posted under the submission id, releases the sent prompt's pending twin", () => {
  // The room posts the row under the submission id (rooms/live.rs `submission_row_id`), its `messageId` the row's id.
  const settled = [
    { kind: 'user', id: 's1', text: 'hi', messageId: 's1', room: { kind: 'user', id: 's1' } },
    { kind: 'notice', id: 'n2', text: 'ok', room: { kind: 'speech', id: 'row_1' } },
  ];
  const pending = { id: 's1', kind: 'user', text: 'hi', pending: true, accepted: true, submittedAt: 1 };
  assert.deepEqual(pendingPromptTranscriptItems([pending], settled), []);
});

test("another surface's user row never releases this pane's prompt, before or after its own row", () => {
  const pending = { kind: 'user', pending: true, accepted: true };
  const optimistic = [
    { ...pending, id: 's1', text: 'hi', submittedAt: 1 },
    { ...pending, id: 's2', text: 'hm', submittedAt: 2 },
  ];
  const user = (id, text) => ({ kind: 'user', id, text });
  const held = (prompts, settled) => pendingPromptTranscriptItems(prompts, settled).map((item) => item.id);
  const old = [user('u0', 'earlier'), { kind: 'assistant', id: 'a0', text: 'ok' }];
  assert.deepEqual(held(optimistic, [...old, user('other-device', 'from the phone')]), ['s1', 's2']);
  assert.deepEqual(held(optimistic, [...old, user('other-device', 'x'), user('s1', 'hi')]), ['s2']);
  assert.deepEqual(held(optimistic, [user('older', 'paged in'), ...old, user('s2', 'hm')]), ['s1']);
});
