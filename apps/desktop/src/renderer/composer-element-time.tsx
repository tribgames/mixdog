import { Timer } from 'lucide-react';
import { useRef } from 'react';
import { type ComposerElementProps, ElementSegment } from './composer-element-parts';
import type { Snapshot, TranscriptItem } from './desktop-types';
import { t } from './i18n';
import { carriedLast } from './list-carry';
import { defaultSessionLaneStore, useSessionLaneSelector } from './session-lane-store';
import { asRecord, formatCompactElapsed, formatElapsedOrZero, formatTurnDuration } from './text-format';
import { finishedTurnMs, personWaitMs } from './transcript-status';
import { useClock } from './use-clock';

interface TurnTime {
  busy: boolean;
  /** When the running turn began; 0 while no spinner names one. */
  startedAt: number;
  pausedMs: number;
  /** Since when the running turn waits on the person; 0 while it does not. */
  pausedSince: number;
  /** How long the last finished turn worked. */
  lastMs: number | null;
}

const NO_ITEMS: readonly TranscriptItem[] = [];
const lastTurnEnd = carriedLast<TranscriptItem>((item) => item?.kind === 'turndone');
/** The last end that has a length to show: a turn that ended without a word has none. */
const lastTimedEnd = carriedLast<TranscriptItem>((item) => item?.kind === 'turndone' && item.reacted !== true);

/** The row that ended the conversation's last finished turn. */
export function lastTurnEndOf(snapshot: Snapshot | null): TranscriptItem | undefined {
  const items = snapshot?.items ?? NO_ITEMS;
  return items[lastTurnEnd(items)];
}

function turnTimeOf(snapshot: Snapshot | null): TurnTime {
  const spinner = asRecord(snapshot?.spinner);
  const turn = spinner && spinner.active !== false && spinner.mode !== 'resuming' ? spinner : null;
  const items = snapshot?.items ?? NO_ITEMS;
  const end = items[lastTimedEnd(items)];
  return {
    busy: snapshot?.busy === true,
    startedAt: Number(turn?.startedAt) || 0,
    pausedMs: Number(turn?.pausedMs) || 0,
    pausedSince: Number(turn?.pausedSince) || 0,
    lastMs: end ? finishedTurnMs(end) : null,
  };
}

const sameTurnTime = (left: TurnTime, right: TurnTime) =>
  left.busy === right.busy &&
  left.startedAt === right.startedAt &&
  left.pausedMs === right.pausedMs &&
  left.pausedSince === right.pausedSince &&
  left.lastMs === right.lastMs;

/** The turn's time as last known while the session works and no spinner names its start: between two phases, and from the
 *  send to the first one. */
function useTurnTime(sessionId: string): TurnTime {
  const now = useSessionLaneSelector(sessionId, turnTimeOf, defaultSessionLaneStore, sameTurnTime);
  const held = useRef({ sessionId, time: now });
  if (held.current.sessionId !== sessionId || !now.busy || now.startedAt > 0) held.current = { sessionId, time: now };
  return held.current.time;
}

const SHAPES_BELOW_S = [60, 600, 3_600, 36_000, 360_000];

/** The longest time written in the same shape as `ms` (`59s`, `9m 59s`, `59m 59s`...): the running time keeps its room, so
 *  that a second more moves nothing beside it. */
function widestLike(ms: number): number {
  const below = SHAPES_BELOW_S.find((limit) => ms < limit * 1_000);
  return below ? (below - 1) * 1_000 : ms;
}

const turnWords = (ms: number) => formatTurnDuration(ms) || formatElapsedOrZero(0);

/** The running turn's time, else the length of the last one. Its clock is its own: a second passing draws this alone. */
export function TimeElement({ compact, sessionId }: ComposerElementProps) {
  const place = useRef<HTMLSpanElement>(null);
  const turn = useTurnTime(sessionId);
  const running = turn.startedAt > 0;
  const clock = useClock(running && turn.pausedSince === 0, place);
  const until = turn.pausedSince || clock;
  const ms = running ? Math.max(0, until - turn.startedAt - personWaitMs(turn, until)) : turn.lastMs;
  if (ms === null) return null;
  const write = compact ? formatCompactElapsed : turnWords;
  const full = turnWords(ms);
  return (
    <ElementSegment
      compact={compact}
      title={running ? `${t('Island: Running')} · ${full}` : t('Worked for {{elapsed}}', { elapsed: full })}
      icon={Timer}
      role={running ? 'timer' : 'img'}
      panel="time"
    >
      <span
        ref={place}
        className={running ? 'composer-readout-steady' : undefined}
        data-fit={running ? write(widestLike(ms)) : undefined}
      >
        {write(ms)}
      </span>
    </ElementSegment>
  );
}
