import {
  type MutableRefObject,
  type ReactNode,
  type RefObject,
  useCallback,
  useEffect,
  useLayoutEffect,
  useMemo,
  useRef,
  useState,
} from 'react';
import { flushSync } from 'react-dom';
import { holdsWaitingAskUser } from './ask-user-record';
import { keptFrom } from './list-carry';
import { useSessionAttentionIndex } from './session-attention-index';
import { useSurfaceActive } from './surface-activity';
import {
  EMPTY_FLOW_WINDOW,
  type FlowWindow,
  flowMountedWindowsEqual,
  TranscriptFlowModel,
} from './transcript-flow-virtualizer';
import { dockInsetMatches, useDockInset } from './transcript-list-dock-inset';
import { MarkdownParseOffscreenContext, type MarkdownParseOffscreenMode } from './markdown-parse-offscreen';
import { transcriptRowVariant, useTranscriptRowEstimates } from './transcript-list-estimates';
import {
  ceilRowHeight,
  rememberRowHeight,
  transcriptThreadInset,
} from './transcript-list-geometry';
import { takeParkedGrowthAbove } from './markdown-block-parking';
import { TRANSCRIPT_DISCLOSURE_TOGGLE_EVENT } from './transcript-disclosure-toggle';
import { type HeightMotionHost, HeightMotionHostContext, type HeightMotionStep } from './transcript-height-motion';
import { useMarkdownPrefetch } from './transcript-list-markdown-prefetch';
import {
  type FlowReaderHost,
  holdsReaderTop,
  type PaintedRows,
  useFlowReaderPlace,
} from './transcript-list-reader-place';
import { registerTranscriptWidthSync } from './transcript-list-resize-patch';
import { createTranscriptRowNodes, paintsNothing, type TranscriptRowNodes } from './transcript-list-row-nodes';
import { useSelectionDrag, useSelectionPin } from './transcript-list-selection-pin';
import { useTouchScrollDeviation } from './transcript-list-touch-deviation';
import { BandDividerContext, isCompactionDivider, isThreadDivider } from './transcript-primitives';
import { type KeepReadingPoint, ReadingPointContext } from './transcript-reading-point';
import type { TranscriptRowSurface } from './transcript-row-estimates';
import type { TranscriptRowModel } from './transcript-rows';
import { logTranscriptScroll, transcriptScrollDiagnosticsEnabled } from './transcript-scroll-diagnostics';
import {
  readTranscriptVirtualSnapshot,
  rememberTranscriptVirtualMeasurements,
  TRANSCRIPT_RELEARN_ATTRIBUTE,
} from './transcript-virtual-cache';
import { registerTranscriptScrollGeometry } from './use-transcript-follow';

export { shouldDeferTranscriptScrollAdjustment } from './transcript-list-geometry';

type TranscriptListProps = {
  sessionKey: string;
  rows: readonly TranscriptRowModel[];
  viewport: RefObject<HTMLDivElement | null>;
  content: MutableRefObject<HTMLDivElement | null>;
  shouldAnchorBottom: boolean;
  scrollToEndRef: MutableRefObject<(behavior?: ScrollBehavior) => void>;
  /** The follow hook flips the anchor here the instant it decides, without
   *  waiting for the render that carries `shouldAnchorBottom`. */
  setAnchorBottomRef?: MutableRefObject<(bottom: boolean, held?: boolean) => void>;
  /** `index` and `rows` let a row read its neighbours (agent-mode bubble runs). */
  renderRow: (row: TranscriptRowModel, index: number, rows: readonly TranscriptRowModel[]) => ReactNode;
  /** Every offset this list writes is reported to the follow hook, which
   *  would otherwise read the list's own scrolls as a reader gesture. */
  markProgrammaticScroll?: (top: number, intended?: number) => void;
  /** True from the first wheel/touch/drag intent through its inertial tail. */
  hasScrollGesture: () => boolean;
  /** True while a wheel ramp or a touch scroll owns the viewport:
   *  corrections are held off the native offset until it ends
   *  (transcript-list-touch-deviation). */
  hasTouchScroll?: () => boolean;
  /** True while that hold belongs to a touch scroll: it lands early once the
   *  logical offset reaches the real top. */
  touchHoldsCorrections?: () => boolean;
  /** Claims reader ownership before this list writes selection auto-scroll. */
  onSelectionAutoScroll(delta: number): void;
  /** A selection covers transcript text (true), or no longer does (false): the follow hook writes no end under it. */
  onSelectionHold?(held: boolean): void;
  /** Who paints the rows: an agent chat's rows learn their heights apart. */
  surface?: TranscriptRowSurface;
  /** The rows are a stretch of history the reader moved to, not the live tail: rows that join it were read, not said. */
  history?: boolean;
};

interface InnerReadingAnchor {
  node: HTMLElement;
  viewportOffset: number;
  ratio?: number;
}

interface LiveAnchor {
  key: unknown;
  index: number;
  /** Row top edge relative to the scroller's content origin (`scrollTop + rowRect.top - viewportRect.top`).
   *  Invariant under native user scrolls, so anchor compensation only reacts to real content drift above the anchor. */
  documentEdge: number;
  edge: 'top' | 'bottom';
  /** Visible block inside a crossing row, used on width changes so re-wrapped prose above the reader does not shift the visible line. */
  inner?: InnerReadingAnchor;
}

const NO_ARRIVALS: ReadonlySet<unknown> = new Set();

/** The keys of `rows` that `committed` did not have, drawn after the first of its rows that `rows` keeps: rows arriving
 *  live (history drawn in comes before it). None when the transcript shows another session, showed nothing, or keeps
 *  none of what it showed. */
function liveArrivals(
  committed: { rows: readonly TranscriptRowModel[]; sessionKey: string },
  rows: readonly TranscriptRowModel[],
  sessionKey: string,
  indexOfKey: (key: unknown) => number
): ReadonlySet<unknown> {
  if (committed.sessionKey !== sessionKey || committed.rows === rows) return NO_ARRIVALS;
  let first = -1;
  for (const row of committed.rows) {
    first = indexOfKey(row.key);
    if (first >= 0) break;
  }
  if (first < 0) return NO_ARRIVALS;
  const known = new Set(committed.rows.map((row) => row.key));
  const arrived = new Set<unknown>();
  for (let at = first + 1; at < rows.length; at += 1) {
    const key = rows[at]?.key;
    if (!known.has(key)) arrived.add(key);
  }
  return arrived.size > 0 ? arrived : NO_ARRIVALS;
}

/** The height a moving row lands at: what it paints now, with the way each moved box has still to go. A box inside
 *  another moving one counts from the height it had when the outer one read its target, and not at all inside one
 *  that ends at a set height (a collapse). */
function landingHeight(group: { el: HTMLElement; steps: readonly HeightMotionStep[] }, painted: number): number {
  const moving = new Map<Element, HeightMotionStep>();
  for (const step of group.steps) if (!step.landed) moving.set(step.box, step);
  let landing = painted;
  for (const step of moving.values()) {
    let outer: HeightMotionStep | undefined;
    for (let node = step.box.parentElement; node && node !== group.el && !outer; node = node.parentElement) {
      outer = moving.get(node);
    }
    if (!outer) landing += step.target - step.height;
    else if (!outer.fixed) landing += step.target - step.before;
  }
  return landing;
}

const AT_BOTTOM_EPSILON = 2;
const HELD_SHRINK_WINDOW_MS = 350;
const BODY_PENDING = '[data-transcript-pending]:not([data-transcript-pending="read"])';
// Must stay above computeWindow's hysteresis floor (`Math.min(vh * 0.25, 240)`) so the
// first post-reveal resize/update does not immediately widen the window and jump scrollTop.
const INITIAL_ENTRY_OVERSCAN_ROWS = 4;
const INITIAL_ENTRY_OVERSCAN_MAX_PX = 300;
const INITIAL_ENTRY_OVERSCAN_RATIO = 0.35;
const INNER_ANCHOR_BLOCKS =
  'h1, h2, h3, h4, h5, h6, p, pre, li, blockquote, table, hr, .tool-activity-item, .reasoning-block';

function captureInnerReadingAnchor(rowEl: HTMLElement, viewRect: DOMRect): InnerReadingAnchor | undefined {
  const topLimit = viewRect.top + viewRect.height * 0.5;
  let crossingNode: HTMLElement | null = null;
  let crossingRect: DOMRect | null = null;
  for (const el of rowEl.querySelectorAll<HTMLElement>(INNER_ANCHOR_BLOCKS)) {
    const rect = el.getBoundingClientRect();
    if (rect.height <= 0 || rect.width <= 0) continue;
    if (rect.bottom <= viewRect.top + 1) continue;
    if (rect.top >= viewRect.bottom) break;
    if (rect.top >= viewRect.top - 2) {
      if (rect.top < topLimit || !crossingNode) {
        return { node: el, viewportOffset: rect.top - viewRect.top };
      }
      break;
    }
    crossingNode = el;
    crossingRect = rect;
  }
  if (crossingNode && crossingRect && crossingRect.height > 0) {
    return {
      node: crossingNode,
      viewportOffset: 0,
      ratio: Math.max(0, Math.min(1, (viewRect.top - crossingRect.top) / crossingRect.height)),
    };
  }
  return undefined;
}

/** Normal-flow spacer virtualized transcript timeline; one instance per session. */
export function TranscriptList({
  sessionKey,
  rows,
  viewport,
  content,
  shouldAnchorBottom: anchorBottomProp,
  scrollToEndRef,
  setAnchorBottomRef,
  renderRow,
  markProgrammaticScroll,
  hasScrollGesture,
  hasTouchScroll = noTouchScroll,
  touchHoldsCorrections = noTouchScroll,
  onSelectionAutoScroll,
  onSelectionHold = noSelectionHold,
  surface = 'coding',
  history = false,
}: TranscriptListProps) {
  const surfaceRef = useRef(surface);
  surfaceRef.current = surface;
  const shown = useSurfaceActive();
  const shownRef = useRef(shown);
  shownRef.current = shown;
  const waiting = useSessionAttentionIndex().needsUser;

  const spacer = useRef<HTMLDivElement>(null);
  const topSpacerRef = useRef<HTMLDivElement>(null);
  const bottomSpacerRef = useRef<HTMLDivElement>(null);
  const exactRowHeightsRef = useRef<Map<unknown, number>>(new Map());
  // Rows a card's height motion moves (transcript-height-motion.tsx): the boxes moving in each, the row each moving box
  // was last seen in, and the height each row painted at its last frame. The motion's frames size these rows; the
  // row observer and mount-time measuring leave them alone meanwhile.
  const easingRowsRef = useRef(new Map<unknown, Set<HTMLElement>>());
  const easingBoxRowsRef = useRef(new Map<HTMLElement, unknown>());
  const easingPaintedRef = useRef(new Map<unknown, number>());
  const domTop = useRef<number | null>(null);
  /** A reader's place the list put as near as the rows allowed and still owes: its row and the offset asked for. */
  const owedPlaceRef = useRef<{ key: unknown; index: number; top: number } | null>(null);
  const rowsRef = useRef(rows);
  rowsRef.current = rows;

  const markProgrammaticScrollRef = useRef(markProgrammaticScroll);
  markProgrammaticScrollRef.current = markProgrammaticScroll;
  const hasScrollGestureRef = useRef(hasScrollGesture);
  hasScrollGestureRef.current = hasScrollGesture;
  const hasTouchScrollRef = useRef(hasTouchScroll);
  hasTouchScrollRef.current = hasTouchScroll;
  const touchHoldsRef = useRef(touchHoldsCorrections);
  touchHoldsRef.current = touchHoldsCorrections;

  // Immediate follow state: `setAnchorBottomRef` flips this synchronously
  // before React re-renders with `anchorBottomProp`.
  const anchorOverride = useRef<boolean | null>(null);
  const prevAnchorProp = useRef(anchorBottomProp);
  if (prevAnchorProp.current !== anchorBottomProp) {
    prevAnchorProp.current = anchorBottomProp;
    anchorOverride.current = null;
  }
  const following = anchorOverride.current ?? anchorBottomProp;
  const followingRef = useRef(following);
  followingRef.current = following;
  const heldEndRef = useRef(false);
  const heldContentFloorRef = useRef(0);

  const bottomInset = useRef(0);
  const scrollInsetRef = useRef(0);
  const scrollInsetMeasuredRef = useRef(false);
  const lastWidthRef = useRef(0);
  const lastHeightRef = useRef(0);
  const laidOutRef = useRef(false);
  const prevShownRef = useRef(shown);
  const prevFollowingRef = useRef(following);
  const rowElementsDirtyRef = useRef(true);
  const anchorRef = useRef<LiveAnchor[]>([]);
  const rowElementsRef = useRef(new Map<unknown, HTMLDivElement>());
  const rowObserverRef = useRef<ResizeObserver | null>(null);
  const endPinQueuedRef = useRef(false);
  const endPinGenRef = useRef(0);
  const endPinRafRef = useRef(0);
  const lastPinTargetRef = useRef<number | null>(null);
  // The native offset the list last left the followed view at (null until it pins after follow begins).
  const endTopRef = useRef<number | null>(null);
  const streamingPeaksRef = useRef(new Map<unknown, number>());
  const streamingShrinkHoldsRef = useRef(new Map<unknown, { floor: number; heldAt: number; sawPending: boolean }>());
  const streamingShrinkTimerRef = useRef<ReturnType<typeof setTimeout> | null>(null);
  // The content box of each row a streaming floor stands under, observed for the height it lays out at by itself.
  const streamingContentRef = useRef(new Map<unknown, Element>());

  const { setSelectionPin, selectionPinnedIndexes } = useSelectionPin(rowsRef);
  const activeIndexesRef = useActiveRowIndexes(rows);

  const deviation = useTouchScrollDeviation({
    viewport,
    spacer,
    hasTouchScrollRef,
    touchHoldsRef,
    domTop,
    markProgrammaticScrollRef,
  });

  // Single geometry model per list instance.
  const hydratedWidthRef = useRef<number | null>(null);
  const modelRef = useRef<TranscriptFlowModel | null>(null);
  if (!modelRef.current) {
    const initialModel = new TranscriptFlowModel();
    const initialWidth = viewport.current?.clientWidth || undefined;
    const restored = readTranscriptVirtualSnapshot(sessionKey, initialWidth);
    initialModel.seedMeasurements(restored?.measurements);
    hydratedWidthRef.current = restored ? (restored.width ?? 0) : null;
    modelRef.current = initialModel;
  }
  const model = modelRef.current;

  const reconcileInitialWidthCache = useCallback(
    (layoutWidth: number) => {
      if (layoutWidth <= 0) return;
      const seeded = hydratedWidthRef.current;
      if (seeded !== null && seeded > 0 && Math.abs(layoutWidth - seeded) <= 2) {
        return;
      }
      if (seeded !== null) {
        model.clearMeasuredExcept();
        const matching = readTranscriptVirtualSnapshot(sessionKey, layoutWidth);
        model.seedMeasurements(matching?.measurements);
      }
      hydratedWidthRef.current = layoutWidth;
    },
    [model, sessionKey]
  );

  const onEstimatesRelearned = useRef<() => void>(() => {});
  const { timelineWidth, relearnFrame, estimateRow, learnRowSizeAt, clearHeldEstimates } = useTranscriptRowEstimates({
    rowsRef,
    viewport,
    hasScrollGestureRef,
    surfaceRef,
    onRelearn: () => onEstimatesRelearned.current(),
  });
  model.setRows(rows, estimateRow);

  // Rows that arrive live: drawn after the last row this transcript already showed, in the commit they come in. A card
  // in one eases in (transcript-height-motion.tsx); rows drawn from history, mounted again by the window, or shown
  // when the transcript opens do not.
  const committedRowsRef = useRef({ rows, sessionKey, history });
  const arrivals = useMemo(
    () =>
      history || committedRowsRef.current.history
        ? NO_ARRIVALS
        : liveArrivals(committedRowsRef.current, rows, sessionKey, (key) => model.indexOfKey(key)),
    [model, rows, sessionKey, history]
  );
  const arrivalsRef = useRef(arrivals);
  arrivalsRef.current = committedRowsRef.current.rows === rows ? NO_ARRIVALS : arrivals;
  useLayoutEffect(() => {
    committedRowsRef.current = { rows, sessionKey, history };
    arrivalsRef.current = NO_ARRIVALS;
  });

  // Committed DOM window (`windowRef`) vs latest window requested via `setWindowState`
  // (`requestedWindowRef`). Spacers and live-anchor reads must always match the rows
  // currently in the DOM, never a pending state update that React has not committed yet.
  const windowRef = useRef<FlowWindow>(EMPTY_FLOW_WINDOW);
  const requestedWindowRef = useRef<FlowWindow>(EMPTY_FLOW_WINDOW);

  const readScrollInset = useCallback((refresh = false): number => {
    if (!refresh && scrollInsetMeasuredRef.current) return scrollInsetRef.current;
    const space = spacer.current;
    if (!space) return scrollInsetRef.current;
    const offset = space.offsetTop;
    if (offset > 0) {
      scrollInsetRef.current = offset;
      scrollInsetMeasuredRef.current = true;
      return offset;
    }
    const thread = space.parentElement;
    if (thread?.isConnected) {
      const pad = transcriptThreadInset(thread);
      scrollInsetRef.current = pad;
      scrollInsetMeasuredRef.current = true;
      return pad;
    }
    return scrollInsetRef.current;
  }, []);

  const applySpacers = useCallback(
    (win: FlowWindow = windowRef.current) => {
      const topEl = topSpacerRef.current;
      const bottomEl = bottomSpacerRef.current;
      const topHeight = model.topSpacerHeight(win.start);
      const bottomHeight = model.bottomSpacerHeight(win.end, bottomInset.current);
      if (topEl) {
        const nextTop = `${topHeight}px`;
        if (topEl.style.height !== nextTop) topEl.style.height = nextTop;
      }
      if (bottomEl) {
        const nextBottom = `${bottomHeight}px`;
        if (bottomEl.style.height !== nextBottom) bottomEl.style.height = nextBottom;
      }
      const space = spacer.current;
      if (space) {
        const heldFloor =
          heldEndRef.current && heldContentFloorRef.current > 0
            ? heldContentFloorRef.current + bottomInset.current
            : 0;
        const nextMin = heldFloor > 0 ? `${heldFloor}px` : '';
        if (space.style.minHeight !== nextMin) space.style.minHeight = nextMin;
      }
      if (win.pinnedOutside.length > 0) {
        const currentRows = rowsRef.current;
        for (const idx of win.pinnedOutside) {
          const row = currentRows[idx];
          const el = row ? rowElementsRef.current.get(row.key) : undefined;
          if (el) {
            const nextPos = `${model.rowStart(idx)}px`;
            if (el.style.top !== nextPos) el.style.top = nextPos;
          }
        }
      }
    },
    [model]
  );

  const clearAllStreamingShrinkHolds = useCallback(() => {
    if (streamingShrinkTimerRef.current !== null) {
      clearTimeout(streamingShrinkTimerRef.current);
      streamingShrinkTimerRef.current = null;
    }
    for (const key of new Set([...streamingShrinkHoldsRef.current.keys(), ...streamingPeaksRef.current.keys()])) {
      const el = rowElementsRef.current.get(key);
      if (el?.style.minHeight) el.style.minHeight = '';
    }
    for (const content of streamingContentRef.current.values()) rowObserverRef.current?.unobserve(content);
    streamingContentRef.current.clear();
    streamingShrinkHoldsRef.current.clear();
    streamingPeaksRef.current.clear();
  }, []);

  /** Stops observing the content box watched for the streaming row of `key`. */
  const unwatchStreamingContent = useCallback((key: unknown) => {
    const content = streamingContentRef.current.get(key);
    if (!content) return;
    rowObserverRef.current?.unobserve(content);
    streamingContentRef.current.delete(key);
  }, []);

  /** Lets go of the floor a streaming row stands on. True when a hold had the row taller than its content. */
  const releaseStreamingFloor = useCallback(
    (key: unknown, el: HTMLElement | undefined): boolean => {
      streamingPeaksRef.current.delete(key);
      const held = streamingShrinkHoldsRef.current.delete(key);
      unwatchStreamingContent(key);
      if (!el?.style.minHeight) return false;
      el.style.minHeight = '';
      return held;
    },
    [unwatchStreamingContent]
  );

  /** Observes the content box of the streaming row `el` holds: the height it lays out at under the row's floor. */
  const watchStreamingContent = useCallback((key: unknown, el: HTMLElement) => {
    const content = el.firstElementChild;
    const watched = streamingContentRef.current.get(key);
    if (watched === content) return;
    if (watched) rowObserverRef.current?.unobserve(watched);
    if (!content) {
      streamingContentRef.current.delete(key);
      return;
    }
    streamingContentRef.current.set(key, content);
    rowObserverRef.current?.observe(content);
  }, []);

  const settleExpiredStreamingShrinksRef = useRef<() => void>(() => {});
  const markFlowLayoutPending = useCallback(() => {
    const space = spacer.current;
    if (space && space.getAttribute('data-flow-layout') !== 'pending') {
      space.setAttribute('data-flow-layout', 'pending');
    }
  }, []);

  const pendingPlaceRef = useRef(false);
  const syncLayoutReadiness = useCallback(() => {
    const space = spacer.current;
    if (!space) return;
    const element = viewport.current;
    const currentRows = rowsRef.current;
    const win = windowRef.current;
    let ready = false;
    if (
      shownRef.current &&
      laidOutRef.current &&
      element?.isConnected &&
      !element.hasAttribute(TRANSCRIPT_RELEARN_ATTRIBUTE)
    ) {
      if (currentRows.length === 0) {
        ready = true;
      } else if (win.start >= 0 && flowMountedWindowsEqual(win, requestedWindowRef.current)) {
        const range = visibleRangeRef.current;
        const visStart = Math.max(
          win.start,
          range.start >= 0 ? range.start : win.visibleStart >= 0 ? win.visibleStart : win.start
        );
        const visEnd = Math.min(
          win.end,
          range.end >= 0 ? range.end : win.visibleEnd >= 0 ? win.visibleEnd : win.end,
          currentRows.length - 1
        );
        const entering = element.style.visibility === 'hidden';
        const viewRect = element.getBoundingClientRect();
        const hasViewBox = viewRect.height > 0;
        let checkStart = entering ? win.start : visStart;
        let checkEnd = visEnd;
        if (hasViewBox) {
          for (let i = win.start; i <= win.end && i < currentRows.length; i += 1) {
            const row = currentRows[i];
            const el = row ? rowElementsRef.current.get(row.key) : undefined;
            if (!el?.isConnected) continue;
            const rect = el.getBoundingClientRect();
            const intersects =
              rect.height === 0
                ? rect.top >= viewRect.top - 1 && rect.top <= viewRect.bottom + 1
                : rect.bottom > viewRect.top && rect.top < viewRect.bottom;
            if (intersects) {
              if (!entering && i < checkStart) checkStart = i;
              if (i > checkEnd) checkEnd = i;
            }
          }
        }
        let rowsSettled = checkStart <= checkEnd;
        for (let i = checkStart; i <= checkEnd; i += 1) {
          const row = currentRows[i];
          const el = row ? rowElementsRef.current.get(row.key) : undefined;
          if (!el?.isConnected) {
            rowsSettled = false;
            break;
          }
          const streaming = Boolean(el.querySelector('.message.streaming'));
          if (!streaming && el.querySelector(BODY_PENDING)) {
            rowsSettled = false;
            break;
          }
          if (!streaming && !exactRowHeightsRef.current.has(row.key) && !model.hasMeasured(row.key)) {
            const rect = el.getBoundingClientRect();
            if (rect.width > 0 || rect.height > 0) {
              rowsSettled = false;
              break;
            }
          }
        }
        if (rowsSettled) {
          if (!dockInsetMatches(element)) {
            ready = false;
          } else if (followingRef.current && !heldEndRef.current) {
            const maxTop = Math.max(0, element.scrollHeight - element.clientHeight);
            ready = !endPinRafRef.current && maxTop - element.scrollTop <= 1.5;
          } else {
            ready = !pendingPlaceRef.current;
          }
        }
      }
    }
    const next = ready ? 'ready' : 'pending';
    if (space.getAttribute('data-flow-layout') !== next) {
      space.setAttribute('data-flow-layout', next);
    }
  }, [model, viewport]);

  const scheduleStreamingShrinkSettle = useCallback(() => {
    if (streamingShrinkTimerRef.current !== null) {
      clearTimeout(streamingShrinkTimerRef.current);
      streamingShrinkTimerRef.current = null;
    }
    if (streamingShrinkHoldsRef.current.size === 0) return;
    const now = Date.now();
    let soonest = Number.POSITIVE_INFINITY;
    for (const [key, entry] of streamingShrinkHoldsRef.current) {
      const el = rowElementsRef.current.get(key);
      const pending = Boolean(el?.isConnected && el.querySelector('[data-transcript-pending]'));
      const streaming = Boolean(el?.isConnected && el.querySelector('.message.streaming'));
      if (!el?.isConnected || (!streaming && !pending) || (entry.sawPending && !pending)) {
        soonest = 0;
        break;
      }
      const remaining = HELD_SHRINK_WINDOW_MS - (now - entry.heldAt);
      if (remaining <= 0 && pending) continue;
      if (remaining < soonest) soonest = remaining;
    }
    if (!Number.isFinite(soonest)) return;
    streamingShrinkTimerRef.current = setTimeout(
      () => {
        streamingShrinkTimerRef.current = null;
        settleExpiredStreamingShrinksRef.current();
      },
      Math.max(0, Math.ceil(soonest))
    );
  }, []);

  // Holds brief streaming reflow dips (e.g. raw markdown fallback replaced by
  // shorter parsed AST, or streaming->final AST parse handoff) while following
  // so the timeline never bounces down and back up between consecutive chunks.
  // The row stands on a floor at its tallest height before any dip comes, so a dip never reaches a layout; the height
  // its content takes under the floor comes after layout, from its resize (`content`), or is read here when not given.
  // `settleLater`: a hold that has ended is let go by the settle timer, not here (a resize pass cannot take the row's
  // own change in the frame it makes it).
  const syncStreamingShrinkHold = useCallback(
    (key: unknown, el: HTMLDivElement, content?: number, settleLater = false): boolean => {
      if (!followingRef.current || heldEndRef.current || !el.isConnected) return releaseStreamingFloor(key, el);
      const pending = Boolean(el.querySelector('[data-transcript-pending]'));
      const streaming = Boolean(el.querySelector('.message.streaming'));
      if (!streaming && !(streamingPeaksRef.current.has(key) && pending)) return releaseStreamingFloor(key, el);
      let height = content;
      if (height === undefined) {
        const inner = el.firstElementChild as HTMLElement | null;
        const naturalRect = (inner ?? el).getBoundingClientRect();
        if (naturalRect.width === 0 && naturalRect.height === 0) return false;
        height = naturalRect.height;
      }
      const natural = ceilRowHeight(height);
      if (natural <= 0) return false;
      watchStreamingContent(key, el);
      // The floor only rises with the content: it never makes the row taller than its content already is. A body still
      // to parse stands on the height the list holds for it instead (`[data-transcript-pending]` in the styles).
      const floor = Number.parseFloat(el.style.minHeight) || 0;
      const prevPeak = streamingPeaksRef.current.get(key) ?? 0;
      if (natural >= prevPeak) {
        streamingPeaksRef.current.set(key, natural);
        const released = streamingShrinkHoldsRef.current.delete(key);
        if (pending) el.style.minHeight = '';
        else if (height > floor) el.style.minHeight = `${height}px`;
        return released;
      }
      const now = Date.now();
      const existing = streamingShrinkHoldsRef.current.get(key);
      if (existing) {
        if (pending) existing.sawPending = true;
        const stillOpen = pending || (streaming && !existing.sawPending && now - existing.heldAt < HELD_SHRINK_WINDOW_MS);
        if (!stillOpen) {
          if (settleLater) {
            scheduleStreamingShrinkSettle();
            return false;
          }
          streamingShrinkHoldsRef.current.delete(key);
          streamingPeaksRef.current.set(key, natural);
          el.style.minHeight = `${height}px`;
          return true;
        }
        const target = `${existing.floor}px`;
        if (el.style.minHeight !== target) {
          el.style.minHeight = target;
          return true;
        }
        return false;
      }
      // A dip: held on the floor that already stands, so nothing laid out moves.
      streamingShrinkHoldsRef.current.set(key, { floor: floor || prevPeak, heldAt: now, sawPending: pending });
      scheduleStreamingShrinkSettle();
      if (floor) return false;
      el.style.minHeight = `${prevPeak}px`;
      return true;
    },
    [releaseStreamingFloor, scheduleStreamingShrinkSettle, watchStreamingContent]
  );

  // A reveal step's floors are settled without reading layout: only a floor whose row's own state has ended it (its
  // reply settled, or the parse it waited for landed) is let go, before the change is laid out, and a body gone to parse
  // stands on the height the list holds for it. Dips are held by the floor already, and the rows' sizes are taken from
  // the resize that lays them out. (A followed end is still pinned in the same pass, which reads the scroll extent.)
  const releaseEndedStreamingFloors = useCallback(() => {
    for (const key of [...streamingPeaksRef.current.keys()]) {
      const el = rowElementsRef.current.get(key);
      if (!el?.isConnected) {
        releaseStreamingFloor(key, el);
        continue;
      }
      const pending = Boolean(el.querySelector('[data-transcript-pending]'));
      const hold = streamingShrinkHoldsRef.current.get(key);
      if (hold && pending) hold.sawPending = true;
      if ((!pending && !el.querySelector('.message.streaming')) || (hold?.sawPending && !pending)) {
        releaseStreamingFloor(key, el);
      } else if (pending && !hold && el.style.minHeight) {
        el.style.minHeight = '';
      }
    }
  }, [releaseStreamingFloor]);

  const syncMountedStreamingShrinks = useCallback((): boolean => {
    const currentRows = rowsRef.current;
    const win = windowRef.current;
    let changed = false;
    const checked = new Set<unknown>();
    if (win.start >= 0 && win.end >= win.start) {
      for (let i = win.start; i <= win.end && i < currentRows.length; i += 1) {
        const row = currentRows[i];
        if (!row) continue;
        if ((row._tag === 'AssistantPart' && row.live) || streamingPeaksRef.current.has(row.key)) {
          checked.add(row.key);
          const el = rowElementsRef.current.get(row.key);
          if (el && syncStreamingShrinkHold(row.key, el)) changed = true;
        }
      }
    }
    for (const key of [...streamingPeaksRef.current.keys()]) {
      if (checked.has(key)) continue;
      const el = rowElementsRef.current.get(key);
      if (el?.isConnected) {
        if (syncStreamingShrinkHold(key, el)) changed = true;
      } else {
        releaseStreamingFloor(key, el);
      }
    }
    if (streamingShrinkHoldsRef.current.size > 0) scheduleStreamingShrinkSettle();
    return changed;
  }, [releaseStreamingFloor, scheduleStreamingShrinkSettle, syncStreamingShrinkHold]);

  // Batch-measures mounted normal-flow rows in one DOM read pass, then applies
  // style/model writes so reading row N+1 never forces a layout after writing row N.
  const measureMountedRows = useCallback(
    (onlyUnmeasured = false): boolean => {
      const currentRows = rowsRef.current;
      const win = windowRef.current;
      if (win.start < 0 || win.end < win.start) return false;
      const targets: { index: number; key: unknown; el: HTMLDivElement; trackStreaming: boolean }[] = [];
      for (let i = win.start; i <= win.end && i < currentRows.length; i += 1) {
        const row = currentRows[i];
        if (!row) continue;
        const trackStreaming = (row._tag === 'AssistantPart' && row.live) || streamingPeaksRef.current.has(row.key);
        if (onlyUnmeasured && !trackStreaming && exactRowHeightsRef.current.has(row.key)) continue;
        if (easingRowsRef.current.has(row.key)) continue;
        const el = rowElementsRef.current.get(row.key);
        if (!el?.isConnected) continue;
        targets.push({ index: i, key: row.key, el, trackStreaming });
      }
      if (targets.length === 0) return false;
      for (const target of targets) {
        if (target.trackStreaming) syncStreamingShrinkHold(target.key, target.el);
      }
      const measured: { index: number; key: unknown; el: HTMLDivElement; rectHeight: number; pending: boolean }[] = [];
      for (const target of targets) {
        const rect = target.el.getBoundingClientRect();
        if (rect.width === 0 && rect.height === 0) continue;
        measured.push({
          index: target.index,
          key: target.key,
          el: target.el,
          rectHeight: rect.height,
          pending: Boolean(target.el.querySelector('[data-transcript-pending]')),
        });
      }
      let changed = false;
      for (const entry of measured) {
        if (entry.pending) {
          // A body still to parse draws nothing: its row stands as tall as the list holds it (its last measure, else its
          // estimate), so the rows the list lays out where it counts them are where they paint.
          const held = `${model.sizeAt(entry.index)}px`;
          if (entry.el.style.getPropertyValue('--transcript-measured-height') !== held) {
            entry.el.style.setProperty('--transcript-measured-height', held);
          }
          continue;
        }
        exactRowHeightsRef.current.set(entry.key, entry.rectHeight);
        const height = ceilRowHeight(entry.rectHeight);
        rememberRowHeight(entry.el, height);
        if (model.setMeasuredSize(entry.key, height)) changed = true;
        learnRowSizeAt(entry.el, entry.index, height);
      }
      return changed;
    },
    [learnRowSizeAt, model, syncStreamingShrinkHold]
  );

  const cancelEndPin = useCallback(() => {
    endPinGenRef.current += 1;
    endPinQueuedRef.current = false;
    lastPinTargetRef.current = null;
    endTopRef.current = null;
    if (endPinRafRef.current) {
      window.cancelAnimationFrame(endPinRafRef.current);
      endPinRafRef.current = 0;
    }
  }, []);

  // Single native end-pin writer grounded in real DOM scrollHeight - clientHeight. `settle`: reports whether the list
  // is laid out once pinned (a card's motion frame leaves that to the commits that can change it).
  const pinEndNow = useCallback(
    (settle = true) => {
      endPinQueuedRef.current = false;
      const element = viewport.current;
      if (!element?.isConnected) return;
      if (!followingRef.current || heldEndRef.current) {
        lastPinTargetRef.current = null;
        endTopRef.current = null;
        return;
      }
      const heldDeviation = deviation.amount();
      const maxTop = Math.max(0, element.scrollHeight - element.clientHeight);
      const logicalMaxTop = Math.max(0, element.scrollHeight + Math.max(0, heldDeviation) - element.clientHeight);
      const logicalTop = element.scrollTop + heldDeviation;
      const referenceBottom =
        lastPinTargetRef.current === null ? logicalMaxTop : Math.min(lastPinTargetRef.current, logicalMaxTop);
      const nearBottom = Math.abs(logicalTop - logicalMaxTop) <= AT_BOTTOM_EPSILON;
      const wheelOwnsLanding =
        hasTouchScrollRef.current() &&
        (heldDeviation !== 0 || (nearBottom && Math.abs(element.scrollTop - maxTop) >= 0.5));
      // The reader's gesture holds and has the view above the end, or moved it up at all from where the list last left
      // it: nothing is written under their hand. A view at the current end is at the end, however it got there (the
      // browser clamps the offset to a lower end).
      const readerAbove =
        hasScrollGestureRef.current() &&
        (logicalTop < referenceBottom - AT_BOTTOM_EPSILON ||
          (endTopRef.current !== null &&
            element.scrollTop < endTopRef.current - 0.5 &&
            element.scrollTop < maxTop - 0.5));
      if (readerAbove || wheelOwnsLanding) {
        if (!endPinRafRef.current) {
          const gen = endPinGenRef.current;
          endPinRafRef.current = window.requestAnimationFrame(() => {
            endPinRafRef.current = 0;
            if (gen === endPinGenRef.current) pinEndNow();
          });
        }
        return;
      }
      deviation.drop();
      const settledMaxTop = Math.max(0, element.scrollHeight - element.clientHeight);
      lastPinTargetRef.current = settledMaxTop;
      const before = element.scrollTop;
      if (Math.abs(before - settledMaxTop) >= 0.5) {
        element.scrollTop = settledMaxTop;
      }
      const landed = element.scrollTop;
      domTop.current = landed;
      endTopRef.current = landed;
      if (transcriptScrollDiagnosticsEnabled() && landed !== before) {
        logTranscriptScroll('end-pin', {
          from: before,
          to: landed,
          delta: landed - before,
          total: model.totalExtent(bottomInset.current),
          height: element.scrollHeight,
        });
      }
      if (landed !== before) {
        markProgrammaticScrollRef.current?.(landed, settledMaxTop);
      }
      if (settle) syncLayoutReadiness();
    },
    [deviation, model, syncLayoutReadiness, viewport]
  );

  const requestEndPin = useCallback(() => {
    if (endPinQueuedRef.current) return;
    endPinQueuedRef.current = true;
    const gen = endPinGenRef.current;
    queueMicrotask(() => {
      if (gen === endPinGenRef.current && endPinQueuedRef.current) {
        pinEndNow();
      }
    });
  }, [pinEndNow]);

  // Captures visible mounted in-flow rows as a fallback chain of content-origin
  // top-edge anchors. Rows starting inside the viewport come first so a row
  // crossing the top can grow above them without shifting visible rows below;
  // when a single tall row fills the viewport, anchoring its top edge keeps
  // text under the reader steady while new lines append below.
  const captureLiveAnchor = useCallback((): LiveAnchor | null => {
    const element = viewport.current;
    const win = windowRef.current;
    const currentRows = rowsRef.current;
    if (!element?.isConnected || win.start < 0 || win.end < win.start) return null;
    const viewRect = element.getBoundingClientRect();
    if (viewRect.height <= 0) return null;
    const logicalTop = element.scrollTop + deviation.amount();
    const pinnedFirst: LiveAnchor[] = [];
    const inside: LiveAnchor[] = [];
    const crossing: LiveAnchor[] = [];
    for (let i = win.start; i <= win.end && i < currentRows.length; i += 1) {
      const row = currentRows[i];
      if (!row) continue;
      const el = rowElementsRef.current.get(row.key);
      if (!el?.isConnected || el.dataset.pinnedOutside === 'true') continue;
      const rect = el.getBoundingClientRect();
      if (rect.width === 0 && rect.height === 0) continue;
      if (rect.top >= viewRect.bottom) break;
      if (rect.bottom > viewRect.top + 0.5) {
        const documentTop = logicalTop + (rect.top - viewRect.top);
        if (rect.top < viewRect.top - 0.5) {
          const isStreamingRow =
            (row._tag === 'AssistantPart' && row.live) || Boolean(el.querySelector('.message.streaming'));
          const inner = captureInnerReadingAnchor(el, viewRect);
          if (holdsReaderTop(hostRef, { key: row.key, start: documentTop, end: documentTop + rect.height }, logicalTop)) {
            pinnedFirst.push({ key: row.key, index: i, documentEdge: documentTop, edge: 'top', inner });
          } else if (isStreamingRow || rect.bottom >= viewRect.bottom - 0.5) {
            crossing.push({ key: row.key, index: i, documentEdge: documentTop, edge: 'top', inner });
          } else {
            crossing.push({
              key: row.key,
              index: i,
              documentEdge: logicalTop + (rect.bottom - viewRect.top),
              edge: 'bottom',
              inner,
            });
          }
        } else {
          inside.push({ key: row.key, index: i, documentEdge: documentTop, edge: 'top' });
        }
      }
    }
    const candidates = [...pinnedFirst, ...inside, ...crossing];
    if (candidates.length === 0) return null;
    for (const candidate of inside) {
      takeParkedGrowthAbove(rowElementsRef.current.get(candidate.key));
    }
    for (const candidate of crossing) {
      if (candidate.edge !== 'top') takeParkedGrowthAbove(rowElementsRef.current.get(candidate.key));
    }
    anchorRef.current = candidates;
    return candidates[0] ?? null;
  }, [deviation, viewport]);

  /** Moves the reader's view `drift` px from `logicalTop`, so a row whose place above shifted stays where it is on
   *  screen: held while a finger owns the scroll, unless `forceNative`. */
  const scrollReaderBy = useCallback(
    (element: HTMLElement, logicalTop: number, drift: number, forceNative: boolean, index: number) => {
      const nativeTop = element.scrollTop;
      const held = deviation.amount();
      const maxTop = Math.max(0, element.scrollHeight + Math.max(0, held) - element.clientHeight);
      const target = Math.max(0, Math.min(logicalTop + drift, maxTop));
      if (!forceNative && deviation.hold(target)) {
        domTop.current = target;
        if (transcriptScrollDiagnosticsEnabled()) {
          logTranscriptScroll('touch-hold', { drift, target, held: deviation.amount() });
        }
        return;
      }
      deviation.drop();
      element.scrollTop = target;
      const landed = element.scrollTop;
      domTop.current = landed;
      if (transcriptScrollDiagnosticsEnabled()) {
        logTranscriptScroll('reading-anchor', { from: nativeTop, to: landed, drift, index });
      }
      if (landed !== nativeTop) {
        markProgrammaticScrollRef.current?.(landed, target);
      }
    },
    [deviation]
  );

  // Restores the first surviving in-flow reading anchor row when content above it
  // shifts, without ever reversing a native user scroll that happened before its
  // scroll event fired.
  const compensateReadingAnchor = useCallback(
    (forceNative = false, preferInner = false) => {
      if (followingRef.current) return;
      if (landOwedPlaceRef.current()) return;
      const candidates = anchorRef.current;
      const element = viewport.current;
      if (!element?.isConnected) return;
      if (candidates.length === 0) {
        captureLiveAnchor();
        return;
      }
      let anchor: LiveAnchor | null = null;
      let rowEl: HTMLDivElement | undefined;
      for (const candidate of candidates) {
        const el = rowElementsRef.current.get(candidate.key);
        if (el?.isConnected && el.dataset.pinnedOutside !== 'true') {
          anchor = candidate;
          rowEl = el;
          break;
        }
      }
      if (!anchor || !rowEl) {
        captureLiveAnchor();
        return;
      }
      const viewRect = element.getBoundingClientRect();
      const rowRect = rowEl.getBoundingClientRect();
      if (viewRect.height <= 0 || (rowRect.width === 0 && rowRect.height === 0)) return;
      const nativeTop = element.scrollTop;
      const logicalTop = nativeTop + deviation.amount();
      let drift: number;
      const inner = preferInner ? anchor.inner : undefined;
      const innerRect =
        inner?.node.isConnected && rowEl.contains(inner.node) ? inner.node.getBoundingClientRect() : null;
      if (inner && innerRect && innerRect.height > 0 && innerRect.width > 0) {
        for (const el of rowElementsRef.current.values()) takeParkedGrowthAbove(el);
        const point =
          inner.ratio !== undefined ? innerRect.top + inner.ratio * innerRect.height : innerRect.top;
        drift = point - viewRect.top - inner.viewportOffset;
      } else {
        const currentDocEdge = logicalTop + ((anchor.edge === 'bottom' ? rowRect.bottom : rowRect.top) - viewRect.top);
        const parkedAbove = anchor.edge === 'top' ? takeParkedGrowthAbove(rowEl) : 0;
        for (const [key, el] of rowElementsRef.current) {
          if (key !== anchor.key) takeParkedGrowthAbove(el);
        }
        drift = currentDocEdge - anchor.documentEdge + parkedAbove;
      }
      if (Math.abs(drift) < 0.5) {
        if (preferInner) captureLiveAnchor();
        return;
      }
      scrollReaderBy(element, logicalTop, drift, forceNative, anchor.index);
      captureLiveAnchor();
    },
    [captureLiveAnchor, deviation, scrollReaderBy, viewport]
  );

  // Only the point's own move on screen is corrected: an offset the browser clamped as the content shrank is in it
  // already, and a document-space drift would count it twice.
  const keepReadingPoint = useCallback<KeepReadingPoint>(
    (point, commit) => {
      const element = viewport.current;
      if (
        followingRef.current ||
        heldEndRef.current ||
        pendingPlaceRef.current ||
        !element?.isConnected ||
        !element.contains(point)
      ) {
        flushSync(commit);
        return;
      }
      const before = point.getBoundingClientRect().top;
      flushSync(commit);
      const after = point.getBoundingClientRect();
      if (point.isConnected && (after.width > 0 || after.height > 0)) {
        const held = deviation.amount();
        const logicalTop = element.scrollTop + held;
        const maxTop = Math.max(0, element.scrollHeight + Math.max(0, held) - element.clientHeight);
        const target = Math.min(Math.max(logicalTop + after.top - before, 0), maxTop);
        if (Math.abs(target - logicalTop) >= 0.5) {
          const index = Number(point.closest<HTMLElement>('.transcript-virtual-row')?.dataset.index);
          scrollReaderBy(element, logicalTop, target - logicalTop, false, index);
        }
      }
      captureLiveAnchor();
    },
    [captureLiveAnchor, deviation, scrollReaderBy, viewport]
  );

  // Direct dock-inset measurement on `.composer-region`: updates bottomSpacer
  // and re-pins / restores reading anchor in the same observer pass.
  const syncDockInset = useDockInset({
    viewport,
    spacer,
    bottomInset,
    onInset: () => {
      applySpacers();
    },
    onChange: () => {
      applySpacers();
      if (followingRef.current) pinEndNow();
      else compensateReadingAnchor(false);
      syncLayoutReadiness();
    },
  });

  // FlowReaderHost for `useFlowReaderPlace`.
  const updateWindowRef = useRef<(anchorIndex?: number, useHysteresis?: boolean) => void>(() => {});
  const hostRef = useRef<FlowReaderHost>(null as unknown as FlowReaderHost);
  hostRef.current = {
    isFollowing: () => followingRef.current,
    getViewportHeight: () => lastHeightRef.current || viewport.current?.clientHeight || 0,
    getScrollInset: () => readScrollInset(),
    getTotalExtent: () => model.totalExtent(bottomInset.current),
    getRowStart: (index) => model.rowStart(index),
    getRowSize: (index) => model.sizeAt(index),
    findRowEndingAfter: (y) => model.findRowEndingAfter(y),
    landReaderPlace: (index, key, topSpec) => {
      const element = viewport.current;
      if (!element?.isConnected) return null;
      const rowEl = rowElementsRef.current.get(key);
      if (!rowEl?.isConnected) {
        updateWindowRef.current(index, false);
        return null;
      }
      deviation.drop();
      measureMountedRows();
      applySpacers();
      const viewRect = element.getBoundingClientRect();
      const rowRect = rowEl.getBoundingClientRect();
      if (viewRect.height <= 0) return null;
      const shownHeight = Math.max(0, viewRect.height - bottomInset.current);
      const top = topSpec === 'center' ? Math.max(0, (shownHeight - rowRect.height) / 2) : topSpec;
      const inset = readScrollInset();
      const targetViewportOffset = inset + top;
      const drift = rowRect.top - viewRect.top - targetViewportOffset;
      const maxTop = Math.max(0, element.scrollHeight - element.clientHeight);
      const before = element.scrollTop;
      const target = Math.max(0, Math.min(before + drift, maxTop));
      if (Math.abs(before - target) >= 0.5) {
        element.scrollTop = target;
      }
      const landed = element.scrollTop;
      domTop.current = landed;
      if (landed !== before) {
        markProgrammaticScrollRef.current?.(landed, target);
      }
      const settledRect = rowEl.getBoundingClientRect();
      anchorRef.current = [
        {
          key,
          index,
          documentEdge: landed + (settledRect.top - viewRect.top),
          edge: 'top',
        },
      ];
      // An offset the extent cannot reach yet (the rows under it, or the row itself, not grown to it) stays owed: it is
      // put again as the rows change (`landOwedPlace`), until it is reached.
      const reached = Math.abs(settledRect.top - viewRect.top - targetViewportOffset) < 0.5;
      owedPlaceRef.current = reached ? null : { key, index, top };
      if (reached) settleOwedPlaceRef.current();
      return top;
    },
    owesReaderPlace: () => owedPlaceRef.current !== null,
  };
  const letGoOwedPlace = (): void => {
    owedPlaceRef.current = null;
    settleOwedPlaceRef.current();
  };
  /** Puts the reader at the place it is still owed, when one is: false when there is none, or it lapses (the reader
   *  moved, follows the end, the row left, or the place lies past the end of its row and the row is done growing: the
   *  row's top then stays where it landed, as any anchor's). Put again and still out of reach with no mounted row left
   *  to parse, the rows' sizes are settled: the place is let go where it stands. */
  const landOwedPlace = (): boolean => {
    const owed = owedPlaceRef.current;
    if (!owed) return false;
    const rowEl = rowElementsRef.current.get(owed.key);
    const index = model.indexOfKey(owed.key, owed.index);
    const past =
      rowEl?.isConnected === true &&
      -owed.top >= rowEl.getBoundingClientRect().height &&
      !rowEl.querySelector(BODY_PENDING);
    if (followingRef.current || hasScrollGestureRef.current() || index < 0 || !rowEl?.isConnected || past) {
      letGoOwedPlace();
      return false;
    }
    hostRef.current.landReaderPlace(index, owed.key, owed.top);
    if (owedPlaceRef.current && !spacer.current?.querySelector(BODY_PENDING)) letGoOwedPlace();
    return true;
  };
  const landOwedPlaceRef = useRef(landOwedPlace);
  landOwedPlaceRef.current = landOwedPlace;
  const settleOwedPlaceRef = useRef(() => {});

  // biome-ignore lint/correctness/useExhaustiveDependencies: visibility starts a fresh node cache
  const rowNodes = useMemo(() => createTranscriptRowNodes(rows, renderRow), [rows, renderRow, shown]);
  // The rows that paint, for the reader's place as for the gaps between rows (`rowSteps`).
  const paintedRef = useRef<PaintedRows | null>(null);
  paintedRef.current = {
    paints: (index) => !paintsNothing(rowNodes.nodeAt(index)),
    below: (index) => rowNodes.paintedBelow(index),
  };
  const { pendingIndex, pendingPlace, landPendingPlace, settleOwedPlace } = useFlowReaderPlace({
    sessionKey,
    viewport,
    rowsRef,
    hostRef,
    deviation,
    syncDockInset,
    painted: paintedRef,
  });
  settleOwedPlaceRef.current = settleOwedPlace;
  pendingPlaceRef.current = Boolean(pendingPlace);

  /** The rows whose replies the entry parses in the commit that shows them (MarkdownParseOffscreenContext `entry`):
   *  those in view at the position the entry put its reader, and those mounted below it while its place is still owed,
   *  while the viewport is hidden for the visit. Taken after the
   *  commit that applied the position has ended (a jump sets its place in a later layout effect of that commit), never
   *  while a place is still to land, so no row is parsed for a position the reader is not shown at. A reply not parsed
   *  yet draws no body, so the rows in view are known only as they parse: one row at a time, the nearest the reader's
   *  anchor first (the end, or the row its place is on), each parsed and placed before the next is looked for. */
  const entryRowsRef = useRef<Set<unknown> | null>(null);
  /** Rows were taken for the entry parse: the commit that parses them measures and places them. */
  const entryRowsDirtyRef = useRef(false);
  const entryRowsQueuedRef = useRef(false);
  const [, setEntryRowsVersion] = useState(0);
  const takeEntryRows = useCallback(() => {
    if (entryRowsQueuedRef.current) return;
    entryRowsQueuedRef.current = true;
    queueMicrotask(() => {
      try {
        for (;;) {
          const element = viewport.current;
          if (!element?.isConnected || element.style.visibility !== 'hidden' || !shownRef.current) {
            entryRowsRef.current = null;
            return;
          }
          if (!laidOutRef.current || pendingPlaceRef.current) return;
          const viewRect = element.getBoundingClientRect();
          const currentRows = rowsRef.current;
          const win = windowRef.current;
          const taken = entryRowsRef.current ?? new Set<unknown>();
          // A row taken and still unparsed (no parser on the page yet: the worker parses it) holds its estimate, and the
          // rows in view are not known until it lands.
          for (const key of taken) if (rowElementsRef.current.get(key)?.querySelector(BODY_PENDING)) return;
          const held = anchorRef.current[0];
          const anchor = followingRef.current
            ? currentRows.length - 1
            : held
              ? model.indexOfKey(held.key, held.index)
              : visibleRangeRef.current.start;
          let next: { key: unknown; distance: number } | null = null;
          for (let i = Math.max(0, win.start); win.start >= 0 && i <= win.end && i < currentRows.length; i += 1) {
            const key = currentRows[i]?.key;
            const el = key === undefined ? undefined : rowElementsRef.current.get(key);
            if (!el?.isConnected || taken.has(key) || !el.querySelector(BODY_PENDING)) continue;
            const rect = el.getBoundingClientRect();
            if (rect.bottom <= viewRect.top) continue;
            // A place the rows cannot reach yet is reached as the rows mounted below the view take their heights: those
            // are parsed with the entry too, so its reader is shown where its place puts it, never at a clamp.
            if (rect.top >= viewRect.bottom && !owedPlaceRef.current) continue;
            // Below the anchor before above it at the same distance: a place's row reads downward from its top.
            const distance = Math.abs(i - anchor) * 2 + (i < anchor ? 1 : 0);
            if (!next || distance < next.distance) next = { key, distance };
          }
          if (!next) return;
          taken.add(next.key);
          entryRowsRef.current = taken;
          entryRowsDirtyRef.current = true;
          // Parsed and placed before the reveal looks at the rows (use-transcript-reveal.ts).
          flushSync(() => setEntryRowsVersion((version) => version + 1));
        }
      } finally {
        entryRowsQueuedRef.current = false;
      }
    });
  }, [model, viewport]);

  // Compute initial / updated contiguous mounted window (pure calculation).
  const computeNextWindow = useCallback(
    (anchorIndex = -1, useHysteresis = false, prevWin: FlowWindow | null = windowRef.current): FlowWindow => {
      const element = viewport.current;
      const vh = lastHeightRef.current || element?.clientHeight || 0;
      let scrollTop = domTop.current ?? (element ? element.scrollTop + deviation.amount() : 0);
      if (anchorIndex >= 0 && pendingPlace && !followingRef.current) {
        const start = model.rowStart(anchorIndex);
        const topOffset =
          pendingPlace.top === 'center'
            ? Math.max(0, (vh - bottomInset.current - model.sizeAt(anchorIndex)) / 2)
            : pendingPlace.top;
        scrollTop = Math.max(0, start - topOffset);
      }
      const entering = !laidOutRef.current || element?.style.visibility === 'hidden';
      return model.computeWindow({
        scrollTop,
        scrollInset: laidOutRef.current ? readScrollInset() : scrollInsetRef.current,
        viewportHeight: vh,
        bottomInset: bottomInset.current,
        following: followingRef.current,
        selectionPinned: selectionPinnedIndexes(),
        activeIndexes: activeIndexesRef.current,
        anchorIndex,
        surfaceActive: shownRef.current,
        previous: prevWin,
        useHysteresis,
        ...(entering
          ? {
              overscanPx: vh > 0 ? Math.min(vh * INITIAL_ENTRY_OVERSCAN_RATIO, INITIAL_ENTRY_OVERSCAN_MAX_PX) : undefined,
              overscanRows: INITIAL_ENTRY_OVERSCAN_ROWS,
            }
          : undefined),
      });
    },
    [activeIndexesRef, deviation, model, pendingPlace, readScrollInset, selectionPinnedIndexes, viewport]
  );

  const [windowState, setWindowState] = useState<FlowWindow>(() =>
    computeNextWindow(pendingIndex, false, null)
  );
  const visibleRangeRef = useRef<{ start: number; end: number }>({
    start: windowState.visibleStart,
    end: windowState.visibleEnd,
  });

  const syncOffscreenAttributes = useCallback((win: FlowWindow, visStart: number, visEnd: number) => {
    const currentRows = rowsRef.current;
    if (win.start < 0 || win.end < win.start) return;
    for (let i = win.start; i <= win.end && i < currentRows.length; i += 1) {
      const row = currentRows[i];
      const el = row ? rowElementsRef.current.get(row.key) : undefined;
      if (!el?.isConnected) continue;
      const offscreen = visStart >= 0 && (i < visStart || i > visEnd);
      if (offscreen) {
        if (el.getAttribute('data-offscreen') !== 'true') el.setAttribute('data-offscreen', 'true');
      } else if (el.hasAttribute('data-offscreen')) {
        el.removeAttribute('data-offscreen');
      }
    }
  }, []);

  const commitWindowIfChanged = useCallback(
    (anchorIndex = -1, useHysteresis = false) => {
      const prev = requestedWindowRef.current;
      const next = computeNextWindow(anchorIndex, useHysteresis, prev);
      const mountedChanged = !flowMountedWindowsEqual(prev, next);
      const visChanged =
        visibleRangeRef.current.start !== next.visibleStart || visibleRangeRef.current.end !== next.visibleEnd;
      if (mountedChanged) {
        markFlowLayoutPending();
        requestedWindowRef.current = next;
        visibleRangeRef.current = { start: next.visibleStart, end: next.visibleEnd };
        setWindowState(next);
      } else if (visChanged) {
        visibleRangeRef.current = { start: next.visibleStart, end: next.visibleEnd };
        syncOffscreenAttributes(windowRef.current, next.visibleStart, next.visibleEnd);
        const currentRows = rowsRef.current;
        let hasPendingVisible = false;
        if (next.visibleStart >= 0) {
          for (let i = next.visibleStart; i <= next.visibleEnd && i < currentRows.length; i += 1) {
            const row = currentRows[i];
            const el = row ? rowElementsRef.current.get(row.key) : undefined;
            if (el?.isConnected && el.querySelector(BODY_PENDING)) {
              hasPendingVisible = true;
              break;
            }
          }
        }
        if (hasPendingVisible) {
          requestedWindowRef.current = next;
          setWindowState(next);
        }
      }
    },
    [computeNextWindow, markFlowLayoutPending, syncOffscreenAttributes]
  );
  updateWindowRef.current = commitWindowIfChanged;

  // Pure render-time window continuity across row mutations (prepends / appends /
  // selection / pending reader-place) so the reader's rows never unmount for 1 frame.
  const prevRowsRef = useRef(rows);
  const renderWindow = useMemo<FlowWindow>(() => {
    const n = rows.length;
    if (n === 0) return EMPTY_FLOW_WINDOW;
    if (!shown) return computeNextWindow(-1, false, windowState);
    const prevRows = prevRowsRef.current;
    const prevWin = windowState;

    // Pending reader-place takes priority so target row mounts immediately.
    if (!following && pendingIndex >= 0 && (prevWin.start < 0 || pendingIndex < prevWin.start || pendingIndex > prevWin.end)) {
      return computeNextWindow(pendingIndex, false, prevWin);
    }

    // Following: keep the tail mounted, shifting indices across prepends/head trims
    // so older history pages never force all prepended offscreen rows into the DOM.
    if (following) {
      let baseWin: FlowWindow | null = prevWin;
      let tailWasMounted = prevWin.start >= 0 && prevWin.end >= prevRows.length - 1;
      if (rows !== prevRows && prevWin.start >= 0 && prevWin.end >= prevWin.start) {
        let delta = 0;
        let found = false;
        const hi = Math.min(prevWin.end, prevRows.length - 1);
        for (let i = hi; i >= prevWin.start; i -= 1) {
          const prevKey = prevRows[i]?.key;
          if (prevKey === undefined) continue;
          const nextIdx = model.indexOfKey(prevKey, i);
          if (nextIdx >= 0) {
            delta = nextIdx - i;
            found = true;
            break;
          }
        }
        if (!found) {
          baseWin = null;
          tailWasMounted = false;
        } else if (delta !== 0 || prevWin.end > n - 1) {
          // Shifted, or clamped to the rows left (a live band let go at a turn's end): the window still holds the rows
          // it held, so the hysteresis below keeps it, and no row above the view is mounted (and measured) for it.
          const shiftedStart = Math.max(0, Math.min(n - 1, prevWin.start + delta));
          const shiftedEnd = Math.max(shiftedStart, Math.min(n - 1, prevWin.end + delta));
          const shiftedVisStart = Math.max(shiftedStart, Math.min(shiftedEnd, prevWin.visibleStart + delta));
          const shiftedVisEnd = Math.max(shiftedVisStart, Math.min(shiftedEnd, prevWin.visibleEnd + delta));
          baseWin = {
            start: shiftedStart,
            end: shiftedEnd,
            visibleStart: shiftedVisStart,
            visibleEnd: shiftedVisEnd,
            pinnedOutside: prevWin.pinnedOutside
              .map((idx) => idx + delta)
              .filter((idx) => idx >= 0 && idx < n && (idx < shiftedStart || idx > shiftedEnd)),
          };
        }
      }
      if (tailWasMounted && baseWin && baseWin.end < n - 1) {
        const extended: FlowWindow = {
          ...baseWin,
          end: n - 1,
          visibleEnd: n - 1,
          pinnedOutside: baseWin.pinnedOutside.filter((idx) => idx < baseWin.start),
        };
        return computeNextWindow(-1, true, extended);
      }
      return computeNextWindow(-1, tailWasMounted, baseWin);
    }

    // Prepend continuity: if any surviving anchor row (or mounted window row) shifted,
    // shift `[start, end]` by the exact delta so visible rows stay mounted.
    if (rows !== prevRows && prevWin.start >= 0 && prevWin.end >= prevWin.start) {
      let delta = 0;
      let found = false;
      for (const candidate of anchorRef.current) {
        const nextAnchorIdx = model.indexOfKey(candidate.key, candidate.index);
        if (nextAnchorIdx >= 0) {
          delta = nextAnchorIdx - candidate.index;
          found = true;
          break;
        }
      }
      if (!found) {
        for (let i = prevWin.start; i <= prevWin.end && i < prevRows.length; i += 1) {
          const prevKey = prevRows[i]?.key;
          if (prevKey === undefined) continue;
          const nextIdx = model.indexOfKey(prevKey, i);
          if (nextIdx >= 0) {
            delta = nextIdx - i;
            break;
          }
        }
      }
      if (delta !== 0) {
        const start = Math.max(0, Math.min(n - 1, prevWin.start + delta));
        const end = Math.max(start, Math.min(n - 1, prevWin.end + delta));
        const visibleStart = Math.max(start, Math.min(end, prevWin.visibleStart + delta));
        const visibleEnd = Math.max(visibleStart, Math.min(end, prevWin.visibleEnd + delta));
        const pinnedOutside = activeIndexesRef.current.filter((idx) => idx >= 0 && idx < n && (idx < start || idx > end));
        return { start, end, visibleStart, visibleEnd, pinnedOutside };
      }
    }

    // Clamp if rows shrank or expand if selection/active pins changed.
    if (prevWin.start < 0 || prevWin.end >= n) {
      return computeNextWindow(pendingIndex, false, prevWin);
    }
    let start = prevWin.start;
    let end = prevWin.end;
    for (const idx of selectionPinnedIndexes()) {
      if (idx >= 0 && idx < n) {
        if (idx < start) start = idx;
        if (idx > end) end = idx;
      }
    }
    const pinnedOutside = activeIndexesRef.current.filter((idx) => idx >= 0 && idx < n && (idx < start || idx > end));
    if (
      start === prevWin.start &&
      end === prevWin.end &&
      pinnedOutside.length === prevWin.pinnedOutside.length &&
      pinnedOutside.every((v, i) => v === prevWin.pinnedOutside[i])
    ) {
      return prevWin;
    }
    return { ...prevWin, start, end, pinnedOutside };
  }, [activeIndexesRef, computeNextWindow, following, model, pendingIndex, rows, selectionPinnedIndexes, shown, windowState]);

  // Estimate relearn callback: refresh unmeasured estimates, spacers, and window coverage.
  onEstimatesRelearned.current = () => {
    model.invalidateEstimates();
    applySpacers();
    if (followingRef.current) pinEndNow();
    else compensateReadingAnchor();
    commitWindowIfChanged(-1, true);
    syncLayoutReadiness();
  };

  // Single-pass width sync (also invoked synchronously by `syncTranscriptWidths`).
  const syncWidth = useCallback(
    (options?: { dockInset?: boolean }) => {
      const element = viewport.current;
      if (!element?.isConnected || !shownRef.current) return;
      if (options?.dockInset) syncDockInset();
      const viewRect = element.getBoundingClientRect();
      const viewHeight = viewRect.height || element.clientHeight;
      const layoutWidth = element.clientWidth || viewRect.width;
      if (layoutWidth === 0 && viewHeight === 0) return;
      const prevWidth = lastWidthRef.current;
      const heightChanged = Math.abs(viewHeight - lastHeightRef.current) >= 0.5;
      if (prevWidth > 0 && Math.abs(layoutWidth - prevWidth) < 0.5) {
        lastHeightRef.current = viewHeight;
        if (options?.dockInset || heightChanged) {
          applySpacers();
          if (followingRef.current) pinEndNow();
          else compensateReadingAnchor(false);
          if (heightChanged) commitWindowIfChanged(-1, true);
          syncLayoutReadiness();
        }
        return;
      }
      if (prevWidth === 0) {
        reconcileInitialWidthCache(layoutWidth);
      }
      readScrollInset(true);
      lastWidthRef.current = layoutWidth;
      lastHeightRef.current = viewHeight;
      timelineWidth.current = layoutWidth;
      clearAllStreamingShrinkHolds();
      clearHeldEstimates();
      const mountedKeys = new Set<unknown>();
      const win = windowRef.current;
      const currentRows = rowsRef.current;
      if (win.start >= 0 && win.end >= win.start) {
        for (let i = win.start; i <= win.end && i < currentRows.length; i += 1) {
          const row = currentRows[i];
          if (row) mountedKeys.add(row.key);
        }
      }
      if (prevWidth > 0) model.clearMeasuredExcept(mountedKeys);
      measureMountedRows();
      syncDockInset();
      applySpacers();
      if (followingRef.current) pinEndNow();
      else compensateReadingAnchor(true, prevWidth > 0);
      commitWindowIfChanged(-1, true);
      syncLayoutReadiness();
    },
    [
      applySpacers,
      clearAllStreamingShrinkHolds,
      clearHeldEstimates,
      commitWindowIfChanged,
      compensateReadingAnchor,
      measureMountedRows,
      model,
      pinEndNow,
      readScrollInset,
      reconcileInitialWidthCache,
      syncDockInset,
      syncLayoutReadiness,
      timelineWidth,
      viewport,
    ]
  );

  // Register synchronous width sync for pane-side-dock / composer flips.
  useLayoutEffect(() => registerTranscriptWidthSync(syncWidth), [syncWidth]);

  // Pre-paint commit layout effect: measures mounted rows, writes spacers, and
  // executes ONE scroll settle (pinEnd, reader-place landing, or reading-anchor compensation).
  useLayoutEffect(() => {
    const prevWin = windowRef.current;
    const windowChanged = !flowMountedWindowsEqual(prevWin, renderWindow);
    const rowsChanged = prevRowsRef.current !== rows;
    const shownChanged = prevShownRef.current !== shown;
    const followingChanged = prevFollowingRef.current !== following;
    const elementsDirty = rowElementsDirtyRef.current;
    const entryDirty = entryRowsDirtyRef.current;
    entryRowsDirtyRef.current = false;
    windowRef.current = renderWindow;
    requestedWindowRef.current = renderWindow;
    prevShownRef.current = shown;
    prevFollowingRef.current = following;
    rowElementsDirtyRef.current = false;
    if (rowsChanged && anchorRef.current.length > 0) {
      for (const candidate of anchorRef.current) {
        const nextIdx = model.indexOfKey(candidate.key, candidate.index);
        if (nextIdx >= 0) candidate.index = nextIdx;
      }
    }
    prevRowsRef.current = rows;
    if (!flowMountedWindowsEqual(windowState, renderWindow)) {
      visibleRangeRef.current = { start: renderWindow.visibleStart, end: renderWindow.visibleEnd };
      setWindowState(renderWindow);
    } else if (rowsChanged || visibleRangeRef.current.start < 0) {
      visibleRangeRef.current = { start: renderWindow.visibleStart, end: renderWindow.visibleEnd };
    } else if (windowChanged) {
      syncOffscreenAttributes(renderWindow, visibleRangeRef.current.start, visibleRangeRef.current.end);
    }
    if (
      laidOutRef.current &&
      shown &&
      !rowsChanged &&
      !windowChanged &&
      !shownChanged &&
      !followingChanged &&
      !pendingPlace &&
      !elementsDirty &&
      !entryDirty
    ) {
      return;
    }
    if (!shown) {
      const wasLaidOut = laidOutRef.current;
      laidOutRef.current = false;
      entryRowsRef.current = null;
      markFlowLayoutPending();
      // Still write spacers in jsdom/non-layout environments or when rows/window changed.
      if (!wasLaidOut || rowsChanged || windowChanged) {
        applySpacers(renderWindow);
      }
      scrollInsetMeasuredRef.current = false;
      return;
    }
    const observer = rowObserverRef.current;
    for (const el of rowElementsRef.current.values()) {
      if (!el.isConnected) continue;
      if (el.dataset.pinnedOutside === 'true') {
        observer?.unobserve(el);
      } else {
        if (el.style.top) el.style.top = '';
        observer?.observe(el);
      }
    }
    const element = viewport.current;
    if (!element?.isConnected) {
      markFlowLayoutPending();
      return;
    }
    const viewRect = element.getBoundingClientRect();
    const viewHeight = viewRect.height || element.clientHeight;
    const layoutWidth = element.clientWidth || viewRect.width;
    const isLaidOut = layoutWidth > 0 || viewHeight > 0;
    if (isLaidOut) {
      const wasLaidOut = laidOutRef.current;
      laidOutRef.current = true;
      const widthChanged = lastWidthRef.current > 0 && Math.abs(layoutWidth - lastWidthRef.current) >= 0.5;
      if (!wasLaidOut || widthChanged || rowsChanged) {
        readScrollInset(true);
      }
      if (lastWidthRef.current === 0) {
        reconcileInitialWidthCache(layoutWidth);
      }
      lastWidthRef.current = layoutWidth;
      lastHeightRef.current = viewHeight;
      timelineWidth.current = layoutWidth;
      if (!wasLaidOut || widthChanged) {
        syncDockInset();
      }
      if (widthChanged) {
        clearAllStreamingShrinkHolds();
        clearHeldEstimates();
        model.clearMeasuredExcept();
      }
      const measuredChanged = measureMountedRows(wasLaidOut && !widthChanged && !rowsChanged && !entryDirty);
      applySpacers(renderWindow);
      // Rows at the pane's foot begin wherever their height leaves them.
      if (spacer.current?.parentElement?.dataset.rowsAtFoot === 'true') readScrollInset(true);
      if (followingRef.current) {
        pinEndNow();
      } else if (pendingPlace) {
        if (landPendingPlace()) pendingPlaceRef.current = false;
      } else {
        compensateReadingAnchor(!wasLaidOut || widthChanged, widthChanged);
      }
      // Rows added while the reader stands off the end change no mounted row's size: the window is taken again for them.
      if ((!wasLaidOut || measuredChanged || rowsChanged) && rows.length > 0) {
        commitWindowIfChanged(pendingIndex, wasLaidOut);
      }
      syncLayoutReadiness();
      viewportBindingRef.current?.drainMutations();
      if (element.style.visibility === 'hidden') takeEntryRows();
      else entryRowsRef.current = null;
    } else {
      laidOutRef.current = false;
      markFlowLayoutPending();
      // Still write spacers in jsdom/non-layout environments so tests see heights.
      applySpacers(renderWindow);
      scrollInsetMeasuredRef.current = false;
      viewportBindingRef.current?.drainMutations();
    }
  });

  settleExpiredStreamingShrinksRef.current = () => {
    if (!syncMountedStreamingShrinks()) return;
    measureMountedRows();
    applySpacers();
    if (followingRef.current) pinEndNow();
    else compensateReadingAnchor();
  };

  // A card easing its height (transcript-height-motion.tsx) has just written this frame's heights. Only the rows
  // holding the moved boxes are read (and, off the end, the row the reader's place hangs on), all before anything is
  // written. The model takes each row at the height it paints now beside the height it lands at, which is kept as its
  // measurement, so the offsets are not rebuilt per frame and a row that leaves mid-motion keeps the size it lands at.
  // The end is pinned, or the reader's rows kept on screen, before the paint.
  /** `box` no longer moves its row; true when that let go of a height the row had eased to. */
  const dropEasingBox = useCallback(
    (box: HTMLElement): boolean => {
      const key = easingBoxRowsRef.current.get(box);
      if (key === undefined) return false;
      easingBoxRowsRef.current.delete(box);
      const boxes = easingRowsRef.current.get(key);
      boxes?.delete(box);
      if (boxes && boxes.size > 0) return false;
      easingRowsRef.current.delete(key);
      easingPaintedRef.current.delete(key);
      return model.clearEasing(key);
    },
    [model]
  );
  const motionFrameRef = useRef<(steps: readonly HeightMotionStep[]) => void>(() => {});
  motionFrameRef.current = (steps) => {
    const currentRows = rowsRef.current;
    const groups = new Map<unknown, { index: number; el: HTMLDivElement; steps: HeightMotionStep[] }>();
    let changed = false;
    for (const step of steps) {
      const el = step.box.closest<HTMLDivElement>('.transcript-virtual-row');
      const index = Number(el?.dataset.index);
      const row = currentRows[index];
      if (!el || !row || rowElementsRef.current.get(row.key) !== el || el.dataset.pinnedOutside === 'true') {
        // A row kept outside the flow is not measured: what it had eased to so far is let go with its box.
        if (dropEasingBox(step.box)) changed = true;
        continue;
      }
      const group = groups.get(row.key);
      if (group) group.steps.push(step);
      else groups.set(row.key, { index, el, steps: [step] });
    }
    const element = viewport.current;
    const laidOut = Boolean(shownRef.current && laidOutRef.current && element?.isConnected);
    const painted = new Map<unknown, number>();
    let reading: { anchor: LiveAnchor; edge: number; logicalTop: number } | null = null;
    if (laidOut && element) {
      for (const [key, group] of groups) painted.set(key, group.el.getBoundingClientRect().height);
      if (!followingRef.current && !pendingPlaceRef.current) {
        const anchor = anchorRef.current.find((candidate) => {
          const el = rowElementsRef.current.get(candidate.key);
          return el?.isConnected && el.dataset.pinnedOutside !== 'true';
        });
        const rowEl = anchor ? rowElementsRef.current.get(anchor.key) : undefined;
        if (anchor && rowEl) {
          const rect = rowEl.getBoundingClientRect();
          const logicalTop = element.scrollTop + deviation.amount();
          reading = {
            anchor,
            logicalTop,
            edge:
              logicalTop + (anchor.edge === 'bottom' ? rect.bottom : rect.top) - element.getBoundingClientRect().top,
          };
        }
      }
    }
    const shifts: { index: number; delta: number }[] = [];
    for (const [key, group] of groups) {
      const boxes = easingRowsRef.current.get(key) ?? new Set<HTMLElement>();
      for (const step of group.steps) {
        if (step.landed) {
          boxes.delete(step.box);
          easingBoxRowsRef.current.delete(step.box);
        } else {
          boxes.add(step.box);
          easingBoxRowsRef.current.set(step.box, key);
        }
      }
      if (boxes.size > 0) easingRowsRef.current.set(key, boxes);
      else easingRowsRef.current.delete(key);
      const height = painted.get(key);
      if (height === undefined) {
        if (boxes.size === 0 && model.clearEasing(key)) changed = true;
        easingPaintedRef.current.delete(key);
        continue;
      }
      const before = easingPaintedRef.current.get(key) ?? exactRowHeightsRef.current.get(key) ?? height;
      if (Math.abs(height - before) >= 0.01) shifts.push({ index: group.index, delta: height - before });
      if (boxes.size > 0) {
        easingPaintedRef.current.set(key, height);
        if (model.setEasingSize(key, ceilRowHeight(landingHeight(group, height)), height)) changed = true;
        continue;
      }
      easingPaintedRef.current.delete(key);
      model.clearEasing(key);
      exactRowHeightsRef.current.set(key, height);
      const size = ceilRowHeight(height);
      rememberRowHeight(group.el, size);
      model.setMeasuredSize(key, size);
      learnRowSizeAt(group.el, group.index, size);
      changed = true;
    }
    if (!laidOut || !element || (!changed && shifts.length === 0)) {
      viewportBindingRef.current?.drainMutations();
      return;
    }
    applySpacers();
    if (followingRef.current) {
      pinEndNow(false);
    } else if (reading) {
      // Rows below a moved row move by its growth: the anchor's drift comes from what was read, the others' from that.
      const shiftOf = (candidate: LiveAnchor): number => {
        let shift = 0;
        for (const moved of shifts) {
          if (moved.index < candidate.index || (candidate.edge === 'bottom' && moved.index === candidate.index)) {
            shift += moved.delta;
          }
        }
        return shift;
      };
      const { anchor, edge, logicalTop } = reading;
      for (const candidate of anchorRef.current) {
        if (candidate !== anchor) candidate.documentEdge += shiftOf(candidate);
      }
      // A drift too small to correct stays owed: the frames of a slowing motion add up to one that is corrected.
      const drift = edge - anchor.documentEdge;
      if (Math.abs(drift) >= 0.5) {
        anchor.documentEdge = edge;
        scrollReaderBy(element, logicalTop, drift, false, anchor.index);
      }
    } else if (!pendingPlaceRef.current) {
      compensateReadingAnchor();
    }
    if (changed) commitWindowIfChanged(-1, true);
    viewportBindingRef.current?.drainMutations();
  };
  const motionHost = useMemo<HeightMotionHost>(
    () => ({
      frame: (steps) => motionFrameRef.current(steps),
      drop: (box) => void dropEasingBox(box),
      // A row element is bound after what it holds has mounted: a seat finding its row unbound mounts with the row.
      rowOf: (box) => {
        const el = box.closest<HTMLElement>('.transcript-virtual-row');
        const row = el ? rowsRef.current[Number(el.dataset.index)] : undefined;
        if (!el || !row) return null;
        if (rowElementsRef.current.get(row.key) === el) return 'shown';
        return arrivalsRef.current.has(row.key) ? 'arrived' : null;
      },
      follows: () => followingRef.current,
      // A row wholly above the view: no one sees it move, and the list could answer each step only with a scroll
      // offset, which is whole pixels, so the rows in view would creep.
      landsAtOnce: (box) => {
        const row = box.closest<HTMLElement>('.transcript-virtual-row');
        const view = viewport.current;
        return Boolean(row && view && row.getBoundingClientRect().bottom <= view.getBoundingClientRect().top);
      },
    }),
    [dropEasingBox, viewport]
  );

  // Viewport-bound subscriptions (single ResizeObserver, passive scroll listener,
  // and scroll-geometry registration). Because `viewport` is a ref on an ancestor
  // of `TranscriptList`, `viewport.current` is null during the child's first
  // `useLayoutEffect` and populates right before `useEffect`; checking in both
  // guarantees immediate attachment without waiting for a second render.
  const latestViewportHandlers = useRef({
    applySpacers,
    clearAllStreamingShrinkHolds,
    clearHeldEstimates,
    commitWindowIfChanged,
    compensateReadingAnchor,
    landPendingPlace,
    learnRowSizeAt,
    markFlowLayoutPending,
    measureMountedRows,
    pinEndNow,
    reconcileInitialWidthCache,
    releaseEndedStreamingFloors,
    syncDockInset,
    syncLayoutReadiness,
    syncStreamingShrinkHold,
    captureLiveAnchor,
    readScrollInset,
    takeEntryRows,
    pendingIndex,
    pendingPlace,
  });
  latestViewportHandlers.current = {
    applySpacers,
    clearAllStreamingShrinkHolds,
    clearHeldEstimates,
    commitWindowIfChanged,
    compensateReadingAnchor,
    landPendingPlace,
    learnRowSizeAt,
    markFlowLayoutPending,
    measureMountedRows,
    pinEndNow,
    reconcileInitialWidthCache,
    releaseEndedStreamingFloors,
    syncDockInset,
    syncLayoutReadiness,
    syncStreamingShrinkHold,
    captureLiveAnchor,
    readScrollInset,
    takeEntryRows,
    pendingIndex,
    pendingPlace,
  };
  const viewportBindingRef = useRef<{
    root: HTMLDivElement;
    space: HTMLDivElement;
    syncMutationObserver(): void;
    drainMutations(): void;
    release(): void;
  } | null>(null);
  const ensureViewportBound = () => {
    const root = viewport.current;
    const space = spacer.current;
    if (!root || !space) return;
    if (viewportBindingRef.current?.root === root && viewportBindingRef.current.space === space) {
      viewportBindingRef.current.syncMutationObserver();
      return;
    }
    viewportBindingRef.current?.release();
    domTop.current = null;

    let observer: ResizeObserver | null = null;
    if (typeof ResizeObserver === 'function') {
      observer = new ResizeObserver((entries) => {
        const h = latestViewportHandlers.current;
        if (!shownRef.current || !root.isConnected) {
          laidOutRef.current = false;
          scrollInsetMeasuredRef.current = false;
          h.markFlowLayoutPending();
          return;
        }
        const viewRect = root.getBoundingClientRect();
        const viewHeight = viewRect.height || root.clientHeight;
        const layoutWidth = root.clientWidth || viewRect.width;
        if (layoutWidth === 0 && viewHeight === 0) {
          laidOutRef.current = false;
          scrollInsetMeasuredRef.current = false;
          h.markFlowLayoutPending();
          return;
        }
        const wasLaidOut = laidOutRef.current;
        laidOutRef.current = true;
        const widthChanged = lastWidthRef.current > 0 && Math.abs(layoutWidth - lastWidthRef.current) >= 0.5;
        const heightChanged = Math.abs(viewHeight - lastHeightRef.current) >= 0.5;
        if (lastWidthRef.current === 0) {
          h.reconcileInitialWidthCache(layoutWidth);
        }
        if (!wasLaidOut || widthChanged) {
          h.readScrollInset(true);
        }
        lastWidthRef.current = layoutWidth;
        lastHeightRef.current = viewHeight;
        timelineWidth.current = layoutWidth;

        if (!wasLaidOut || widthChanged) {
          if (widthChanged) {
            h.clearAllStreamingShrinkHolds();
            h.clearHeldEstimates();
            model.clearMeasuredExcept();
          }
          h.measureMountedRows();
          h.syncDockInset();
          h.applySpacers();
          if (followingRef.current) h.pinEndNow();
          else if (h.pendingPlace) {
            if (h.landPendingPlace()) pendingPlaceRef.current = false;
          } else h.compensateReadingAnchor(true, widthChanged);
          h.commitWindowIfChanged(h.pendingIndex, wasLaidOut);
          h.syncLayoutReadiness();
          return;
        }

        // The height a streaming row's content lays out at under its floor, from its own resize.
        const contents = new Map<unknown, { el: HTMLDivElement; height: number | undefined }>();
        let contentsSeen = 0;
        for (const entry of entries) {
          const target = entry.target as HTMLElement;
          const el = target.parentElement as HTMLDivElement | null;
          const row = el ? rowsRef.current[Number(el.dataset.index)] : undefined;
          if (!el || !row || streamingContentRef.current.get(row.key) !== target) continue;
          contentsSeen += 1;
          const box = entry.borderBoxSize?.[0];
          contents.set(row.key, { el, height: box ? Number(box.blockSize) : undefined });
        }

        // Batched row size updates (zero scrollTop writes inside this loop).
        let anyRowChanged = false;
        let rowsSeen = 0;
        let easingSeen = 0;
        for (const entry of entries) {
          const target = entry.target as HTMLDivElement;
          if (target === root || target === space || !target.classList.contains('transcript-virtual-row')) continue;
          const idx = Number(target.dataset.index);
          if (!Number.isInteger(idx) || idx < 0 || idx >= rowsRef.current.length) continue;
          const row = rowsRef.current[idx];
          if (!row) continue;
          // Its card's motion frames have sized it, and kept the end or the reader's place, already.
          if (easingRowsRef.current.has(row.key)) {
            easingSeen += 1;
            continue;
          }
          rowsSeen += 1;
          const trackStreaming = (row._tag === 'AssistantPart' && row.live) || streamingPeaksRef.current.has(row.key);
          const content = contents.get(row.key);
          contents.delete(row.key);
          const holdAdjusted = trackStreaming
            ? h.syncStreamingShrinkHold(row.key, target, content?.height, true)
            : false;
          if (target.querySelector('[data-transcript-pending]')) continue;
          const box = entry.borderBoxSize?.[0];
          const observed = holdAdjusted
            ? target.getBoundingClientRect().height
            : box
              ? Number(box.blockSize)
              : target.getBoundingClientRect().height;
          const inlineSize = box ? Number(box.inlineSize) : target.getBoundingClientRect().width;
          if (!Number.isFinite(observed)) continue;
          const collapsed = observed === 0 && inlineSize > 0;
          if (observed > 0 || collapsed) {
            exactRowHeightsRef.current.set(row.key, observed);
            const height = ceilRowHeight(observed);
            rememberRowHeight(target, height);
            if (model.setMeasuredSize(row.key, height)) anyRowChanged = true;
            h.learnRowSizeAt(target, idx, height);
          }
        }
        // A content box that changed under its row's floor: a dip the floor holds, or growth the row's own resize
        // did not report.
        for (const [key, { el, height }] of contents) {
          if (!easingRowsRef.current.has(key)) h.syncStreamingShrinkHold(key, el, height, true);
        }
        if (contentsSeen === entries.length) return;
        if (easingSeen > 0 && rowsSeen === 0 && !heightChanged) return;

        h.applySpacers();
        if (followingRef.current) {
          h.pinEndNow();
        } else {
          h.compensateReadingAnchor();
        }
        if (heightChanged || anyRowChanged) {
          h.commitWindowIfChanged(-1, true);
        }
        h.syncLayoutReadiness();
      });
      rowObserverRef.current = observer;
      observer.observe(root);
      observer.observe(space);
      for (const el of rowElementsRef.current.values()) {
        if (el.isConnected && el.dataset.pinnedOutside !== 'true') {
          observer.observe(el);
        }
      }
      for (const content of streamingContentRef.current.values()) {
        if (content.isConnected) observer.observe(content);
      }
    }

    const onScroll = () => {
      const h = latestViewportHandlers.current;
      deviation.landAtEdge();
      const top = root.scrollTop + deviation.amount();
      domTop.current = top;
      // The reader moved: the place the list still owes is theirs to leave.
      if (hasScrollGestureRef.current() && owedPlaceRef.current) {
        owedPlaceRef.current = null;
        settleOwedPlaceRef.current();
      }
      if (!followingRef.current && !h.pendingPlace) {
        h.captureLiveAnchor();
      }
      h.commitWindowIfChanged(-1, true);
    };
    root.addEventListener('scroll', onScroll, { passive: true });

    // A disclosure the reader toggles changes its row under the toggled header: that row's top is the edge kept, ahead
    // of the rows below it. Heard on the document, after the follow hook on the viewport has let go of the end.
    const onDisclosureToggle = (event: Event) => {
      const target = event.target;
      if (!(target instanceof Element) || !root.contains(target)) return;
      const rowEl = target.closest<HTMLDivElement>('.transcript-virtual-row');
      const index = Number(rowEl?.dataset.index);
      const row = rowsRef.current[index];
      if (!rowEl || !row || rowEl.dataset.pinnedOutside === 'true') return;
      const documentEdge =
        root.scrollTop + deviation.amount() + (rowEl.getBoundingClientRect().top - root.getBoundingClientRect().top);
      anchorRef.current = [
        { key: row.key, index, documentEdge, edge: 'top' },
        ...anchorRef.current.filter((candidate) => candidate.key !== row.key),
      ];
    };
    const ownerDocument = root.ownerDocument;
    ownerDocument.addEventListener(TRANSCRIPT_DISCLOSURE_TOGGLE_EVENT, onDisclosureToggle);

    const unregisterGeometry = registerTranscriptScrollGeometry(root, {
      viewportHeight: () => root.clientHeight || lastHeightRef.current,
      contentHeight: () =>
        root.scrollHeight > 0
          ? root.scrollHeight + Math.max(0, deviation.amount())
          : latestViewportHandlers.current.readScrollInset() + model.totalExtent(bottomInset.current),
      scrollTop: () => root.scrollTop + deviation.amount(),
      deviation: () => deviation.amount(),
      dropDeviation: () => deviation.drop(),
    });

    // In normal flow, async child DOM changes (paced streaming reveal, async
    // markdown parse landing, or deferred row growth) shift layout immediately
    // before ResizeObserver runs after rAF. Compensate in the same microtask
    // (pin end while following; preserve reading anchor while scrolled up) so
    // rAF readers, input handlers, and the upcoming paint never see a 1-frame jump.
    let mutationObserver: MutationObserver | null = null;
    let mutationObserving = false;
    let hiddenPendingRaf = 0;
    if (typeof MutationObserver === 'function') {
      mutationObserver = new MutationObserver((records) => {
        if (!shownRef.current || !laidOutRef.current) return;
        // Behind the entry cover, ResizeObserver batches landing markdown row changes in one frame;
        // coalesce one rAF while flow-layout is still pending so a row whose resolved height matches
        // its placeholder (no resize event) still settles readiness without deadlocking reveal.
        if (observer && root.style.visibility === 'hidden') {
          if (space.getAttribute('data-flow-layout') === 'pending' && !hiddenPendingRaf) {
            hiddenPendingRaf = window.requestAnimationFrame(() => {
              hiddenPendingRaf = 0;
              if (!shownRef.current || !laidOutRef.current || !root.isConnected) return;
              // Skip only while a newer rows render is still uncommitted (its commit layout effect will settle).
              if (rowsRef.current !== prevRowsRef.current) return;
              const latest = latestViewportHandlers.current;
              const changed = latest.measureMountedRows(true);
              latest.applySpacers();
              if (followingRef.current) latest.pinEndNow();
              else if (!latest.pendingPlace) latest.compensateReadingAnchor();
              if (changed) latest.commitWindowIfChanged(-1, true);
              latest.syncLayoutReadiness();
              latest.takeEntryRows();
            });
          }
          return;
        }
        const h = latestViewportHandlers.current;
        if (h.pendingPlace) return;
        const topSp = topSpacerRef.current;
        const botSp = bottomSpacerRef.current;
        const hasRowContentChange = records.some(
          (record) =>
            record.target !== space &&
            record.target !== topSp &&
            record.target !== botSp &&
            !(
              record.type === 'attributes' &&
              (record.target as HTMLElement).classList?.contains('transcript-virtual-row')
            )
        );
        if (!hasRowContentChange) return;
        if (!root.isConnected || lastHeightRef.current <= 0) return;
        if (followingRef.current) {
          if (heldEndRef.current) return;
          // The end is put back before any later frame callback reads the view; the rows' sizes come from the resize
          // that lays them out.
          h.releaseEndedStreamingFloors();
          h.pinEndNow();
        } else {
          h.compensateReadingAnchor();
        }
      });
    }
    const syncMutationObserver = () => {
      if (!mutationObserver) return;
      const shouldObserve = shownRef.current;
      if (shouldObserve && !mutationObserving) {
        mutationObserver.observe(space, {
          childList: true,
          subtree: true,
          characterData: true,
          attributes: true,
          attributeFilter: ['style', 'class', 'hidden', 'open'],
        });
        mutationObserving = true;
      } else if (!shouldObserve && mutationObserving) {
        mutationObserver.disconnect();
        mutationObserving = false;
      }
    };
    syncMutationObserver();

    if (!laidOutRef.current && shownRef.current && root.isConnected) {
      const h = latestViewportHandlers.current;
      const viewRect = root.getBoundingClientRect();
      const viewHeight = viewRect.height || root.clientHeight;
      const layoutWidth = root.clientWidth || viewRect.width;
      if (layoutWidth > 0 || viewHeight > 0) {
        laidOutRef.current = true;
        if (lastWidthRef.current === 0) {
          h.reconcileInitialWidthCache(layoutWidth);
        }
        h.readScrollInset(true);
        lastWidthRef.current = layoutWidth;
        lastHeightRef.current = viewHeight;
        timelineWidth.current = layoutWidth;
        h.measureMountedRows();
        h.syncDockInset();
        h.applySpacers();
        if (followingRef.current) h.pinEndNow();
        else if (h.pendingPlace) {
          if (h.landPendingPlace()) pendingPlaceRef.current = false;
        } else h.compensateReadingAnchor(true);
        if (rowsRef.current.length > 0) h.commitWindowIfChanged(h.pendingIndex, false);
        h.syncLayoutReadiness();
        mutationObserver?.takeRecords();
        if (root.style.visibility === 'hidden') h.takeEntryRows();
      }
    }

    viewportBindingRef.current = {
      root,
      space,
      syncMutationObserver,
      drainMutations: () => {
        mutationObserver?.takeRecords();
      },
      release: () => {
        if (hiddenPendingRaf) {
          window.cancelAnimationFrame(hiddenPendingRaf);
          hiddenPendingRaf = 0;
        }
        observer?.disconnect();
        if (rowObserverRef.current === observer) rowObserverRef.current = null;
        mutationObserver?.disconnect();
        mutationObserving = false;
        root.removeEventListener('scroll', onScroll);
        ownerDocument.removeEventListener(TRANSCRIPT_DISCLOSURE_TOGGLE_EVENT, onDisclosureToggle);
        unregisterGeometry();
      },
    };
  };
  useLayoutEffect(ensureViewportBound);
  useEffect(ensureViewportBound);
  useLayoutEffect(
    () => () => {
      viewportBindingRef.current?.release();
      viewportBindingRef.current = null;
    },
    []
  );

  // Imperative handles published to `use-transcript-follow.ts`.
  useLayoutEffect(() => {
    const scrollToEnd = () => {
      requestEndPin();
    };
    scrollToEndRef.current = scrollToEnd;
    return () => {
      if (scrollToEndRef.current === scrollToEnd) {
        scrollToEndRef.current = () => {};
      }
    };
  }, [requestEndPin, scrollToEndRef]);

  useLayoutEffect(() => {
    if (!setAnchorBottomRef) return undefined;
    const setAnchorBottom = (bottom: boolean, held = false) => {
      const wasFollowing = followingRef.current;
      anchorOverride.current = bottom;
      followingRef.current = bottom;
      heldEndRef.current = !bottom && held;
      const space = spacer.current;
      if (space) {
        if (heldEndRef.current) {
          heldContentFloorRef.current = Math.max(0, space.offsetHeight - bottomInset.current);
          space.style.minHeight = `${heldContentFloorRef.current + bottomInset.current}px`;
        } else {
          heldContentFloorRef.current = 0;
          if (space.style.minHeight) space.style.minHeight = '';
        }
      }
      if (bottom && !wasFollowing) {
        anchorRef.current = [];
        requestEndPin();
      } else if (!bottom) {
        cancelEndPin();
        clearAllStreamingShrinkHolds();
        captureLiveAnchor();
      }
      viewportBindingRef.current?.syncMutationObserver();
    };
    setAnchorBottomRef.current = setAnchorBottom;
    return () => {
      if (setAnchorBottomRef.current === setAnchorBottom) {
        setAnchorBottomRef.current = () => {};
      }
    };
  }, [cancelEndPin, captureLiveAnchor, clearAllStreamingShrinkHolds, requestEndPin, setAnchorBottomRef]);

  // Save width-bucketed measurements on unmount or session swap (only when laid out at a real width).
  useLayoutEffect(
    () => () => {
      cancelEndPin();
      clearAllStreamingShrinkHolds();
      const width = lastWidthRef.current;
      if (width > 0) {
        rememberTranscriptVirtualMeasurements(sessionKey, model.takeSnapshot(), width);
      }
    },
    [cancelEndPin, clearAllStreamingShrinkHolds, model, sessionKey]
  );

  // Cancel any pending estimate relearn rAF on unmount.
  useEffect(
    () => () => {
      if (relearnFrame.current) window.cancelAnimationFrame(relearnFrame.current);
    },
    [relearnFrame]
  );

  useSelectionDrag({ viewport, sessionKey, rowsRef, setSelectionPin, onSelectionAutoScroll, onSelectionHold });

  const bindSpacer = useCallback(
    (node: HTMLDivElement | null) => {
      spacer.current = node;
      content.current = node;
      if (node && !node.hasAttribute('data-flow-layout')) {
        node.setAttribute('data-flow-layout', 'pending');
      }
    },
    [content]
  );

  // Cached per-key ref callbacks so mounted rows are never unobserved/re-observed on every render.
  const rowRefCallbacksRef = useRef(new Map<unknown, (node: HTMLDivElement | null) => void>());
  const bindRowElement = useCallback(
    (key: unknown) => {
      let cb = rowRefCallbacksRef.current.get(key);
      if (!cb) {
        cb = (node: HTMLDivElement | null) => {
          const prev = rowElementsRef.current.get(key);
          if (prev && prev !== node) {
            rowElementsDirtyRef.current = true;
            rowObserverRef.current?.unobserve(prev);
            unwatchStreamingContent(key);
            rowElementsRef.current.delete(key);
            exactRowHeightsRef.current.delete(key);
          }
          if (node) {
            if (prev !== node) rowElementsDirtyRef.current = true;
            rowElementsRef.current.set(key, node);
            const cached = model.measuredSize(key);
            if (cached !== undefined && cached > 0 && !node.style.getPropertyValue('--transcript-measured-height')) {
              node.style.setProperty('--transcript-measured-height', `${cached}px`);
            }
            if (node.dataset.pinnedOutside !== 'true') {
              rowObserverRef.current?.observe(node);
            }
          } else {
            rowRefCallbacksRef.current.delete(key);
          }
        };
        rowRefCallbacksRef.current.set(key, cb);
      }
      return cb;
    },
    [model, unwatchStreamingContent]
  );

  useMarkdownPrefetch(
    rows,
    shown && renderWindow.visibleStart >= 0 ? renderWindow.visibleStart : -1,
    renderWindow.visibleEnd
  );

  // Single ascending keyed array combining in-flow and pinned-outside rows so active
  // rows never unmount/remount when crossing the overscan boundary.
  const mountedRows: { index: number; pinnedOutside: boolean }[] = [];
  const start = renderWindow.start;
  const end = start >= 0 ? Math.min(renderWindow.end, rows.length - 1) : -1;
  const pinnedBefore: number[] = [];
  const pinnedAfter: number[] = [];
  for (const idx of renderWindow.pinnedOutside) {
    if (idx < 0 || idx >= rows.length) continue;
    if (start >= 0 && idx >= start && idx <= end) continue;
    if (start < 0 || idx < start) pinnedBefore.push(idx);
    else pinnedAfter.push(idx);
  }
  for (const idx of pinnedBefore) mountedRows.push({ index: idx, pinnedOutside: true });
  if (start >= 0 && end >= start) {
    for (let i = start; i <= end; i += 1) {
      mountedRows.push({ index: i, pinnedOutside: false });
    }
  }
  for (const idx of pinnedAfter) mountedRows.push({ index: idx, pinnedOutside: true });

  const topSpacerHeight = model.topSpacerHeight(renderWindow.start);
  const bottomSpacerHeight = model.bottomSpacerHeight(renderWindow.end, bottomInset.current);

  const entryRows =
    !laidOutRef.current || viewport.current?.style.visibility === 'hidden' ? entryRowsRef.current : null;
  return (
    <div className="transcript-virtual-space" ref={bindSpacer}>
      <div
        className="transcript-virtual-spacer-top"
        ref={topSpacerRef}
        style={{ height: `${topSpacerHeight}px` }}
        aria-hidden="true"
      />
      <HeightMotionHostContext.Provider value={motionHost}>
        <ReadingPointContext.Provider value={keepReadingPoint}>
          {mountedRows.map(({ index, pinnedOutside }) => {
            const isOffscreen =
              pinnedOutside ||
              (renderWindow.visibleStart >= 0 &&
                (index < renderWindow.visibleStart || index > renderWindow.visibleEnd));
            const key = rows[index]?.key;
            const parseMode: MarkdownParseOffscreenMode =
              !pinnedOutside && key !== undefined && entryRows?.has(key) ? 'entry' : isOffscreen;
            return renderFlowRow(index, rows, bindRowElement, rowNodes, isOffscreen, parseMode, pinnedOutside, waiting);
          })}
        </ReadingPointContext.Provider>
      </HeightMotionHostContext.Provider>
      <div
        className="transcript-virtual-spacer-bottom"
        ref={bottomSpacerRef}
        style={{ height: `${bottomSpacerHeight}px` }}
        aria-hidden="true"
      />
    </div>
  );
}

const noTouchScroll = () => false;
const noSelectionHold = () => {};

function useActiveRowIndexes(rows: readonly TranscriptRowModel[]) {
  const activeIndexesRef = useRef<number[]>([]);
  const read = useRef<{ rows: readonly TranscriptRowModel[]; indexes: number[] } | null>(null);
  const activeIndexes = useMemo(() => {
    const prior = read.current;
    const kept = prior ? keptFrom(rows, prior.rows) : 0;
    const held: number[] = [];
    for (let at = 0; prior && at < prior.indexes.length && (prior.indexes[at] as number) < kept; at += 1) {
      held.push(prior.indexes[at] as number);
    }
    for (let index = kept; index < rows.length; index += 1) {
      const row = rows[index] as TranscriptRowModel;
      if (('active' in row && row.active) || (row._tag === 'ToolActivity' && row.items.some(holdsWaitingAskUser))) {
        held.push(index);
      }
    }
    read.current = { rows, indexes: held };
    return held;
  }, [rows]);
  activeIndexesRef.current = activeIndexes;
  return activeIndexesRef;
}

/** How a row sits against its neighbours: whether it paints, and the gaps and
 *  bands the stylesheet keys off (12-transcript.css). */
export function rowSteps(
  row: TranscriptRowModel,
  index: number,
  rows: readonly TranscriptRowModel[],
  node: ReactNode,
  rowNodes: TranscriptRowNodes
) {
  const blank = paintsNothing(node);
  const above = rowNodes.paintedAbove(index);
  // Rows below that paint nothing (a reaction-only turn's tool round) do not
  // keep the turn open: the turn ends at the next painted row.
  const nextIndex = rowNodes.paintedBelow(index);
  const next = rows[nextIndex];
  const before = rows[above];
  const previous = blank ? undefined : before?._tag;
  // The live band under a reply part or tool card is the same 40px status
  // slot as the completion footer that replaces it (12-transcript.css): the
  // row above it takes no step, the band leads in itself.
  const leadsBand = (tag: TranscriptRowModel['_tag'] | undefined) => tag === 'AssistantPart' || tag === 'ToolActivity';
  const part = (tag: TranscriptRowModel['_tag'] | undefined) =>
    tag === 'AssistantPart' || tag === 'ToolActivity' || tag === 'Error';
  // A turn's end standing on its own (no reply to close) or the error that ended it takes the band's place: it has the
  // band's height wherever the band stood (data-band-seat) and leads in as the band did, so the band going for it moves
  // nothing.
  const endsTurn = (row._tag === 'AssistantPart' && row.item.kind === 'turndone') || row._tag === 'Error';
  // A divider takes the band's place the same way, whether the band then goes on under it or not.
  const divides = row._tag === 'AssistantPart' && isThreadDivider(row.item);
  const dividedAbove = !blank && before?._tag === 'AssistantPart' && isThreadDivider(before.item);
  const seated = endsTurn || divides;
  // A divider stands apart from the rows around it (12-transcript.css). Above, it stands as the band stood (its
  // lead, a prompt's own room or a turn gap), so the band's compacting state ending for it moves nothing. Below,
  // the row carries a full step, or the turn gap grows to it; the band alone leads in under a divider as it does
  // under any part.
  const dividerStep =
    !blank &&
    row._tag !== 'TurnGap' &&
    ((dividedAbove && row._tag !== 'Thinking') ||
      (divides &&
        before !== undefined &&
        before._tag !== 'UserMessage' &&
        before._tag !== 'TurnGap' &&
        !leadsBand(previous)));
  const dividerGap = row._tag === 'TurnGap' && dividedAbove;
  const bandLead = !dividerStep && (row._tag === 'Thinking' || seated) && leadsBand(previous);
  const dividerAbove =
    row._tag === 'Thinking' && before?._tag === 'AssistantPart' && isCompactionDivider(before.item)
      ? String(before.item.id ?? before.key)
      : '';
  const stepBefore = !dividerStep && !bandLead && row._tag !== 'TurnGap' && part(previous);
  // A message sent while the turn runs stands under the turn's rows so far, and the turn's answer lands above it: the
  // row it stands under has not ended its turn.
  const opened = next?._tag === 'TurnGap' ? rows[rowNodes.paintedBelow(nextIndex)] : undefined;
  const sentMeanwhile = opened?._tag === 'UserMessage' && Boolean(opened.item.steer);
  const turnEnd =
    !blank &&
    !part(row._tag) &&
    !(row._tag === 'UserMessage' && row.item.pending === true) &&
    (!next || (next._tag === 'TurnGap' && !sentMeanwhile));
  // A turn's changed-files card closes its stack: a row after it in the same
  // turn takes the turn gap, never the 8px part step (12-transcript.css).
  const afterChanges =
    stepBefore && (before?._tag === 'AssistantPart' || before?._tag === 'Error') && Boolean(before.turnChanges);
  return {
    blank,
    bandSeat: seated && !blank,
    bandLead,
    stepBefore,
    turnEnd,
    afterChanges,
    dividerAbove,
    dividerStep,
    dividerGap,
  };
}

function renderFlowRow(
  index: number,
  rows: readonly TranscriptRowModel[],
  bindRowElement: (key: unknown) => (node: HTMLDivElement | null) => void,
  rowNodes: TranscriptRowNodes,
  offscreen: boolean,
  parseMode: MarkdownParseOffscreenMode,
  pinnedOutside: boolean,
  waiting: ReadonlySet<string>
) {
  const row = rows[index];
  if (!row) return null;
  const node = rowNodes.nodeAt(index);
  const { blank, bandSeat, bandLead, stepBefore, turnEnd, afterChanges, dividerAbove, dividerStep, dividerGap } =
    rowSteps(row, index, rows, node, rowNodes);
  const variant = transcriptRowVariant(rows, index, waiting);
  return (
    <div
      className="transcript-virtual-row"
      key={row.key}
      data-index={index}
      data-timeline-key={String(row.key)}
      data-offscreen={offscreen ? 'true' : undefined}
      data-pinned-outside={pinnedOutside ? 'true' : undefined}
      ref={bindRowElement(row.key)}
    >
      <div
        className="transcript-virtual-row-content"
        data-slot="session-turn-message-container"
        data-index={index}
        data-tag={row._tag}
        data-turn-end={turnEnd ? 'true' : undefined}
        data-band-seat={bandSeat ? 'true' : undefined}
        data-band-lead={bandLead ? 'true' : undefined}
        data-step-before={stepBefore ? 'true' : undefined}
        data-after-changes={afterChanges ? 'true' : undefined}
        data-divider-step={dividerStep ? 'true' : undefined}
        data-divider-gap={dividerGap ? 'true' : undefined}
        data-blank={blank ? 'true' : undefined}
        data-variant={variant || undefined}
      >
        <MarkdownParseOffscreenContext.Provider value={parseMode}>
          {row._tag === 'Thinking' ? (
            <BandDividerContext.Provider value={dividerAbove}>{node}</BandDividerContext.Provider>
          ) : (
            node
          )}
        </MarkdownParseOffscreenContext.Provider>
      </div>
    </div>
  );
}
