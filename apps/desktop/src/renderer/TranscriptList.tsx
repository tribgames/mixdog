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
import { currentMatchRect } from './conversation-find-highlight';
import { layoutReader, noteFrameLaidOut, placesAhead } from './layout-reader';
import { rowsStandStill, useActiveRowIndexes } from './transcript-list-active-rows';
import { useSessionsNeedingUser } from './session-attention-index';
import { useSurfaceActive } from './surface-activity';
import {
  EMPTY_FLOW_WINDOW,
  type FlowWindow,
  flowMountedWindowsEqual,
  mountedFlowRows,
  putAwayFlowWindow,
  TranscriptFlowModel,
  transcriptReach,
} from './transcript-flow-virtualizer';
import { END_TOLERANCE_PX, GESTURE_WINDOW_MS } from './transcript-follow-rules';
import { dockInsetMatches, useDockInset } from './transcript-list-dock-inset';
import type { MarkdownParseOffscreenMode } from './markdown-parse-offscreen';
import { useHeldFolds } from './transcript-list-held-folds';
import { useTranscriptRowEstimates } from './transcript-list-estimates';
import {
  BAND_REST,
  ceilRowHeight,
  endRowOnPixel,
  firstRowEndingFrom,
  fitBandRest,
  type RowBox,
  rememberRowHeight,
  rowBox,
  rowSize,
  transcriptRowsWidth,
  transcriptThreadInset,
} from './transcript-list-geometry';
import { carriedLast } from './list-carry';
import {
  drawBlocksNearReader,
  forgetScrolledReach,
  parkedGrowthAbove,
  takeParkedGrowthAbove,
} from './markdown-block-parking';
import { wantsMarkdownParse } from './markdown-worker-client';
import {
  easeOpenedRows,
  type HeightMotionHost,
  HeightMotionHostContext,
  type HeightMotionStep,
  landHostMotions,
} from './transcript-height-motion';
import { settledReplyText, useMarkdownPrefetch } from './transcript-list-markdown-prefetch';
import {
  type FlowReaderHost,
  holdsReaderTop,
  type PaintedRows,
  useFlowReaderPlace,
} from './transcript-list-reader-place';
import {
  anchorEdgeAt,
  captureInnerReadingAnchor,
  growsAtEnd,
  heldRowOffset,
  innerReadingPoint,
  isAnchorScrollClamped,
  measureAnchorDrift,
  type LiveAnchor,
  scrollAnchors,
  standsWhereHeld,
  towardLowerEnd,
  underLiveEnd,
  wordsInView,
} from './transcript-list-reading-anchor';
import { registerTranscriptWidthSync } from './transcript-list-resize-patch';
import { useLiveArrivals } from './transcript-list-arrivals';
import { ROW_STEP_ATTRIBUTES, renderFlowRow } from './transcript-list-flow-row';
import { bindDisclosureToggleAnchor, type Press, type PressedLine } from './transcript-list-disclosure-anchor';
import { useEndGlide } from './transcript-list-end-glide';
import { FocusLetGo } from './transcript-list-focus';
import { BODY_PENDING, mountedRowsReadiness } from './transcript-list-layout-readiness';
import { useLeavingRows } from './transcript-list-leaving-rows';
import { usePressedRoom } from './transcript-list-pressed-room';
import { beginsTurn, isInside, keysBehind, wholeRows } from './turn-fold';
import { createTranscriptRowNodes } from './transcript-list-row-nodes';
import { useSelectionDrag, useSelectionPin } from './transcript-list-selection-pin';
import { useSendRise } from './transcript-list-send-rise';
import { useRowsOver } from './transcript-list-rows-over';
import { useStreamingFloors } from './transcript-list-streaming-floors';
import { type ScrollWrite, useTouchScrollDeviation } from './transcript-list-touch-deviation';
import { continueFlowWindow } from './transcript-list-window-continuity';
import { type KeepReadingPoint, ReadingPointContext } from './transcript-reading-point';
import type { TranscriptRowSurface } from './transcript-row-estimates';
import type { TranscriptRowModel } from './transcript-rows';
import { logTranscriptScroll, transcriptScrollDiagnosticsEnabled } from './transcript-scroll-diagnostics';
import {
  excuseScrollJump,
  noteScrollJumpEvent,
  noteScrollJumpRows,
  useScrollJumpLogEnabled,
  watchScrollJumps,
} from './transcript-scroll-jump-log';
import {
  readTranscriptVirtualSnapshot,
  rememberTranscriptVirtualMeasurements,
  TRANSCRIPT_ENTRY_LAYOUT_ATTRIBUTE,
  TRANSCRIPT_RELEARN_ATTRIBUTE,
} from './transcript-virtual-cache';
import { registerTranscriptScrollGeometry } from './use-transcript-follow';

/** On a row, that it eases to its height. */
const EASES = '[data-disclosure-animating="true"], :has([data-disclosure-animating="true"])';
/** On a row, that it eases to its height or has text still to parse. */
const EASES_OR_PARSES = '[data-disclosure-animating], :has([data-disclosure-animating], [data-transcript-pending])';

/** The line an answer comes whole under at the followed end, and how far above the view's top it stood then (0 when in
 *  view), or the header the reader opened something under there, and the highest it may go. Once the view stopped at it
 *  (`yielded`), its row is the reading anchor while the rest opens. */
interface AnswerStart {
  line: Element;
  key: unknown;
  floor: number;
  /** For a header: how much of the view stood over the composer as it was pressed. What the view gives up since is not for
   *  what opened: the header goes up with the end by it. */
  room?: number;
  yielded: boolean;
  /** The gap over the last turn as it began: another one under it ends the hold. */
  turn: unknown;
  landed(): boolean;
}

type TranscriptListProps = {
  sessionKey: string;
  rows: readonly TranscriptRowModel[];
  viewport: RefObject<HTMLDivElement | null>;
  content: MutableRefObject<HTMLDivElement | null>;
  shouldAnchorBottom: boolean;
  scrollToEndRef: MutableRefObject<() => void>;
  /** The follow hook flips the anchor here the instant it decides, without
   *  waiting for the render that carries `shouldAnchorBottom`. */
  setAnchorBottomRef?: MutableRefObject<(bottom: boolean, held?: boolean) => void>;
  /** `index` and `rows` let a row read its neighbours (agent-mode bubble runs). */
  renderRow: (row: TranscriptRowModel, index: number, rows: readonly TranscriptRowModel[]) => ReactNode;
  /** Every offset this list writes is reported to the follow hook, which
   *  would otherwise read the list's own scrolls as a reader gesture. */
  markProgrammaticScroll?: (top: number, intended?: number, from?: number) => void;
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
  /** The list stopped short of the end to keep the beginning of an answer in view: follow lets go there. */
  onFollowYield?(): void;
  /** Who paints the rows: an agent chat's rows learn their heights apart. */
  surface?: TranscriptRowSurface;
  /** The rows are a stretch of history the reader moved to, not the live tail: rows that join it were read, not said. */
  history?: boolean;
};

/** The height a moving row lands at: what it paints now, with the way each moved box has still to go. The target of
 *  a box around another moving one holds what the inner one has grown by so far, this frame's step included; nothing
 *  counts inside one that ends at a set height (a collapse). */
function landingHeight(group: { el: HTMLElement; steps: readonly HeightMotionStep[] }, painted: number): number {
  const moving = new Map<Element, HeightMotionStep>();
  for (const step of group.steps) if (!step.landed) moving.set(step.box, step);
  let landing = painted;
  for (const step of moving.values()) {
    let outer: HeightMotionStep | undefined;
    for (let node = step.box.parentElement; node && node !== group.el && !outer; node = node.parentElement) {
      outer = moving.get(node);
    }
    if (!outer?.fixed) landing += step.target - step.height;
  }
  return landing;
}

/** The place of the live band a transcript's rows end in. */
const lastBand = carriedLast<TranscriptRowModel>((row) => row._tag === 'Thinking');

/** The place of the line of the turn at work over its folded work. */
const lastLine = carriedLast<TranscriptRowModel>((row) => row._tag === 'TurnWork' && row.line === true);

/** The line over whose work the turn ended with an answer that comes whole under it, and that answer. */
function lineAnswered(
  before: readonly TranscriptRowModel[],
  rows: readonly TranscriptRowModel[],
  indexOfKey: (key: unknown) => number
): { line: unknown; answer: unknown } | undefined {
  const line = before[lastLine(before)];
  const at = line ? indexOfKey(line.key) : -1;
  const now = rows[at];
  const answer = rows[at + 1];
  if (now?._tag !== 'TurnWork' || now.line || answer?._tag !== 'AssistantPart' || answer.inside) return undefined;
  return before.some((row) => row.key === answer.key) ? undefined : { line: now.key, answer: answer.key };
}

/** Whether more than the working band, or its room, comes under the row `at` and what it opens. */
const workFollows = (rows: readonly TranscriptRowModel[], at: number): boolean => {
  const opens = rows[at]?._tag === 'TurnWork';
  return rows
    .slice(at + 1)
    .some((row) => row._tag !== 'Thinking' && row._tag !== 'BandRest' && !(opens && isInside(row)));
};
/** The gap over the last turn of the rows. */
const lastTurnGap = (rows: readonly TranscriptRowModel[]): { at: number; key: unknown } => {
  const at = rows.findLastIndex((_, index) => beginsTurn(rows, index));
  return { at, key: rows[at]?.key };
};

/** What the rows of `before` under its last one that `stays` gave up (`given`), the working band aside. */
function endLeft(
  before: readonly TranscriptRowModel[],
  stays: (key: unknown) => boolean,
  given: (key: unknown) => number
): number {
  let left = 0;
  for (let at = before.length - 1; at >= 0; at -= 1) {
    const row = before[at] as TranscriptRowModel;
    if (row._tag === 'Thinking' || row._tag === 'BandRest') continue;
    if (stays(row.key)) break;
    left += given(row.key);
  }
  return left;
}

/** The row `node` stands in. */
function rowOfNode(node: Node): HTMLDivElement | null {
  const from = node.nodeType === 1 ? (node as Element) : node.parentElement;
  return from?.closest<HTMLDivElement>('.transcript-virtual-row') ?? null;
}

/** What an easing row's content grew by at once is a line from here on: less is a rounding of it. */
const LINE_CAME_PX = 4;
const INITIAL_ENTRY_OVERSCAN_ROWS = 4;
// How far above the view an entering conversation waits for its rows to be laid out as they will stay.
const ENTRY_LEAD_MAX_PX = 300;
const ENTRY_LEAD_RATIO = 0.35;
const entryLeadOf = (viewportHeight: number) => Math.min(viewportHeight * ENTRY_LEAD_RATIO, ENTRY_LEAD_MAX_PX);

/** Normal-flow spacer virtualized transcript timeline; one instance per session. */
export function TranscriptList({
  sessionKey,
  rows: listedRows,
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
  onFollowYield,
  surface = 'coding',
  history = false,
}: TranscriptListProps) {
  const surfaceRef = useRef(surface);
  surfaceRef.current = surface;
  const shown = useSurfaceActive();
  const shownRef = useRef(shown);
  shownRef.current = shown;
  const waiting = useSessionsNeedingUser();
  const { rows, leaving, leave } = useLeavingRows(listedRows, sessionKey, anchorBottomProp);
  const leavingRef = useRef(leaving);
  leavingRef.current = leaving;

  const spacer = useRef<HTMLDivElement>(null);
  const columnRef = useRef<HTMLDivElement>(null);
  const topSpacerRef = useRef<HTMLDivElement>(null);
  const bottomSpacerRef = useRef<HTMLDivElement>(null);
  const exactRowHeightsRef = useRef<Map<unknown, number>>(new Map());
  /** The rows whose content changed since the list last measured them. A row leaves as it is measured and for nothing
   *  else: whichever pass reads it, however many changes one commit makes. */
  const changedRowsRef = useRef(new Set<Element>());
  // The rows the last commit showed: a live band they ended in and the next rows let go of is told to the streaming
  // floors (transcript-list-streaming-floors.ts `armLeavingBand`).
  const prevRowsRef = useRef(rows);
  // Rows a card's height motion moves (transcript-height-motion.tsx): the boxes moving in each, the row each moving box
  // was last seen in, and the height each row painted at its last frame. The motion's frames size these rows; the
  // row observer and mount-time measuring leave them alone meanwhile.
  const easingRowsRef = useRef(new Map<unknown, Set<HTMLElement>>());
  const easingBoxRowsRef = useRef(new Map<HTMLElement, unknown>());
  const easingPaintedRef = useRef(new Map<unknown, number>());
  /** The boxes easing shut by the reader's press, or with their room kept under the last row (`keepFoldRoom`). */
  const shuttingRef = useRef(new Set<HTMLElement>());
  /** Set until the task the reader's press came in has run. */
  const pressRef = useRef<Press | null>(null);
  /** One has shut since the end was last pinned. */
  const shutRef = useRef(false);
  /** The height each row was last painted at, as the row observer told it before that paint. */
  const paintedHeightsRef = useRef(new WeakMap<Element, number>());
  const domTop = useRef<number | null>(null);
  /** How far the reader's scrolling under way has gone so far, either way, and when it last moved. */
  const readerScrollRef = useRef({ px: 0, at: 0 });
  /** A reader's place the list put as near as the rows allowed and still owes: its row and the offset asked for. */
  const owedPlaceRef = useRef<{ key: unknown; index: number; top: number; find?: string; parked?: boolean } | null>(
    null
  );
  const rowsRef = useRef(rows);
  rowsRef.current = rows;

  const markProgrammaticScrollRef = useRef(markProgrammaticScroll);
  markProgrammaticScrollRef.current = markProgrammaticScroll;
  const hasScrollGestureRef = useRef(hasScrollGesture);
  hasScrollGestureRef.current = hasScrollGesture;
  const readerScrolledPx = useCallback(() => (hasScrollGestureRef.current() ? readerScrollRef.current.px : 0), []);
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
  /** Not painted since it was last put up: it mounts what the reader's first step reaches. */
  const unpaintedRef = useRef(true);
  /** The rows it held when it was last put away: those it mounts again. */
  const heldWindowRef = useRef<FlowWindow | null>(null);
  if (!shown) unpaintedRef.current = true;
  const prevShownRef = useRef(shown);
  const prevFollowingRef = useRef(following);
  const rowElementsDirtyRef = useRef(true);
  const anchorRef = useRef<LiveAnchor[]>([]);
  const firstMessageRef = useRef<{ rows: readonly TranscriptRowModel[]; at: number } | null>(null);
  /** The rows that paint, for the reader's place as for the gaps between rows (`rowSteps`). */
  const paintedRef = useRef<PaintedRows | null>(null);
  const answerStartRef = useRef<AnswerStart | null>(null);
  const pressedLineRef = useRef<PressedLine | null>(null);
  const onFollowYieldRef = useRef(onFollowYield);
  onFollowYieldRef.current = onFollowYield;
  const scrollClampedTopRef = useRef<number | null>(null);
  const rowElementsRef = useRef(new Map<unknown, HTMLDivElement>());
  const rowObserverRef = useRef<ResizeObserver | null>(null);
  const endPinQueuedRef = useRef(false);
  const endPinGenRef = useRef(0);
  const endPinRafRef = useRef(0);
  const lastPinTargetRef = useRef<number | null>(null);
  // The native offset the list last left the followed view at (null until it pins after follow begins).
  const endTopRef = useRef<number | null>(null);
  // What that offset is the end of: the heights of the rows' space and of the viewport, and the end as it reads.
  const endExtentRef = useRef({ space: 0, view: 0, end: 0 });
  /** The reader's gesture has the followed view above its end: until the end is pinned again, the rows it shows
   *  (`anchorRef`) stay where they are on screen whatever changes above them. */
  const readerAboveRef = useRef(false);

  const { setSelectionPin, selectionPinnedIndexes } = useSelectionPin(rowsRef);
  const activeIndexesRef = useActiveRowIndexes(rows);

  /** The one writer of the view's offset; returns where it landed. */
  const writeScroll = useCallback(
    (
      element: HTMLElement,
      { before, target, write = target, keepsRows, always, event, fields }: ScrollWrite
    ): number => {
      if (write !== null) element.scrollTop = write;
      const landed = element.scrollTop;
      domTop.current = landed;
      // The write may be made within a commit, and its scroll be heard only a frame later.
      if (landed !== before) queueMicrotask(() => drawBlocksNearReader(element));
      if (landed === before && !always) return landed;
      if (event && transcriptScrollDiagnosticsEnabled()) {
        logTranscriptScroll(event, { from: before, to: landed, ...fields?.(landed) });
      }
      markProgrammaticScrollRef.current?.(landed, target, keepsRows ? before : undefined);
      return landed;
    },
    []
  );
  const deviation = useTouchScrollDeviation({ viewport, spacer, hasTouchScrollRef, touchHoldsRef, writeScroll });

  // Single geometry model per list instance.
  const hydratedWidthRef = useRef<number | null>(null);
  const modelRef = useRef<TranscriptFlowModel | null>(null);
  if (!modelRef.current) {
    const initialModel = new TranscriptFlowModel();
    const initialWidth = (viewport.current && transcriptRowsWidth(viewport.current)) || undefined;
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
      }
      const matching = readTranscriptVirtualSnapshot(sessionKey, layoutWidth);
      model.seedMeasurements(matching?.measurements);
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
  // The live band the committed rows ended in and these rows let go of, at the height it was last measured at (read
  // before the model forgets it).
  const bandLeft = prevRowsRef.current === rows ? undefined : prevRowsRef.current[lastBand(prevRowsRef.current)];
  const bandLeftHeight =
    bandLeft && rows[lastBand(rows)]?.key !== bandLeft.key
      ? (exactRowHeightsRef.current.get(bandLeft.key) ?? model.measuredSize(bandLeft.key) ?? 0)
      : 0;
  model.setRows(rows, estimateRow);

  /** What a row these ones let go of was last painted at. */
  const givenUp = (key: unknown): number =>
    model.indexOfKey(key) >= 0 ? 0 : (easingPaintedRef.current.get(key) ?? exactRowHeightsRef.current.get(key) ?? 0);
  /** What the rows these ones let go of at the end took there, the working band aside (read as `bandLeftHeight` is). */
  const endLeftRef = useRef(0);
  endLeftRef.current =
    prevRowsRef.current === rows
      ? 0
      : endLeft(prevRowsRef.current, (key) => model.indexOfKey(key) >= 0 && !leaving.has(key), givenUp);

  const folds = prevRowsRef.current !== rows && wholeRows(rows) !== rows;
  const answered = folds ? lineAnswered(prevRowsRef.current, rows, (key) => model.indexOfKey(key)) : undefined;

  const { arrivalsRef, bandTaker } = useLiveArrivals(model, rows, sessionKey, history);
  const sendRise = useSendRise(spacer);
  const endGlide = useEndGlide(viewport, spacer);
  const promptCame = [...arrivalsRef.current].some((key) => rows[model.indexOfKey(key)]?._tag === 'UserMessage');
  // As painted: a step of its own motion taken since, in this frame, is made in the row that takes its room.
  const bandElement = bandTaker && rowElementsRef.current.get(bandTaker.from);
  const bandHeight =
    bandTaker &&
    ((bandElement && paintedHeightsRef.current.get(bandElement)) ??
      easingPaintedRef.current.get(bandTaker.from) ??
      exactRowHeightsRef.current.get(bandTaker.from));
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

  const takeGrownOver = useRowsOver({ model, rowsRef, windowRef, bottomInset, followingRef, heightRef: lastHeightRef });
  // The spacers bring the rows, and the end of the scrolled content, to whole device pixels: the browser rounds that
  // end to one, and an end halfway between two would go to either.
  const topRoom = useCallback((win: FlowWindow): number => ceilRowHeight(model.topSpacerHeight(win.start)), [model]);
  const bottomRoom = useCallback(
    (win: FlowWindow): number => {
      const inset = scrollInsetRef.current;
      return ceilRowHeight(inset + model.bottomSpacerHeight(win.end, bottomInset.current)) - inset;
    },
    [model]
  );

  // Capture a shrink clamp before a spacer grows in the same pass and hides `nativeTop === nativeMaxTop`.
  const noteScrollClamp = useCallback(() => {
    if (
      (followingRef.current && !readerAboveRef.current) ||
      pendingPlaceRef.current ||
      !shownRef.current ||
      !laidOutRef.current ||
      scrollClampedTopRef.current !== null
    ) {
      return;
    }
    const anchor = anchorRef.current[0];
    const element = viewport.current;
    if (!anchor || !element?.isConnected) return;
    const nativeTop = element.scrollTop;
    const nativeMaxTop = Math.max(0, element.scrollHeight - element.clientHeight);
    if (isAnchorScrollClamped(anchor, nativeTop, nativeMaxTop, deviation.amount())) {
      scrollClampedTopRef.current = nativeTop;
    }
  }, [deviation, viewport]);

  const pressedRoom = usePressedRoom({
    model,
    viewport,
    spacer,
    bottomInset,
    rowElementsRef,
    shuttingRef,
    followingRef,
    offTop: deviation.amount,
  });
  /** Writes the height the rows' space keeps under rows that end higher: a selection's, or the pressed line's room. */
  const writeSpaceFloor = useCallback(() => {
    const space = spacer.current;
    if (!space) return;
    const heldFloor =
      heldEndRef.current && heldContentFloorRef.current > 0 ? heldContentFloorRef.current + bottomInset.current : 0;
    const floor = Math.max(heldFloor, pressedRoom.floor());
    const nextMin = floor > 0 ? `${floor}px` : '';
    if (space.style.minHeight !== nextMin) space.style.minHeight = nextMin;
  }, [pressedRoom]);
  /** Keeps under the last row what is about to go from `row` or under it at the end the view follows: the rows over it stay
   *  where they are, and what comes next takes that room. `row` itself stays in the view. Returns what says it has gone. */
  const keepRoomUnder = useCallback(
    (key: unknown): (() => void) | undefined => {
      const view = viewport.current;
      if (!view || !followingRef.current || !shownRef.current) return undefined;
      return pressedRoom.keep(key, { most: view.clientHeight });
    },
    [pressedRoom, viewport]
  );
  /** Keeps the room of `box`, which eases shut of itself, under the nearest row that stays. */
  const keepFoldRoom = useCallback(
    (box: HTMLElement) => {
      const row = box.closest<HTMLElement>('.transcript-virtual-row');
      if (/^(?:UserMessage|TurnGap|Thinking|BandRest)$/.test(row?.dataset.leaving ?? '')) return;
      const rows = rowsRef.current;
      let at = Number(row?.dataset.index);
      while (leavingRef.current.has(rows[at]?.key)) at -= 1;
      const taken = rows[at] && keepRoomUnder(rows[at].key);
      if (!taken) return;
      shuttingRef.current.add(box);
      // Others may shut in the commit under way.
      queueMicrotask(taken);
    },
    [keepRoomUnder]
  );
  const { holdFold, payFold, settleFolds, takeFilled } = useHeldFolds({
    model,
    rowsRef,
    leavingRef,
    rowElementsRef,
    exactRowHeightsRef,
    easingRowsRef,
    onEases: keepFoldRoom,
  });

  const applySpacers = useCallback(
    (win: FlowWindow = windowRef.current) => {
      settleFolds();
      const grownOver = takeGrownOver();
      const topEl = topSpacerRef.current;
      const bottomEl = bottomSpacerRef.current;
      const topHeight = topRoom(win);
      const bottomHeight = bottomRoom(win);
      const prevTop = topEl ? Number.parseFloat(topEl.style.height || '0') || 0 : 0;
      const prevBottom = bottomEl ? Number.parseFloat(bottomEl.style.height || '0') || 0 : 0;
      if ((topEl && topHeight > prevTop) || (bottomEl && bottomHeight > prevBottom)) {
        noteScrollClamp();
      }
      if (topEl) {
        const nextTop = `${topHeight}px`;
        if (topEl.style.height !== nextTop) topEl.style.height = nextTop;
      }
      if (bottomEl) {
        const nextBottom = `${bottomHeight}px`;
        if (bottomEl.style.height !== nextBottom) bottomEl.style.height = nextBottom;
      }
      writeSpaceFloor();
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
      return grownOver;
    },
    [bottomRoom, model, noteScrollClamp, settleFolds, takeGrownOver, topRoom, writeSpaceFloor]
  );

  const motionHostRef = useRef<HeightMotionHost | null>(null);
  const {
    armLeavingBand,
    streamingPeaksRef,
    streamingContentRef,
    settleExpiredStreamingShrinksRef,
    clearAllStreamingShrinkHolds,
    shiftStreamingFloor,
    unwatchStreamingContent,
    syncStreamingShrinkHold,
    releaseEndedStreamingFloors,
    syncMountedStreamingShrinks,
  } = useStreamingFloors({
    rowsRef,
    windowRef,
    rowElementsRef,
    rowObserverRef,
    followingRef,
    heldEndRef,
    motionHostRef,
  });
  /** The rows in view were found laid out in a view that is not covered, and nothing that could undo it has come since:
   *  they are not looked at again. Only a covered view waits for what still moves in them (`entry`), and it is looked at
   *  anew as it is covered. */
  const layoutReadyRef = useRef(false);
  const markFlowLayoutPending = useCallback(() => {
    layoutReadyRef.current = false;
    const space = spacer.current;
    if (!space) return;
    if (space.getAttribute('data-flow-layout') !== 'pending') {
      space.setAttribute('data-flow-layout', 'pending');
    }
    if (space.getAttribute(TRANSCRIPT_ENTRY_LAYOUT_ATTRIBUTE) !== 'pending') {
      space.setAttribute(TRANSCRIPT_ENTRY_LAYOUT_ATTRIBUTE, 'pending');
    }
  }, []);

  const pendingPlaceRef = useRef(false);
  const syncLayoutReadiness = useCallback(() => {
    const space = spacer.current;
    if (!space) return;
    const element = viewport.current;
    const covered = element?.style.visibility === 'hidden';
    if (
      layoutReadyRef.current &&
      !covered &&
      !pendingPlaceRef.current &&
      !element?.hasAttribute(TRANSCRIPT_RELEARN_ATTRIBUTE)
    ) {
      return;
    }
    const evaluateReadiness = (): { flow: boolean; entry: boolean } => {
      if (
        !shownRef.current ||
        !laidOutRef.current ||
        !element?.isConnected ||
        element.hasAttribute(TRANSCRIPT_RELEARN_ATTRIBUTE)
      ) {
        return { flow: false, entry: false };
      }
      const currentRows = rowsRef.current;
      if (currentRows.length === 0) return { flow: true, entry: true };
      const win = windowRef.current;
      if (win.start < 0 || !flowMountedWindowsEqual(win, requestedWindowRef.current)) {
        return { flow: false, entry: false };
      }
      if (!dockInsetMatches(element)) return { flow: false, entry: false };
      const readerSettled =
        followingRef.current && !heldEndRef.current
          ? !endPinRafRef.current &&
            Math.max(0, element.scrollHeight - element.clientHeight) - element.scrollTop <= END_TOLERANCE_PX
          : !pendingPlaceRef.current && !owedPlaceRef.current?.parked;
      if (!readerSettled) return { flow: false, entry: false };
      return mountedRowsReadiness({
        element,
        rows: currentRows,
        win,
        range: visibleRangeRef.current,
        bottomInset: bottomInset.current,
        entryLead: entryLeadOf(lastHeightRef.current || element.clientHeight),
        rowElements: rowElementsRef.current,
        isMeasured: (key) => exactRowHeightsRef.current.has(key) || model.hasMeasured(key),
      });
    };
    const { flow, entry } = evaluateReadiness();
    layoutReadyRef.current = flow && !covered;
    const nextFlow = flow ? 'ready' : 'pending';
    if (space.getAttribute('data-flow-layout') !== nextFlow) {
      space.setAttribute('data-flow-layout', nextFlow);
    }
    const nextEntry = entry ? 'ready' : 'pending';
    if (space.getAttribute(TRANSCRIPT_ENTRY_LAYOUT_ATTRIBUTE) !== nextEntry) {
      space.setAttribute(TRANSCRIPT_ENTRY_LAYOUT_ATTRIBUTE, nextEntry);
    }
  }, [model, viewport]);
  // Batch-measures mounted normal-flow rows in one DOM read pass, then applies
  // style/model writes so reading row N+1 never forces a layout after writing row N.
  // `all` false: every row but those whose content changed, those not measured yet and those
  // on a streaming floor stands as it was last measured, and is not read.
  const measureMountedRows = useCallback(
    (all = true): boolean => {
      const changed = changedRowsRef.current;
      const currentRows = rowsRef.current;
      const win = windowRef.current;
      if (win.start < 0 || win.end < win.start) return false;
      const targets: { index: number; key: unknown; el: HTMLDivElement; trackStreaming: boolean }[] = [];
      const easing: HTMLDivElement[] = [];
      for (let i = win.start; i <= win.end && i < currentRows.length; i += 1) {
        const row = currentRows[i];
        if (!row) continue;
        const trackStreaming = (row._tag === 'AssistantPart' && row.live) || streamingPeaksRef.current.has(row.key);
        const el = rowElementsRef.current.get(row.key);
        if (!el?.isConnected) continue;
        if (!all && !trackStreaming && !changed.has(el) && exactRowHeightsRef.current.has(row.key)) continue;
        if (row._tag === 'BandRest') fitBandRest(el.querySelector<HTMLElement>(`.${BAND_REST}`));
        if (easingRowsRef.current.has(row.key)) {
          easing.push(el);
          changed.delete(el);
        } else targets.push({ index: i, key: row.key, el, trackStreaming });
      }
      // A floor is read and written for its row alone: those rows come last, after the reads of all the others.
      targets.sort((a, b) => Number(a.trackStreaming) - Number(b.trackStreaming));
      const measured: {
        index: number;
        key: unknown;
        el: HTMLDivElement;
        box: RowBox;
        trackStreaming: boolean;
        pending: boolean;
      }[] = [];
      const eased = easing.map((el) => rowBox(el));
      for (const target of targets) {
        if (target.trackStreaming) syncStreamingShrinkHold(target.key, target.el);
        const rect = target.el.getBoundingClientRect();
        if (rect.width === 0 && rect.height === 0) continue;
        measured.push({
          index: target.index,
          key: target.key,
          el: target.el,
          box: rowBox(target.el, rect.height),
          trackStreaming: target.trackStreaming,
          pending: Boolean(target.el.querySelector('[data-transcript-pending]')),
        });
      }
      for (const [at, el] of easing.entries()) endRowOnPixel(el, eased[at]);
      let resized = false;
      for (const entry of measured) {
        if (entry.pending) {
          if (!entry.el.querySelector('.message.streaming')) layoutReadyRef.current = false;
          // A body still to parse draws nothing: its row stands as tall as the list holds it (its last measure, else its
          // estimate), so the rows the list lays out where it counts them are where they paint.
          const held = `${model.sizeAt(entry.index)}px`;
          if (entry.el.style.getPropertyValue('--transcript-measured-height') !== held) {
            entry.el.style.setProperty('--transcript-measured-height', held);
          }
          continue;
        }
        exactRowHeightsRef.current.set(entry.key, entry.box.height);
        changed.delete(entry.el);
        const height = endRowOnPixel(entry.el, entry.box);
        rememberRowHeight(entry.el, height);
        // Rows drawn anew at another height (the text size, the skin): those past the view are not as they were either.
        if (
          unpaintedRef.current &&
          !entry.trackStreaming &&
          model.hasMeasured(entry.key) &&
          Math.abs(model.sizeAt(entry.index) - height) >= 0.5
        ) {
          unpaintedRef.current = false;
        }
        if (model.setMeasuredSize(entry.key, height)) resized = true;
        learnRowSizeAt(entry.el, entry.index, height);
      }
      return resized;
    },
    [learnRowSizeAt, model, streamingPeaksRef, syncStreamingShrinkHold]
  );

  // The rows whose content just changed end on whole device pixels, on the page and in the model, and a streaming one's floor
  // rises with it, before the end is pinned or the reader's place kept: their resize then finds nothing left to write, and
  // one too small for the observer to tell is not missed. Only the rows are read, none of what they hold: a row that ends in
  // a status line waits for its resize or the next commit, and one taller than its floor is as tall as its content. True
  // when the model changed.
  const sizeChangedRows = useCallback((): boolean => {
    const read: { el: HTMLDivElement; key: unknown; height: number; grew: boolean }[] = [];
    for (const el of changedRowsRef.current as Set<HTMLDivElement>) {
      if (!el.isConnected) {
        changedRowsRef.current.delete(el);
        continue;
      }
      const row = rowsRef.current[Number(el.dataset.index)];
      if (!row || rowElementsRef.current.get(row.key) !== el || easingRowsRef.current.has(row.key)) continue;
      if (el.dataset.pinnedOutside === 'true') continue;
      if (el.querySelector('[data-transcript-pending], .response-footer')) {
        if (el.querySelector(BODY_PENDING) && !el.querySelector('.message.streaming')) layoutReadyRef.current = false;
        continue;
      }
      const { height } = el.getBoundingClientRect();
      if (height <= 0) continue;
      const streams = (row._tag === 'AssistantPart' && row.live) || streamingPeaksRef.current.has(row.key);
      read.push({ el, key: row.key, height, grew: streams && height > (Number.parseFloat(el.style.minHeight) || 0) });
    }
    let resized = false;
    for (const { el, key, height, grew } of read) {
      changedRowsRef.current.delete(el);
      exactRowHeightsRef.current.set(key, height);
      const size = endRowOnPixel(el, { height, slot: 0 });
      rememberRowHeight(el, size);
      if (model.setMeasuredSize(key, size)) resized = true;
      if (grew) syncStreamingShrinkHold(key, el, height, true);
    }
    return resized;
  }, [model, streamingPeaksRef, syncStreamingShrinkHold]);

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

  /** The reader's scroll, or what is held for it until it lands, has the view: the end is not pinned under it, and the
   *  rows it shows are kept. */
  const readerHolds = useCallback(
    () => hasScrollGestureRef.current() || (hasTouchScrollRef.current() && deviation.amount() !== 0),
    [deviation]
  );
  const keepReaderRowsRef = useRef<() => void>(() => {});
  // Single native end-pin writer grounded in real DOM scrollHeight - clientHeight. `settle`: reports whether the list
  // is laid out once pinned (a card's motion frame leaves that to the commits that can change it). `glides`: what this
  // pin moves glides there (transcript-list-end-glide.ts); not a change already eased frame by frame, nor one of the view.
  const pinEndNow = useCallback(
    (settle = true, glides = false) => {
      endPinQueuedRef.current = false;
      const shuts = shuttingRef.current.size > 0 || shutRef.current;
      shutRef.current = false;
      const filled = takeFilled();
      const element = viewport.current;
      if (!element?.isConnected) return;
      if (!followingRef.current || heldEndRef.current) {
        lastPinTargetRef.current = null;
        endTopRef.current = null;
        endGlide.forget();
        return;
      }
      if (readerAboveRef.current && readerHolds()) keepReaderRowsRef.current();
      const heldDeviation = deviation.amount();
      const maxTop = Math.max(0, element.scrollHeight - element.clientHeight);
      const logicalMaxTop = Math.max(0, element.scrollHeight + Math.max(0, heldDeviation) - element.clientHeight);
      const logicalTop = element.scrollTop + heldDeviation;
      const referenceBottom =
        lastPinTargetRef.current === null ? logicalMaxTop : Math.min(lastPinTargetRef.current, logicalMaxTop);
      const nearBottom = Math.abs(logicalTop - logicalMaxTop) <= END_TOLERANCE_PX;
      const wheelOwnsLanding =
        hasTouchScrollRef.current() &&
        (heldDeviation !== 0 || (nearBottom && Math.abs(element.scrollTop - maxTop) >= 0.5));
      // The reader's gesture holds and has the view above the end, or moved it up at all from where the list last left
      // it: nothing is written under their hand. A view at the current end is at the end, however it got there (the
      // browser clamps the offset to a lower end).
      const readerAbove =
        readerHolds() &&
        (logicalTop < referenceBottom - END_TOLERANCE_PX ||
          (endTopRef.current !== null && logicalTop < endTopRef.current - 0.5 && logicalTop < logicalMaxTop - 0.5));
      if (readerAbove || wheelOwnsLanding) {
        if (!readerAboveRef.current) {
          readerAboveRef.current = true;
          anchorRef.current = [];
          keepReaderRowsRef.current();
        }
        if (!endPinRafRef.current) {
          const gen = endPinGenRef.current;
          endPinRafRef.current = window.requestAnimationFrame(() => {
            endPinRafRef.current = 0;
            if (gen === endPinGenRef.current) pinEndNow();
          });
        }
        endGlide.forget();
        return;
      }
      if (readerAboveRef.current) {
        readerAboveRef.current = false;
        anchorRef.current = [];
        scrollClampedTopRef.current = null;
      }
      deviation.drop();
      const settledMaxTop = Math.max(0, element.scrollHeight - element.clientHeight);
      const before = element.scrollTop;
      const answer = answerStartRef.current;
      let pinTarget = settledMaxTop;
      if (answer?.line.isConnected && !answer.yielded) {
        const lineTop = endGlide.still(
          () => answer.line.getBoundingClientRect().top - element.getBoundingClientRect().top
        );
        const given = Math.max(0, (answer.room ?? 0) - (element.clientHeight - bottomInset.current));
        const kept = before + lineTop - (answer.floor - given);
        if (kept < settledMaxTop - 0.5) pinTarget = kept;
      }
      // A view this near the end follows it: let go of there, it would be taken back, and the line lost.
      const yields = settledMaxTop - pinTarget > END_TOLERANCE_PX;
      lastPinTargetRef.current = pinTarget;
      let write: number | null = pinTarget;
      if (pinTarget === settledMaxTop) {
        // The end reads in whole CSS pixels and lies on a device pixel, up to one of either away. A view not already left
        // at the end of these heights is sent past it: the browser stops it at the end itself.
        write = null;
        const space = spacer.current?.getBoundingClientRect().height ?? 0;
        const view = element.getBoundingClientRect().height;
        const extent = endExtentRef.current;
        if (
          before !== endTopRef.current ||
          space !== extent.space ||
          view !== extent.view ||
          settledMaxTop !== extent.end
        ) {
          write = element.scrollHeight;
          endExtentRef.current = { space, view, end: settledMaxTop };
        }
      }
      endTopRef.current = writeScroll(element, {
        before,
        target: pinTarget,
        write,
        event: 'end-pin',
        fields: (landed) => ({
          delta: landed - before,
          total: model.totalExtent(bottomInset.current),
          height: element.scrollHeight,
        }),
      });
      // The rise of a sent prompt draws the rows elsewhere than they stand.
      if (sendRise.rising()) endGlide.forget();
      // What comes while the rows over it come down with something the reader shut is taken at once: gliding against them, it
      // would part them.
      else endGlide.follow(glides && !filled && !shuts);
      if (yields) {
        if (answer) answer.yielded = true;
        onFollowYieldRef.current?.();
      }
      // An answer that has landed is kept by the pin that takes it in, and by none after.
      if (answer?.landed()) answerStartRef.current = null;
      if (settle) syncLayoutReadiness();
    },
    [deviation, endGlide, model, readerHolds, sendRise, syncLayoutReadiness, takeFilled, viewport, writeScroll]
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

  /** The page is laid out at a width the list has yet to take in: a write of the frame before is heard as a `scroll`, and
   *  a row's content changes, ahead of the observer. */
  const widthPending = useCallback(
    (element: HTMLElement): boolean =>
      lastWidthRef.current > 0 &&
      Math.abs((transcriptRowsWidth(element) || element.getBoundingClientRect().width) - lastWidthRef.current) >= 0.5,
    []
  );

  /** The first message that shows: the only one a page of older rows gives a date or a name. */
  const firstMessageAt = useCallback((): number => {
    const currentRows = rowsRef.current;
    if (firstMessageRef.current?.rows !== currentRows)
      firstMessageRef.current = {
        rows: currentRows,
        at: currentRows.findIndex(
          (row, index) =>
            (row._tag === 'UserMessage' || (row._tag === 'AssistantPart' && row.item.kind !== 'turndone')) &&
            paintedRef.current?.paints(index) !== false
        ),
      };
    return firstMessageRef.current.at;
  }, []);

  // Captures visible mounted in-flow rows as a fallback chain of content-origin
  // top-edge anchors. Rows starting inside the viewport come first so a row
  // crossing the top can grow above them without shifting visible rows below;
  // when a single tall row fills the viewport, anchoring its top edge keeps
  // text under the reader steady while new lines append below. A crossing row
  // that still grows at its end pushes the rows below it down: the line read in
  // it comes first. What stands under the live end is held to only when nothing
  // else shows.
  const readLiveAnchor = useCallback((): LiveAnchor | null => {
    sendRise.land();
    const element = viewport.current;
    const win = windowRef.current;
    const currentRows = rowsRef.current;
    if (!element?.isConnected || win.start < 0 || win.end < win.start) return null;
    const viewRect = element.getBoundingClientRect();
    if (viewRect.height <= 0) return null;
    // What the reader was on at the width before is the one record of where the lines have to go back to.
    if (anchorRef.current[0] && widthPending(element)) return anchorRef.current[0];
    const visibleBottom = viewRect.bottom - bottomInset.current;
    const logicalTop = element.scrollTop + deviation.amount();
    const heldFirst: LiveAnchor[] = [];
    const inside: LiveAnchor[] = [];
    /** Room alone: what stands under it may take a date between them. */
    const gaps: LiveAnchor[] = [];
    const crossing: LiveAnchor[] = [];
    const underEnd: LiveAnchor[] = [];
    const last = Math.min(win.end, currentRows.length - 1);
    const first = firstRowEndingFrom(viewRect.top, win.start, last, (index) => {
      const el = rowElementsRef.current.get(currentRows[index]?.key);
      return el?.isConnected && el.dataset.pinnedOutside !== 'true' ? el.getBoundingClientRect() : undefined;
    });
    for (let i = first; i <= last; i += 1) {
      const row = currentRows[i];
      if (!row) continue;
      const el = rowElementsRef.current.get(row.key);
      if (!el?.isConnected || el.dataset.pinnedOutside === 'true') continue;
      const rect = el.getBoundingClientRect();
      if (rect.width === 0 && rect.height === 0) continue;
      if (rect.top >= visibleBottom) break;
      if (rect.bottom > viewRect.top + 0.5) {
        const viewportTop = rect.top - viewRect.top;
        const documentTop = logicalTop + viewportTop;
        const heldBy = (edge: LiveAnchor['edge'], drawnAt: number, inner?: LiveAnchor['inner']): LiveAnchor => {
          const viewportOffset = heldRowOffset(anchorRef.current, row.key, edge, drawnAt);
          return { key: row.key, index: i, documentEdge: logicalTop + viewportOffset, viewportOffset, edge, inner };
        };
        if (rect.top < viewRect.top - 0.5) {
          const inner = captureInnerReadingAnchor(
            el,
            viewRect,
            anchorRef.current.find((candidate) => candidate.key === row.key)?.inner
          );
          if (
            (answerStartRef.current?.yielded && answerStartRef.current.key === row.key) ||
            holdsReaderTop(
              placedRowRef,
              { key: row.key, start: documentTop, end: documentTop + rect.height },
              logicalTop
            )
          ) {
            heldFirst.push(heldBy('top', viewportTop, inner));
            continue;
          }
          const grows = growsAtEnd(row, el);
          if (grows || rect.bottom >= visibleBottom - 0.5) {
            const holds = grows ? heldFirst : crossing;
            // A share of a block (`ratio`) names no line. What is still to be made up for above the line (the row's top
            // does not tell it) is left in its place.
            if (inner && inner.ratio === undefined)
              holds.push(heldBy('line', inner.viewportOffset - parkedGrowthAbove(el), inner));
            holds.push(heldBy('top', viewportTop, inner));
          } else {
            crossing.push(heldBy('bottom', rect.bottom - viewRect.top, inner));
          }
        } else {
          const held = [heldBy('top', viewportTop)];
          const words = i === firstMessageAt() ? wordsInView(el, viewRect.top) : undefined;
          if (words) held.unshift(heldBy('line', words.viewportOffset, words));
          (underLiveEnd(currentRows, i) ? underEnd : row._tag === 'TurnGap' ? gaps : inside).push(...held);
        }
      }
    }
    const pressed = pressedLineRef.current;
    const pressedRow = pressed && rowElementsRef.current.get(pressed.key);
    if (pressed && pressedRow?.contains(pressed.node) && pressedRow.dataset.pinnedOutside !== 'true') {
      const { top, bottom } = pressed.node.getBoundingClientRect();
      if (bottom > viewRect.top && top < visibleBottom) {
        const viewportOffset = heldRowOffset(anchorRef.current, pressed.key, 'line', top - viewRect.top);
        heldFirst.unshift({
          key: pressed.key,
          index: model.indexOfKey(pressed.key),
          documentEdge: logicalTop + viewportOffset,
          viewportOffset,
          edge: 'line',
          inner: { node: pressed.node, viewportOffset },
        });
      }
    }
    const candidates = [...heldFirst, ...inside, ...gaps, ...crossing, ...underEnd];
    if (candidates.length === 0) return null;
    for (const candidate of inside) {
      takeParkedGrowthAbove(rowElementsRef.current.get(candidate.key));
    }
    for (const candidate of crossing) {
      if (candidate.edge !== 'top') takeParkedGrowthAbove(rowElementsRef.current.get(candidate.key));
    }
    scrollClampedTopRef.current = null;
    if (candidates[0] && candidates[0].key !== anchorRef.current[0]?.key) {
      noteScrollJumpEvent('capture-anchor', candidates[0].key, candidates[0].viewportOffset);
    }
    anchorRef.current = candidates;
    return candidates[0] ?? null;
  }, [deviation, firstMessageAt, model, sendRise, viewport, widthPending]);
  const captureLiveAnchor = useCallback(() => endGlide.still(readLiveAnchor), [endGlide, readLiveAnchor]);

  /** Tells that a pressed line has landed once no row behind it eases or has text to parse, and lets it go once no row over
   *  it eases either: the view is then held by what is read in it. */
  const landPressedLine = useCallback(() => {
    const pressed = pressedLineRef.current;
    if (!pressed?.committed) return;
    const at = model.indexOfKey(pressed.key);
    const work = rowsRef.current[at];
    const moves = (key: unknown) =>
      leavingRef.current.has(key) || rowElementsRef.current.get(key)?.matches(EASES_OR_PARSES);
    if (work?._tag === 'TurnWork' && keysBehind(work).some(moves)) return;
    pressed.release();
    for (const [key, row] of rowElementsRef.current) if (model.indexOfKey(key) <= at && row.matches(EASES)) return;
    pressed.land();
    if (!followingRef.current && !pendingPlaceRef.current) captureLiveAnchor();
  }, [captureLiveAnchor, model]);

  /** Moves the reader's view `drift` px from `logicalTop`, so a row whose place above shifted stays where it is on
   *  screen: held while a finger owns the scroll, unless `forceNative`. */
  const scrollReaderBy = useCallback(
    (element: HTMLElement, logicalTop: number, drift: number, forceNative: boolean, index: number): number => {
      const nativeTop = element.scrollTop;
      const held = deviation.amount();
      const maxTop = Math.max(0, element.scrollHeight + Math.max(0, held) - element.clientHeight);
      const target = Math.max(0, Math.min(logicalTop + drift, maxTop));
      scrollClampedTopRef.current = null;
      if (!forceNative && deviation.hold(target)) {
        const landed = nativeTop + deviation.amount();
        domTop.current = landed;
        if (transcriptScrollDiagnosticsEnabled()) {
          logTranscriptScroll('touch-hold', { drift, target, held: deviation.amount() });
        }
        return landed;
      }
      deviation.drop();
      const landed = writeScroll(element, {
        before: nativeTop,
        target,
        write: Math.abs(element.scrollTop - target) >= 0.5 ? target : null,
        keepsRows: true,
        event: 'reading-anchor',
        fields: () => ({ drift, index }),
      });
      if (landed !== nativeTop) noteScrollJumpEvent('anchor-correct', index, nativeTop, landed);
      return landed;
    },
    [deviation, writeScroll]
  );

  // Restores the first surviving in-flow reading anchor row when content above it
  // shifts, without ever reversing a native user scroll that happened before its
  // scroll event fired.
  const correctReadingAnchor = useCallback(
    (forceNative = false, widthChanged = false) => {
      if (followingRef.current && !readerAboveRef.current) return;
      if (landOwedPlaceRef.current()) return;
      const candidates = anchorRef.current;
      const element = viewport.current;
      if (!element?.isConnected) return;
      const preferInner = widthChanged || widthPending(element);
      if (candidates.length === 0) {
        captureLiveAnchor();
        return;
      }
      const viewRect = element.getBoundingClientRect();
      const rowOf = (candidate: LiveAnchor): HTMLDivElement | undefined => {
        const el = rowElementsRef.current.get(candidate.key);
        if (!el?.isConnected || el.dataset.pinnedOutside === 'true') return undefined;
        return candidate.edge === 'line' && anchorEdgeAt(candidate, el, viewRect.top) === undefined ? undefined : el;
      };
      const pointOf = ({ inner, key }: LiveAnchor): number | undefined =>
        preferInner && inner && rowElementsRef.current.get(key)?.contains(inner.node)
          ? innerReadingPoint(inner)
          : undefined;
      // At another width the line at the top of the view is the one kept, whatever row begins under it. A share of a
      // block (`ratio`) names no line.
      const anchor =
        candidates.find(
          (candidate) =>
            candidate.inner?.ratio === undefined &&
            !candidate.inner?.begins &&
            rowOf(candidate) &&
            pointOf(candidate) !== undefined
        ) ?? candidates.find(rowOf);
      const rowEl = anchor && rowOf(anchor);
      const point = anchor && pointOf(anchor);
      if (!anchor || !rowEl) {
        captureLiveAnchor();
        return;
      }
      const rowRect = rowEl.getBoundingClientRect();
      if (viewRect.height <= 0 || (rowRect.width === 0 && rowRect.height === 0)) return;
      const nativeTop = element.scrollTop;
      const held = deviation.amount();
      const logicalTop = nativeTop + held;
      let drift: number;
      let clamped = false;
      let contentMoved = 0;
      if (anchor.inner && point !== undefined) {
        for (const el of rowElementsRef.current.values()) takeParkedGrowthAbove(el);
        drift = point - viewRect.top - anchor.inner.viewportOffset;
      } else {
        const viewportEdge = anchorEdgeAt(anchor, rowEl, viewRect.top, rowRect) ?? rowRect.top - viewRect.top;
        const nativeMaxTop = Math.max(0, element.scrollHeight - element.clientHeight);
        const measured = measureAnchorDrift(
          anchor,
          viewportEdge,
          nativeTop,
          nativeMaxTop,
          held,
          scrollClampedTopRef.current
        );
        clamped = measured.clamped;
        const parked = anchor.edge === 'bottom' ? 0 : takeParkedGrowthAbove(rowEl);
        // A line below what grew moved with it.
        const parkedAbove = anchor.edge === 'top' ? parked : 0;
        for (const [key, el] of rowElementsRef.current) {
          if (key !== anchor.key) takeParkedGrowthAbove(el);
        }
        drift = measured.drift + parkedAbove;
        contentMoved = logicalTop + viewportEdge - anchor.documentEdge + parkedAbove;
      }
      // Where the end was last left is a place in the content: it moves with the rows.
      const moveEnd = () => {
        if (!followingRef.current) return;
        // The browser's own move onto a lower end is none of the reader's.
        if (clamped) {
          const from = anchor.documentEdge - anchor.viewportOffset - held;
          markProgrammaticScrollRef.current?.(nativeTop, undefined, from);
        }
        if (endTopRef.current !== null) endTopRef.current += contentMoved;
        if (lastPinTargetRef.current !== null) lastPinTargetRef.current += contentMoved;
      };
      if (Math.abs(drift) < 0.5) {
        // The line held was drawn anew (its text replaced as the reply is parsed on): it is read again where it stands.
        const lineLost = candidates[0]?.edge === 'line' && anchor !== candidates[0];
        if (preferInner || clamped || lineLost) {
          if (clamped) {
            domTop.current = logicalTop;
            moveEnd();
          }
          captureLiveAnchor();
        }
        return;
      }
      moveEnd();
      const landed = scrollReaderBy(element, logicalTop, drift, forceNative, anchor.index);
      // Kept as they are while a new width is still to be taken in, they are read again from the view as moved here, and by
      // the browser's clamp when the drift was read on screen.
      for (const kept of candidates)
        kept.documentEdge = clamped ? landed + kept.viewportOffset : kept.documentEdge + landed - logicalTop;
      captureLiveAnchor();
    },
    [captureLiveAnchor, deviation, scrollReaderBy, viewport, widthPending]
  );
  const compensateReadingAnchor = useCallback(
    (forceNative = false, widthChanged = false) =>
      endGlide.still(() => correctReadingAnchor(forceNative, widthChanged)),
    [correctReadingAnchor, endGlide]
  );
  keepReaderRowsRef.current = compensateReadingAnchor;

  // Only the point's own move on screen is corrected: an offset the browser clamped as the content shrank is in it
  // already, and a document-space drift would count it twice.
  const keepReadingPoint = useCallback<KeepReadingPoint>(
    (point, commit, still) => {
      viewportBindingRef.current?.settleWaiting();
      const element = viewport.current;
      if (
        (followingRef.current && !(still && readerAboveRef.current)) ||
        ((heldEndRef.current || pendingPlaceRef.current) && !still) ||
        !element?.isConnected ||
        !element.contains(point)
      ) {
        flushSync(commit);
        // The glide knows a row by its top: a row that grew over the lines read has not moved for its reader.
        if (still && followingRef.current) pinEndNow(false);
        return;
      }
      const lineTop = still ?? (() => point.getBoundingClientRect().top);
      const before = lineTop();
      flushSync(commit);
      const after = point.getBoundingClientRect();
      if (point.isConnected && (after.width > 0 || after.height > 0)) {
        const held = deviation.amount();
        const logicalTop = element.scrollTop + held;
        const maxTop = Math.max(0, element.scrollHeight + Math.max(0, held) - element.clientHeight);
        const target = Math.min(Math.max(logicalTop + lineTop() - before, 0), maxTop);
        if (Math.abs(target - logicalTop) >= 0.5) {
          const index = Number(point.closest<HTMLElement>('.transcript-virtual-row')?.dataset.index);
          const landed = scrollReaderBy(element, logicalTop, target - logicalTop, false, index);
          // Where the end was last left is a place in the content: it moves with the rows.
          if (followingRef.current) {
            if (endTopRef.current !== null) endTopRef.current += landed - logicalTop;
            if (lastPinTargetRef.current !== null) lastPinTargetRef.current += landed - logicalTop;
          }
        }
      }
      captureLiveAnchor();
    },
    [captureLiveAnchor, deviation, pinEndNow, scrollReaderBy, viewport]
  );

  // Direct dock-inset measurement on `.composer-region`: updates bottomSpacer
  // and re-pins / restores reading anchor in the same observer pass.
  const { syncDockInset, readDockInset } = useDockInset({
    viewport,
    spacer,
    bottomInset,
    onChange: () => {
      applySpacers();
      if (followingRef.current) pinEndNow(false);
      else compensateReadingAnchor(false);
      if (laidOutRef.current && !pendingPlaceRef.current) updateWindowRef.current(-1, true);
      syncLayoutReadiness();
    },
  });

  // FlowReaderHost for `useFlowReaderPlace`.
  const updateWindowRef = useRef<
    (anchorIndex?: number, useHysteresis?: boolean, fromScroll?: boolean, full?: boolean) => void
  >(() => {});
  const host: FlowReaderHost = {
    isFollowing: () => followingRef.current,
    getViewportHeight: () => lastHeightRef.current || viewport.current?.clientHeight || 0,
    getScrollInset: () => readScrollInset(),
    getTotalExtent: () => model.totalExtent(bottomInset.current),
    getRowStart: (index) => model.rowStart(index),
    getRowSize: (index) => model.sizeAt(index),
    findRowEndingAfter: (y) => model.findRowEndingAfter(y),
    landReaderPlace: (index, key, topSpec, find) => {
      const element = viewport.current;
      if (!element?.isConnected) return null;
      const rowEl = rowElementsRef.current.get(key);
      if (!rowEl?.isConnected) {
        updateWindowRef.current(index, false);
        return null;
      }
      endGlide.land();
      deviation.drop();
      measureMountedRows();
      applySpacers();
      const viewRect = element.getBoundingClientRect();
      const rowRect = rowEl.getBoundingClientRect();
      if (viewRect.height <= 0) return null;
      const shownHeight = Math.max(0, viewRect.height - bottomInset.current);
      // A row taller than the view would hide a find's match deep in it: the match is put mid-view instead.
      const finding = topSpec === 'center' ? find : undefined;
      const match = finding && rowRect.height > shownHeight ? currentMatchRect(rowEl, finding) : null;
      const top =
        topSpec !== 'center'
          ? topSpec
          : match
            ? shownHeight / 2 - (match.top - rowRect.top + match.height / 2)
            : Math.max(0, (shownHeight - rowRect.height) / 2);
      // The match is not where it will show yet (its text still to parse, or in a block parked out of the DOM): the
      // find's place stays owed until it does.
      const awaitsMatch = Boolean(finding) && (match ? match.parked : rowEl.querySelector(BODY_PENDING) !== null);
      const inset = readScrollInset();
      const targetViewportOffset = inset + top;
      const drift = rowRect.top - viewRect.top - targetViewportOffset;
      const maxTop = Math.max(0, element.scrollHeight - element.clientHeight);
      const before = element.scrollTop;
      const target = Math.max(0, Math.min(before + drift, maxTop));
      const moves = Math.abs(before - target) >= 0.5;
      // The reader's place put back (entering, a find match, a place still owed): a move made on purpose.
      if (moves) excuseScrollJump(element, 'reader-place', key);
      const landed = writeScroll(element, { before, target, write: moves ? target : null });
      // The view may stand there already, with no scroll to draw the match by: the entry waits for it.
      if (match?.parked && landed === before) queueMicrotask(() => drawBlocksNearReader(element));
      const settledRect = rowEl.getBoundingClientRect();
      const viewportOffset = settledRect.top - viewRect.top;
      scrollClampedTopRef.current = null;
      const placed: LiveAnchor = {
        key,
        index,
        documentEdge: landed + viewportOffset,
        viewportOffset,
        edge: 'top',
      };
      const words = index === firstMessageAt() ? wordsInView(rowEl, viewRect.top) : undefined;
      anchorRef.current = words
        ? [
            {
              ...placed,
              documentEdge: landed + words.viewportOffset,
              viewportOffset: words.viewportOffset,
              edge: 'line',
              inner: words,
            },
            placed,
          ]
        : [placed];
      // An offset the extent cannot reach yet (the rows under it, or the row itself, not grown to it) stays owed: it is
      // put again as the rows change (`landOwedPlace`), until it is reached.
      const reached = Math.abs(settledRect.top - viewRect.top - targetViewportOffset) < 0.5;
      owedPlaceRef.current = awaitsMatch
        ? { key, index, top, find, parked: match?.parked }
        : reached
          ? null
          : { key, index, top };
      if (!owedPlaceRef.current) settleOwedPlaceRef.current();
      return top;
    },
    owesReaderPlace: () => owedPlaceRef.current !== null,
  };
  const hostRef = useRef(host);
  hostRef.current = host;
  /** The row the list put its reader on (`holdsReaderTop`). */
  const placedRowRef = useRef<unknown>(undefined);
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
      owed.find === undefined &&
      -owed.top >= rowEl.getBoundingClientRect().height &&
      !rowEl.querySelector(BODY_PENDING);
    if (followingRef.current || hasScrollGestureRef.current() || index < 0 || !rowEl?.isConnected || past) {
      letGoOwedPlace();
      return false;
    }
    noteScrollJumpEvent('owed-place', owed.key, owed.top);
    hostRef.current.landReaderPlace(index, owed.key, owed.find === undefined ? owed.top : 'center', owed.find);
    if (owedPlaceRef.current && !owedPlaceRef.current.parked && !spacer.current?.querySelector(BODY_PENDING))
      letGoOwedPlace();
    return true;
  };
  const landOwedPlaceRef = useRef(landOwedPlace);
  landOwedPlaceRef.current = landOwedPlace;
  const settleOwedPlaceRef = useRef(() => {});

  const rowNodes = useMemo(
    () => createTranscriptRowNodes(rows, renderRow, leaving, listedRows),
    [rows, renderRow, leaving, listedRows]
  );
  paintedRef.current = {
    paints: (index) => rowNodes.paints(index),
    below: (index) => rowNodes.paintedBelow(index),
  };
  const { pendingIndex, pendingPlace, landPendingPlace, settleOwedPlace } = useFlowReaderPlace({
    sessionKey,
    viewport,
    rowsRef,
    hostRef,
    placedRowRef,
    deviation,
    syncDockInset,
    painted: paintedRef,
    unparsedAt: (index, { top }) => {
      const element = viewport.current;
      if (!laidOutRef.current || !element || element.style.visibility === 'hidden') return [];
      const texts: string[] = [];
      const look = (from: number, step: 1 | -1, px: number) => {
        for (let at = from, room = px; rows[at] && room > 0; at += step) {
          const text = settledReplyText(rows[at]);
          if (wantsMarkdownParse(text)) texts.push(text);
          room -= model.sizeAt(at);
        }
      };
      look(index, 1, element.clientHeight);
      look(index - 1, -1, top === 'center' ? element.clientHeight : readScrollInset() + top);
      return texts;
    },
  });
  settleOwedPlaceRef.current = settleOwedPlace;
  pendingPlaceRef.current = Boolean(pendingPlace);

  /** The rows whose replies the entry parses in the commit that shows them (MarkdownParseOffscreenContext `entry`):
   *  those in view at the position the entry put its reader, and those mounted below it while its place is still owed,
   *  while the viewport is hidden for the visit. Taken after the
   *  commit that applied the position has ended (a jump sets its place in a later layout effect of that commit), never
   *  while a place is still to land, so no row is parsed for a position the reader is not shown at. A reply not parsed
   *  yet draws no body, so the rows in view are known only as they parse: the nearest the reader's anchor first (the end,
   *  or the row its place is on), each round as many as all before it, parsed and placed in one commit before the next
   *  are looked for. */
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
          let anchor = visibleRangeRef.current.start;
          if (followingRef.current) anchor = currentRows.length - 1;
          else if (held) anchor = model.indexOfKey(held.key, held.index);
          const waiting: { key: unknown; distance: number }[] = [];
          for (let i = Math.max(0, win.start); win.start >= 0 && i <= win.end && i < currentRows.length; i += 1) {
            const key = currentRows[i]?.key;
            const el = key === undefined ? undefined : rowElementsRef.current.get(key);
            if (!el?.isConnected || taken.has(key) || !el.querySelector(BODY_PENDING)) continue;
            const rect = el.getBoundingClientRect();
            if (rect.bottom <= viewRect.top) continue;
            // A place the rows cannot reach yet is reached as the rows mounted below the view take their heights: those
            // are parsed with the entry too, so its reader is shown where its place puts it, never at a clamp.
            if (rect.top >= viewRect.bottom - bottomInset.current && !owedPlaceRef.current) continue;
            // Below the anchor before above it at the same distance: a place's row reads downward from its top.
            waiting.push({ key, distance: Math.abs(i - anchor) * 2 + (i < anchor ? 1 : 0) });
          }
          if (waiting.length === 0) return;
          waiting.sort((a, b) => a.distance - b.distance);
          // A body that parses taller puts the ones past it out of the view, not the nearest on the anchor's other side.
          const sides = new Set(waiting.map(({ distance }) => distance % 2)).size;
          for (const { key } of waiting.slice(0, Math.max(sides, taken.size))) {
            taken.add(key);
            exactRowHeightsRef.current.delete(key);
          }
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
    (
      anchorIndex = -1,
      useHysteresis = false,
      prevWin: FlowWindow | null = windowRef.current,
      full = false
    ): FlowWindow => {
      // Put away at rest, it keeps the rows of its view until a change of rows lets them go. One with a turn running
      // keeps its live rows alone: the others change before it is shown again.
      if (
        !shownRef.current &&
        prevRowsRef.current === rowsRef.current &&
        activeIndexesRef.current.length === 0 &&
        rowsStandStill(rowsRef.current, windowRef.current, spacer.current)
      ) {
        return putAwayFlowWindow(windowRef.current, visibleRangeRef.current);
      }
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
      const place = {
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
      };
      if (vh <= 0) return model.computeWindow({ ...place, overscanRows: INITIAL_ENTRY_OVERSCAN_ROWS });
      const held = followingRef.current ? heldWindowRef.current : null;
      const { leastPx, overscanPx } = transcriptReach(vh, readerScrolledPx());
      const next = model.computeWindow({
        ...place,
        ...(held ? { previous: held, useHysteresis: true } : {}),
        overscanPx,
        leastPx: full ? overscanPx : leastPx,
      });
      if (!unpaintedRef.current) return next;
      if (prevWin && prevWin.start >= 0 && prevWin.start <= next.start && prevWin.end >= next.end) return next;
      // What the reader's first step can reach is there as it is shown; what lies beyond mounts once it has painted: what
      // that turns out taller or shorter by is made up for in its commit.
      // Rows mounted already stay: one taken off and put back is a commit for nothing.
      // Some room over the step: rows lower than their estimate would else call for a second commit.
      return model.computeWindow({ ...place, useHysteresis: true, overscanPx: (leastPx + overscanPx) / 2, leastPx });
    },
    [
      activeIndexesRef,
      deviation,
      model,
      pendingPlace,
      readScrollInset,
      readerScrolledPx,
      selectionPinnedIndexes,
      viewport,
    ]
  );

  const [windowState, setWindowState] = useState<FlowWindow>(() => computeNextWindow(pendingIndex, false, null));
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

  /** `fromScroll`: the view may stand on rows only asked for so far. `full`: the whole reach is mounted, not only what a
   *  step needs. */
  const commitWindowIfChanged = useCallback(
    (anchorIndex = -1, useHysteresis = false, fromScroll = false, full = false) => {
      const prev = requestedWindowRef.current;
      const next = computeNextWindow(anchorIndex, useHysteresis, prev, full);
      const visChanged =
        visibleRangeRef.current.start !== next.visibleStart || visibleRangeRef.current.end !== next.visibleEnd;
      const changed = !flowMountedWindowsEqual(prev, next);
      const owed = !flowMountedWindowsEqual(windowRef.current, next);
      if (changed || (fromScroll && owed)) {
        markFlowLayoutPending();
        requestedWindowRef.current = next;
        visibleRangeRef.current = { start: next.visibleStart, end: next.visibleEnd };
        if (fromScroll) {
          flushSync(() => setWindowState(next));
          return;
        }
        setWindowState(next);
        // Rows a change under the view calls for are mounted before the paint that shows it: the next step of the
        // reader's may come right after it. (Asked for within a commit, they are mounted at its end.)
        const mounted = windowRef.current;
        if (mounted.start >= 0 && (next.start < mounted.start || next.end > mounted.end)) {
          queueMicrotask(() => {
            if (requestedWindowRef.current !== next || flowMountedWindowsEqual(windowRef.current, next)) return;
            if (spacer.current?.isConnected) flushSync(() => setWindowState(next));
          });
        }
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
          if (fromScroll) flushSync(() => setWindowState(next));
          else setWindowState(next);
        }
      }
    },
    [computeNextWindow, markFlowLayoutPending, syncOffscreenAttributes]
  );
  updateWindowRef.current = commitWindowIfChanged;

  // The rows past the reader's first step mount in a frame of their own once the view has painted: together they held the
  // switch, and every key pressed in it, for as long as both took.
  // A cover can stay for good (a stored preview no live read answers), so its end is heard and no frame looks for it.
  const readAheadRef = useRef<() => () => void>(() => () => {});
  useEffect(() => {
    const element = viewport.current;
    if (!shown || !element) return undefined;
    let frame = 0;
    let endReadAhead = () => {};
    const fill = () => {
      // The reader's scroll mounts what it needs itself: the rest waits until it is over.
      if (hasScrollGestureRef.current()) {
        frame = window.requestAnimationFrame(fill);
        return;
      }
      unpaintedRef.current = false;
      if (laidOutRef.current) updateWindowRef.current(-1, true, false, true);
      heldWindowRef.current = null;
      endReadAhead = readAheadRef.current();
    };
    const afterPaint = () => {
      frame = window.requestAnimationFrame(() => {
        frame = window.requestAnimationFrame(fill);
      });
    };
    let uncovered: MutationObserver | undefined;
    if (element.style.visibility === 'hidden') {
      uncovered = new MutationObserver(() => {
        if (element.style.visibility === 'hidden') return;
        uncovered?.disconnect();
        afterPaint();
      });
      uncovered.observe(element, { attributes: true, attributeFilter: ['style'] });
    } else afterPaint();
    return () => {
      uncovered?.disconnect();
      window.cancelAnimationFrame(frame);
      endReadAhead();
    };
  }, [shown, viewport]);

  const renderWindow = useMemo<FlowWindow>(() => {
    if (rows.length === 0) return EMPTY_FLOW_WINDOW;
    if (!shown) return computeNextWindow(-1, false, windowState);
    return continueFlowWindow({
      rows,
      prevRows: prevRowsRef.current,
      prevWin: windowState,
      following,
      pendingIndex,
      anchors: anchorRef.current,
      activeIndexes: activeIndexesRef.current,
      selectionPinnedIndexes,
      indexOfKey: (key, hint) => model.indexOfKey(key, hint),
      compute: computeNextWindow,
    });
  }, [
    activeIndexesRef,
    computeNextWindow,
    following,
    model,
    pendingIndex,
    rows,
    selectionPinnedIndexes,
    shown,
    windowState,
  ]);

  // Estimate relearn callback: refresh unmeasured estimates, spacers, and window coverage.
  onEstimatesRelearned.current = () => {
    model.invalidateEstimates();
    applySpacers();
    if (followingRef.current) pinEndNow(false);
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
      const layoutWidth = transcriptRowsWidth(element) || viewRect.width;
      if (layoutWidth === 0 && viewHeight === 0) return;
      const prevWidth = lastWidthRef.current;
      const heightChanged = Math.abs(viewHeight - lastHeightRef.current) >= 0.5;
      if (prevWidth > 0 && Math.abs(layoutWidth - prevWidth) < 0.5) {
        lastHeightRef.current = viewHeight;
        if (options?.dockInset || heightChanged) {
          applySpacers();
          if (followingRef.current) pinEndNow(false);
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
      const takeDockInset = readDockInset();
      measureMountedRows();
      takeDockInset();
      applySpacers();
      if (followingRef.current) pinEndNow(false);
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
      readDockInset,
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

  /** An answer that comes whole at the followed end is read from its beginning: the end is not kept past its line, until
   *  the answer has landed, the reader lets go of the end or another turn comes. */
  const holdAnswerStart = () => {
    const held = answerStartRef.current;
    if (held && !held.yielded) {
      const { at, key } = lastTurnGap(rows);
      if (at > model.indexOfKey(held.key) && key !== held.turn) answerStartRef.current = null;
    }
    if (!answered || !followingRef.current) return;
    const line = rowElementsRef.current.get(answered.line);
    const top = viewport.current?.getBoundingClientRect().top;
    if (!line?.isConnected || top === undefined) return;
    answerStartRef.current = {
      line,
      key: answered.line,
      floor: Math.min(0, endGlide.still(() => line.getBoundingClientRect().top) - top),
      yielded: false,
      turn: lastTurnGap(rows).key,
      landed: () => !rowElementsRef.current.get(answered.answer)?.matches(EASES_OR_PARSES),
    };
  };

  // Ahead of every other read of the rows this commit mounted.
  useLayoutEffect(easeOpenedRows);

  // Pre-paint commit layout effect: measures mounted rows, writes spacers, and
  // executes ONE scroll settle (pinEnd, reader-place landing, or reading-anchor compensation).
  useLayoutEffect(() => {
    const prevWin = windowRef.current;
    const windowChanged = !flowMountedWindowsEqual(prevWin, renderWindow);
    const rowsChanged = prevRowsRef.current !== rows;
    const shownChanged = prevShownRef.current !== shown;
    if (shownChanged && !shown) heldWindowRef.current = prevWin;
    const followingChanged = prevFollowingRef.current !== following;
    const elementsDirty = rowElementsDirtyRef.current;
    const entryDirty = entryRowsDirtyRef.current;
    entryRowsDirtyRef.current = false;
    windowRef.current = renderWindow;
    requestedWindowRef.current = renderWindow;
    prevShownRef.current = shown;
    prevFollowingRef.current = following;
    if (followingChanged) scrollClampedTopRef.current = null;
    rowElementsDirtyRef.current = false;
    if (rowsChanged && anchorRef.current.length > 0) {
      for (const candidate of anchorRef.current) {
        const nextIdx = model.indexOfKey(candidate.key, candidate.index);
        if (nextIdx >= 0) candidate.index = nextIdx;
      }
    }
    const stayed = rowsChanged ? prevRowsRef.current.find((row) => model.indexOfKey(row.key) >= 0) : undefined;
    const olderCame = stayed !== undefined && model.indexOfKey(stayed.key) > 0;
    noteScrollJumpRows(prevRowsRef.current, rows);
    // Every commit re-arms it: none left with unchanged rows.
    armLeavingBand(bandLeftHeight, viewport.current?.ownerDocument.defaultView ?? null);
    prevRowsRef.current = rows;
    if (!flowMountedWindowsEqual(windowState, renderWindow)) {
      visibleRangeRef.current = { start: renderWindow.visibleStart, end: renderWindow.visibleEnd };
      setWindowState(renderWindow);
    } else if (rowsChanged || visibleRangeRef.current.start < 0) {
      visibleRangeRef.current = { start: renderWindow.visibleStart, end: renderWindow.visibleEnd };
    } else if (windowChanged) {
      syncOffscreenAttributes(renderWindow, visibleRangeRef.current.start, visibleRangeRef.current.end);
    }
    const enteringNow = Boolean(
      !shown ||
        viewport.current?.style.visibility === 'hidden' ||
        viewport.current?.closest('[data-transcript-entering="true"]')
    );
    if (enteringNow && motionHostRef.current) {
      landHostMotions(motionHostRef.current);
    }
    if (enteringNow && layoutReadyRef.current) {
      layoutReadyRef.current = false;
      if (shown) syncLayoutReadiness();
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
      endGlide.land();
      endGlide.forget();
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
    const rowsMoved = elementsDirty || windowChanged || shownChanged || !laidOutRef.current;
    if (rowsMoved || followingChanged || pendingPlace) layoutReadyRef.current = false;
    if (rowsMoved || renderWindow.pinnedOutside.length > 0) {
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
    }
    const element = viewport.current;
    if (!element?.isConnected) {
      markFlowLayoutPending();
      return;
    }
    const viewRect = element.getBoundingClientRect();
    const viewHeight = viewRect.height || element.clientHeight;
    const layoutWidth = transcriptRowsWidth(element) || viewRect.width;
    const isLaidOut = layoutWidth > 0 || viewHeight > 0;
    if (isLaidOut) {
      const wasLaidOut = laidOutRef.current;
      laidOutRef.current = true;
      const widthChanged = lastWidthRef.current > 0 && Math.abs(layoutWidth - lastWidthRef.current) >= 0.5;
      if (Math.abs(viewHeight - lastHeightRef.current) >= 0.5) pressedRoom.trim();
      if (widthChanged) noteScrollJumpEvent('width', undefined, lastWidthRef.current, layoutWidth);
      const initialEstimateMismatch =
        lastWidthRef.current === 0 && timelineWidth.current > 0 && Math.abs(layoutWidth - timelineWidth.current) >= 0.5;
      if (!wasLaidOut || widthChanged || rowsChanged) {
        readScrollInset(true);
      }
      if (lastWidthRef.current === 0) {
        reconcileInitialWidthCache(layoutWidth);
      }
      lastWidthRef.current = layoutWidth;
      lastHeightRef.current = viewHeight;
      timelineWidth.current = layoutWidth;
      if (widthChanged) {
        clearAllStreamingShrinkHolds();
        clearHeldEstimates();
        model.clearMeasuredExcept();
      } else if (initialEstimateMismatch) {
        clearHeldEstimates();
        model.invalidateEstimates();
      }
      // Read with the rows, before any of them is written.
      const takeDockInset = !wasLaidOut || widthChanged || rowsChanged ? readDockInset() : undefined;
      const told = viewportBindingRef.current?.takeChanges() !== undefined;
      const measuredChanged = measureMountedRows(!told || !wasLaidOut || widthChanged);
      takeDockInset?.();
      holdAnswerStart();
      const grownOver = applySpacers(renderWindow);
      // Rows at the pane's foot begin wherever their height leaves them.
      if (spacer.current?.parentElement?.dataset.rowsAtFoot === 'true') readScrollInset(true);
      if (followingRef.current) {
        const stood = domTop.current;
        // Older rows coming over those in view move none of them.
        pinEndNow(
          false,
          wasLaidOut && !widthChanged && !shownChanged && !followingChanged && !promptCame && !olderCame
        );
        // Rows read or let go of over the ones in view move the offset and not what is seen.
        if (promptCame && wasLaidOut && !followingChanged && stood !== null && grownOver !== null)
          sendRise.rise(element.scrollTop - stood - grownOver);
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
      viewportBindingRef.current?.dropOwnWrites();
      if (element.style.visibility === 'hidden') takeEntryRows();
      else entryRowsRef.current = null;
    } else {
      laidOutRef.current = false;
      markFlowLayoutPending();
      viewportBindingRef.current?.takeChanges();
      // Still write spacers in jsdom/non-layout environments so tests see heights.
      applySpacers(renderWindow);
      scrollInsetMeasuredRef.current = false;
      viewportBindingRef.current?.dropOwnWrites();
    }
    landPressedLine();
  });

  // Commit-only eviction keeps interrupted renders and StrictMode mount replays intact.
  useLayoutEffect(() => {
    rowNodes.retain(renderWindow);
  });

  settleExpiredStreamingShrinksRef.current = () => {
    if (!syncMountedStreamingShrinks()) return;
    measureMountedRows();
    applySpacers();
    if (followingRef.current) pinEndNow(true, true);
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
      shuttingRef.current.delete(box);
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
  /** The height each easing box was last seen to land at. */
  const landingHeightsRef = useRef(new WeakMap<HTMLElement, number>());
  const motionFrameRef = useRef<(steps: readonly HeightMotionStep[]) => void>(() => {});
  motionFrameRef.current = (steps) => {
    // A box may land within a commit that changed other rows too: those stay to be measured.
    const told = viewportBindingRef.current?.takeChanges() ?? [];
    const settle = () => {
      viewportBindingRef.current?.dropOwnWrites();
      if (told.some((row) => changedRowsRef.current.has(row))) viewportBindingRef.current?.settleLeft(told);
    };
    const currentRows = rowsRef.current;
    const groups = new Map<unknown, { index: number; el: HTMLDivElement; steps: HeightMotionStep[] }>();
    let changed = false;
    // A line that comes while its row still eases shows nearly whole at once: the motion is far on by then.
    let lineCame = false;
    for (const step of steps) {
      if (step.landed && shuttingRef.current.delete(step.box)) shutRef.current = true;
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
    const painted = new Map<unknown, RowBox>();
    let reading: {
      anchor: LiveAnchor;
      viewportEdge: number;
      documentEdge: number;
      nativeTop: number;
      nativeMaxTop: number;
      held: number;
      logicalTop: number;
    } | null = null;
    if (laidOut && element) {
      for (const [key, group] of groups) {
        painted.set(key, rowBox(group.el));
        changedRowsRef.current.delete(group.el);
      }
      if (!followingRef.current && !pendingPlaceRef.current) {
        const viewTop = element.getBoundingClientRect().top;
        for (const anchor of anchorRef.current) {
          const el = rowElementsRef.current.get(anchor.key);
          if (!el?.isConnected || el.dataset.pinnedOutside === 'true') continue;
          const viewportEdge = endGlide.still(() => anchorEdgeAt(anchor, el, viewTop));
          if (viewportEdge === undefined) continue;
          const nativeTop = element.scrollTop;
          const held = deviation.amount();
          const logicalTop = nativeTop + held;
          reading = {
            anchor,
            viewportEdge,
            documentEdge: logicalTop + viewportEdge,
            nativeTop,
            nativeMaxTop: Math.max(0, element.scrollHeight - element.clientHeight),
            held,
            logicalTop,
          };
          break;
        }
      }
    }
    const shifts: { index: number; delta: number }[] = [];
    for (const [key, group] of groups) {
      const boxes = easingRowsRef.current.get(key) ?? new Set<HTMLElement>();
      for (const step of group.steps) {
        const landing = landingHeightsRef.current.get(step.box);
        if (group.steps.length === 1 && !step.fixed && landing !== undefined && step.target - landing >= LINE_CAME_PX)
          lineCame = true;
        if (step.landed) landingHeightsRef.current.delete(step.box);
        else landingHeightsRef.current.set(step.box, step.target);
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
      const paint = painted.get(key);
      if (paint === undefined) {
        if (boxes.size === 0 && model.clearEasing(key)) changed = true;
        easingPaintedRef.current.delete(key);
        continue;
      }
      const { height, slot } = paint;
      const size = endRowOnPixel(group.el, paint);
      const before = easingPaintedRef.current.get(key) ?? exactRowHeightsRef.current.get(key) ?? height;
      if (Math.abs(height - before) >= 0.01) shifts.push({ index: group.index, delta: height - before });
      if (boxes.size > 0) {
        easingPaintedRef.current.set(key, height);
        if (model.setEasingSize(key, rowSize({ height: landingHeight(group, height), slot }), size)) changed = true;
        continue;
      }
      easingPaintedRef.current.delete(key);
      model.clearEasing(key);
      exactRowHeightsRef.current.set(key, height);
      rememberRowHeight(group.el, size);
      model.setMeasuredSize(key, size);
      learnRowSizeAt(group.el, group.index, size);
      changed = true;
    }
    // From a row's own effect in a commit of new rows, the window is still the one before them: spacers written for it
    // give a wrong end to keep the reader's rows by. The list's own effect of that commit lays them out.
    const uncommitted = rowsRef.current !== prevRowsRef.current;
    // Boxes that open and shut in one row may leave its height, and move the line pressed between them.
    const moved = changed || shifts.length > 0 || pressedLineRef.current !== null;
    if (!laidOut || !element || uncommitted || !moved) {
      settle();
      return;
    }
    applySpacers();
    if (followingRef.current) {
      pinEndNow(false, lineCame);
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
      const { anchor, viewportEdge, documentEdge, nativeTop, nativeMaxTop, held, logicalTop } = reading;
      const measured = measureAnchorDrift(
        anchor,
        viewportEdge,
        nativeTop,
        nativeMaxTop,
        held,
        scrollClampedTopRef.current
      );
      const { clamped } = measured;
      let { drift } = measured;
      // Rows that shut under the reader's place may leave the end above the offset it is kept at. The view goes there in
      // step with them: held until the browser clamps it, what stands over the end would first rise and then come down.
      const toward = pressedRoom.kept()
        ? undefined
        : towardLowerEnd(
            logicalTop + viewportEdge - anchor.viewportOffset,
            element.scrollHeight + Math.max(0, held) - element.clientHeight,
            shifts,
            model.easingRows(),
            anchor.edge === 'bottom' ? anchor.index + 1 : anchor.index
          );
      if (toward !== undefined) drift = toward - logicalTop;
      if (Math.abs(drift) >= 0.5) {
        const landed = scrollReaderBy(element, logicalTop, drift, false, anchor.index);
        // The offset lands on a whole device pixel: what it misses by is made up for later, or it adds up over the frames.
        const offset = documentEdge - landed;
        if (toward !== undefined || !standsWhereHeld(anchor.viewportOffset, offset)) {
          if (anchor.inner) anchor.inner.viewportOffset += offset - anchor.viewportOffset;
          anchor.viewportOffset = offset;
        }
        anchor.documentEdge = landed + anchor.viewportOffset;
        for (const candidate of anchorRef.current) {
          if (candidate !== anchor) {
            candidate.documentEdge += shiftOf(candidate);
            candidate.viewportOffset = candidate.documentEdge - landed;
          }
        }
      } else {
        if (clamped) {
          scrollClampedTopRef.current = null;
          domTop.current = logicalTop;
          anchor.documentEdge = logicalTop + anchor.viewportOffset;
        }
        for (const candidate of anchorRef.current) {
          if (candidate !== anchor) {
            candidate.documentEdge += shiftOf(candidate);
            if (clamped) candidate.viewportOffset = candidate.documentEdge - logicalTop;
          }
        }
      }
    } else if (!pendingPlaceRef.current) {
      compensateReadingAnchor();
    }
    if (changed) commitWindowIfChanged(-1, true);
    syncLayoutReadiness();
    settle();
    landPressedLine();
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
      // Entering/hidden rows and rows wholly above the view land at once so entry never animates cards
      // and off-view motions never force whole-pixel scroll creep on visible rows.
      landsAtOnce: (box, shuts) => {
        const view = viewport.current;
        if (!view || !shownRef.current || view.style.visibility === 'hidden') return true;
        if (view.closest('[data-transcript-entering="true"]')) return true;
        const row = box.closest<HTMLElement>('.transcript-virtual-row');
        // A bot chat's bubble is drawn where the composer gave it up, at its height: a prompt's row, the gap above it and
        // the working line under it stand at once there.
        if (surfaceRef.current === 'agent' && row) {
          const tagOf = (node: Element | null) => node?.querySelector(':scope > [data-tag]')?.getAttribute('data-tag');
          const tag = tagOf(row);
          if (tag === 'UserMessage' || tag === 'TurnGap') return true;
          if (
            tag === 'Thinking' &&
            !row.querySelector(':scope > [data-band-idle]') &&
            tagOf(row.previousElementSibling) === 'UserMessage'
          ) {
            return true;
          }
        }
        // What shuts over a view at its end brings the rows over it down into the view: they come with the rest.
        if (shuts && (shuttingRef.current.has(box) || followingRef.current)) return false;
        return Boolean(row && row.getBoundingClientRect().bottom <= view.getBoundingClientRect().top);
      },
      // A row the observer has not told of yet stands as the list last measured it.
      paintedHeight: (el) =>
        paintedHeightsRef.current.get(el) ??
        exactRowHeightsRef.current.get(rowsRef.current[Number((el as HTMLElement).dataset.index)]?.key),
      hasPainted: (el) => paintedHeightsRef.current.has(el),
      endLeft: () => endLeftRef.current,
      stepped: (row, by) => shiftStreamingFloor(rowsRef.current[Number(row.dataset.index)]?.key, row, by),
      keepRoom: (row) => {
        const taken = keepRoomUnder(prevRowsRef.current[Number(row.dataset.index)]?.key);
        writeSpaceFloor();
        return taken;
      },
      shuts: (box) => {
        const press = pressRef.current;
        if (!press || press.opening || !press.moves(box)) {
          if (holdFold(box)) return true;
          keepFoldRoom(box);
          writeSpaceFloor();
          return false;
        }
        shuttingRef.current.add(box);
        payFold(box);
        return false;
      },
      stacks: (box) => box.classList.contains('transcript-virtual-row') && pressRef.current?.moves(box) === true,
    }),
    [
      arrivalsRef,
      dropEasingBox,
      holdFold,
      keepFoldRoom,
      keepRoomUnder,
      payFold,
      shiftStreamingFloor,
      viewport,
      writeSpaceFloor,
    ]
  );
  motionHostRef.current = motionHost;
  // Viewport-bound subscriptions (single ResizeObserver, passive scroll listener,
  // and scroll-geometry registration). Because `viewport` is a ref on an ancestor
  // of `TranscriptList`, `viewport.current` is null during the child's first
  // `useLayoutEffect` and populates right before `useEffect`; checking in both
  // guarantees immediate attachment without waiting for a second render.
  const viewportHandlers = {
    applySpacers,
    writeSpaceFloor,
    clearAllStreamingShrinkHolds,
    clearHeldEstimates,
    commitWindowIfChanged,
    compensateReadingAnchor,
    landPendingPlace,
    learnRowSizeAt,
    landPressedLine,
    markFlowLayoutPending,
    measureMountedRows,
    pinEndNow,
    readerHolds,
    reconcileInitialWidthCache,
    releaseEndedStreamingFloors,
    sizeChangedRows,
    readDockInset,
    syncLayoutReadiness,
    syncStreamingShrinkHold,
    captureLiveAnchor,
    readScrollInset,
    takeEntryRows,
    pendingIndex,
    pendingPlace,
  };
  const latestViewportHandlers = useRef(viewportHandlers);
  latestViewportHandlers.current = viewportHandlers;
  const viewportBindingRef = useRef<{
    root: HTMLDivElement;
    space: HTMLDivElement;
    syncMutationObserver(): void;
    /** Adds the rows whose content changed since the last look to those still to be measured, and names them; undefined
     *  when it cannot be told. Asked before the list writes anything itself. */
    takeChanges(): readonly Element[] | undefined;
    /** What changed since `takeChanges` are the list's own writes. */
    dropOwnWrites(): void;
    /** Settles now what waits for the frame's layout: the view is about to be read or moved. */
    settleWaiting(): void;
    /** Settles the rows of `rows` still to be measured once the commit under way is over, as their own report, taken by
     *  `takeChanges`, would have. */
    settleLeft(rows: readonly Element[]): void;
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
    scrollClampedTopRef.current = null;

    let observer: ResizeObserver | null = null;
    let settleWaits = false;
    const settleWaiting = () => {
      if (settleWaits) settleNow();
    };
    const settleReader =
      typeof ResizeObserver === 'function'
        ? layoutReader(() => {
            settleWaiting();
            return undefined;
          }, true)
        : null;
    if (columnRef.current) settleReader?.observe(columnRef.current);
    if (typeof ResizeObserver === 'function') {
      observer = new ResizeObserver((entries) => {
        noteFrameLaidOut();
        for (const { target, borderBoxSize } of entries) {
          if (borderBoxSize?.[0]) paintedHeightsRef.current.set(target, borderBoxSize[0].blockSize);
        }
        const h = latestViewportHandlers.current;
        if (!shownRef.current || !root.isConnected) {
          laidOutRef.current = false;
          scrollInsetMeasuredRef.current = false;
          h.markFlowLayoutPending();
          return;
        }
        const viewRect = root.getBoundingClientRect();
        const viewHeight = viewRect.height || root.clientHeight;
        const layoutWidth = transcriptRowsWidth(root) || viewRect.width;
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
        if (heightChanged) pressedRoom.trim();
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
          const takeDockInset = h.readDockInset();
          h.measureMountedRows();
          takeDockInset();
          h.applySpacers();
          if (followingRef.current) h.pinEndNow(false);
          else if (h.pendingPlace) {
            if (h.landPendingPlace()) pendingPlaceRef.current = false;
          } else h.compensateReadingAnchor(true, widthChanged);
          h.commitWindowIfChanged(h.pendingIndex, wasLaidOut);
          h.syncLayoutReadiness();
          return;
        }

        // What each row that resized paints, read before anything is written: an entry's own size is cut to a coarser
        // fraction than layout counts in, and a model told it could hold the row a device pixel under what it takes.
        const painted = new Map<Element, RowBox>();
        for (const { target } of entries) {
          const row = target.classList.contains('transcript-virtual-row')
            ? rowsRef.current[Number((target as HTMLElement).dataset.index)]
            : undefined;
          if (row && !easingRowsRef.current.has(row.key)) painted.set(target, rowBox(target));
        }
        // A row that changed size with no change told of in it: what moved it (a font that came in, the text size, the
        // styles) may have moved any row, one by less than a resize is reported for.
        const untold = [...painted].some(([target, box]) => {
          const row = rowsRef.current[Number((target as HTMLElement).dataset.index)];
          if (!row || changedRowsRef.current.has(target) || streamingPeaksRef.current.has(row.key)) return false;
          const known = exactRowHeightsRef.current.get(row.key);
          return known !== undefined && known !== box.height;
        });
        // The height a streaming row's content lays out at under its floor.
        const contents = new Map<unknown, { el: HTMLDivElement; height: number }>();
        let contentsSeen = 0;
        for (const entry of entries) {
          const target = entry.target as HTMLElement;
          const el = target.parentElement as HTMLDivElement | null;
          const row = el ? rowsRef.current[Number(el.dataset.index)] : undefined;
          if (!el || !row || streamingContentRef.current.get(row.key) !== target) continue;
          contentsSeen += 1;
          contents.set(row.key, { el, height: target.getBoundingClientRect().height });
        }

        let anyRowChanged = false;
        if (untold) {
          for (const el of rowElementsRef.current.values()) changedRowsRef.current.add(el);
          anyRowChanged = h.measureMountedRows(false);
        }
        // Batched row size updates (zero scrollTop writes inside this loop).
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
          const paint = (!holdAdjusted && painted.get(target)) || rowBox(target);
          const inlineSize = entry.borderBoxSize?.[0]?.inlineSize ?? target.getBoundingClientRect().width;
          const collapsed = paint.height === 0 && inlineSize > 0;
          if (paint.height > 0 || collapsed) {
            exactRowHeightsRef.current.set(row.key, paint.height);
            changedRowsRef.current.delete(target);
            const height = endRowOnPixel(target, paint);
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
          h.pinEndNow(false, !heightChanged);
        } else {
          h.compensateReadingAnchor();
        }
        if (heightChanged || anyRowChanged) {
          h.commitWindowIfChanged(-1, true);
        }
        h.syncLayoutReadiness();
        h.landPressedLine();
      });
      rowObserverRef.current = observer;
      observer.observe(root);
      observer.observe(space);
      // The column alone changes when the reader chooses another width for it.
      if (columnRef.current) observer.observe(columnRef.current);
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
      settleWaiting();
      const h = latestViewportHandlers.current;
      deviation.landAtEdge();
      if (pressedRoom.kept()) {
        pressedRoom.trim();
        h.writeSpaceFloor();
      }
      const top = root.scrollTop + deviation.amount();
      const before = domTop.current ?? top;
      domTop.current = top;
      scrollClampedTopRef.current = null;
      // The reader moved: the place the list still owes is theirs to leave.
      if (hasScrollGestureRef.current() && owedPlaceRef.current) {
        owedPlaceRef.current = null;
        settleOwedPlaceRef.current();
      }
      if (hasScrollGestureRef.current()) {
        // Not by what the list itself has scrolled to keep that line, which is known already.
        if (top !== before) pressedLineRef.current?.land();
        unpaintedRef.current = false;
        heldWindowRef.current = null;
      }
      const now = performance.now();
      const { px, at } = readerScrollRef.current;
      readerScrollRef.current = { px: (now - at < GESTURE_WINDOW_MS ? px : 0) + Math.abs(top - before), at: now };
      const end = () => Math.max(0, root.scrollHeight + Math.max(0, deviation.amount()) - root.clientHeight);
      if (followingRef.current) {
        const above = h.readerHolds() && !h.pendingPlace && (deviation.amount() !== 0 || top < end() - 0.5);
        if (readerAboveRef.current && !above) anchorRef.current = [];
        readerAboveRef.current = above;
        // What was held for a view back at its end has landed there: no pin has put it at that end yet.
        if (deviation.amount() === 0 && top >= end() - 0.5) lastPinTargetRef.current ??= top;
      }
      if ((!followingRef.current || readerAboveRef.current) && !h.pendingPlace) {
        if (top !== before) {
          // The lines go back to where they stood, less what the reader scrolled since. A content that ended above the view
          // as its lines grew longer took the view up with it: that is no scroll.
          const at = end();
          scrollAnchors(anchorRef.current, top - (before > at + 1 ? at : before));
        }
        h.captureLiveAnchor();
      }
      drawBlocksNearReader(root, readerScrolledPx());
      h.commitWindowIfChanged(-1, true, true);
    };
    root.addEventListener('scroll', onScroll, { passive: true });

    const releaseDisclosureAnchor = bindDisclosureToggleAnchor(root, {
      still: endGlide.still,
      landGlide: endGlide.land,
      rows: () => rowsRef.current,
      logicalTop: () => root.scrollTop + deviation.amount(),
      anchorRef,
      scrollClampedTopRef,
      followingRef,
      pressedLineRef,
      pressRef,
      keepRoom: (key, line) => {
        const taken = pressedRoom.keep(key, { line });
        latestViewportHandlers.current.writeSpaceFloor();
        return taken;
      },
      openInRoom: pressedRoom.open,
      holdHeader: (header, key, opening, landed) => {
        // The line pressed last is the one kept, whatever was held before it: one that shuts is kept by its room.
        answerStartRef.current = null;
        if (!opening) return;
        const top = header.getBoundingClientRect().top - root.getBoundingClientRect().top;
        answerStartRef.current = {
          line: header,
          key,
          floor: top,
          room: root.clientHeight - bottomInset.current,
          yielded: false,
          turn: lastTurnGap(rowsRef.current).key,
          // Under a group or a line the turn is still at work in come more calls, whatever words stand there by now.
          landed: () => {
            const at = model.indexOfKey(key);
            const row = rowsRef.current[at];
            const work = row?._tag === 'TurnWork' ? row : undefined;
            const goesOn = work ? work.line : row?._tag === 'ToolActivity' && row.open;
            const eases = (behind: unknown) => rowElementsRef.current.get(behind)?.matches(EASES_OR_PARSES);
            return !goesOn && landed() && workFollows(rowsRef.current, at) && !(work && keysBehind(work).some(eases));
          },
        };
      },
      releaseFloors: () => latestViewportHandlers.current.clearAllStreamingShrinkHolds(),
      onCommitted: () => latestViewportHandlers.current.landPressedLine(),
    });

    const unregisterGeometry = registerTranscriptScrollGeometry(root, {
      viewportHeight: () => root.clientHeight || lastHeightRef.current,
      contentHeight: () => {
        settleWaiting();
        return root.scrollHeight > 0
          ? root.scrollHeight + Math.max(0, deviation.amount())
          : latestViewportHandlers.current.readScrollInset() + model.totalExtent(bottomInset.current);
      },
      scrollTop: () => root.scrollTop + deviation.amount(),
      deviation: () => deviation.amount(),
      dropDeviation: () => deviation.drop(),
    });

    // In normal flow, async child DOM changes (paced streaming reveal, async
    // markdown parse landing, or deferred row growth) shift the rows as they are
    // laid out: made up for at once (pin end while following; preserve reading
    // anchor while scrolled up), so no reader and no paint sees a 1-frame jump. What
    // a frame of the reveal brings, the reader's hand off the view, is made up for
    // once, in that frame's pass, or ahead of whoever reads the view before it.
    let mutationObserver: MutationObserver | null = null;
    let mutationObserving = false;
    let hiddenPendingRaf = 0;
    /** Whether `record` tells of the list's own writes: the heights of the spacers and of the band's rest, and what a row's
     *  box and the status line it ends in are given to end on whole device pixels. */
    const isOwnWrite = ({ target, type, attributeName }: MutationRecord): boolean => {
      if (target === space || target === topSpacerRef.current || target === bottomSpacerRef.current) return true;
      if (type !== 'attributes') return false;
      const { classList } = target as HTMLElement;
      return (
        classList.contains('transcript-virtual-row') ||
        (attributeName === 'style' && (classList.contains('response-footer') || classList.contains(BAND_REST)))
      );
    };
    /** Adds the rows `records` tell of a change in to those still to be measured, and names them; undefined when nothing
     *  but the list's own writes changed. */
    const noteChanges = (records: readonly MutationRecord[]): readonly Element[] | undefined => {
      let told: Set<Element> | undefined;
      let last: Node | null = null;
      for (const record of records) {
        if (isOwnWrite(record)) continue;
        told ??= new Set();
        if (record.target === last) continue;
        last = record.target;
        const row = rowOfNode(last);
        if (!row) continue;
        told.add(row);
        changedRowsRef.current.add(row);
      }
      return told && [...told];
    };
    const settleChanges = () => {
      const held = hasScrollGestureRef.current() || hasTouchScrollRef.current();
      if (held || !placesAhead() || root.style.visibility === 'hidden') settleNow();
      else settleWaits = true;
    };
    const settleNow = () => {
      settleWaits = false;
      if (!shownRef.current || !laidOutRef.current) return;
      // Behind the entry cover, ResizeObserver batches landing markdown row changes in one frame. What it does not tell
      // of (a row as tall as its placeholder was, or taller by less than it reports) is read in the next, once: a cover
      // whose layout is still pending waits for it, and a row may have changed under one that is ready.
      if (observer && root.style.visibility === 'hidden') {
        if (!hiddenPendingRaf) {
          hiddenPendingRaf = window.requestAnimationFrame(() => {
            hiddenPendingRaf = 0;
            if (!shownRef.current || !laidOutRef.current || !root.isConnected) return;
            // Skip only while a newer rows render is still uncommitted (its commit layout effect will settle).
            if (rowsRef.current !== prevRowsRef.current) return;
            readChangedRows();
            latestViewportHandlers.current.takeEntryRows();
          });
        }
        return;
      }
      const h = latestViewportHandlers.current;
      if (h.pendingPlace) return;
      if (!root.isConnected || lastHeightRef.current <= 0) return;
      if (followingRef.current && heldEndRef.current) return;
      const released = followingRef.current && h.releaseEndedStreamingFloors();
      const resized = h.sizeChangedRows();
      if (resized) h.applySpacers();
      // Rows all as tall as they were leave the end where it was.
      if (followingRef.current) {
        if (resized || released || changedRowsRef.current.size > 0) h.pinEndNow(true, true);
      } else h.compensateReadingAnchor();
      if (resized) h.commitWindowIfChanged(-1, true);
      h.landPressedLine();
    };
    /** Reads the changed rows whole, and keeps the end or the reader's place over what they moved. */
    const readChangedRows = () => {
      const h = latestViewportHandlers.current;
      const resized = h.measureMountedRows(false);
      h.applySpacers();
      if (followingRef.current) h.pinEndNow(false, true);
      else if (!h.pendingPlace) h.compensateReadingAnchor();
      if (resized) h.commitWindowIfChanged(-1, true);
      h.syncLayoutReadiness();
    };
    if (typeof MutationObserver === 'function') {
      mutationObserver = new MutationObserver((records) => {
        if (noteChanges(records) || root.style.visibility === 'hidden') settleChanges();
      });
    }
    // What no change in the rows tells of, and a resize only when it is large enough: another font come in, an image
    // loaded, a screen of another pixel ratio, on which every row ends on another pixel.
    const rowsMayHaveMoved = () => {
      for (const el of rowElementsRef.current.values()) changedRowsRef.current.add(el);
      if (shownRef.current && laidOutRef.current && root.isConnected) readChangedRows();
    };
    const onLoad = ({ target }: Event) => {
      const row = rowOfNode(target as Node);
      if (!row) return;
      changedRowsRef.current.add(row);
      if (shownRef.current && laidOutRef.current && root.isConnected) readChangedRows();
    };
    space.addEventListener('load', onLoad, true);
    const { fonts } = root.ownerDocument;
    fonts?.addEventListener?.('loadingdone', rowsMayHaveMoved);
    // Heard as the ratio itself: a window that goes to another screen may keep its size. A query tells of one ratio left.
    let ratioLeft: MediaQueryList | undefined;
    const onRatio = () => {
      watchRatio();
      rowsMayHaveMoved();
    };
    const watchRatio = () => {
      ratioLeft?.removeEventListener?.('change', onRatio);
      ratioLeft = window.matchMedia?.(`(resolution: ${window.devicePixelRatio}dppx)`);
      ratioLeft?.addEventListener?.('change', onRatio);
    };
    watchRatio();
    const syncMutationObserver = () => {
      if (!mutationObserver) return;
      const shouldObserve = shownRef.current;
      if (shouldObserve && !mutationObserving) {
        mutationObserver.observe(space, {
          childList: true,
          subtree: true,
          characterData: true,
          attributes: true,
          attributeFilter: [
            'style',
            'class',
            'hidden',
            'open',
            'data-transcript-pending',
            'data-disclosure-animating',
            ...ROW_STEP_ATTRIBUTES,
          ],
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
      const layoutWidth = transcriptRowsWidth(root) || viewRect.width;
      if (layoutWidth > 0 || viewHeight > 0) {
        laidOutRef.current = true;
        const initialEstimateMismatch =
          lastWidthRef.current === 0 &&
          timelineWidth.current > 0 &&
          Math.abs(layoutWidth - timelineWidth.current) >= 0.5;
        if (lastWidthRef.current === 0) {
          h.reconcileInitialWidthCache(layoutWidth);
        }
        h.readScrollInset(true);
        lastWidthRef.current = layoutWidth;
        lastHeightRef.current = viewHeight;
        timelineWidth.current = layoutWidth;
        if (initialEstimateMismatch) {
          h.clearHeldEstimates();
          model.invalidateEstimates();
        }
        const takeDockInset = h.readDockInset();
        h.measureMountedRows();
        takeDockInset();
        h.applySpacers();
        if (followingRef.current) h.pinEndNow(false);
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
      takeChanges: () => (mutationObserver ? (noteChanges(mutationObserver.takeRecords()) ?? []) : undefined),
      dropOwnWrites: () => {
        mutationObserver?.takeRecords();
      },
      settleWaiting,
      settleLeft: (rows) =>
        queueMicrotask(() => {
          if (rows.some((row) => row.isConnected && changedRowsRef.current.has(row))) settleChanges();
        }),
      release: () => {
        settleReader?.disconnect();
        settleWaits = false;
        if (hiddenPendingRaf) {
          window.cancelAnimationFrame(hiddenPendingRaf);
          hiddenPendingRaf = 0;
        }
        observer?.disconnect();
        if (rowObserverRef.current === observer) rowObserverRef.current = null;
        mutationObserver?.disconnect();
        mutationObserving = false;
        space.removeEventListener('load', onLoad, true);
        fonts?.removeEventListener?.('loadingdone', rowsMayHaveMoved);
        ratioLeft?.removeEventListener?.('change', onRatio);
        root.removeEventListener('scroll', onScroll);
        releaseDisclosureAnchor();
        forgetScrolledReach(root);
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
  // biome-ignore lint/correctness/useExhaustiveDependencies: the viewport is read when the end is asked for, not bound
  useLayoutEffect(() => {
    const scrollToEnd = () => {
      excuseScrollJump(viewport.current, 'jump-to-end');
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
      viewportBindingRef.current?.settleWaiting();
      const wasFollowing = followingRef.current;
      anchorOverride.current = bottom;
      followingRef.current = bottom;
      heldEndRef.current = !bottom && held;
      readerAboveRef.current = false;
      const space = spacer.current;
      if (space) {
        if (heldEndRef.current) {
          heldContentFloorRef.current = Math.max(0, space.offsetHeight - bottomInset.current);
          space.style.minHeight = `${heldContentFloorRef.current + bottomInset.current}px`;
        } else {
          heldContentFloorRef.current = 0;
          writeSpaceFloor();
        }
      }
      if (bottom && !wasFollowing) {
        scrollClampedTopRef.current = null;
        anchorRef.current = [];
        requestEndPin();
      } else if (!bottom) {
        scrollClampedTopRef.current = null;
        if (!held && !answerStartRef.current?.yielded) answerStartRef.current = null;
        cancelEndPin();
        endGlide.forget();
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
  }, [
    cancelEndPin,
    captureLiveAnchor,
    clearAllStreamingShrinkHolds,
    endGlide,
    requestEndPin,
    setAnchorBottomRef,
    writeSpaceFloor,
  ]);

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

  const scrollJumpLog = useScrollJumpLogEnabled();
  useEffect(() => {
    const root = viewport.current;
    if (!scrollJumpLog || !root) return undefined;
    return watchScrollJumps(root, {
      sessionKey: () => sessionKey,
      following: () => followingRef.current,
      readerInput: () => hasScrollGestureRef.current(),
    });
  }, [scrollJumpLog, sessionKey, viewport]);

  const bindSpacer = useCallback(
    (node: HTMLDivElement | null) => {
      spacer.current = node;
      content.current = node;
      if (node && !node.hasAttribute('data-flow-layout')) {
        node.setAttribute('data-flow-layout', 'pending');
      }
      if (node && !node.hasAttribute(TRANSCRIPT_ENTRY_LAYOUT_ATTRIBUTE)) {
        node.setAttribute(TRANSCRIPT_ENTRY_LAYOUT_ATTRIBUTE, 'pending');
      }
    },
    [content]
  );

  // A leaving row not on the page, or not easing shut once its commit has laid out, has nothing to ease: it goes now.
  useLayoutEffect(() => {
    for (const key of leaving) {
      const el = rowElementsRef.current.get(key);
      if (!el?.isConnected || !el.hasAttribute('data-disclosure-animating')) leave(key);
    }
  }, [leaving, leave]);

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
            // A body still to parse draws nothing: its row is as tall as the list counts it from the first layout on. A
            // page shorter than that for one read has the browser move a view near its end.
            const index = Number(node.dataset.index);
            const held = rowsRef.current[index]?.key === key ? model.sizeAt(index) : (model.measuredSize(key) ?? 0);
            if (held > 0 && !node.style.getPropertyValue('--transcript-measured-height')) {
              node.style.setProperty('--transcript-measured-height', `${held}px`);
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

  readAheadRef.current = useMarkdownPrefetch(
    rows,
    shown && renderWindow.visibleStart >= 0 ? renderWindow.visibleStart : -1,
    renderWindow.visibleEnd
  );

  // Single ascending keyed array combining in-flow and pinned-outside rows so active
  // rows never unmount/remount when crossing the overscan boundary.
  const mountedRows = mountedFlowRows(renderWindow, rows.length);

  const topSpacerHeight = topRoom(renderWindow);
  const bottomSpacerHeight = bottomRoom(renderWindow);

  const entryRows =
    !laidOutRef.current || viewport.current?.style.visibility === 'hidden' ? entryRowsRef.current : null;
  return (
    <div className="transcript-virtual-space" ref={bindSpacer}>
      <FocusLetGo space={spacer} stays={(key) => mountedRows.some(({ index }) => String(rows[index]?.key) === key)} />
      <div className="transcript-virtual-column" ref={columnRef} aria-hidden="true" />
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
            return renderFlowRow(
              index,
              rows,
              bindRowElement,
              rowNodes,
              isOffscreen,
              parseMode,
              pinnedOutside,
              waiting,
              key !== undefined && key === bandTaker?.key ? bandHeight : undefined,
              key !== undefined && key === bandTaker?.key,
              key !== undefined && leaving.has(key) ? () => leave(key) : undefined
            );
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
