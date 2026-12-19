import { ArrowUpRight, SquareTerminal } from 'lucide-react';
import {
  type MutableRefObject,
  type ReactNode,
  createContext,
  useCallback,
  useContext,
  useEffect,
  useId,
  useRef,
  useState,
} from 'react';
import type { ToolApprovalDecision } from '../shared/contract';
import type { Handoff, TerminalTaskStatus } from './agent-chat-place';
import { collapseHandoffs, taskReportIsQuiet } from './agent-chat-place';
import { RoomMemberFace, useRoomContacts } from './agent-room-parts';
import { OPEN_TASK_SESSION_EVENT } from './agent-task-events';
import { handoffProgressText } from './handoff-progress-text';
import type { Approval } from './desktop-types';
import { t } from './i18n';
import MarkdownBody from './MarkdownBody';
import { QuestionCard } from './QuestionCard';
import { AskUserRecord, formatLocalAskUserResult } from './ask-user-record';
import { approvalQuestions, type QuestionDraft } from './question-card-logic';
import { approvalInstanceKey } from './renderer-logic.mjs';
import { CopyControl } from './transcript-primitives';
import { announceDisclosureToggle } from './transcript-disclosure-toggle';
import { HeightSeat } from './transcript-height-motion';
import { useSessionAttentionIndex } from './session-attention-index';
import { useSessionTitle } from './session-glance-store';
import './agent-chat.css';

function openTaskSession(sessionId: string) {
  if (sessionId) window.dispatchEvent(new CustomEvent(OPEN_TASK_SESSION_EVENT, { detail: { sessionId } }));
}

type HandoffQuestionEntry = Approval & { record?: string };

export const HandoffQuestionsContext = createContext<{
  chatSessionId: string;
  questions: readonly HandoffQuestionEntry[];
  agentMode: boolean;
  relay?: { id: string; draftsRef: MutableRefObject<QuestionDraft[]> } | null;
} | null>(null);

/** The pending (or else the settled) question `sessionId` asks among `questions`. */
function handoffQuestionOf(questions: readonly HandoffQuestionEntry[], sessionId: string) {
  const asked = questions.filter((question) => String(question.sessionId || '') === sessionId);
  return asked.find((question) => typeof question.record !== 'string') ?? asked[0];
}

function HandoffQuestion({ sessionId }: { sessionId: string }) {
  const context = useContext(HandoffQuestionsContext);
  const asked = context ? handoffQuestionOf(context.questions, sessionId) : undefined;
  return asked ? <HandoffQuestionCard pending={asked} /> : null;
}

/** The card of one handed-off question (`line` above it while it shows). */
function HandoffQuestionCard({ pending, line }: { pending: HandoffQuestionEntry; line?: ReactNode }) {
  const context = useContext(HandoffQuestionsContext);
  // The accepted answer for this id, kept as its AskUserRecord until the server copy settles.
  const [answered, setAnswered] = useState<{ id: string; result: string } | null>(null);
  const id = String(pending.id ?? '');
  const questions = approvalQuestions(pending.args);
  if (!context || !id || !questions) return null;
  const settledResult =
    typeof pending.record === 'string' ? pending.record : answered?.id === id ? answered.result : null;
  const { chatSessionId } = context;
  const resolve = async (decision: ToolApprovalDecision) => {
    const accepted = await window.mixdogDesktop.resolveToolApprovalForSession(chatSessionId, id, decision);
    if (accepted === true) setAnswered({ id, result: formatLocalAskUserResult(questions, decision) });
    return accepted;
  };
  return (
    <>
      {line}
      <HeightSeat className="mx-handoff-question" motionKey={settledResult} arrives>
        {settledResult === null ? (
          <QuestionCard
            key={approvalInstanceKey(id)}
            questions={questions}
            resolve={resolve}
            draftsRef={context.relay?.id === id ? context.relay.draftsRef : undefined}
            agentMode={context.agentMode}
          />
        ) : (
          <AskUserRecord
            item={{ kind: 'tool', id, name: 'ask_user', args: pending.args, result: settledResult, status: 'done' }}
          />
        )}
      </HeightSeat>
    </>
  );
}

export function RoomHandoffQuestions({ speaker }: { speaker: string }) {
  const context = useContext(HandoffQuestionsContext);
  const mine = context?.questions.filter((question) => String(question.roomMember || '') === speaker) ?? [];
  // One card per asking session: its pending question, else its settled one.
  const asked = [...new Set(mine.map((question) => String(question.sessionId || '')))].flatMap(
    (sessionId): HandoffQuestionEntry[] => {
      const question = handoffQuestionOf(mine, sessionId);
      return question ? [question] : [];
    }
  );
  if (!asked.length) return null;
  return (
    <div className="mx-handoff-block">
      {asked.map((question) => (
        <RoomHandoffQuestion key={String(question.sessionId)} pending={question} />
      ))}
    </div>
  );
}

function RoomHandoffQuestion({ pending }: { pending: HandoffQuestionEntry }) {
  const sessionId = String(pending.sessionId || '');
  const handoff = (pending.handoff ?? {}) as { title?: unknown; agentId?: unknown };
  const { member, name } = useHandoffTarget(sessionId, String(handoff.agentId || ''), String(handoff.title || ''));
  const waiting = typeof pending.record !== 'string';
  return (
    <HandoffQuestionCard
      pending={pending}
      line={<HandoffLineView sessionId={sessionId} member={member} what={name} waiting={waiting} asking={waiting} />}
    />
  );
}

/** The session a line names: another bot's chat by that bot's face and name,
 *  any other session by its current title (`fallback` until the catalog
 *  holds it); and whether it waits for the user's approval now. */
export function useHandoffTarget(sessionId: string, agentId: string, fallback: string) {
  const { label } = useRoomContacts(Boolean(agentId));
  const title = useSessionTitle(sessionId, fallback || t('Session'));
  const attention = useSessionAttentionIndex();
  const waiting = attention.needsUser.has(sessionId);
  // The wait is a question for the user, not an approval (as the list says).
  const asking = waiting && attention.asking.has(sessionId);
  const member = agentId ? label(agentId) : null;
  return { member, name: member?.name ?? title, waiting, asking };
}

/** State for a visible task-wait row: terminal status once ended, and whether it carries the session's question card. */
export const TaskWaitStateContext = createContext<{ ended?: TerminalTaskStatus; prompt: boolean }>({ prompt: true });

/** One faint line: the dot (accent while the session works, amber while it
 *  waits for approval, steady once ended), the target and what it was handed,
 *  its state, Open. */
function HandoffLineView({
  sessionId,
  member,
  what,
  count = 1,
  waiting,
  asking = false,
  progress = '',
  ended,
}: {
  sessionId: string;
  member: ReturnType<typeof useHandoffTarget>['member'];
  what: string;
  count?: number;
  waiting: boolean;
  asking?: boolean;
  progress?: string;
  ended?: TerminalTaskStatus;
}) {
  let state: 'working' | 'approval' | 'question' | TerminalTaskStatus = ended ?? 'working';
  if (!ended && waiting) state = asking ? 'question' : 'approval';
  const label = {
    working: t('Working'),
    approval: t('Approval needed'),
    question: t('Answer needed'),
    completed: t('Completed'),
    failed: t('Failed'),
    cancelled: t('Cancelled'),
  }[state];
  const update = state === 'working' ? handoffProgressText(progress) : '';
  const updateId = useId();
  return (
    <div className="mx-chat-routine-failed mx-handoff-line" role="status" data-state={state}>
      <span className="mx-bot-sent-dot" aria-hidden="true" />
      {member && <RoomMemberFace member={member} className="mx-bot-sent-face" />}
      <span className="mx-handoff-what">
        <span className="mx-handoff-name">{what}</span>
        {count > 1 && <span className="mx-handoff-state">{` ${t('×{{n}}', { n: count })}`}</span>}
        <span className="mx-handoff-state" data-tooltip={update || undefined} tabIndex={update ? 0 : undefined}>
          {` · ${label}`}
        </span>
      </span>
      <span aria-hidden="true">·</span>
      <button type="button" aria-describedby={update ? updateId : undefined} onClick={() => openTaskSession(sessionId)}>
        {t('Open')}
      </button>
      {update && (
        <span id={updateId} className="sr-only">
          {update}
        </span>
      )}
    </div>
  );
}

export function AgentHandoffLine({ handoff, count = 1 }: { handoff: Omit<Handoff, 'id' | 'sendId'>; count?: number }) {
  const { member, name, waiting, asking } = useHandoffTarget(handoff.sessionId, handoff.agentId, handoff.name);
  let what = name;
  if (!handoff.created) {
    what = handoff.agentId ? t('Sent to {{name}}', { name }) : t('Session send: Sent to {{name}}', { name });
  }
  return (
    <>
      <HandoffLineView
        sessionId={handoff.sessionId}
        member={member}
        what={what}
        count={count}
        waiting={waiting}
        asking={asking}
        progress={handoff.progress}
        ended={handoff.ended}
      />
      {handoff.prompt && <HandoffQuestion sessionId={handoff.sessionId} />}
    </>
  );
}

/** A turn's hand-off lines, one block in call order. With the reply's `time`,
 *  the time and the first line share one row (time, a dot, the line); the
 *  rest stand below, aligned with the first line's start. */
export function AgentHandoffBlock({ handoffs, time }: { handoffs: readonly Handoff[]; time?: string }) {
  return (
    <div className="mx-handoff-block" data-timed={time ? 'true' : undefined}>
      {time && (
        <span className="mx-handoff-when">
          <time className="mx-chat-time">{time}</time>
          <span aria-hidden="true">·</span>
        </span>
      )}
      {collapseHandoffs(handoffs).map(({ key, handoff, count }) => (
        <AgentHandoffLine key={key} handoff={handoff} count={count} />
      ))}
    </div>
  );
}

function AgentTaskWait({ routine }: { routine: Record<string, unknown> }) {
  const sessionId = String(routine.sessionId || '');
  const agentId = typeof routine.agentId === 'string' ? routine.agentId : '';
  const { member, name, waiting, asking } = useHandoffTarget(sessionId, agentId, String(routine.name || ''));
  const { ended, prompt } = useContext(TaskWaitStateContext);
  return (
    <>
      <HandoffLineView
        sessionId={sessionId}
        member={member}
        what={name}
        waiting={waiting}
        asking={asking}
        ended={ended}
      />
      {prompt && <HandoffQuestion sessionId={sessionId} />}
    </>
  );
}

function AgentTaskCard({ routine, status }: { routine: Record<string, unknown>; status: string }) {
  const [open, setOpen] = useState(false);
  // The reader's toggle is announced to the transcript, and lands when the answer's seat has eased to its height.
  const cardRef = useRef<HTMLElement>(null);
  const landing = useRef<(() => void) | null>(null);
  const land = useCallback(() => {
    const landed = landing.current;
    landing.current = null;
    landed?.();
  }, []);
  useEffect(() => land, [land]);
  const toggle = () => {
    land();
    landing.current = announceDisclosureToggle(cardRef.current, !open);
    setOpen(!open);
  };
  const sessionId = String(routine.sessionId || '');
  const agentId = typeof routine.agentId === 'string' ? routine.agentId : '';
  const { label } = useRoomContacts(Boolean(agentId));
  const member = agentId ? label(agentId) : null;
  const answer = member && typeof routine.summary === 'string' ? routine.summary.trim() : '';
  const session = routine.target === 'session';
  const result = { failed: t('Failed'), cancelled: t('Cancelled') }[status] ?? t('Completed');
  const files = Array.isArray(routine.files) ? routine.files.length : 0;
  const meta = [
    session ? t('Session') : t('Task session'),
    result,
    ...(files ? [t('Turn changes: {{count}} files changed', { count: files })] : []),
  ].join(' · ');
  return (
    <section
      ref={cardRef}
      className="turn-changes-card mx-task-card"
      data-status={status}
      aria-label={t('Task session')}
    >
      <div className="turn-changes-head">
        {member ? (
          <RoomMemberFace member={member} className="turn-changes-icon mx-task-card-face" />
        ) : (
          <span className="turn-changes-icon" aria-hidden="true">
            <SquareTerminal size={14} />
          </span>
        )}
        <span className="turn-changes-title">
          <strong>{member?.name ?? String(routine.name || '')}</strong>
          <span className="mx-task-card-meta">
            <span className="mx-task-card-dot" aria-hidden="true" />
            <span>{meta}</span>
          </span>
        </span>
        {answer && (
          <button type="button" className="mx-routine-more" aria-expanded={open} onClick={toggle}>
            {open ? t('Show less') : t('View message')}
          </button>
        )}
        <button
          type="button"
          className="turn-changes-view"
          aria-label={t('Open session')}
          onClick={() => openTaskSession(sessionId)}
        >
          <span className="turn-changes-label">{t('Open session')}</span>
          <ArrowUpRight size={12} aria-hidden="true" />
        </button>
      </div>
      {answer && (
        <HeightSeat motionKey={open} onLanded={land}>
          {open && (
            <div className="mx-task-card-answer">
              <MarkdownBody text={answer} copyControl={CopyControl} />
            </div>
          )}
        </HeightSeat>
      )}
    </section>
  );
}

/** One report row (routine-result.mjs agentTaskMessage, `routine.kind: 'task'`);
 *  `routine.target: 'session'` reports a session the agent did not create,
 *  `routine.agentId` one that is another bot's chat. */
export function AgentTaskLine({ routine }: { routine: Record<string, unknown> }) {
  const status = String(routine.status || '');
  if (taskReportIsQuiet(routine)) return null;
  const blocked = status === 'blocked';
  // A task waiting on its session's question becomes its report card: the line eases between them.
  return (
    <HeightSeat motionKey={blocked}>
      {blocked ? <AgentTaskWait routine={routine} /> : <AgentTaskCard routine={routine} status={status} />}
    </HeightSeat>
  );
}
