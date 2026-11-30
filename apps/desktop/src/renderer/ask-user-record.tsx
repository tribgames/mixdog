import { isValidElement, type ReactNode } from 'react';
import { loginSiteLabel } from '../shared/login-site';
import type { TranscriptItem } from './desktop-types';
import { carriedLast } from './list-carry';
import { t } from './i18n';
import { asRecord } from './text-format';
import { desktopToolDisplayIdentity } from './transcript-tool-core';
import { askUserAnswers, askUserChatReply, toolActivityResultValue } from './transcript-tool-result';

/** The ask_user arguments of a call, direct or through the call_tool bridge; null for any other call.
 *  A handoff is `handoff_user`, or (older transcripts) an `ask_user` call with a `handoff`. */
function askUserArgs(item: TranscriptItem): Record<string, unknown> | null {
  if (item.kind !== 'tool') return null;
  const identity = desktopToolDisplayIdentity(item.name, item.args);
  return identity.name === 'ask_user' || identity.name === 'handoff_user' ? (asRecord(identity.args) ?? {}) : null;
}

/** An ask_user call that has its result: it renders as a card, not a tool row. */
function isAnsweredAskUser(item: TranscriptItem): boolean {
  return askUserArgs(item) !== null && typeof toolActivityResultValue(item) === 'string';
}

const isWaitingAskUser = (item: TranscriptItem): boolean => askUserArgs(item) !== null && !isAnsweredAskUser(item);

/** The calls a transcript item stands for: a roll-up's members, else the item itself. */
export const toolCallsOf = (item: TranscriptItem): TranscriptItem[] =>
  item.aggregate === true && Array.isArray(item.toolMembers) ? (item.toolMembers as TranscriptItem[]) : [item];

/** Whether a transcript item (or a roll-up member) is a question still waiting
 *  for its answer: its row stays mounted so the live card keeps its state. */
export function holdsWaitingAskUser(item: TranscriptItem): boolean {
  return toolCallsOf(item).some(isWaitingAskUser);
}

/** The tool call an ask_user item stands for: a standalone row's `callId`, a
 *  roll-up member's `id`. */
const askUserKey = (item: TranscriptItem): string => String(item.callId ?? item.id ?? '');

/** The one ask_user call the live card belongs to, shared by every place that
 *  decides where the card sits: the call the pending approval names (the card
 *  waits for its row even if it has not arrived yet, instead of landing on
 *  another call), else, only for an approval that names none, the newest
 *  waiting call. An older call left without a result never gets a second
 *  card. Undefined when no card has a place. */
export function askUserCardKey(items: readonly TranscriptItem[], callId: string): string | undefined {
  if (callId) return callId;
  const index = lastWaitingAskUser(items);
  const waiting = index < 0 ? undefined : toolCallsOf(items[index]).findLast(isWaitingAskUser);
  return waiting && askUserKey(waiting);
}

/** Whether `items` still holds a waiting `ask_user` call for `callId` (or any waiting call when `callId` is empty). */
export function hasWaitingAskUser(items: readonly TranscriptItem[], callId: string): boolean {
  for (const item of items) {
    for (const member of toolCallsOf(item)) {
      if (!isWaitingAskUser(member)) continue;
      if (!callId || askUserKey(member) === callId) return true;
    }
  }
  return false;
}

/** The call id a `questionCard` targets: an optimistic answered record names its own call even after `toolApproval` clears. */
export function questionCardCallId(questionCard: ReactNode, fallbackCallId: string): string {
  if (isValidElement<{ item?: TranscriptItem }>(questionCard) && questionCard.type === AskUserRecord) {
    return String(questionCard.props.item?.callId ?? '') || fallbackCallId;
  }
  return fallbackCallId;
}

/** Formats this device's accepted `ask_user` decision as the runtime's result text so the card stays in place as its record until the tool result lands. */
export function formatLocalAskUserResult(
  questions: readonly { question: string }[],
  decision: {
    approved?: boolean;
    answers?: readonly ({ selected?: readonly string[]; text?: string } | null | undefined)[];
    reply?: string;
  }
): string {
  if (!decision.approved) return 'User dismissed the question without answering.';
  const answers = decision.answers ?? [];
  const hasAnswers = questions.some((_, index) => {
    const entry = answers[index];
    return (entry?.selected?.length ?? 0) > 0 || Boolean(entry?.text?.trim());
  });
  const reply = typeof decision.reply === 'string' ? decision.reply.trim() : '';
  const parts = questions.map((question, index) => {
    const entry = answers[index];
    const picked = entry?.selected?.length ? JSON.stringify(entry.selected.join(', ')) : '';
    const typedText = typeof entry?.text === 'string' ? entry.text.trim() : '';
    const typed = typedText ? `${JSON.stringify(typedText)} (typed)` : '';
    const joined = [picked, typed].filter(Boolean).join(' + ');
    return `${JSON.stringify(question.question)}=${joined || '(no answer)'}`;
  });
  if (!reply) {
    return hasAnswers
      ? `User has answered your questions: ${parts.join('; ')}.`
      : 'User dismissed the question without answering.';
  }
  const lead = `User replied in chat: ${JSON.stringify(reply)}. `;
  return hasAnswers ? `${lead}User has answered your questions: ${parts.join('; ')}.` : lead;
}

/** Where a transcript's newest waiting question is, carried on from the list a frame made it from. */
const lastWaitingAskUser = carriedLast<TranscriptItem>((item) => holdsWaitingAskUser(item));

/** A tool row's items with its questions taken out (also from inside a
 *  roll-up): answered ones render as summaries after what is left, and a
 *  waiting one as the live card when `hasCard` (only the one keyed `cardKey`
 *  when given). */
export function splitAskUser(
  items: readonly TranscriptItem[],
  hasCard: boolean,
  cardKey?: string
): { rest: TranscriptItem[]; asked: TranscriptItem[]; waiting: boolean } {
  const rest: TranscriptItem[] = [];
  const asked: TranscriptItem[] = [];
  let waiting = false;
  const taken = (item: TranscriptItem) =>
    isAnsweredAskUser(item) ||
    (hasCard && isWaitingAskUser(item) && (cardKey === undefined || askUserKey(item) === cardKey));
  for (const item of items) {
    const members = toolCallsOf(item);
    const out = members.filter(taken);
    if (!out.length) {
      rest.push(item);
      continue;
    }
    const answered = out.filter(isAnsweredAskUser);
    asked.push(...answered);
    if (answered.length < out.length) waiting = true;
    const left = members.filter((member) => !out.includes(member));
    if (!left.length) continue;
    // Only answered questions were counted as completed.
    const less = (value: unknown, by: number) => Math.max(0, Number(value ?? 0) - by);
    rest.push({
      ...item,
      toolMembers: left,
      count: less(item.count ?? members.length, out.length),
      completedCount: less(item.completedCount, answered.length),
    });
  }
  return { rest, asked, waiting };
}

/** The picked labels, which the runtime joined with ", ": matched against the
 *  options longest first, so a label that itself holds ", " stays whole.
 *  Anything left unmatched is kept as its own chip rather than dropped. */
function pickedLabels(value: string, labels: string[]): string[] {
  const byLength = [...labels].sort((a, b) => b.length - a.length);
  const picked: string[] = [];
  let rest = value;
  while (rest) {
    const label = byLength.find((l) => !picked.includes(l) && (rest === l || rest.startsWith(`${l}, `)));
    if (!label) return [...picked, rest];
    picked.push(label);
    rest = rest.slice(label.length + 2);
  }
  return picked;
}

function closedNote(result: string): string {
  if (result.startsWith('User has answered your questions: ') || askUserChatReply(result).reply) return '';
  // Questions no longer expire, but transcripts from before still carry it.
  if (result.startsWith('User did not answer in time.')) return t('Question timed out · the agent decided');
  if (result.startsWith('No user is available')) return t('No one to answer · the agent decided');
  return t('Question closed · the agent decided');
}

/** A finished login takeover: "로그인됨 · <site>" (or not signed in), one head line. */
function LoginRecord({ url, done }: { url: string; done: boolean }) {
  const site = loginSiteLabel(url);
  const title = done ? t('Signed in') : t('Not signed in');
  return (
    <article className="question-card" data-settled data-approval="login" aria-label={title}>
      <div className="question-head">
        <span className="question-icon" data-tone={done ? 'done' : undefined} aria-hidden="true">
          {done ? '✓' : '?'}
        </span>
        <span className="question-title">
          <strong>{title}</strong>
          {site && <span className="question-meta">{site}</span>}
        </span>
      </div>
    </article>
  );
}

/** An answered ask_user call, kept in the transcript as the card it was, picks marked. */
export function AskUserRecord({
  item,
  pendingNote,
  pendingMeta,
  pendingAnswer,
  pendingTone,
}: {
  item: TranscriptItem;
  /** Optimistic footer note while the tool result is still in flight; empty string suppresses the note to match an answered record's height. */
  pendingNote?: string;
  /** Inline header metadata while the tool result is still in flight (e.g. answered on another device), preserving band count. */
  pendingMeta?: string;
  /** Placeholder in each question row while an answer is known to exist (e.g. answered elsewhere) but has not landed yet. */
  pendingAnswer?: string;
  pendingTone?: 'done';
}) {
  const result = String(toolActivityResultValue(item) ?? '');
  const args = askUserArgs(item);
  const handoff = asRecord(args?.handoff);
  if (handoff?.purpose === 'login') return <LoginRecord url={String(handoff.url ?? '')} done={result === 'done'} />;
  const questions = (Array.isArray(args?.questions) ? (args.questions as unknown[]) : [])
    .map((entry) => asRecord(entry))
    .filter((entry): entry is Record<string, unknown> => Boolean(entry));
  const { reply } = askUserChatReply(result);
  const note = pendingNote !== undefined ? pendingNote : closedNote(result);
  const parsed = askUserAnswers(result);
  const rows = questions.map((question) => {
    const text = String(question.question ?? '');
    const labels = (Array.isArray(question.options) ? question.options : [])
      .map((option) => String(asRecord(option)?.label ?? ''))
      .filter(Boolean);
    const answer = parsed.get(text);
    const answers = answer ? [...pickedLabels(answer.picked, labels), ...(answer.typed ? [answer.typed] : [])] : [];
    return { text, answers };
  });
  const single = rows.length === 1;
  const doneTone = pendingTone !== undefined ? pendingTone === 'done' : !note;
  let title = doneTone ? t('{{count}} questions answered', { count: rows.length }) : t('Agent question');
  if (single) title = rows[0].text;
  // A chat reply stands for the unpicked questions; pending holds keep one line per question to match the final record's height.
  const shown = reply ? rows.filter((row) => row.answers.length > 0) : rows;
  const emptyAnswer = pendingAnswer ?? t('No answer');
  return (
    <section className="ask-user-record" aria-label={t('Agent question')}>
      <div className="question-head">
        <span className="question-icon" data-tone={doneTone ? 'done' : undefined} aria-hidden="true">
          {doneTone ? '✓' : '?'}
        </span>
        <span className="question-title">
          <strong className="ask-user-record-title">{title}</strong>
          {pendingMeta && <span className="question-meta">{pendingMeta}</span>}
        </span>
      </div>
      {shown.map((row, index) => (
        // biome-ignore lint/suspicious/noArrayIndexKey: questions are positional and never reorder
        <div className="ask-user-record-question" key={index}>
          {!single && <span className="ask-user-record-q">{row.text}</span>}
          <span className="ask-user-record-answers">
            {row.answers.length ? (
              row.answers.map((answer, at) => (
                // biome-ignore lint/suspicious/noArrayIndexKey: a typed answer may repeat a label
                <span className="ask-user-record-chip" key={at}>
                  {answer}
                </span>
              ))
            ) : (
              <span className="ask-user-record-none">{emptyAnswer}</span>
            )}
          </span>
        </div>
      ))}
      {reply && (
        <div className="ask-user-record-question" data-reply>
          <span className="ask-user-record-q">{t('Sent message')}</span>
          <span className="ask-user-record-answers">
            <span className="ask-user-record-typed">{reply}</span>
            <small className="ask-user-record-via">{t('Answered in chat')}</small>
          </span>
        </div>
      )}
      {note && <div className="ask-user-record-note">{note}</div>}
    </section>
  );
}
