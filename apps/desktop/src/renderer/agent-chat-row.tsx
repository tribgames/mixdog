import { Clock, SatelliteDish } from 'lucide-react';
import {
  cloneElement,
  isValidElement,
  type ReactElement,
  type ReactNode,
  useEffect,
  useLayoutEffect,
  useRef,
  useState,
} from 'react';
import { AgentHandoffBlock } from './agent-task-line';
import type { RoomMemberLabel } from './agent-room-parts';
import { RoomMemberFace } from './agent-room-parts';
import type { AvatarMotionState } from './avatar-motion';
import { type AgentChatPlace, chatRoutineOf, chatRoutineTriggerOf } from './agent-chat-place';
import { stripRoutineTriggerHeader } from '../shared/core-src/runtime/shared/routine-trigger.mjs';
import { OPEN_AGENT_PANEL_EVENT, setAgentPanelTab } from './agent-panel-tab';
import { OPEN_TASK_SESSION_EVENT } from './agent-task-events';
import type { TranscriptItem } from './desktop-types';
import type { MessageSender } from './message-sender';
import { MessageSourceKind, MessageSourceName } from './message-source';
import { showLocalizedErrorToast } from './desktop-toasts';
import { registerIdleReclaim } from './idle-reclaim';
import { t } from './i18n';
import { FootHandover } from './transcript-height-motion';
import { ChatSentAtContext, messageClockText, messageDayText, useClockStyle } from './transcript-message-time';
import MarkdownBody from './MarkdownBody';
import { ReplyMoreMenu } from './message-more-menu';
import { CopyControl } from './transcript-primitives';
import { oneLine } from './text-format';
import { ApprovalWayButton } from './approval-prompt';
import { ChromeImportWay, routineLoginRequiredSite, signInAgainOn } from './browser-login-recovery';
import { routineFailureLine, routineHumanNeededLine } from './routine-notice';
import './agent-chat.css';

const timeText = (at: number) => (at ? messageClockText(at) : '');

/** Show `sessionId`'s 루틴 tab, where each routine's runs are listed. */
function openRoutines(sessionId: string) {
  if (!sessionId) return;
  setAgentPanelTab('routines');
  window.dispatchEvent(new CustomEvent(OPEN_AGENT_PANEL_EVENT, { detail: { sessionId } }));
}

function RoutineGlyph({ kind }: { kind: 'schedule' | 'webhook' }) {
  const Icon = kind === 'webhook' ? SatelliteDish : Clock;
  return <Icon size={12} aria-hidden="true" />;
}

type RoutineStatus = 'running' | 'ok' | 'failed' | 'login' | 'delivery';

function routineStatus(item: TranscriptItem): { status: RoutineStatus; site: string | null } {
  const routine = chatRoutineOf(item);
  // An expired sign-in: the way back instead of a plain retry.
  const site = routine?.failed ? routineLoginRequiredSite(routine.summary) : null;
  if (routine?.running) return { status: 'running', site };
  if (routine?.deliveryFailed) return { status: 'delivery', site };
  if (site) return { status: 'login', site };
  return { status: routine?.failed ? 'failed' : 'ok', site };
}

const STATUS_LABEL: Record<RoutineStatus, () => string> = {
  running: () => t('Running'),
  ok: () => t('Succeeded'),
  failed: () => t('Failed'),
  login: () => t('Sign-in required'),
  delivery: () => t('Delivery failed'),
};

export const LIVE_RUN_AT_MAX_ENTRIES = 256;
export const LIVE_RUN_AT_ORPHAN_TTL_MS = 6 * 60 * 60_000;

interface LiveRunTimestamp {
  at: number;
  lastSeenAt: number;
}

const liveRunAt = new Map<string, LiveRunTimestamp>();
const mountedLiveRuns = new Map<string, number>();

/** Prunes orphaned live-run timestamps without evicting mounted running rows or
 *  deleting on virtual row unmount (which would shift time when scrolling back). */
export function pruneLiveRunAt(activeRunIds?: ReadonlySet<string>, now = Date.now()): void {
  for (const [runId, entry] of liveRunAt) {
    if (mountedLiveRuns.has(runId)) continue;
    if (activeRunIds && !activeRunIds.has(runId)) {
      liveRunAt.delete(runId);
      continue;
    }
    if (now - entry.lastSeenAt >= LIVE_RUN_AT_ORPHAN_TTL_MS) {
      liveRunAt.delete(runId);
    }
  }
  if (liveRunAt.size <= LIVE_RUN_AT_MAX_ENTRIES) return;
  for (const runId of liveRunAt.keys()) {
    if (liveRunAt.size <= LIVE_RUN_AT_MAX_ENTRIES) break;
    if (mountedLiveRuns.has(runId)) continue;
    liveRunAt.delete(runId);
  }
}

registerIdleReclaim(() => pruneLiveRunAt());

function routineRunId(item: TranscriptItem): string {
  return String((item.routine as { runId?: unknown } | undefined)?.runId ?? '');
}

function routineAt(item: TranscriptItem): number {
  const runId = routineRunId(item);
  if (typeof item.at === 'number' && item.at > 0) {
    if (runId) liveRunAt.delete(runId);
    return item.at;
  }
  const running = chatRoutineOf(item)?.running === true;
  if (!runId || !running) {
    if (runId) liveRunAt.delete(runId);
    return 0;
  }
  const now = Date.now();
  const existing = liveRunAt.get(runId);
  if (existing) {
    existing.lastSeenAt = now;
    liveRunAt.delete(runId);
    liveRunAt.set(runId, existing);
    return existing.at;
  }
  liveRunAt.set(runId, { at: now, lastSeenAt: now });
  if (liveRunAt.size > LIVE_RUN_AT_MAX_ENTRIES) pruneLiveRunAt(undefined, now);
  return now;
}

/** The run's own session (its 실행 기록), else the 루틴 tab. */
function openRunHistory(runSessionId: string, sessionId: string) {
  if (runSessionId)
    window.dispatchEvent(new CustomEvent(OPEN_TASK_SESSION_EVENT, { detail: { sessionId: runSessionId } }));
  else openRoutines(sessionId);
}

/** A run's summary: markdown, clamped to three lines with "더 보기" while it
 *  overflows; the clamped view drops inline code's chip styling. */
function RoutineSummary({ text }: { text: string }) {
  const [open, setOpen] = useState(false);
  const [clamped, setClamped] = useState(false);
  const ref = useRef<HTMLDivElement>(null);
  // biome-ignore lint/correctness/useExhaustiveDependencies: a new summary text is re-measured
  useLayoutEffect(() => {
    const node = ref.current;
    if (node && !open) setClamped(node.scrollHeight > node.clientHeight + 1);
  }, [open, text]);
  if (!text) return null;
  return (
    <div className="mx-routine-body">
      <div ref={ref} className="mx-routine-summary" data-open={open || undefined}>
        <MarkdownBody text={text} copyControl={CopyControl} />
      </div>
      {(clamped || open) && (
        <button type="button" className="mx-routine-more" onClick={() => setOpen(!open)}>
          {open ? t('Show less') : t('Show more')}
        </button>
      )}
    </div>
  );
}

/** A failed run: its short localized reason as the headline, the raw message
 *  only behind "Details". */
function RoutineFailure({ routine }: { routine: { summary: string; reason: string; paused: boolean } }) {
  const [open, setOpen] = useState(false);
  const raw = routine.summary.trim();
  return (
    <div className="mx-routine-body">
      <div>{routineFailureLine(raw, routine.reason, routine.paused)}</div>
      {raw && !routineHumanNeededLine(raw) && (
        <>
          <button type="button" className="mx-routine-more" aria-expanded={open} onClick={() => setOpen(!open)}>
            {t('Details')}
          </button>
          {open && <RoutineSummary text={raw} />}
        </>
      )}
    </div>
  );
}

type RoutineCapabilityRequest = Parameters<NonNullable<NonNullable<Window['mixdogDesktop']>['invokeCapability']>>[0];

function invokeRoutineCapability(capability: string, args: unknown[]): void {
  void Promise.resolve(
    window.mixdogDesktop?.invokeCapability?.({ capability, args } as RoutineCapabilityRequest)
  ).catch((error: unknown) => showLocalizedErrorToast(error));
}

export function AgentRoutineCard({ runs, sessionId }: { runs: readonly TranscriptItem[]; sessionId: string }) {
  const [opened, setOpened] = useState<number | null>(null);
  const liveRunKey = runs
    .map((run) => (chatRoutineOf(run)?.running ? routineRunId(run) : ''))
    .filter(Boolean)
    .join('\0');
  useEffect(() => {
    if (!liveRunKey) return;
    const ids = liveRunKey.split('\0');
    for (const id of ids) mountedLiveRuns.set(id, (mountedLiveRuns.get(id) ?? 0) + 1);
    return () => {
      for (const id of ids) {
        const next = (mountedLiveRuns.get(id) ?? 0) - 1;
        if (next > 0) mountedLiveRuns.set(id, next);
        else mountedLiveRuns.delete(id);
      }
    };
  }, [liveRunKey]);
  const latest = runs.at(-1);
  const routine = latest ? chatRoutineOf(latest) : null;
  if (!latest || !routine) return null;
  const { status, site } = routineStatus(latest);
  const signInSite = status === 'login' && sessionId ? site : null;
  const runAgain = () =>
    invokeRoutineCapability(routine.kind === 'webhook' ? 'runWebhookNow' : 'runScheduleNow', [routine.name]);
  // Re-sends the finished run's result without running it again.
  const retryDelivery = () => invokeRoutineCapability('retryRoutineDelivery', [routine.kind, routine.name]);
  const chip = (state: RoutineStatus) => (
    <span className="mx-routine-chip" data-status={state}>
      {STATUS_LABEL[state]()}
    </span>
  );
  const at = (item: TranscriptItem) => timeText(routineAt(item));
  const summaryOf = (item: TranscriptItem) => (chatRoutineOf(item)?.summary || '').trim();
  const latestSummary = summaryOf(latest);
  const renderBody = () => {
    if (status === 'running') {
      return (
        <div className="mx-routine-body" role="status" aria-label={t('Running…')}>
          <span className="mx-routine-running">{t('Running…')}</span>
          <span className="mx-chat-dots" aria-hidden="true">
            <i className="hop-dot" />
            <i className="hop-dot" />
            <i className="hop-dot" />
          </span>
        </div>
      );
    }
    if (status === 'delivery') {
      return (
        <div className="mx-routine-body mx-routine-note">
          {t('Delivery failed')}
          <span aria-hidden="true"> · </span>
          <button type="button" className="mx-routine-more" onClick={retryDelivery}>
            {t('Retry')}
          </button>
        </div>
      );
    }
    if (status === 'failed' || status === 'login') return <RoutineFailure routine={routine} />;
    if (latestSummary) return <RoutineSummary text={latestSummary} />;
    return <div className="mx-routine-body mx-routine-note">{t('Nothing to report')}</div>;
  };
  return (
    // biome-ignore lint/a11y/useSemanticElements: an <article> keeps its tag; role="group" names the card
    <article
      className="question-card mx-routine-card"
      role="group"
      aria-label={routine.name}
      data-agent-mode="true"
      data-status={status}
    >
      <button type="button" className="question-head mx-routine-head" onClick={() => openRoutines(sessionId)}>
        <span className="question-icon mx-routine-icon" aria-hidden="true">
          <RoutineGlyph kind={routine.kind} />
        </span>
        <span className="question-title">
          <strong>{routine.name}</strong>
        </span>
        {chip(status)}
        <time className="mx-routine-time">{at(latest)}</time>
      </button>
      {runs.length > 1 && (
        <ul className="mx-routine-older" aria-label={t('Earlier runs')}>
          {runs.slice(0, -1).map((run, index) => {
            const own = routineStatus(run).status;
            const open = opened === index;
            return (
              // biome-ignore lint/suspicious/noArrayIndexKey: runs are positional and append-only
              <li key={index}>
                <button type="button" aria-expanded={open} onClick={() => setOpened(open ? null : index)}>
                  <span>{at(run)}</span>
                  <span aria-hidden="true">·</span>
                  <span data-status={own}>{STATUS_LABEL[own]()}</span>
                </button>
                {open &&
                  (own === 'failed' || own === 'login' ? (
                    <RoutineFailure routine={chatRoutineOf(run) ?? routine} />
                  ) : (
                    <RoutineSummary text={summaryOf(run)} />
                  ))}
              </li>
            );
          })}
        </ul>
      )}
      {renderBody()}
      {status !== 'running' && (
        <div className="approval-ways mx-routine-ways">
          {signInSite && <ChromeImportWay sessionId={sessionId} />}
          <ApprovalWayButton label={t('Run history')} onClick={() => openRunHistory(routine.runSessionId, sessionId)} />
        </div>
      )}
      {status === 'failed' && (
        <div className="question-foot mx-routine-foot">
          <button type="button" className="mx-routine-action" onClick={runAgain}>
            {t('Run again')}
          </button>
        </div>
      )}
      {signInSite && (
        <div className="question-foot mx-routine-foot">
          <button type="button" className="mx-routine-action" onClick={() => signInAgainOn(signInSite, sessionId)}>
            {t('Sign in again')}
          </button>
        </div>
      )}
    </article>
  );
}

export function AgentRoutineTrigger({ item, sessionId }: { item: TranscriptItem; sessionId: string }) {
  const [open, setOpen] = useState(false);
  const trigger = chatRoutineTriggerOf(item);
  if (!trigger) return null;
  const instructions = stripRoutineTriggerHeader(item.text).trim();
  const at = typeof item.at === 'number' ? timeText(item.at) : '';
  return (
    <div className="mx-routine-trigger" data-kind={trigger.kind}>
      <div className="mx-routine-trigger-head">
        <button
          type="button"
          className="mx-routine-trigger-name"
          aria-label={trigger.name}
          onClick={() => openRoutines(sessionId)}
        >
          <span className="mx-routine-icon" aria-hidden="true">
            <RoutineGlyph kind={trigger.kind} />
          </span>
          <strong>{trigger.name}</strong>
          {trigger.event && <span className="mx-routine-trigger-event">{trigger.event}</span>}
        </button>
        {at && <time className="mx-routine-time">{at}</time>}
        {instructions && (
          <button type="button" className="mx-routine-more" aria-expanded={open} onClick={() => setOpen(!open)}>
            {open ? t('Show less') : t('Show more')}
          </button>
        )}
      </div>
      {open && (
        // Plain text: a webhook's fenced payload is data, never rendered markup.
        <div className="mx-routine-trigger-body">{instructions}</div>
      )}
    </div>
  );
}

/** The separate "Open ↗" action: opens `sessionId`. */
function OpenSessionButton({ sessionId }: { sessionId: string }) {
  if (!sessionId) return null;
  return (
    <button
      type="button"
      className="mx-routine-more mx-open-session"
      onClick={() => window.dispatchEvent(new CustomEvent(OPEN_TASK_SESSION_EVENT, { detail: { sessionId } }))}
    >
      {t('Open ↗')}
    </button>
  );
}

export function AgentBotFolded({ text, sessionId }: { text: string; sessionId?: string }) {
  const [open, setOpen] = useState(false);
  const preview = oneLine(text.replace(/^\s*(?:#{1,6}|>|[-*+]|\d+\.)\s+/gm, '').replace(/\*\*|__|`/g, ''), 200);
  return (
    <div className="mx-bot-fold">
      <div className="mx-bot-fold-pill">
        <span className="mx-bot-fold-preview">{preview}</span>
        <button type="button" className="mx-routine-more" aria-expanded={open} onClick={() => setOpen(!open)}>
          {open ? t('Show less') : t('View message')}
        </button>
        {sessionId && <OpenSessionButton sessionId={sessionId} />}
      </div>
      {open && (
        <article className="message assistant settled mx-bot-fold-body">
          <div className="message-body">
            <MarkdownBody text={text} copyControl={CopyControl} />
          </div>
        </article>
      )}
    </div>
  );
}

/** An old routine result row without its marker: the agent's own bubble. */
export function AgentRoutineBody({ item }: { item: TranscriptItem }) {
  const text = String(item.text || '').trim();
  return (
    <article className="message assistant settled">
      <div className="message-body">
        <MarkdownBody text={text} copyControl={CopyControl} />
      </div>
    </article>
  );
}

/** The live band in agent mode: `member`'s typing bubble. */
export function AgentTypingRow({
  member,
  lead,
  deciding = false,
  after,
}: {
  member: RoomMemberLabel;
  /** The bubble opens a run: face, name and tail. */
  lead: boolean;
  /** A group room's hand-off: nobody types, the supervisor is choosing the next speaker. Its own status; the band keeps the
   *  named band's footprint (the name line is one fixed line, agent-chat.css). */
  deciding?: boolean;
  /** Under the bubble, in its column (the turn's hand-off lines). */
  after?: ReactNode;
}) {
  return (
    <AgentChatRow
      place={{ side: 'agent', speaker: member.id, first: lead, last: false, at: 0, newDay: false }}
      member={member}
      faceState="typing"
      band
      after={after}
    >
      <div
        className="message assistant mx-chat-typing"
        role="status"
        aria-label={deciding ? t('Choosing who speaks next…') : t('{{name}} is typing…', { name: member.name })}
      >
        <div className="message-body">
          <span className="mx-chat-dots" aria-hidden="true">
            <i className="hop-dot" />
            <i className="hop-dot" />
            <i className="hop-dot" />
          </span>
        </div>
      </div>
    </AgentChatRow>
  );
}

export function AgentChatRow({
  place,
  member,
  card = false,
  faceState,
  band = false,
  after,
  copyText = '',
  sender = null,
  children,
}: {
  /** Another bot's message into this chat (`place.bot`): who sent it. */
  sender?: MessageSender | null;
  /** The typing band: its name line is one fixed line (agent-chat.css). */
  band?: boolean;
  /** Under the bubble, in its column (the turn's hand-off lines). */
  after?: ReactNode;
  /** null: a tool round or the live band, outside any run. */
  place: AgentChatPlace | null;
  /** The speaking agent (agent bubbles only). */
  member: RoomMemberLabel | null;
  /** A routine card: it carries its own time. */
  card?: boolean;
  /** The face's motion (the typing bubble's head-bob). */
  faceState?: AvatarMotionState;
  /** What the reply's Copy response writes (the coding transcript's response footer copy), and its ⋯ quotes or copies. */
  copyText?: string;
  children?: ReactNode;
}) {
  useClockStyle();
  const row = useRef<HTMLDivElement>(null);
  if (place?.side === 'hidden') return null;
  const side = place?.side ?? 'aside';
  const lead = side === 'agent' && place?.first && member;
  const time = !card && place?.last && side === 'agent' ? timeText(place.at) : '';
  // The hand-off block takes the time onto its first line.
  const sharesTime = Boolean(time) && isValidElement(after) && after.type === AgentHandoffBlock;
  const timedAfter = sharesTime ? cloneElement(after as ReactElement<{ time?: string }>, { time }) : null;
  const actions = copyText ? (
    <div className="mx-chat-actions">
      <CopyControl value={copyText} label="Copy response" className="message-actions response-copy" />
      <ReplyMoreMenu text={copyText} />
    </div>
  ) : null;
  // The actions end the time's line under the bubble; with no time line of its own they sit beside the bubble's foot.
  const footed = Boolean(actions && time && !sharesTime);
  return (
    <>
      {place?.newDay && (
        <div className="mx-chat-day">
          <span>{messageDayText(place.at)}</span>
        </div>
      )}
      <div
        ref={row}
        className="mx-chat-row"
        data-side={side}
        data-first={place?.first && !place.sentIn ? 'true' : undefined}
        data-last={place?.last ? 'true' : undefined}
        data-card={card ? 'routine' : undefined}
      >
        {lead && <RoomMemberFace member={member} className="mx-chat-face" state={faceState} />}
        <div className="mx-chat-column">
          {lead && (
            <div
              className="mx-chat-name"
              data-band={band ? 'true' : undefined}
              data-sent-in={sender ? 'true' : undefined}
              title={band && member.name ? member.name : undefined}
            >
              {sender ? (
                <>
                  <MessageSourceName sender={sender} name={member.name} />
                  <MessageSourceKind sender={sender} />
                </>
              ) : (
                member.name
              )}
            </div>
          )}
          <div className="mx-chat-line">
            {side === 'user' ? (
              <ChatSentAtContext.Provider value={place?.last ? place.at : 0}>{children}</ChatSentAtContext.Provider>
            ) : (
              children
            )}
            {footed ? null : actions}
          </div>
          {footed ? (
            <div className="mx-chat-foot">
              <time className="mx-chat-time">{time}</time>
              {actions}
            </div>
          ) : (
            (timedAfter ?? (time && <time className="mx-chat-time">{time}</time>))
          )}
          {sharesTime ? null : after}
        </div>
      </div>
      {/* The agent's next bubble takes the time off this one as it comes. */}
      {side === 'agent' && <FootHandover within={row} to={place?.next} />}
    </>
  );
}
