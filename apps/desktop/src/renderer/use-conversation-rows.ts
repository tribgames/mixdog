import { useCallback, useEffect, useLayoutEffect, useMemo, useRef, useState, useSyncExternalStore } from 'react';
import { deliveryUncertain, itemPlacesById, type PendingPromptItem } from './conversation-prompt-items';
import { noteTurnRowsReveal, turnCardsRevealed, turnOf } from './conversation-turn-index';
import type { Snapshot, TranscriptItem } from './desktop-types';
import { useAgentChatSession } from './agent-chat-mode';
import { agentReplyStands, agentReplyUnfinished, isRoomTypingItem } from './agent-chat-place';
import { carriedLast, keptFrom, noteCarried, sharedPrefix } from './list-carry';
import { transcriptTurnKeys, turnKeysTakenOver } from './renderer-logic.mjs';
import { isCompactionDivider, isTakenOverTurnEnd } from './transcript-primitives';
import {
  appendLiveTranscriptRows,
  closingEnd,
  createSettledProjector,
  endBeforeTrailingReports,
  isTaskReportCard,
  restsUnderReports,
  standingBand,
  type TranscriptRowModel,
} from './transcript-rows';
import {
  isRowVisuallyStreaming,
  isVisibleTranscriptItem,
  showsResponseFooter,
  subscribeRowStreaming,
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
import { useSessionLaneSelector } from './session-lane-store';
import { useToolActivityView } from './tool-activity-expansion';
import { createTurnFolder } from './turn-fold';
import { useReplyStyle } from './reply-style-store';
import { hostsWorkingLine, useChosenWork } from './working-line';
import { visualizeCardCalls, withWorkerOpens } from './visualize-card-model';
import { callRowsOf, mergeToolRows } from '../../../../packages/protocol-client/src/rows.ts';

export { releaseTranscriptRowLifecycle } from './transcript-turn-lifecycle';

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

/** A compaction runs: it is no work of the tool group above it, and its divider takes the place of a band of its own. */
const laneCompacts = (lane: Snapshot | null): boolean => lane?.spinner?.mode === 'compacting';

/** Where the calls a streaming reply announced after its text begin in `items`: the first call after `follows`, the row the
 *  text began after (null: it began on an empty transcript), alone or as a call of a card. A background task's report that
 *  landed since is stored before the reply is, so it stands above the text from the start. The length when none has come, or
 *  the text names no row. */
function callsAfterLiveText(items: readonly TranscriptItem[], follows: unknown): number {
  if (follows === undefined) return items.length;
  const holds = (item: TranscriptItem | undefined): boolean =>
    item?.id === follows ||
    (Array.isArray(item?.toolMembers) &&
      item.toolMembers.some((member: { rowId?: unknown } | null) => member?.rowId === follows));
  const anchor = follows === null ? -1 : items.findLastIndex(holds);
  if (follows !== null && anchor < 0) return items.length;
  for (let at = anchor + 1; at < items.length; at += 1) {
    const item = items[at];
    if (item?.kind === 'tool' && !isTaskReportCard(item)) return at;
  }
  return items.length;
}

const callsOf = (item: TranscriptItem | undefined): readonly { rowId?: unknown }[] =>
  Array.isArray(item?.toolMembers) ? item.toolMembers : [];

/** Where the record `item` begins with stands in `items`: its item, and how many calls of that item's card come before
 *  it. A card is told by its first call: its own id may be the one an earlier card was shown under. */
export function placeOfFirstRecord(
  items: readonly TranscriptItem[],
  item: TranscriptItem
): { at: number; calls: number } | undefined {
  const first = String(callsOf(item)[0]?.rowId ?? item.id);
  const callsBefore = (at: number): number => callsOf(items[at]).findIndex((call) => String(call.rowId) === first);
  const own = itemPlacesById(items).get(String(item.id));
  if (own !== undefined) return { at: own, calls: Math.max(0, callsBefore(own)) };
  for (let at = items.length - 1; at >= 0; at -= 1) {
    const calls = callsBefore(at);
    if (calls >= 0) return { at, calls };
  }
  return undefined;
}

/** The card `item` begins inside of, whole: the first `count` calls of `shown`, the card as it was, and `item`'s own, merged
 *  as the page above will merge them. A call still running stands beside the card of the finished ones. */
export function cardsWithCallsAbove(shown: TranscriptItem, count: number, item: TranscriptItem): TranscriptItem[] {
  const above = callRowsOf(shown as never).slice(0, count);
  const [first, ...rest] = mergeToolRows([...above, ...callRowsOf(item as never)]);
  return [{ ...first, id: shown.id }, ...rest] as TranscriptItem[];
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

/** How long the band's room outlasts the work of an idle session that is not settled: the end of the turn that ran is not
 *  here, a message waits for the turn the core starts next, or a report came before that end and sets off the next. The core
 *  stores a turn's end before it tells the session idle, and starts the next turn once that end is stored, so either is here
 *  within the same moment; the limit is for the one that never comes (a core that is gone, an update that holds the queue),
 *  and long enough for one a slow page or connection brings late: given back sooner, the room would drop the rows and raise
 *  them again. Whatever comes meanwhile (a report) starts it anew. No line stands in the room. */
const NEXT_TURN_ROOM_MS = 2_000;

/** `came`: tells the last thing that came to the transcript. */
function useNextTurnRoom(waits: boolean, came: string): boolean {
  const [spent, setSpent] = useState<string | null>(null);
  useEffect(() => {
    if (!waits) {
      setSpent(null);
      return undefined;
    }
    const timer = setTimeout(() => setSpent(came), NEXT_TURN_ROOM_MS);
    return () => clearTimeout(timer);
  }, [waits, came]);
  return waits && spent !== came;
}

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
  liveThought = null,
  busy,
  commandBusy,
  commandActivityVisible,
  commandActivityStartedAt = 0,
  optimisticActivityStartedAt,
  room = false,
  footerFollowsCards = false,
  bandRest = false,
  following = true,
}: {
  /** The view is kept at the end, and nothing of it is selected: a turn's work folds as it goes on (turn-fold.ts). */
  following?: boolean;
  /** The rows shown reach the live end of a coding transcript (transcript-rows.ts `BandRest`). */
  bandRest?: boolean;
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
  /** The thought the model is at: told by its id, what shows its words hears them from the lane. */
  liveThought?: TranscriptItem | null;
  busy: boolean | undefined;
  commandBusy: boolean | undefined;
  commandActivityVisible: boolean;
  optimisticActivityStartedAt: number;
  room?: boolean;
}) {
  const chat = useAgentChatSession(sessionKey);
  const { mode } = useToolActivityView();
  const style = useReplyStyle();
  const chosen = useChosenWork();
  const folds = !chat && !room && style !== 'full';
  const compacting = useSessionLaneSelector(sessionKey, laneCompacts);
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
  // The calls a reply still arriving announced after its text: its message settles that text before them, so they
  // show after it now instead of above it, and the rows do not change places when it settles. The feed names the row
  // the text began after, so any view of the turn, opened at its start or in its middle, places them alike. A text that
  // paints nothing yet has no row for them to follow.
  // A chat's reply still being written is its typing bubble (the band) and no row of its own: whole, it arrives in the
  // band's place, at the band's height, as a row that had stood there showing nothing could not.
  const liveRowItem = chat && liveItem && agentReplyUnfinished(true, liveItem) ? null : liveItem;
  const liveTextPaints = liveRowItem?.kind === 'assistant' && streamingTextPaints(String(liveRowItem.text || ''));
  const callsFrom = liveTextPaints ? callsAfterLiveText(settledRowItems, liveRowItem?.follows) : settledRowItems.length;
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
    () => (callsFrom < settledRowItems.length ? settledRowItems.slice(callsFrom) : NO_ITEMS),
    [settledRowItems, callsFrom]
  );
  // An item after those calls that is no call (a steered prompt, a notice, the turn's end) takes the turn it settles in.
  const afterLiveTurnKeys = useMemo(
    () =>
      callsAfterLive.some((item) => item.kind !== 'tool' && item.kind !== 'thought')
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
  // A reply's footer held back with its turn's cards leaves the band its place until both show: the footer and
  // the rest under it are as tall as the band, so the rows above never drop by one and rise again by the other.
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
  const shownRows = useRef<readonly TranscriptRowModel[] | undefined>(undefined);
  const heldThought = useRef(liveThought);
  if (heldThought.current?.id !== liveThought?.id) heldThought.current = liveThought;
  const thoughtRow = busy ? heldThought.current : null;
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
  // The band's room is the live end's: it goes from one turn to the next, and is given back once the session has settled
  // (the end of the turn that ran is shown, and no message waits).
  const ranPast = busy && (lastEndIndex < 0 || pastLastEnd) ? lastEndId : preLifecycle.ranPast;
  const endAwaited = !chat && sessionIdle && projectedItems.length > 0 && ranPast === lastEndId;
  const waitingMessages = steerItems?.filter((item) => item.steer === 'pending' && !deliveryUncertain(item)) ?? [];
  const came = [projectedItems.at(-1), liveItem, ...waitingMessages].map((item) => String(item?.id ?? '')).join('\0');
  const lastShown = shownRows.current?.at(-1);
  const bandStood = !thinking && standingBand(identity, lastShown) !== undefined;
  const bandRoom = useNextTurnRoom(bandStood && (endAwaited || waitingMessages.length > 0), came);
  // A report that comes once the turn's end is shown takes no room of the band's: none was left to keep.
  const restUnderReports = useNextTurnRoom(
    bandRest &&
      !bandRoom &&
      closingRow !== undefined &&
      closingAt < settledProjection.rows.length - 1 &&
      (bandStood || (!thinking && restsUnderReports(identity, lastShown))),
    came
  );
  const opening = turnPastEnd ? thinking : bandRoom && endAwaited && end !== null;
  // Once the room is given back, no end is awaited: a band shown later is not that turn's.
  const nextRanPast = thinking || bandRoom || !sessionIdle ? ranPast : undefined;
  const allRows = useMemo(() => {
    const rows = appendLiveTranscriptRows({
      sessionKey: identity,
      settled: settledProjection,
      pendingItems,
      steerItems,
      liveItem: liveRowItem,
      liveThought: thoughtRow,
      callsAfterLive,
      afterLiveTurnKeys,
      thinking,
      room: bandRoom,
      rest: bandRest,
      restUnderReports,
      opening,
      closing: closingRowStreaming,
      written: closingRowStreaming || endFooterHeld,
      turnRunning: Boolean(busy),
      hostsLine: chat || compacting || folds ? undefined : (group) => hostsWorkingLine(group, mode),
      bandTaken: chat ? agentReplyStands : undefined,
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
    bandRoom,
    bandRest,
    restUnderReports,
    opening,
    closingRowStreaming,
    endFooterHeld,
    folds,
    liveRowItem,
    thoughtRow,
    callsAfterLive,
    afterLiveTurnKeys,
    chat,
    mode,
    compacting,
    trailingTurnRunning,
    trailingCheckpointShown,
  ]);
  const folder = useRef<ReturnType<typeof createTurnFolder> | null>(null);
  folder.current ??= createTurnFolder();
  const fold = folder.current;
  const transcriptRows = useMemo(() => {
    const rows = fold(allRows, {
      style: folds ? style : 'full',
      chosen,
      waits: !following,
      compacting,
      rest: bandRest,
    });
    if (rows !== allRows) noteTurnRowsReveal(rows, { trailingTurnRunning, trailingCheckpointShown });
    return rows;
  }, [
    allRows,
    bandRest,
    chosen,
    compacting,
    fold,
    folds,
    following,
    style,
    trailingTurnRunning,
    trailingCheckpointShown,
  ]);
  const nextLifecycle: SessionTranscriptLifecycle =
    preLifecycle.idleEnd === nextIdleEnd &&
    preLifecycle.ranPast === nextRanPast &&
    preLifecycle.activeEnds === postActiveEnds &&
    preLifecycle.shownCheckpoints === nextShownCheckpoints &&
    preLifecycle.commandBaseline === commandBaseline
      ? preLifecycle
      : {
          ...preLifecycle,
          idleEnd: nextIdleEnd,
          ranPast: nextRanPast,
          activeEnds: postActiveEnds,
          shownCheckpoints: nextShownCheckpoints,
          commandBaseline,
        };
  useLayoutEffect(() => {
    commitTranscriptLifecycle(identity, nextLifecycle, sessionKey);
  }, [identity, sessionKey, nextLifecycle]);
  return {
    settledTurnKeys,
    transcriptRows,
    turnPastEnd,
    pastLastEnd,
    turnSettled,
    trailingTurnRunning,
    trailingCheckpointShown,
  };
}
