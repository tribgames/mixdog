import type { TranscriptItem } from './desktop-types';
import { isVisibleTranscriptItem } from './transcript-row';
import { closesReply, closingEnd } from './transcript-rows';
import { transcriptRowNamespace } from './transcript-virtual-cache';

const NO_PLACES: readonly number[] = [];

const attemptOf = (item: TranscriptItem | null | undefined): string =>
  typeof item?.attemptId === 'string' ? item.attemptId : '';

const turnIdOf = (item: TranscriptItem | null | undefined): string =>
  typeof item?.turnId === 'string' ? item.turnId : '';

const checkpointOf = (item: TranscriptItem | null | undefined): string =>
  typeof item?.checkpointId === 'string' ? item.checkpointId : '';

export const itemKey = (item: TranscriptItem | null | undefined): unknown => (item ? (item.id ?? item) : null);

const OTHER_ROW = Symbol('other-row');

const rowReplyToken = (item: TranscriptItem | null | undefined): string | symbol =>
  item?.kind === 'assistant' && item.id != null ? String(item.id) : OTHER_ROW;

function noteRowSource(
  map: Map<string, string | symbol> | null,
  key: string,
  token: string | symbol
): Map<string, string | symbol> | null {
  if (!key) return map;
  const target = map ?? new Map<string, string | symbol>();
  const prev = target.get(key);
  if (prev === undefined) target.set(key, token);
  else if (prev !== token) target.set(key, OTHER_ROW);
  return target;
}

function hasOtherRowWithKey(
  map: ReadonlyMap<string, string | symbol> | null,
  key: string,
  namedReplyId: string
): boolean {
  if (!key || !map) return false;
  const source = map.get(key);
  if (source === undefined) return false;
  return !namedReplyId || source !== namedReplyId;
}

function isNamedReplyOfEnd(end: TranscriptItem, other: TranscriptItem | null | undefined): boolean {
  return (
    end.kind === 'turndone' &&
    end.finalAssistantId != null &&
    other?.kind === 'assistant' &&
    other.id != null &&
    String(end.finalAssistantId) === String(other.id)
  );
}

/** Whether two rows are of one turn by the first identity both name (`attemptId`, then `turnId`, then
 *  `checkpointId`); null when they share none. */
function sameTurnByIdentity(a: TranscriptItem, b: TranscriptItem): boolean | null {
  const aAttempt = attemptOf(a);
  const bAttempt = attemptOf(b);
  if (aAttempt && bAttempt) return aAttempt === bAttempt;
  const aTurn = turnIdOf(a);
  const bTurn = turnIdOf(b);
  if (aTurn && bTurn) return aTurn === bTurn;
  const aCp = checkpointOf(a);
  const bCp = checkpointOf(b);
  if (aCp && bCp) return aCp === bCp;
  return null;
}

function itemsHaveDistinctTurn(end: TranscriptItem, other: TranscriptItem | null | undefined): boolean {
  if (!other || isNamedReplyOfEnd(end, other)) return false;
  return sameTurnByIdentity(end, other) === false;
}

export function hasDistinctTurnAfter(
  items: readonly TranscriptItem[],
  endIndex: number,
  end: TranscriptItem | null,
  liveItem: TranscriptItem | null
): boolean {
  if (!end || endIndex < 0) return false;
  if (itemsHaveDistinctTurn(end, liveItem)) return true;
  for (let index = endIndex + 1; index < items.length; index += 1) {
    if (itemsHaveDistinctTurn(end, items[index])) return true;
  }
  return false;
}

interface CommandBaseline {
  readonly startedAt: number;
  readonly divider: unknown;
}

export interface SessionTranscriptLifecycle {
  readonly hydrated: boolean;
  readonly idleEnd: unknown;
  /** The transcript's last turn end while a turn ran past it (null: it had none; undefined: none was seen to run). Still the
   *  last one once the session is idle, that turn's own end is not here. */
  readonly ranPast: unknown;
  readonly shownCheckpoints: ReadonlySet<string>;
  readonly knownEnds: ReadonlySet<unknown>;
  readonly activeEnds: ReadonlySet<unknown>;
  readonly commandBaseline: CommandBaseline | null;
}

const EMPTY_SET: ReadonlySet<never> = new Set();
const EMPTY_LIFECYCLE: SessionTranscriptLifecycle = {
  hydrated: false,
  idleEnd: null,
  ranPast: undefined,
  shownCheckpoints: EMPTY_SET,
  knownEnds: EMPTY_SET,
  activeEnds: EMPTY_SET,
  commandBaseline: null,
};
const MAX_SESSION_LIFECYCLES = 256;
const sessionLifecycles = new Map<string, SessionTranscriptLifecycle>();
const sessionLifecycleIdentities = new Map<string, string>();

export function readTranscriptLifecycle(identity: string): SessionTranscriptLifecycle {
  if (!identity) return EMPTY_LIFECYCLE;
  return sessionLifecycles.get(identity) ?? EMPTY_LIFECYCLE;
}

export function commitTranscriptLifecycle(
  identity: string,
  next: SessionTranscriptLifecycle,
  sessionKey?: string
): void {
  if (!identity) return;
  if (sessionLifecycles.has(identity)) sessionLifecycles.delete(identity);
  sessionLifecycles.set(identity, next);
  if (sessionKey && sessionKey !== identity && sessionKey !== 'new-task') {
    sessionLifecycleIdentities.delete(sessionKey);
    sessionLifecycleIdentities.set(sessionKey, identity);
  }
  while (sessionLifecycles.size > MAX_SESSION_LIFECYCLES) {
    const oldest = sessionLifecycles.keys().next().value;
    if (oldest === undefined) break;
    sessionLifecycles.delete(oldest);
    for (const [key, mapped] of sessionLifecycleIdentities) {
      if (mapped === oldest) sessionLifecycleIdentities.delete(key);
    }
  }
}

export function releaseTranscriptRowLifecycle(sessionId: string): void {
  if (!sessionId) return;
  sessionLifecycles.delete(sessionId);
  const mapped = sessionLifecycleIdentities.get(sessionId);
  if (mapped) {
    sessionLifecycles.delete(mapped);
    sessionLifecycleIdentities.delete(sessionId);
  }
  const namespace = transcriptRowNamespace(sessionId);
  if (namespace && namespace !== sessionId) {
    sessionLifecycles.delete(namespace);
  }
  for (const [key, mappedIdentity] of sessionLifecycleIdentities) {
    if (mappedIdentity === sessionId) sessionLifecycleIdentities.delete(key);
  }
}

export function _transcriptLifecycleStatsForTest(identity: string): {
  knownEnds: number;
  activeEnds: number;
  shownCheckpoints: number;
} {
  const entry = sessionLifecycles.get(identity);
  return {
    knownEnds: entry?.knownEnds.size ?? 0,
    activeEnds: entry?.activeEnds.size ?? 0,
    shownCheckpoints: entry?.shownCheckpoints.size ?? 0,
  };
}

export function withSetItem<T>(set: ReadonlySet<T>, value: T): ReadonlySet<T> {
  if (set.has(value)) return set;
  const next = new Set(set);
  next.add(value);
  return next;
}

export function withoutSetItem<T>(set: ReadonlySet<T>, value: T): ReadonlySet<T> {
  if (!set.has(value)) return set;
  if (set.size === 1) return EMPTY_SET;
  const next = new Set(set);
  next.delete(value);
  return next;
}

function pruneSet<T>(set: ReadonlySet<T>, keep: ReadonlySet<T>): ReadonlySet<T> {
  if (set.size === 0) return set;
  let keptAll = true;
  for (const value of set) {
    if (!keep.has(value)) {
      keptAll = false;
      break;
    }
  }
  if (keptAll) return set;
  if (keep.size === 0) return EMPTY_SET;
  const next = new Set<T>();
  for (const value of set) {
    if (keep.has(value)) next.add(value);
  }
  return next.size === 0 ? EMPTY_SET : next;
}

export function isLiveOfEndedTurn(end: TranscriptItem | null, liveItem: TranscriptItem | null): boolean {
  if (end === null || !liveItem) return false;
  if (itemsHaveDistinctTurn(end, liveItem)) return false;
  if (end.finalAssistantId != null) return String(end.finalAssistantId) === String(liveItem.id);
  return sameTurnByIdentity(end, liveItem) === true;
}

function isEndPassedByActivity(
  end: TranscriptItem,
  isClosing: boolean,
  idleEnd: unknown,
  arriving: boolean,
  liveItem: TranscriptItem | null,
  commandActivityStartedAt: number
): boolean {
  if (!arriving) return false;
  const id = itemKey(end);
  if (idleEnd !== null && idleEnd === id) return true;
  const endedAt = Number(end.at) || 0;
  if (commandActivityStartedAt > 0 && endedAt > 0 && commandActivityStartedAt > endedAt) return true;
  return isClosing && Boolean(liveItem) && !isLiveOfEndedTurn(end, liveItem);
}

export function nextCommandBaseline(
  prev: CommandBaseline | null,
  commandBusy: boolean | undefined,
  startedAt: number,
  trailingDividerId: unknown
): CommandBaseline | null {
  if (!commandBusy) return null;
  if (prev === null || (startedAt > 0 && prev.startedAt > 0 && startedAt !== prev.startedAt)) {
    return { startedAt, divider: trailingDividerId };
  }
  if (startedAt > 0 && prev.startedAt === 0) {
    return { startedAt, divider: prev.divider };
  }
  return prev;
}

export function derivePreLifecycle(
  prev: SessionTranscriptLifecycle,
  settledRowItems: readonly TranscriptItem[],
  pendingCount: number,
  busy: boolean | undefined,
  commandBusy: boolean | undefined,
  arriving: boolean,
  liveItem: TranscriptItem | null,
  commandActivityStartedAt: number
): SessionTranscriptLifecycle {
  // Keep persisted lifecycle intact across empty hydrating frames (e.g. tab switch before snapshot loads).
  if (settledRowItems.length === 0) return prev;
  const tailEnds = new Set<unknown>();
  const tailCheckpoints = new Set<string>();
  for (let index = settledRowItems.length - 1; index >= 0; index -= 1) {
    const item = settledRowItems[index];
    if (item?.kind === 'turndone') {
      tailEnds.add(itemKey(item));
      if (typeof item.checkpointId === 'string' && item.checkpointId) tailCheckpoints.add(item.checkpointId);
    } else if (item?.kind === 'user') {
      const cp = item.checkpointId ?? item.id;
      if (cp !== undefined && cp !== null && cp !== '') tailCheckpoints.add(String(cp));
      if (!item.steered && isVisibleTranscriptItem(item)) break;
    }
  }
  let hydrated = prev.hydrated;
  let knownEnds = pruneSet(prev.knownEnds, tailEnds);
  let activeEnds = pruneSet(prev.activeEnds, tailEnds);
  const shownCheckpoints = pruneSet(prev.shownCheckpoints, tailCheckpoints);
  const rawClosing = pendingCount === 0 ? closingEnd(settledRowItems) : -1;
  if (!busy && !commandBusy) {
    if (activeEnds.size > 0) activeEnds = EMPTY_SET;
    for (let index = settledRowItems.length - 1; index >= 0; index -= 1) {
      const item = settledRowItems[index];
      if (item?.kind === 'turndone') knownEnds = withSetItem(knownEnds, itemKey(item));
      else if (item?.kind === 'user' && !item.steered && isVisibleTranscriptItem(item)) break;
    }
    hydrated = true;
  } else if (!hydrated) {
    hydrated = true;
    for (let index = settledRowItems.length - 1; index >= 0; index -= 1) {
      const item = settledRowItems[index];
      if (item?.kind === 'turndone') {
        const id = itemKey(item);
        knownEnds = withSetItem(knownEnds, id);
        if (
          index === rawClosing &&
          !isEndPassedByActivity(item, true, prev.idleEnd, arriving, liveItem, commandActivityStartedAt)
        ) {
          activeEnds = withSetItem(activeEnds, id);
        }
      } else if (item?.kind === 'user' && !item.steered && isVisibleTranscriptItem(item)) {
        break;
      }
    }
  } else if (arriving) {
    for (let index = settledRowItems.length - 1; index >= 0; index -= 1) {
      const item = settledRowItems[index];
      if (item?.kind === 'turndone') {
        const id = itemKey(item);
        const passed =
          isEndPassedByActivity(
            item,
            index === rawClosing,
            prev.idleEnd,
            arriving,
            liveItem,
            commandActivityStartedAt
          ) || hasDistinctTurnAfter(settledRowItems, index, item, liveItem);
        if (!knownEnds.has(id)) {
          knownEnds = withSetItem(knownEnds, id);
          if (!passed) activeEnds = withSetItem(activeEnds, id);
        } else if (passed) {
          activeEnds = withoutSetItem(activeEnds, id);
        }
      } else if (item?.kind === 'user' && !item.steered && isVisibleTranscriptItem(item)) {
        break;
      }
    }
  }
  if (
    hydrated === prev.hydrated &&
    knownEnds === prev.knownEnds &&
    activeEnds === prev.activeEnds &&
    shownCheckpoints === prev.shownCheckpoints
  ) {
    return prev;
  }
  return { ...prev, hydrated, knownEnds, activeEnds, shownCheckpoints };
}

/** Where, in `items`, the ends are that their own turn passed: the core names a turn's attempt on its end and on its
 *  replies (`attemptId`), and tool calls may carry no `attemptId` while the turn is still running, so an end followed
 *  by a row of the same attempt (settled, another end, or the reply arriving) — or by a tool call while active when
 *  that end was observed active without ever idling — did not end the turn. Read back to the last prompt: the turns
 *  before it are over. Ascending. */
export function passedEnds(
  items: readonly TranscriptItem[],
  liveItem: TranscriptItem | null,
  active: boolean,
  activeEnds: ReadonlySet<unknown>
): readonly number[] {
  let places: number[] | null = null;
  const liveToken = rowReplyToken(liveItem);
  let afterAttempts = noteRowSource(null, attemptOf(liveItem), liveToken);
  let afterTurnIds = noteRowSource(null, turnIdOf(liveItem), liveToken);
  let segmentItems: TranscriptItem[] | null = liveItem ? [liveItem] : null;
  let seenToolAfter = false;
  for (let index = items.length - 1; index >= 0; index -= 1) {
    const item = items[index];
    if (item?.kind === 'user' && !item.steered) break;
    const attempt = attemptOf(item);
    const turnId = turnIdOf(item);
    if (item?.kind !== 'turndone') {
      if (item?.kind === 'tool') seenToolAfter = true;
      const token = rowReplyToken(item);
      afterAttempts = noteRowSource(afterAttempts, attempt, token);
      afterTurnIds = noteRowSource(afterTurnIds, turnId, token);
      if (item) {
        segmentItems ??= [];
        segmentItems.push(item);
      }
      continue;
    }
    const id = itemKey(item);
    const namedReplyId = item.finalAssistantId != null ? String(item.finalAssistantId) : '';
    const sameAttempt =
      hasOtherRowWithKey(afterAttempts, attempt, namedReplyId) ||
      hasOtherRowWithKey(afterTurnIds, turnId, namedReplyId);
    const distinctTurnAfter = Boolean(segmentItems?.some((after) => itemsHaveDistinctTurn(item, after)));
    const toolContinuation = active && seenToolAfter && activeEnds.has(id) && !distinctTurnAfter;
    if (closesReply(item) && (sameAttempt || toolContinuation)) {
      places ??= [];
      places.unshift(index);
    } else {
      seenToolAfter = false;
      segmentItems = [item];
    }
    afterAttempts = noteRowSource(afterAttempts, attempt, OTHER_ROW);
    afterTurnIds = noteRowSource(afterTurnIds, turnId, OTHER_ROW);
  }
  return places ?? NO_PLACES;
}
