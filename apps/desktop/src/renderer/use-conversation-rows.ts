import { useCallback, useLayoutEffect, useMemo, useRef, useSyncExternalStore } from 'react';
import { itemPlacesById, type PendingPromptItem } from './conversation-prompt-items';
import { noteTurnRowsReveal, turnCardsRevealed, turnOf } from './conversation-turn-index';
import type { TranscriptItem } from './desktop-types';
import { isRoomTypingItem } from './agent-chat-place';
import { holdsAskUser } from './ask-user-record';
import { carriedLast, keptFrom, noteCarried, sharedPrefix } from './list-carry';
import { transcriptTurnKeys, turnKeysTakenOver } from './renderer-logic.mjs';
import { isCompactionDivider, isTakenOverTurnEnd } from './transcript-primitives';
import {
  appendLiveTranscriptRows,
  closingEnd,
  createSettledProjector,
  endBeforeTrailingReports,
  type TranscriptRowModel,
} from './transcript-rows';
import {
  isRowVisuallyStreaming,
  isVisibleTranscriptItem,
  showsResponseFooter,
  subscribeAnyRowStreaming,
  subscribeRowStreaming,
  visuallyStreamingRowKeys,
} from './transcript-row';
import {
  commitTranscriptLifecycle,
  derivePreLifecycle,
  hasDistinctTurnAfter,
  isLiveOfEndedTurn,
  itemKey,
  nextCommandBaseline,
  passedEnds,
  readTranscriptLifecycle,
  type SessionTranscriptLifecycle,
  withSetItem,
  withoutSetItem,
} from './transcript-turn-lifecycle';
import type { TurnChangesRef } from './turn-changes-model';
import { streamingTextPaints } from './use-transcript-text-reveal';
import { visualizeCardCalls, withWorkerOpens } from './visualize-card-model';

export { _transcriptLifecycleStatsForTest, releaseTranscriptRowLifecycle } from './transcript-turn-lifecycle';

/** Row keys of settled assistant parts belonging to the trailing turn, so a
 *  standalone tool-ending `turndone` waits until its turn's replies finish
 *  visually draining paced text. Report cards that close the rows are passed over. */
function trailingTurnAssistantKeys(rows: readonly TranscriptRowModel[]): string[] {
  const keys: string[] = [];
  const end = endBeforeTrailingReports(rows);
  for (let index = end - 1; index >= 0; index -= 1) {
    const row = rows[index];
    if (row._tag === 'UserMessage' && !row.item.steered) break;
    if (index < end - 1) {
      if (row._tag === 'Error') break;
      if (row._tag === 'AssistantPart' && (Boolean(row.completion) || row.item.kind === 'turndone')) break;
      if (row._tag === 'TurnGap') {
        const next = rows[index + 1];
        if (!(next?._tag === 'UserMessage' && next.item.steered)) break;
      }
    }
    if (row._tag === 'AssistantPart' && row.item.kind === 'assistant') {
      keys.push(row.key);
    }
  }
  return keys;
}

function trailingTurnCard(rows: readonly TranscriptRowModel[]): TurnChangesRef | null {
  for (let index = rows.length - 1; index >= 0; index -= 1) {
    const row = rows[index];
    if (row._tag === 'UserMessage' && !row.item.steered) return null;
    if ('turnChanges' in row && row.turnChanges?.trailing) return row.turnChanges;
  }
  return null;
}

function hasVisiblePromptAfter(items: readonly TranscriptItem[], from: number): boolean {
  for (let index = from + 1; index < items.length; index += 1) {
    const item = items[index];
    if (item?.kind === 'user' && !item.steered && isVisibleTranscriptItem(item)) return true;
  }
  return false;
}

const NO_ITEMS: readonly TranscriptItem[] = [];

/** Where the row a streaming reply's text began after (`follows`) is in `items`: -1 when it began on an empty transcript,
 *  undefined when the text names no row or names one `items` lacks. */
function liveTextAnchor(items: readonly TranscriptItem[], follows: unknown): number | undefined {
  if (follows === undefined) return undefined;
  if (follows === null) return -1;
  const at = items.findLastIndex(
    (item) =>
      item?.id === follows ||
      (Array.isArray(item?.toolMembers) &&
        item.toolMembers.some((member: { rowId?: unknown } | null) => member?.rowId === follows))
  );
  return at < 0 ? undefined : at;
}

/** Where the calls a streaming reply announced after its text begin in `items`: the first call after the row the text
 *  began after (`follows`), alone or as a call of a card. The length when none has come, or the text names no row. */
function callsAfterLiveText(items: readonly TranscriptItem[], follows: unknown): number {
  const anchor = liveTextAnchor(items, follows);
  if (anchor === undefined) return items.length;
  for (let at = anchor + 1; at < items.length; at += 1) {
    if (items[at]?.kind === 'tool') return at;
  }
  return items.length;
}

/** Whether the rows after the text at `at` wait for its reveal: a call follows it and nothing after it needs the user's
 *  eyes. A prompt of theirs or a question to them shows at once, with every row before it; a question answered meanwhile
 *  (on another device) still counts, so rows once shown never leave again. */
function revealHoldsAfter(items: readonly TranscriptItem[], at: number): boolean {
  let call = false;
  for (let after = at + 1; after < items.length; after += 1) {
    const item = items[after];
    if (!item || (item.kind === 'user' && isVisibleTranscriptItem(item)) || holdsAskUser(item)) return false;
    if (item.kind === 'tool') call = true;
  }
  return call;
}

/** Where in `items` the first settled text is whose row (`${identity}:${id}`) still reveals it with rows after it that
 *  wait for it (`revealHoldsAfter`; -1: none). */
function textRevealingBeforeCall(items: readonly TranscriptItem[], identity: string): number {
  const prefix = `${identity}:`;
  let first = -1;
  for (const key of visuallyStreamingRowKeys()) {
    if (!key.startsWith(prefix)) continue;
    const id = key.slice(prefix.length);
    let at = itemPlacesById(items).get(id) ?? -1;
    // An id of another type that reads the same is not this row's.
    if (at >= 0 && items[at]?.kind !== 'assistant') {
      at = items.findLastIndex((item) => item?.kind === 'assistant' && String(item.id) === id);
    }
    const text = items[at];
    if (at < 0 || (first >= 0 && at > first) || text?.kind !== 'assistant') continue;
    if (!streamingTextPaints(String(text.text || ''))) continue;
    if (revealHoldsAfter(items, at)) first = at;
  }
  return first;
}

export function useStreamingTail(streamingTail: TranscriptItem | null | undefined, settledItems: TranscriptItem[]) {
  const streamingTailId = streamingTail?.id;
  const tailSettledIndex = useMemo(() => {
    if (streamingTailId === undefined || streamingTailId === null) return -1;
    const at = itemPlacesById(settledItems).get(String(streamingTailId)) ?? -1;
    // An id of another type that reads the same is not this row's.
    if (at >= 0 && settledItems[at]?.id !== streamingTailId) {
      return settledItems.findIndex((item) => item?.id === streamingTailId);
    }
    return at;
  }, [settledItems, streamingTailId]);
  // A tail whose id already settled before the final item is a delayed lane
  // publication. It must not reopen old output or leave a synthetic Thinking
  // row behind after the actual turn has moved on.
  const activeStreamingTail =
    streamingTail && (tailSettledIndex < 0 || tailSettledIndex === settledItems.length - 1) ? streamingTail : null;
  const tailAppended = Boolean(activeStreamingTail) && tailSettledIndex < 0;
  const liveItemCount = settledItems.length + (tailAppended ? 1 : 0);
  // A same-id live item replaces the last settled row in the projection. Its
  // selector-driven renderer still updates independently, but now occupies the
  // same virtual row and measurement path as settled output.
  const tailReplacesLastSettled = Boolean(activeStreamingTail) && tailSettledIndex === settledItems.length - 1;
  const rowItems = useRef<{ from: readonly TranscriptItem[]; items: TranscriptItem[] } | null>(null);
  const settledRowItems = useMemo(() => {
    const held = rowItems.current;
    const items = tailReplacesLastSettled ? settledItems.slice(0, -1) : settledItems;
    // The list is the one before with the same rows left in place, less the last where the tail stands for it.
    if (held && items !== settledItems) {
      noteCarried(items, held.items, Math.min(keptFrom(settledItems, held.from), items.length, held.items.length));
    }
    rowItems.current = { from: settledItems, items };
    return items;
  }, [settledItems, tailReplacesLastSettled]);
  return { activeStreamingTail, liveItemCount, settledRowItems };
}

/** Whether the first `count` items close with a turn's end that names a reply (`finalAssistantId`) its turn has not
 *  settled: an end can be written before its reply is. */
function endAwaitsReply(items: readonly TranscriptItem[], count: number): boolean {
  const end = items[count - 1];
  if (end?.kind !== 'turndone' || end.finalAssistantId == null) return false;
  const named = String(end.finalAssistantId);
  for (let at = count - 2; at >= 0; at -= 1) {
    const item = items[at];
    if (item?.kind === 'turndone' || item?.kind === 'user') return true;
    if (item?.kind === 'assistant' && String(item.id) === named) return false;
  }
  return true;
}

function visibleTailEnd(items: readonly TranscriptItem[], room: boolean, arriving: boolean): number {
  let end = items.length;
  if (room) while (end > 0 && isRoomTypingItem(items[end - 1])) end -= 1;
  if (arriving && endAwaitsReply(items, end)) end -= 1;
  return end;
}

/** Where a transcript's last turn's end is, carried on from the list a frame made it from. */
const lastTurnEnd = carriedLast<TranscriptItem>((item) => item?.kind === 'turndone');

export function useTranscriptRows({
  identity,
  sessionKey,
  settledItems,
  liveSettledItems,
  settledRowItems,
  failedTurnKeys,
  precomputedTurnKeys,
  pendingItems,
  steerItems,
  liveItem,
  busy,
  commandBusy,
  commandActivityVisible,
  commandActivityStartedAt = 0,
  optimisticActivityStartedAt,
  room = false,
  footerFollowsCards = false,
  restoring = false,
}: {
  /** This commit brings the rows up to date at once (TranscriptEnteringContext 'restore'): no text in it reveals. */
  restoring?: boolean;
  /** The pane draws a reply's footer after its turn's cards and with them (the coding transcript). */
  footerFollowsCards?: boolean;
  /** When the visible activity began (ms; transcript-status.tsx commandActivityStartedAt); 0: not known. */
  commandActivityStartedAt?: number;
  identity: string;
  sessionKey: string;
  settledItems: TranscriptItem[];
  /** Live tail items when `settledItems` shows a historical stretch; defaults to `settledItems`. */
  liveSettledItems?: readonly TranscriptItem[];
  settledRowItems: TranscriptItem[];
  failedTurnKeys: string[] | undefined;
  precomputedTurnKeys: unknown;
  pendingItems: PendingPromptItem[];
  /** Messages sent while the turn runs that the model has not read yet. */
  steerItems?: PendingPromptItem[];
  liveItem: TranscriptItem | null;
  busy: boolean | undefined;
  commandBusy: boolean | undefined;
  commandActivityVisible: boolean;
  optimisticActivityStartedAt: number;
  room?: boolean;
}) {
  const failedTurns = useMemo(() => new Set(failedTurnKeys || []), [failedTurnKeys]);
  const turnKeys = Array.isArray(precomputedTurnKeys) ? (precomputedTurnKeys as string[]) : null;
  const matchedTurnKeys = turnKeys?.length === settledItems.length ? turnKeys : null;
  // The keys this pane made itself (a list the lane's own keys do not cover) are carried on from the list before.
  const ownTurnKeys = useRef<{ items: readonly TranscriptItem[]; keys: string[] } | null>(null);
  const settledTurnKeys = useMemo(() => {
    if (matchedTurnKeys) return matchedTurnKeys;
    const held = ownTurnKeys.current;
    const keys = transcriptTurnKeys(
      settledItems,
      held ? { keys: held.keys, kept: keptFrom(settledItems, held.items) } : undefined
    );
    // What is read of the keys (the rows, each turn's first place) is carried on from the keys left in place: a turn's end
    // renames the keys of the items it holds, so only the ones taken over as they were are known to be.
    if (held) noteCarried(keys, held.keys, sharedPrefix(keys, held.keys, turnKeysTakenOver(keys)));
    return keys;
  }, [matchedTurnKeys, settledItems]);
  useLayoutEffect(() => {
    ownTurnKeys.current = matchedTurnKeys ? null : { items: settledItems, keys: settledTurnKeys };
  }, [matchedTurnKeys, settledItems, settledTurnKeys]);
  // Only TRAILING items leave, so the turn keys stay aligned by index: a room's typing rows, and a turn's end written
  // before the reply it names has settled. Until that reply is among the items (while it can still arrive) the end is
  // not shown at all: every row stands as it did before the end was written, and the end lands with its reply.
  const arriving = Boolean(busy || commandBusy || liveItem);
  // Track ends observed while actively running without idling (`activeEnds`) separately from ends already settled
  // before mount/switch-back or seen while idle: mounting mid-wake with `[u1, a1, d1, tool]` must keep `d1` visible.
  // Lifecycle state is derived purely during render from the session's last committed entry and persisted in a layout
  // effect so StrictMode double-renders stay pure and tab switches keep in-flight turn state.
  const prevLifecycle = readTranscriptLifecycle(identity);
  const preLifecycle = derivePreLifecycle(
    prevLifecycle,
    settledRowItems,
    pendingItems.length,
    busy,
    commandBusy,
    arriving,
    liveItem,
    commandActivityStartedAt
  );
  // The calls a reply announced after its text are held until that text is done: while it arrives, and after it settles
  // while its row still reveals it. They join below it then, so no frame shows them above or beside it. The feed names the
  // row the text began after, so any view of the turn, opened at its start or in its middle, places them alike. A text that
  // paints nothing yet has no row for them to follow.
  const liveTextPaints = liveItem?.kind === 'assistant' && streamingTextPaints(String(liveItem.text || ''));
  const subscribeRevealing = useCallback(
    (listener: () => void) => (restoring ? () => {} : subscribeAnyRowStreaming(listener)),
    [restoring]
  );
  const getRevealing = useCallback(
    () => (restoring ? -1 : textRevealingBeforeCall(settledRowItems, identity)),
    [restoring, settledRowItems, identity]
  );
  const revealing = useSyncExternalStore(subscribeRevealing, getRevealing, () => -1);
  const liveCallsFrom = liveTextPaints ? callsAfterLiveText(settledRowItems, liveItem?.follows) : settledRowItems.length;
  // A settled text still revealing holds every row after it with its call, settled or live, so rows only ever append below
  // what is shown, unless one of them needs the user (`revealHoldsAfter`). It holds exactly while that text's row streams
  // visually (`subscribeAnyRowStreaming`), no longer.
  const revealHolds = revealing >= 0 && revealing + 1 <= liveCallsFrom;
  const callsFrom = revealHolds ? revealing + 1 : liveCallsFrom;
  const liveHeld = revealHolds && Boolean(liveItem);
  const heldRowItems = useRef<{ from: readonly TranscriptItem[]; items: TranscriptItem[] } | null>(null);
  const rowItems = useMemo(() => {
    const items = callsFrom < settledRowItems.length ? settledRowItems.slice(0, callsFrom) : settledRowItems;
    const held = heldRowItems.current;
    // The list is the one before with the same rows left in place, less the calls shown after the live text.
    if (held && items !== settledRowItems) {
      noteCarried(items, held.items, Math.min(keptFrom(settledRowItems, held.from), items.length, held.items.length));
    }
    heldRowItems.current = { from: settledRowItems, items };
    return items;
  }, [settledRowItems, callsFrom]);
  const callsAfterLive = useMemo(
    () => (!revealHolds && callsFrom < settledRowItems.length ? settledRowItems.slice(callsFrom) : NO_ITEMS),
    [settledRowItems, callsFrom, revealHolds]
  );
  // An item after those calls that is no call (a steered prompt, a notice, the turn's end) takes the turn it settles in.
  const afterLiveTurnKeys = useMemo(
    () =>
      callsAfterLive.some((item) => item.kind !== 'tool')
        ? (transcriptTurnKeys(settledRowItems) as string[]).slice(callsFrom)
        : undefined,
    [callsAfterLive, settledRowItems, callsFrom]
  );
  // An end its own turn passed (`passedEnds`) is not shown: the turn runs, so its rows stand under the turn keys they have
  // without it (an end renames its turn, and closes it for the rows after).
  const shown = useMemo(() => {
    const passed = passedEnds(rowItems, liveItem, arriving, preLifecycle.activeEnds);
    if (passed.length === 0) return { items: rowItems, turnKeys: settledTurnKeys };
    const left = new Set(passed);
    const items = rowItems.filter((_, index) => !left.has(index));
    return { items, turnKeys: transcriptTurnKeys(items) as string[] };
  }, [rowItems, settledTurnKeys, liveItem, arriving, preLifecycle.activeEnds]);
  const projectedItems = useMemo(() => {
    const end = visibleTailEnd(shown.items, room, arriving);
    return end === shown.items.length ? shown.items : shown.items.slice(0, end);
  }, [room, shown, arriving]);
  const projectedTurnKeys = shown.turnKeys;
  // The pane's rows are carried on from the ones it made before: a frame's items are read from the first that changed.
  const projector = useRef<ReturnType<typeof createSettledProjector> | null>(null);
  projector.current ??= createSettledProjector();
  const settled = projector.current;
  // biome-ignore lint/correctness/useExhaustiveDependencies: a draft promoting to a session keeps `identity` but must still re-project under the new session key.
  const settledProjection = useMemo(
    () =>
      settled.project({
        sessionKey: identity,
        items: projectedItems,
        turnKeys: projectedTurnKeys,
        failedTurns,
      }),
    [failedTurns, identity, sessionKey, projectedItems, projectedTurnKeys, settled]
  );
  // The settled rows close with a turn's end (`turndone`: finished, failed or stopped; `closingEnd`) and no prompt waits
  // after it. A status line a running turn leaves (`statusdone`: a compaction checked or skipped) ends none.
  const endIndex = pendingItems.length === 0 ? closingEnd(projectedItems) : -1;
  const end = endIndex >= 0 ? (projectedItems[endIndex] as TranscriptItem) : null;
  const endId = itemKey(end);
  const trailingCard = trailingTurnCard(settledProjection.rows);
  // Activity that began before the end was recorded is the ended turn's own, still winding down; activity that began
  // after it is another turn's. An activity or an end that names no time says neither.
  const endedAt = Number(end?.at) || 0;
  const timed = commandActivityStartedAt > 0 && endedAt > 0;
  const activityOfEndedTurn = timed && commandActivityStartedAt <= endedAt;
  // A reply still arriving when the end is written is the ended turn's own only when explicit identity matches
  // (`finalAssistantId`, `attemptId`, `turnId`, or `checkpointId`): the end can settle before its reply does.
  const liveOfEndedTurn = isLiveOfEndedTurn(end, liveItem);
  // A reply arriving says work goes on while the session runs, or while the end written for it names it and it has not
  // landed. Left behind by a turn that was stopped, with the session idle, it says nothing.
  const namingEnd = end ?? shown.items[projectedItems.length];
  const replyArriving =
    Boolean(liveItem) &&
    (Boolean(busy || commandBusy) ||
      (namingEnd?.kind === 'turndone' &&
        namingEnd.finalAssistantId != null &&
        String(namingEnd.finalAssistantId) === String(liveItem?.id)));
  const sessionIdle = !busy && !commandBusy;
  const tentativeIdleEnd = sessionIdle && !replyArriving && settledRowItems.length > 0 ? endId : preLifecycle.idleEnd;
  // What runs now is past that end and has settled no row yet: the end was shown idle, the activity began after it, or
  // another reply is arriving after it (a wake with no prompt streams before anything of it settles).
  const turnPastEnd =
    end !== null &&
    Boolean(busy || commandBusy || liveItem) &&
    !liveOfEndedTurn &&
    (tentativeIdleEnd === endId || (timed && !activityOfEndedTurn) || Boolean(liveItem));
  // Keep the 40px band slot mounted and hold turn-end cards while any assistant row in the trailing turn
  // (including before a standalone tool-ending `turndone`) is still visually draining paced text or
  // awaiting its final off-thread parse.
  const closingAssistantKeysSig =
    pendingItems.length === 0 && !turnPastEnd ? trailingTurnAssistantKeys(settledProjection.rows).join('\u0000') : '';
  const subscribeClosingRow = useCallback(
    (listener: () => void) => {
      if (!closingAssistantKeysSig) return () => {};
      const unsubs = closingAssistantKeysSig.split('\u0000').map((key) => subscribeRowStreaming(key, listener));
      return () => {
        for (const unsub of unsubs) unsub();
      };
    },
    [closingAssistantKeysSig]
  );
  const getClosingRowStreaming = useCallback(() => {
    if (!closingAssistantKeysSig) return false;
    return closingAssistantKeysSig.split('\u0000').some((key) => isRowVisuallyStreaming(key));
  }, [closingAssistantKeysSig]);
  const closingRowStreaming = useSyncExternalStore(subscribeClosingRow, getClosingRowStreaming, () => false);
  const turnLoopSettled = sessionIdle && !replyArriving && !closingRowStreaming;
  const nextIdleEnd = turnLoopSettled && settledRowItems.length > 0 ? endId : preLifecycle.idleEnd;
  // The transcript's last turn end is passed by what runs, or by rows settled after it unless that end was observed
  // active in this continuous loop with no visible prompt or distinct turn/attempt after it.
  const lastEndIndex = lastTurnEnd(projectedItems);
  const lastEndItem = lastEndIndex >= 0 ? (projectedItems[lastEndIndex] as TranscriptItem) : null;
  const lastEndId = itemKey(lastEndItem);
  const lastEndPassedByDistinctTurn =
    lastEndIndex >= 0 &&
    lastEndIndex !== endIndex &&
    hasDistinctTurnAfter(projectedItems, lastEndIndex, lastEndItem, liveItem);
  const postActiveEnds =
    turnPastEnd && endId !== null
      ? withoutSetItem(preLifecycle.activeEnds, endId)
      : lastEndPassedByDistinctTurn && lastEndId !== null
        ? withoutSetItem(preLifecycle.activeEnds, lastEndId)
        : preLifecycle.activeEnds;
  const pastLastEnd =
    turnPastEnd ||
    (lastEndIndex !== endIndex &&
      (!postActiveEnds.has(lastEndId) || (lastEndIndex >= 0 && hasVisiblePromptAfter(projectedItems, lastEndIndex))));
  const trailingTurnRunning =
    pendingItems.length === 0 && !pastLastEnd && Boolean(busy || commandBusy || replyArriving || closingRowStreaming);
  const checkpointId = trailingCard?.checkpointId;
  const checkpointRevealed = Boolean(checkpointId && ((turnLoopSettled && settledRowItems.length > 0) || pastLastEnd));
  const nextShownCheckpoints =
    checkpointId && checkpointRevealed
      ? withSetItem(preLifecycle.shownCheckpoints, checkpointId)
      : preLifecycle.shownCheckpoints;
  const trailingCheckpointShown = Boolean(checkpointId && nextShownCheckpoints.has(checkpointId));
  // A finished, failed or stopped turn's end stands where its band was, also while its own activity is still reported.
  const turnSettled =
    end !== null &&
    !turnPastEnd &&
    (settledProjection.endsWithCompletion || !isTakenOverTurnEnd(end)) &&
    (!commandActivityVisible || activityOfEndedTurn);
  // A reply's footer held back with its turn's cards leaves the band its place until both show: the footer is as tall
  // as the band, so the rows above never drop by one and rise again by the other.
  // The same owner and reveal the row renderer reads (conversation-support.tsx footerAfterCards, cardsRevealed).
  const closingAt = endBeforeTrailingReports(settledProjection.rows) - 1;
  const closingRow = settledProjection.rows[closingAt];
  const endFooterHeld = (() => {
    if (!footerFollowsCards || !turnSettled || closingRow?._tag !== 'AssistantPart') return false;
    if (!showsResponseFooter(closingRow.item, closingRow.completion)) return false;
    const turn = turnOf(settledProjection.rows, closingRow.turnKey);
    if (turn?.cardOwnerRow !== closingAt) return false;
    const carries =
      Boolean(closingRow.turnChanges || turn.changes) ||
      visualizeCardCalls(withWorkerOpens(turn.toolItems(), settledRowItems)).length > 0;
    return carries && !turnCardsRevealed(turn, closingAt, { trailingTurnRunning, trailingCheckpointShown });
  })();
  const commandItems = liveSettledItems ?? settledItems;
  const trailingItem = commandItems[visibleTailEnd(commandItems, room, arriving) - 1];
  const trailingDividerId = isCompactionDivider(trailingItem) ? itemKey(trailingItem) : null;
  const commandBaseline =
    commandItems.length === 0
      ? preLifecycle.commandBaseline
      : nextCommandBaseline(preLifecycle.commandBaseline, commandBusy, commandActivityStartedAt, trailingDividerId);
  // Read the live tail rather than a detached historical stretch so paging past an older divider cannot falsely settle
  // a running standalone command; a new live divider closes it ahead of `commandBusy: false` (`replacedBand`).
  const commandSettled =
    !busy &&
    pendingItems.length === 0 &&
    !steerItems?.length &&
    trailingDividerId !== null &&
    commandBaseline !== null &&
    trailingDividerId !== commandBaseline.divider;
  const thinking = Boolean(
    (busy && !turnSettled) ||
      endFooterHeld ||
      (commandBusy && commandActivityVisible && !commandSettled) ||
      replyArriving ||
      closingRowStreaming ||
      optimisticActivityStartedAt ||
      // A message sent now, while the core lists it in the queue: the turn it opens is on its way, between the end of
      // the one it stopped and its own start.
      steerItems?.some((item) => item.steer === 'sending')
  );
  const opening = thinking && turnPastEnd;
  const shownRows = useRef<readonly TranscriptRowModel[] | undefined>(undefined);
  const transcriptRows = useMemo(() => {
    const rows = appendLiveTranscriptRows({
      sessionKey: identity,
      settled: settledProjection,
      pendingItems,
      steerItems,
      liveItem: liveHeld ? null : liveItem,
      callsAfterLive,
      afterLiveTurnKeys,
      thinking,
      opening,
      turnRunning: Boolean(busy),
      prior: shownRows.current,
    });
    noteTurnRowsReveal(rows, { trailingTurnRunning, trailingCheckpointShown });
    shownRows.current = rows;
    return rows;
  }, [
    identity,
    settledProjection,
    pendingItems,
    steerItems,
    busy,
    thinking,
    opening,
    liveItem,
    liveHeld,
    callsAfterLive,
    afterLiveTurnKeys,
    trailingTurnRunning,
    trailingCheckpointShown,
  ]);
  const nextLifecycle: SessionTranscriptLifecycle =
    preLifecycle.idleEnd === nextIdleEnd &&
    preLifecycle.activeEnds === postActiveEnds &&
    preLifecycle.shownCheckpoints === nextShownCheckpoints &&
    preLifecycle.commandBaseline === commandBaseline
      ? preLifecycle
      : {
          ...preLifecycle,
          idleEnd: nextIdleEnd,
          activeEnds: postActiveEnds,
          shownCheckpoints: nextShownCheckpoints,
          commandBaseline,
        };
  useLayoutEffect(() => {
    commitTranscriptLifecycle(identity, nextLifecycle, sessionKey);
  }, [identity, sessionKey, nextLifecycle]);
  return { settledTurnKeys, transcriptRows, turnPastEnd, pastLastEnd, trailingTurnRunning, trailingCheckpointShown };
}
