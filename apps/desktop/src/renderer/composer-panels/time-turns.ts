import { historyPositionOf } from '../../../../../packages/protocol-client/src/rows.ts';
// @ts-expect-error The shared runtime module is plain ESM and has no declaration file.
import { isTranscriptCancelledStatusText } from '../../../../../packages/protocol-client/src/shared/tool-execution-contract.mjs';
import type { Snapshot, TranscriptItem } from '../desktop-types';
import { asRecord } from '../text-format';
import { completionTone } from '../transcript-primitives';
import { isVisibleTranscriptItem, userTranscriptDisplayText } from '../transcript-row';
import { finishedTurnMs } from '../transcript-status';

/** What a message of the user set going, up to the next one: its turn and the ones that woke after it. */
export interface AskedTurn {
  key: string;
  /** The message on one line; '' when it has no text; null for turns whose message is not held. */
  ask: string | null;
  /** Its record in the history; none while it is still being sent. */
  position: string | undefined;
  /** How long its finished turns worked; null when no end told. */
  ms: number | null;
  /** How its last finished turn ended; null before the first end. */
  end: 'complete' | 'dropped' | null;
}

/** The clock of the turn that runs now. */
export interface RunningTurn {
  startedAt: number;
  pausedMs: number;
  /** Since when it waits on the person; 0 while it does not. */
  pausedSince: number;
}

export interface ConversationTurns {
  /** Oldest first. */
  turns: AskedTurn[];
  /** The conversation has turns before these, not held here. */
  older: boolean;
  busy: boolean;
  running: RunningTurn | null;
  /** When the last turn that ended did. */
  endedAt: number;
}

const askTexts = new WeakMap<TranscriptItem, string>();

/** The message on one line; undefined for an item that starts no turn of the user's. */
function askOf(item: TranscriptItem): string | undefined {
  if (item.kind !== 'user' || item.steered || item.steer || item.posted || !isVisibleTranscriptItem(item)) {
    return undefined;
  }
  let text = askTexts.get(item);
  if (text === undefined) {
    text = userTranscriptDisplayText(item).replace(/\s+/g, ' ').trim();
    askTexts.set(item, text);
  }
  return isTranscriptCancelledStatusText(text) ? undefined : text;
}

function runningTurnOf(snapshot: Snapshot | null): RunningTurn | null {
  const spinner = asRecord(snapshot?.spinner);
  const startedAt = Number(spinner?.startedAt) || 0;
  if (!spinner || spinner.active === false || spinner.mode === 'resuming' || startedAt <= 0) return null;
  return { startedAt, pausedMs: Number(spinner.pausedMs) || 0, pausedSince: Number(spinner.pausedSince) || 0 };
}

const NO_ITEMS: readonly TranscriptItem[] = [];

/** The turns whose message is not held: before the first one that is. */
const beforeAsked = (): AskedTurn => ({ key: 'before', ask: null, position: undefined, ms: null, end: null });

export function conversationTurnsOf(snapshot: Snapshot | null): ConversationTurns {
  const running = runningTurnOf(snapshot);
  const turns: AskedTurn[] = [];
  // A turn's end can be told again: each turn counts once, by its last.
  let ends = new Map<unknown, number | null>();
  let endedAt = 0;
  for (const item of snapshot?.items ?? NO_ITEMS) {
    const ask = askOf(item);
    if (ask !== undefined) {
      ends = new Map();
      const key = String(item.messageId ?? item.id ?? turns.length);
      turns.push({ key, ask, position: historyPositionOf(item), ms: null, end: null });
    } else if (item.kind === 'turndone') {
      if (turns.length === 0) turns.push(beforeAsked());
      const turn = turns[turns.length - 1] as AskedTurn;
      ends.set(item.attemptId || item.turnId || item.id || item, finishedTurnMs(item));
      const known = [...ends.values()].filter((ms) => ms !== null);
      turn.ms = known.length > 0 ? known.reduce((sum, ms) => sum + ms, 0) : null;
      turn.end = completionTone(item) === 'complete' ? 'complete' : 'dropped';
      endedAt = Number(item.at) || endedAt;
    }
  }
  if (running && turns.length === 0) turns.push(beforeAsked());
  return {
    turns,
    older: snapshot?.transcriptHistory ? snapshot.transcriptHistory === 'older' : snapshot?.transcriptHasOlder === true,
    busy: snapshot?.busy === true,
    running,
    endedAt,
  };
}

const sameTurn = (left: AskedTurn, right: AskedTurn | undefined) =>
  right !== undefined &&
  left.key === right.key &&
  left.ask === right.ask &&
  left.position === right.position &&
  left.ms === right.ms &&
  left.end === right.end;

export function sameConversationTurns(left: ConversationTurns, right: ConversationTurns): boolean {
  return (
    left.older === right.older &&
    left.busy === right.busy &&
    left.endedAt === right.endedAt &&
    left.running?.startedAt === right.running?.startedAt &&
    left.running?.pausedMs === right.running?.pausedMs &&
    left.running?.pausedSince === right.running?.pausedSince &&
    left.turns.length === right.turns.length &&
    left.turns.every((turn, index) => sameTurn(turn, right.turns[index]))
  );
}
