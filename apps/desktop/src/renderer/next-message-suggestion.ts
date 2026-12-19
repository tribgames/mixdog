// Next-message suggestion: after a reply, one background side question asks the
// session's own model what the user would type next. The state flow lives here,
// free of React; the composer shows the text as its placeholder.
import { useCallback, useEffect, useRef, useState, useSyncExternalStore } from 'react';
import { answerText, type BtwInvoke } from './btw-side-question';
import { getNextMessageSuggestion, subscribeNextMessageSuggestion } from './next-message-suggestion-preference';

export const NEXT_MESSAGE_PROMPT =
  'Predict the message the user would most naturally send next in this conversation. Reply with that message only, written as the user, in the language the user writes in, on one line of 2 to 12 words. Do not answer, evaluate or explain anything. If no next message is obvious, reply with nothing at all.';

const MAX_SUGGESTION_LENGTH = 100;
const MARKDOWN_RE =
  /`|^(?:#{1,6}\s|[-*+]\s|\d+\.\s)|(?:^|\s)\*\*[^*\s][^*]*\*\*(?=\s|[.,!?:;]|$)|(?:^|\s)__[^_\s][^_]*\s[^_]*__(?=\s|[.,!?:;]|$)/;
const ASSISTANT_OR_META_EN_RE =
  /^(?:i can\s+|i['’]ll\b|let me (?:know|help)\b|here(?:\s+is|['’]s)\s+(?:(?:a|the)\s+)?(?:suggested|possible|next|follow-up)\b|here(?:\s+is|['’]s)\s+what you (?:can|could|might) ask\b|would you like\b|do you want me to\b|no (?:obvious|next message|suggestion)\b|nothing to suggest\b|(?:none|n\/a)\.?$)/i;
const ASSISTANT_OR_META_KO_RE =
  /도움이 되|도와드릴|알려드릴|제안할\s*(?:다음\s*)?(?:메시지|내용)가\s*없|다음\s*메시지가\s*없|^(?:없습니다|없어요|없음)\.?$/;

/** The reply as a suggestion, or '' when it is not one line a user would send. */
export function usableSuggestion(reply: string): string {
  const text = reply
    .trim()
    .replace(/^["'“‘「]+|["'”’」]+$/g, '')
    .trim();
  if (!text || /[\r\n]/.test(text) || text.length > MAX_SUGGESTION_LENGTH) return '';
  // A bracketed reply is a note about the guess, not the guess.
  if (/^[([]/.test(text)) return '';
  if (MARKDOWN_RE.test(text)) return '';
  if (ASSISTANT_OR_META_EN_RE.test(text) || ASSISTANT_OR_META_KO_RE.test(text)) return '';
  return text;
}

export function createSuggestionController(invoke: BtwInvoke, onChange: (text: string) => void) {
  let text = '';
  let ticket = 0;
  const publish = (next: string) => {
    if (next === text) return;
    text = next;
    onChange(next);
  };
  /**
   * Forgets the suggestion and any answer on its way. Nothing is cancelled on the runtime: the session has one side
   * run, which by now may be a question the user asked on another surface; the runtime ends a guess when a turn starts.
   */
  const drop = () => {
    ticket += 1;
    publish('');
  };
  const request = (sessionId: string) => {
    drop();
    const mine = ticket;
    return Promise.resolve(invoke({ capability: 'askSide', sessionId, args: [NEXT_MESSAGE_PROMPT, true] })).then(
      (result) => {
        if (mine === ticket) publish(usableSuggestion(answerText(result)));
      },
      // A refused or failed guess shows nothing.
      () => undefined
    );
  };
  return { request, drop, current: () => text };
}

/** One suggestion per finished turn of this session. `idle` = the composer is empty and free to show one. */
export function useNextMessageSuggestion({
  sessionId,
  turnBusy,
  idle,
}: {
  sessionId: string | undefined;
  turnBusy: boolean;
  idle: boolean;
}) {
  const enabled = useSyncExternalStore(subscribeNextMessageSuggestion, getNextMessageSuggestion, () => false);
  const [text, setText] = useState('');
  const controller = useRef<ReturnType<typeof createSuggestionController> | null>(null);
  controller.current ||= createSuggestionController(
    (request) => window.mixdogDesktop.invokeCapability(request),
    setText
  );
  const api = controller.current;
  // Leaving the session (or unmounting) drops the text and the answer on its way.
  // biome-ignore lint/correctness/useExhaustiveDependencies: sessionId is the reset trigger; the body does not read it
  useEffect(() => api.drop, [api, sessionId]);
  const last = useRef({ sessionId, turnBusy });
  useEffect(() => {
    const finished = last.current.sessionId === sessionId && last.current.turnBusy && !turnBusy;
    last.current = { sessionId, turnBusy };
    if (!enabled || !idle || turnBusy) api.drop();
    else if (finished && sessionId) void api.request(sessionId);
  }, [api, enabled, idle, sessionId, turnBusy]);
  /** Hands the shown suggestion over and clears it; '' when none shows. */
  const take = useCallback(() => {
    const current = api.current();
    if (current) api.drop();
    return current;
  }, [api]);
  return { text, take };
}
