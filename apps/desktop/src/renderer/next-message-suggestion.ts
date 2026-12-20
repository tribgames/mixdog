// Next-message suggestion: after a reply, one background side question asks the
// session's own model what the user would type next. The state flow lives here,
// free of React; the composer shows the text as its placeholder.
import { useCallback, useEffect, useRef, useState, useSyncExternalStore } from 'react';
import { answerText, type BtwInvoke } from './btw-side-question';
import { getNextMessageSuggestion, subscribeNextMessageSuggestion } from './next-message-suggestion-preference';

export const NEXT_MESSAGE_PROMPT =
  'Predict the message the user would most naturally send next in this conversation, judged from what the user has asked for, not from what you think should happen. Reply with that message only, written as the user, in the language and style the user writes in, on one line of 2 to 12 words. Do not answer, evaluate or explain anything; write no thanks or praise, no question, and no idea the user has not raised. If no next message is obvious, reply with nothing at all.';

const MAX_SUGGESTION_LENGTH = 100;
const MAX_SUGGESTION_WORDS = 12;
// One word is too little to guess from, unless it is a whole reply on its own: a yes or no, or a one-word command.
const SINGLE_WORD_REPLIES = new Set([
  'yes',
  'yeah',
  'yep',
  'yup',
  'sure',
  'ok',
  'okay',
  'no',
  'continue',
  'commit',
  'push',
  'deploy',
  'check',
  'stop',
  'exit',
  'quit',
  '네',
  '예',
  '응',
  '그래',
  '오케이',
  '아니',
  '아니요',
  '아뇨',
  '계속',
  '계속해',
  '계속해줘',
  '진행해',
  '진행해줘',
  '커밋',
  '커밋해',
  '커밋해줘',
  '푸시',
  '푸시해',
  '푸시해줘',
  '배포해',
  '배포해줘',
  '확인해',
  '확인해줘',
  '중지',
  '멈춰',
]);
const MARKDOWN_RE =
  /`|^(?:#{1,6}\s|[-*+]\s|\d+\.\s)|(?:^|\s)\*\*[^*\s][^*]*\*\*(?=\s|[.,!?:;]|$)|(?:^|\s)__[^_\s][^_]*\s[^_]*__(?=\s|[.,!?:;]|$)/;
const ASSISTANT_OR_META_EN_RE =
  /^(?:i can\s+|i['’]ll\b|let me (?:know|help)\b|here(?:\s+is|['’]s)\s+(?:(?:a|the)\s+)?(?:suggested|possible|next|follow-up)\b|here(?:\s+is|['’]s)\s+what you (?:can|could|might) ask\b|would you like\b|do you want me to\b|no (?:obvious|next message|suggestion)\b|nothing (?:to suggest|found)\b|(?:none|n\/a)\.?$)|\bstay(?:s|ing)? silent\b|\bsilence is\b|^\W*silence\W*$/i;
const ASSISTANT_OR_META_KO_RE =
  /도움이 되|도와드릴|알려드릴|제안할\s*(?:다음\s*)?(?:메시지|내용)가\s*없|다음\s*메시지가\s*없|^(?:없습니다|없어요|없음)\.?$/;
// A failure that came back as the reply's text.
const ERROR_TEXT_RE = /^(?:api error:|prompt is too long|request timed out|invalid api key|image was too large)/i;
// "Suggestion: …", "제안: …": a label before the message.
const LABEL_RE = /^[\p{L}\p{N}_]+:\s/u;
const SENTENCES_RE = /[.!?。]\s+[A-Z\p{Script=Hangul}]/u;
const EVALUATIVE_EN_RE =
  /\b(?:thanks|thank you|looks good|sounds good|that works|that worked|that's all|nice|great|perfect|makes sense|awesome|excellent)\b/i;
// Whole praise and thanks words only: 감사 alone is also "audit", and 잘 됐는지 asks.
const EVALUATIVE_KO_RE =
  /(?:^|\s)(?:감사(?:합니다|해요|해)|고마워요?|고맙습니다|완벽해요?|완벽하네요?|완벽합니다|훌륭해요?|훌륭하네요?|훌륭합니다|멋져요?|잘했(?:어요?|네요?|습니다)|좋네요?|잘\s*(?:되네|됐네|됐어|됐다)요?|잘\s*됐습니다)(?=$|[\s.,!?~])/;

/** The reply as a suggestion, or '' when it is not one line a user would send. */
export function usableSuggestion(reply: string): string {
  const text = reply
    .trim()
    .replace(/^["'“‘「]+|["'”’」]+$/g, '')
    .trim();
  if (!text || /[\r\n]/.test(text) || text.length >= MAX_SUGGESTION_LENGTH) return '';
  // A bracketed reply is a note about the guess, not the guess.
  if (/^[([]/.test(text)) return '';
  if (MARKDOWN_RE.test(text)) return '';
  if (ASSISTANT_OR_META_EN_RE.test(text) || ASSISTANT_OR_META_KO_RE.test(text)) return '';
  if (ERROR_TEXT_RE.test(text) || LABEL_RE.test(text) || SENTENCES_RE.test(text)) return '';
  if (EVALUATIVE_EN_RE.test(text) || EVALUATIVE_KO_RE.test(text)) return '';
  const words = text.split(/\s+/);
  if (words.length > MAX_SUGGESTION_WORDS) return '';
  if (words.length === 1 && !text.startsWith('/') && !SINGLE_WORD_REPLIES.has(text.toLowerCase().replace(/[.!]+$/, '')))
    return '';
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

/** What one change of the session does to the suggestion: a finished turn asks for one even while the user drafts, and
 *  the composer shows it once it is empty. A hidden pane, a new turn or the toggle forget it. */
export function suggestionStep(state: {
  enabled: boolean;
  active: boolean;
  turnBusy: boolean;
  finished: boolean;
  sessionId: string | undefined;
}): 'drop' | 'request' | 'keep' {
  if (!state.enabled || !state.active || state.turnBusy) return 'drop';
  if (state.finished && state.sessionId) return 'request';
  return 'keep';
}

/** One suggestion per finished turn of this session. `idle` = the composer is empty and free to show one; `active` = the
 *  pane shows this conversation (a retained one stays mounted, hidden). */
export function useNextMessageSuggestion({
  sessionId,
  turnBusy,
  idle,
  active,
}: {
  sessionId: string | undefined;
  turnBusy: boolean;
  idle: boolean;
  active: boolean;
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
    const step = suggestionStep({ enabled, active, turnBusy, finished, sessionId });
    if (step === 'drop') api.drop();
    else if (step === 'request' && sessionId) void api.request(sessionId);
  }, [api, enabled, active, sessionId, turnBusy]);
  /** Hands the shown suggestion over and clears it; '' when none shows. */
  const take = useCallback(() => {
    const current = idle ? api.current() : '';
    if (current) api.drop();
    return current;
  }, [api, idle]);
  return { text: idle ? text : '', take, drop: api.drop };
}
