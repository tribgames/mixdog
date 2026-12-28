import { type MutableRefObject, type RefObject, useCallback, useEffect, useLayoutEffect, useMemo, useRef } from 'react';
import {
  handoffPlaces,
  handoffsMovedSince,
  roomPassIsQuiet,
  routineReplyIsQuiet,
  taskReportHidden,
} from './agent-chat-place';
import { holdsAskUser } from './ask-user-record';
import { browserOpenedPage, savedSignInSites } from './browser-peek-line';
import { connectorCardIds } from './connectors-model';
import type { TranscriptItem } from './desktop-types';
import type { TranscriptRowEstimate } from './transcript-flow-virtualizer';
import { transcriptRowsWidth } from './transcript-list-geometry';
import { desktopToolActivityRanInTerminal } from './transcript-tool-core';
import {
  type TranscriptRowSurface,
  transcriptRowHeightStore,
  transcriptRowInitialPrior,
} from './transcript-row-estimates';
import { useSessionsNeedingUser } from './session-attention-index';
import { groupSteps, isUnsaid, type TranscriptRowModel } from './transcript-rows';
import { handoffsShown, handoffsShownAt, shownIndex, wholeIndex, wholeRows } from './turn-fold';
import { TRANSCRIPT_RELEARN_ATTRIBUTE, TRANSCRIPT_ROW_ESTIMATE } from './transcript-virtual-cache';

/** Whether a row's painting depends on other rows: the rows that carry a
 *  turn's hand-off lines (its live band, its last reply, a round of a turn
 *  with no reply), and a task report a hand-off line makes quiet. */
const variesWithContext = (row: TranscriptRowModel | undefined) =>
  row?._tag === 'ToolActivity' || row?._tag === 'Thinking' || row?._tag === 'AssistantPart' || row?._tag === 'TurnWork';

/** `lines:N` for the N hand-off lines a row carries, `hidden` for a task report that paints nothing, '' otherwise. The
 *  height store learns each apart; the list marks each painted row with it (TranscriptList.tsx data-variant). */
export function transcriptRowVariant(
  rows: readonly TranscriptRowModel[],
  index: number,
  /** Sessions waiting for the user now: a wait report shows only for them. */
  waiting: ReadonlySet<string>
): string {
  if (!variesWithContext(rows[index])) return '';
  if (taskReportHidden(wholeRows(rows), wholeIndex(rows, index), waiting)) return 'hidden';
  const lines = handoffsShownAt(rows, index).length;
  return lines ? `lines:${lines}` : '';
}

/** The first of the first `kept` rows, which `rows` shares with `prior`, whose variant (transcriptRowVariant) may differ
 *  between the two lists; `kept` when none. A row's variant is read from rows after it: a later wait hides a report, a
 *  turn's lines move to its newest reply. */
function transcriptVariantsChangedBefore(
  rows: readonly TranscriptRowModel[],
  prior: readonly TranscriptRowModel[],
  kept: number
): number {
  const before = handoffPlaces(wholeRows(prior));
  const after = handoffPlaces(wholeRows(rows));
  const folds = wholeRows(rows) !== rows || wholeRows(prior) !== prior;
  if (before === after && (!folds || after.lines.size + after.supersededWaits.size === 0)) return kept;
  if (folds) {
    const from = handoffsShown(prior);
    const to = handoffsShown(rows);
    const waits = (list: readonly TranscriptRowModel[], places: typeof after) =>
      new Set([...places.supersededWaits.keys()].map((at) => shownIndex(list, at)));
    const waited = waits(prior, before);
    const waiting = waits(rows, after);
    const differ = [...new Set([...from.keys(), ...to.keys(), ...waited, ...waiting])].filter(
      (at) => (from.get(at)?.length ?? 0) !== (to.get(at)?.length ?? 0) || waited.has(at) !== waiting.has(at)
    );
    return Math.min(kept, ...differ.filter((at) => at >= 0));
  }
  const moved = handoffsMovedSince(after, before) ?? [
    ...after.lines.keys(),
    ...before.lines.keys(),
    ...after.supersededWaits.keys(),
    ...before.supersededWaits.keys(),
  ];
  let first = kept;
  for (const at of moved) {
    if (at >= first) continue;
    if (
      (before.lines.get(at)?.length ?? 0) !== (after.lines.get(at)?.length ?? 0) ||
      before.supersededWaits.has(at) !== after.supersededWaits.has(at)
    )
      first = at;
  }
  return first;
}

/** Whether what a row says already tells that it paints nothing, before it is drawn. */
const knownBlank = (row: TranscriptRowModel, variant: string, surface: TranscriptRowSurface) =>
  variant === 'hidden' ||
  (row._tag === 'AssistantPart' && (roomPassIsQuiet(row.item) || routineReplyIsQuiet(row.item))) ||
  (row._tag === 'Thinking' && surface === 'room' && !variant) ||
  (row._tag === 'ToolActivity' && !variant && groupSteps(row).every(isUnsaid)) ||
  // A chat paints of a tool round only its questions and the lines and cards its calls leave under it: known from
  // the row, not learned from a first paint at an estimate, which moved every row under it once per shape and width.
  (row._tag === 'ToolActivity' && surface !== 'coding' && !variant && !chatRoundPaints(row.items));

const chatRoundPaints = (items: readonly TranscriptItem[]) =>
  items.some(holdsAskUser) ||
  connectorCardIds(items).length > 0 ||
  desktopToolActivityRanInTerminal(items) ||
  savedSignInSites(items).length > 0 ||
  browserOpenedPage(items) !== null;

export function useTranscriptRowEstimates({
  rowsRef,
  viewport,
  hasScrollGestureRef,
  surfaceRef,
  onRelearn,
}: {
  rowsRef: MutableRefObject<readonly TranscriptRowModel[]>;
  viewport: RefObject<HTMLDivElement | null>;
  hasScrollGestureRef: MutableRefObject<() => boolean>;
  /** Who paints the rows; read at each estimate (a chat's mode can arrive
   *  with the session catalog, after the list mounted). */
  surfaceRef: MutableRefObject<TranscriptRowSurface>;
  /** Optional callback for the Normal-Flow virtualizer when learned priors update. */
  onRelearn?: () => void;
}) {
  const onRelearnRef = useRef(onRelearn);
  onRelearnRef.current = onRelearn;
  const waitingRef = useRef<ReadonlySet<string>>(new Set());
  waitingRef.current = useSessionsNeedingUser();
  const timelineWidth = useRef(0);
  const heldEstimates = useRef(new Map<unknown, number>());
  // The variant each held estimate was taken under: a round whose lines
  // changed since is estimated again, not held at its old size.
  const heldVariants = useRef(new Map<unknown, string>());
  const fallbackEstimates = useRef(new Set<unknown>());
  // An estimate given stays the row's (held) until estimates are let go, the row's variant changes or the width or
  // surface it was taken at does: the virtualizer asks again only for the rows that changed and for the variants
  // (transcriptVariantsChangedBefore), and for every row when this moves.
  const estimates = useRef({ epoch: 0, width: 0, surface: surfaceRef.current });
  const estimateRow = useMemo<TranscriptRowEstimate>(
    () =>
      Object.assign(
        (index: number) => {
          const row = rowsRef.current[index];
          if (!row) return TRANSCRIPT_ROW_ESTIMATE;
          const held = heldEstimates.current.get(row.key);
          if (held !== undefined && !variesWithContext(row)) return held;
          const variant = transcriptRowVariant(rowsRef.current, index, waitingRef.current);
          if (held !== undefined && (heldVariants.current.get(row.key) ?? '') === variant) return held;
          heldEstimates.current.delete(row.key);
          fallbackEstimates.current.delete(row.key);
          if (variant) heldVariants.current.set(row.key, variant);
          else heldVariants.current.delete(row.key);
          const surface = surfaceRef.current;
          // Before the viewport's first observation only: one width read at mount.
          if (!timelineWidth.current && viewport.current) timelineWidth.current = transcriptRowsWidth(viewport.current);
          // A row measured before is as tall as it was: what other rows seated under it (a turn's cards, a member's
          // questions, a child's line) is in that height and in nothing the row says.
          if (
            knownBlank(row, variant, surface) &&
            !transcriptRowHeightStore().remembers(row, timelineWidth.current, surface, variant)
          ) {
            heldEstimates.current.set(row.key, 0);
            return 0;
          }
          const prior = transcriptRowInitialPrior(rowsRef.current, index, surface);
          if (!timelineWidth.current) return prior ?? TRANSCRIPT_ROW_ESTIMATE;
          const store = transcriptRowHeightStore();
          // Deterministic priors (Thinking, newly mounted live AssistantPart, collapsed ToolActivity)
          // hold their layout-exact size without enqueueing fallbackEstimates -> relearnEstimates().
          if (store.knows(row, timelineWidth.current, surface, variant)) {
            const estimate = store.estimate(row, timelineWidth.current, surface, variant);
            heldEstimates.current.set(row.key, estimate);
            return estimate;
          }
          if (prior !== null) {
            heldEstimates.current.set(row.key, prior);
            return prior;
          }
          fallbackEstimates.current.add(row.key);
          const estimate = store.estimate(row, timelineWidth.current, surface, variant);
          heldEstimates.current.set(row.key, estimate);
          return estimate;
        },
        {
          epoch: () => {
            const taken = estimates.current;
            if (taken.width !== timelineWidth.current || taken.surface !== surfaceRef.current) {
              taken.width = timelineWidth.current;
              taken.surface = surfaceRef.current;
              taken.epoch += 1;
            }
            return taken.epoch;
          },
          changedBefore: transcriptVariantsChangedBefore,
        }
      ),
    [rowsRef, viewport, surfaceRef]
  );
  // What is kept by row is for the rows the list holds: once it outnumbers them (the window let rows go), a row that
  // left takes its estimate and its variant with it. It is estimated again if it comes back.
  useLayoutEffect(() => {
    const rows = rowsRef.current;
    const kept = [heldEstimates.current, heldVariants.current, fallbackEstimates.current];
    if (!kept.some((held) => held.size > rows.length)) return;
    const keys = new Set<unknown>(rows.map((row) => row.key));
    for (const held of kept) {
      for (const key of [...held.keys()]) if (!keys.has(key)) held.delete(key);
    }
  });
  const relearnFrame = useRef(0);
  // Marked on the viewport while a relearn waits for its frame: the entry
  // reveal (use-transcript-reveal.ts) never takes a revisit as final then.
  useEffect(
    () => () => {
      viewport.current?.removeAttribute(TRANSCRIPT_RELEARN_ATTRIBUTE);
    },
    [viewport]
  );
  const clearHeldEstimates = useCallback(() => {
    heldEstimates.current.clear();
    fallbackEstimates.current.clear();
    estimates.current.epoch += 1;
  }, []);
  const relearnEstimates = useCallback(() => {
    if (relearnFrame.current || fallbackEstimates.current.size === 0) return;
    viewport.current?.setAttribute(TRANSCRIPT_RELEARN_ATTRIBUTE, '');
    relearnFrame.current = window.requestAnimationFrame(() => {
      relearnFrame.current = 0;
      viewport.current?.removeAttribute(TRANSCRIPT_RELEARN_ATTRIBUTE);
      if (hasScrollGestureRef.current()) return;
      for (const key of fallbackEstimates.current) heldEstimates.current.delete(key);
      fallbackEstimates.current.clear();
      estimates.current.epoch += 1;
      onRelearnRef.current?.();
    });
  }, [hasScrollGestureRef, viewport]);
  const learnRowSizeAt = useCallback(
    (element: Element, index: number, size: number) => {
      const row = rowsRef.current[index];
      if (
        row &&
        timelineWidth.current > 0 &&
        row._tag !== 'Thinking' &&
        row._tag !== 'BandRest' &&
        !('live' in row && row.live) &&
        !element.querySelector('[data-transcript-pending]') &&
        element.getAttribute('data-disclosure-animating') !== 'true' &&
        !element.querySelector('[data-disclosure-animating="true"]') &&
        (size > 0 || element.firstElementChild?.getAttribute('data-blank') === 'true')
      ) {
        const variant = element.firstElementChild?.getAttribute('data-variant') ?? '';
        if (transcriptRowHeightStore().record(row, timelineWidth.current, size, surfaceRef.current, variant)) {
          relearnEstimates();
        }
      }
    },
    [rowsRef, relearnEstimates, surfaceRef]
  );
  return {
    timelineWidth,
    relearnFrame,
    estimateRow,
    learnRowSizeAt,
    clearHeldEstimates,
  };
}
