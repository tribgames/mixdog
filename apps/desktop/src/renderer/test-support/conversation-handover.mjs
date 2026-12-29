// A conversation going to another window and coming back, as the main window's page sees it.
import assert from 'node:assert/strict';
import { act } from 'react';

export const modules = async () => ({
  ...(await import('../conversation-handover.ts')),
  ...(await import('../composer-draft.ts')),
  ...(await import('../reply-quotes.ts')),
  ...(await import('../composer-skill.ts')),
});

/** What the bridge does to a handover: another window gets a copy. */
export const overBridge = (handover) => JSON.parse(JSON.stringify(handover));
export const collected = async (sessionId) => {
  const { collectConversation } = await modules();
  let handover;
  await act(async () => {
    handover = overBridge(await collectConversation(sessionId));
  });
  return handover;
};
/** The host answers `name` as `answer` says; one asked for again after `answers[name]` changed gets the new answer. */
export function answering(pane, answers) {
  const invoke = pane.window.mixdogDesktop.invokeCapability;
  pane.window.mixdogDesktop.invokeCapability = async (request, options) => {
    const asked = invoke(request, options);
    const answer = answers[request.capability];
    return answer ? { value: await answer(request) } : asked;
  };
}
export const never = () => new Promise(() => {});
/** Waits by time: a digest or a file read of another thread takes more turns the busier the machine is. */
export const until = async (done) => {
  const deadline = process.hrtime.bigint() + 5_000_000_000n;
  while (!done() && process.hrtime.bigint() < deadline) {
    await act(async () => {
      await new Promise((resolve) => setImmediate(resolve));
    });
  }
  assert.ok(done(), 'it did not come');
};
/** The conversation closes here and opens from what it took along. */
export const reopened = async (pane, chat, handover) => {
  const { restoreConversation } = await modules();
  await pane.close();
  await act(async () => restoreConversation(chat.shown, handover));
  await pane.show(chat);
};
