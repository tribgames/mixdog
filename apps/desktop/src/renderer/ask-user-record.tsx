import { isValidElement, type ReactElement, type ReactNode } from 'react';
import { isQuestionToolName } from '../../../../packages/protocol-client/src/rows/index.mjs';
import { askUserResultText } from '../../../../packages/protocol-client/src/session-state.ts';
import { insteadWordsOf } from '../shared/handoff-answer';
import { loginSiteLabel } from '../shared/login-site';
import type { TranscriptItem } from './desktop-types';
import { carriedLast } from './list-carry';
import { t } from './i18n';
import { asRecord } from './text-format';
import { desktopToolDisplayIdentity, toolCallOutcome } from './transcript-tool-core';
import { askUserAnswers, askUserChatReply, toolActivityResultValue } from './transcript-tool-result';

/** The ask_user arguments of a call, direct or through the call_tool bridge; null for any other call.
 *  A handoff is `handoff_user`, or (older transcripts) an `ask_user` call with a `handoff`. */
function askUserArgs(item: TranscriptItem): Record<string, unknown> | null {
  if (item.kind !== 'tool') return null;
  const identity = desktopToolDisplayIdentity(item.name, item.args);
  return isQuestionToolName(identity.name) ? (asRecord(identity.args) ?? {}) : null;
}

/** An ask_user call that has its result: it renders as a card, not a tool row. */
function isAnsweredAskUser(item: TranscriptItem): boolean {
  return askUserArgs(item) !== null && typeof toolActivityResultValue(item) === 'string';
}

const isWaitingAskUser = (item: TranscriptItem): boolean => askUserArgs(item) !== null && !isAnsweredAskUser(item);

/** A waiting question that is not a handoff: until its card or record is there (its arguments still arriving, or another
 *  call holds the card) it shows nothing, never a tool row. */
const isWaitingQuestion = (item: TranscriptItem): boolean =>
  isWaitingAskUser(item) && desktopToolDisplayIdentity(item.name, item.args).name === 'ask_user';

/** The calls a transcript item stands for: a roll-up's members, else the item itself. */
export const toolCallsOf = (item: TranscriptItem): TranscriptItem[] =>
  item.aggregate === true && Array.isArray(item.toolMembers) ? (item.toolMembers as TranscriptItem[]) : [item];

/** Whether a transcript item (or a roll-up member) is a question, answered or waiting: the one kind of tool call
 *  a chat without tool rows still paints. */
export function holdsAskUser(item: TranscriptItem): boolean {
  return toolCallsOf(item).some((call) => askUserArgs(call) !== null);
}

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

/** Whether a `questionCard` is this device's accepted answer drawn as its record, not the live card. */
export function isSettledQuestionCard(
  questionCard: ReactNode
): questionCard is ReactElement<{ item?: TranscriptItem }> {
  return isValidElement(questionCard) && questionCard.type === AskUserRecord;
}

/** The call id a `questionCard` targets: an optimistic answered record names its own call even after `toolApproval` clears. */
export function questionCardCallId(questionCard: ReactNode, fallbackCallId: string): string {
  if (isSettledQuestionCard(questionCard)) return String(questionCard.props.item?.callId ?? '') || fallbackCallId;
  return fallbackCallId;
}

/** This device's accepted `ask_user` decision as the result the call returns (the session projection's own text). */
export const formatLocalAskUserResult: (questions: readonly unknown[], decision: unknown) => string = askUserResultText;

/** Where a transcript's newest waiting question is, carried on from the list a frame made it from. */
const lastWaitingAskUser = carriedLast<TranscriptItem>((item) => holdsWaitingAskUser(item));

/** A tool row's items with its questions taken out (also from inside a
 *  roll-up): answered ones render as summaries after what is left, and a
 *  waiting one as the live card when `hasCard` (only the one keyed `cardKey`
 *  when given); any other waiting question is left out. */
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
  const dropped = (item: TranscriptItem) => taken(item) || isWaitingQuestion(item);
  for (const item of items) {
    const members = toolCallsOf(item);
    const out = members.filter(dropped);
    if (!out.length) {
      rest.push(item);
      continue;
    }
    const answered = out.filter(isAnsweredAskUser);
    asked.push(...answered);
    if (out.some((member) => taken(member) && !answered.includes(member))) waiting = true;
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

/** What a hand-over's answer from the core says the user did (handoff.rs `takeover_outcome`, `HANDOFF_OUTCOMES`; `done` and
 *  `denied` in older transcripts). Finishing it is no word that a sign-in worked. */
function handoffEnd(result: string): string {
  if (/^(?:done$|entered$|User pressed Done|User chose a saved login)/.test(result)) return 'done';
  if (result === 'user_skipped' || result === 'denied') return 'cancelled';
  return result === 'expired' ? 'expired' : 'failed';
}

/** What a hand-over asked for, as its card said it. */
function handoffAsk(handoff: Record<string, unknown>, site: string): string {
  if (handoff.kind === 'secret') return t('Please enter the secret value');
  return handoff.purpose === 'login' && site ? t('Sign in to {{site}}', { site }) : t('Please do this step yourself');
}

/** A finished hand-over: "완료 · <site>" (or how else it ended), one head line; answered in the person's own words, what was
 *  asked and those words. One stopped, or whose result a restart lost, claims nothing. */
function HandoffRecord({
  handoff,
  result,
  interrupted,
}: {
  handoff: Record<string, unknown>;
  result: string;
  interrupted: boolean;
}) {
  const site = handoff.url ? loginSiteLabel(String(handoff.url)) : '';
  const words = interrupted ? null : insteadWordsOf(result);
  const end = handoffEnd(result);
  const done = !interrupted && (end === 'done' || words !== null);
  let title = t('Failed');
  if (interrupted) title = t('Interrupted');
  else if (words !== null) title = handoffAsk(handoff, site);
  else if (done) title = t('Done');
  else if (end === 'cancelled') title = t('Cancelled');
  else if (end === 'expired') title = t('Expired');
  return (
    <article className="question-card" data-settled data-approval="handoff" aria-label={title}>
      <div className="question-head">
        <span className="question-icon" data-tone={done ? 'done' : undefined} aria-hidden="true">
          {done ? '✓' : '?'}
        </span>
        <span className="question-title">
          <strong>{title}</strong>
          {site && !title.includes(site) && <span className="question-meta">{site}</span>}
        </span>
      </div>
      {words !== null && (
        <div className="ask-user-record-question">
          <span className="ask-user-record-typed">{words}</span>
        </div>
      )}
    </article>
  );
}

/** An answered ask_user call, kept in the transcript as the card it was, picks marked. A question that ended before its record
 *  landed is drawn the same from the result the session projection gives its call; one answered without the projection
 *  knowing what was said (`answerUnknown`) keeps one line per question. */
export function AskUserRecord({ item }: { item: TranscriptItem }) {
  const result = String(toolActivityResultValue(item) ?? '');
  const answerUnknown = item.answerUnknown === true;
  const args = askUserArgs(item);
  const handoff = asRecord(args?.handoff);
  const { state } = toolCallOutcome(item);
  const unknown = state === 'unknown';
  if (handoff) {
    const interrupted = unknown || state === 'stopped';
    return <HandoffRecord handoff={handoff} result={result} interrupted={interrupted} />;
  }
  const questions = (Array.isArray(args?.questions) ? (args.questions as unknown[]) : [])
    .map((entry) => asRecord(entry))
    .filter((entry): entry is Record<string, unknown> => Boolean(entry));
  const { reply } = askUserChatReply(result);
  let note = answerUnknown ? '' : closedNote(result);
  if (unknown) note = t('Interrupted');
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
  const doneTone = !note;
  let title = doneTone ? t('{{count}} questions answered', { count: rows.length }) : t('Agent question');
  if (single) title = rows[0].text;
  // A chat reply stands for the unpicked questions.
  const shown = reply ? rows.filter((row) => row.answers.length > 0) : rows;
  const emptyAnswer = answerUnknown || unknown ? '…' : t('No answer');
  return (
    <section className="ask-user-record" aria-label={t('Agent question')}>
      <div className="question-head">
        <span className="question-icon" data-tone={doneTone ? 'done' : undefined} aria-hidden="true">
          {doneTone ? '✓' : '?'}
        </span>
        <span className="question-title">
          <strong className="ask-user-record-title">{title}</strong>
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
