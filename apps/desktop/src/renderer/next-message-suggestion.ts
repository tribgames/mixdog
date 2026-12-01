// Next-message suggestion: after a reply, one background side question asks the
// session's own model what the user would type next. The state flow lives here,
// free of React; the composer shows the text as its placeholder.
import { useCallback, useEffect, useRef, useState, useSyncExternalStore } from 'react';
import { answerText, type BtwInvoke } from './btw-side-question';
import { getNextMessageSuggestion, subscribeNextMessageSuggestion } from './next-message-suggestion-preference';

export const NEXT_MESSAGE_PROMPT =
  'Predict the message the user would most naturally send next in this conversation. Reply with that message only, written as the user, in the language the user writes in, on one line of 2 to 12 words. Do not answer, evaluate or explain anything. If no next message is obvious, reply with nothing at all.';

const MAX_SUGGESTION_LENGTH = 100;

/** The reply as a suggestion, or '' when it is not one line a user would send. */
export function usableSuggestion(reply: string): string {
  const text = reply
    .trim()
    .replace(/^["'“‘「]+|["'”’」]+$/g, '')
    .trim();
  if (!text || text.includes('\n') || text.length > MAX_SUGGESTION_LENGTH) return '';
  // A bracketed reply is a note about the guess, not the guess.
  if (/^[([]/.test(text)) return '';
  return text;
}

export function createSuggestionController(invoke: BtwInvoke, onChange: (text: string) => void) {
  let text = '';
  let ticket = 0;
  let pendingSession = '';
  const publish = (next: string) => {
    if (next === text) return;
    text = next;
    onChange(next);
  };
  /** Forgets the suggestion and any answer on its way, asking nothing of the runtime. */
  const drop = () => {
    ticket += 1;
    pendingSession = '';
    publish('');
  };
  /** Drops, and cancels the question still running. */
  const cancel = () => {
    const sessionId = pendingSession;
    drop();
    if (sessionId) void Promise.resolve(invoke({ capability: 'cancelSide', sessionId })).catch(() => undefined);
  };
  const request = (sessionId: string) => {
    cancel();
    const mine = ticket;
    pendingSession = sessionId;
    return Promise.resolve(invoke({ capability: 'askSide', sessionId, args: [NEXT_MESSAGE_PROMPT, true] })).then(
      (result) => {
        if (mine !== ticket) return;
        pendingSession = '';
        publish(usableSuggestion(answerText(result)));
      },
      () => {
        // A refused or failed guess shows nothing.
        if (mine === ticket) pendingSession = '';
      }
    );
  };
  return { request, cancel, drop, current: () => text };
}

/**
 * One suggestion per finished turn of this session. `idle` = the composer is empty and free to show one;
 * `sideBusy` = a /btw question owns the session's side run, which already ended ours.
 */
export function useNextMessageSuggestion({
  sessionId,
  turnBusy,
  idle,
  sideBusy,
}: {
  sessionId: string | undefined;
  turnBusy: boolean;
  idle: boolean;
  sideBusy: boolean;
}) {
  const enabled = useSyncExternalStore(subscribeNextMessageSuggestion, getNextMessageSuggestion, () => false);
  const [text, setText] = useState('');
  const controller = useRef<ReturnType<typeof createSuggestionController> | null>(null);
  controller.current ||= createSuggestionController(
    (request) => window.mixdogDesktop.invokeCapability(request),
    setText
  );
  const api = controller.current;
  // Leaving the session (or unmounting) cancels the question and drops the text.
  // biome-ignore lint/correctness/useExhaustiveDependencies: sessionId is the reset trigger; the body does not read it
  useEffect(() => api.cancel, [api, sessionId]);
  const last = useRef({ sessionId, turnBusy });
  useEffect(() => {
    const finished = last.current.sessionId === sessionId && last.current.turnBusy && !turnBusy;
    last.current = { sessionId, turnBusy };
    if (sideBusy) api.drop();
    else if (!enabled || !idle || turnBusy) api.cancel();
    else if (finished && sessionId) void api.request(sessionId);
  }, [api, enabled, idle, sessionId, sideBusy, turnBusy]);
  /** Hands the shown suggestion over and clears it; '' when none shows. */
  const take = useCallback(() => {
    const current = api.current();
    if (current) api.drop();
    return current;
  }, [api]);
  return { text, take };
}
