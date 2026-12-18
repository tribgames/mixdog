import { useCallback, useEffect, useRef, useState, type MutableRefObject, type RefObject } from 'react';
import { logTranscriptScroll, transcriptScrollDiagnosticsEnabled } from './transcript-scroll-diagnostics';
import {
  GESTURE_WINDOW_MS,
  READER_SCROLL_IDLE_MS,
  classifyScrollKey,
  type GestureScroller,
  gestureScroller,
  keyUpRecent,
  liftLeftAboveEnd,
  pressOnScrollbar,
  scrollerTakes,
  touchLiftNeedsJudgement,
  wheelIsVerticalScroll,
  reportRearm,
  reportRelease,
  type ReleaseObservation,
  type WheelLike,
  type PointerLike,
  type TouchLike,
  normalizeWheelDelta,
  scrollMetrics,
  distanceFromBottom,
  standsAtEnd,
  END_TOLERANCE_PX,
  transcriptScrollDeviation,
} from './transcript-follow-rules';
import { TRANSCRIPT_DISCLOSURE_TOGGLE_EVENT, type TranscriptDisclosureToggle } from './transcript-disclosure-toggle';
import { useSurfaceActive } from './surface-activity';
import { owedReaderPlace, pendingReaderPlace, useReaderPane } from './transcript-list-reader-place';
import { useFollowContentObserver } from './use-follow-content-observer';
import { useJumpButtonState, useJumpPin } from './use-follow-jump';
import { useProgrammaticWrites } from './use-follow-programmatic';
import { useFollowScrollJudge, useScrollBaselines } from './use-follow-scroll';
import { useFollowSignals } from './use-follow-signals';
import { type TouchContacts, useFollowTouch } from './use-follow-touch';
export {
  registerTranscriptScrollGeometry,
  transcriptScrollExtent,
  transcriptScrollPosition,
} from './transcript-follow-rules';
export {
  TRANSCRIPT_OVERFLOW_ANCHOR,
  atWrittenOffset,
  classifyScrollKey,
  jumpButtonVisible,
  judgeScrollEvent,
  pressOnScrollbar,
  touchScrollLatchOpen,
  boundaryGestureReached,
  transcriptScrollGeometryRegistered,
} from './transcript-follow-rules';

interface TranscriptFollow {
  /** The end is kept: follow is on and no selection holds it. */
  following: boolean;
  /** Follow is on: the reader has not scrolled away (a selection may hold the end meanwhile). */
  followingRef: RefObject<boolean>;
  showJump: boolean;
  hasScrollGesture(): boolean;
  /** A touch drag that moved the transcript, from finger down through its fling. */
  hasTouchScroll(): boolean;
  /** A wheel scroll through its native ramp, or (iOS WebKit only) a touch
   *  scroll through its fling: the list holds measured-size corrections off
   *  scrollTop until it ends. */
  holdsScrollCorrections(): boolean;
  /** The touch half of holdsScrollCorrections: such a hold lands early once
   *  the logical offset reaches the real top (a wheel ramp's holds until the
   *  ramp ends). */
  touchHoldsCorrections(): boolean;
  handleScroll(): void;
  handleWheel(event: WheelLike): void;
  handlePointerDown(event: PointerLike): void;
  handlePointerUp(): void;
  handleSelectionAutoScroll(delta: number): void;
  /** A selection in the transcript began (true) or collapsed or left it (false). */
  handleSelectionHold(held: boolean): void;
  handleTouchStart(event: TouchLike & TouchContacts): void;
  handleTouchMove(event: TouchLike): void;
  /** A touchend or touchcancel: the touch ends with the last contact that started on the transcript. */
  handleTouchEnd(event: TouchContacts): void;
  handleInteraction(): void;
  handleKeyDown(event: { key: string }): void;
  pause(): void;
  resume(): void;
  arm(): void;
  /** Whether newer history rows lie below the rendered stretch (its bottom is not the live end). */
  setHasNewer(hasNewer: boolean): void;
  /** Reported by the virtual timeline for every offset IT writes. */
  markProgrammaticScroll(top: number, intended?: number): void;
}

/** A row's laid-out height; nothing once it left the page. */
function rowHeight(row: Element): number {
  return row.isConnected ? row.getBoundingClientRect().height : 0;
}

/** Calls `onRelease` once: at the first pointerup, pointercancel, primary-button mouseup, contextmenu, dragend,
 *  returning pointer move without the primary button held, or window blur. Returns what stops listening unheard. */
function awaitPointerRelease(onRelease: () => void): () => void {
  const types = ['pointerup', 'pointercancel', 'mouseup', 'contextmenu', 'dragend', 'pointermove', 'mousemove'];
  const unlisten = (): void => {
    for (const type of types) window.removeEventListener(type, heard, true);
    window.removeEventListener('blur', heard);
  };
  const heard = (event: Event): void => {
    if (
      (event.type === 'mouseup' || event.type === 'pointerup') &&
      typeof (event as MouseEvent).button === 'number' &&
      (event as MouseEvent).button !== 0
    ) {
      return;
    }
    if (event.type === 'pointermove' || event.type === 'mousemove') {
      if ((event as PointerEvent).pointerType === 'touch') return;
      const buttons = (event as MouseEvent).buttons;
      if (typeof buttons !== 'number' || (buttons & 1) === 1) return;
    }
    unlisten();
    onRelease();
  };
  for (const type of types) window.addEventListener(type, heard, true);
  window.addEventListener('blur', heard);
  return unlisten;
}

/** A wheel's ramp and its run of notches: whether its native scroll is still moving, and which notches the transcript
 *  takes. */
function useFollowWheel({
  markGesture,
  signals,
  followingRef,
}: {
  markGesture: () => void;
  signals: ReturnType<typeof useFollowSignals>['signals'];
  followingRef: MutableRefObject<boolean>;
}) {
  // A wheel that reached the transcript, and the last scroll of its ramp.
  const wheelAt = useRef(0);
  const wheelMotionAt = useRef(0);
  // The run of notches a wheel is turning: its last notch and the scroller its first one reached.
  const wheelRun = useRef<{ at: number; scroller: GestureScroller }>({ at: 0, scroller: null });
  // A scrollTop write cancels Chromium's wheel-scroll animation, so a wheel ramp holds measured-size corrections until its scroll events go quiet.
  const wheelScrolling = useCallback(() => {
    const wheel = wheelAt.current;
    if (!wheel) return false;
    if (Date.now() - Math.max(wheel, wheelMotionAt.current) < GESTURE_WINDOW_MS) return true;
    wheelAt.current = 0;
    return false;
  }, []);
  const handleWheel = useCallback(
    (event: WheelLike) => {
      if (!wheelIsVerticalScroll(event)) return;
      const root = event.currentTarget;
      const delta = normalizeWheelDelta(event);
      if (!delta) return;
      // A notch within the gesture window of the last one continues its run, latched to the scroller its first notch
      // reached. A scroller inside the transcript that takes the notch moves; the transcript does not.
      const run = wheelRun.current;
      const now = Date.now();
      if (now - run.at >= GESTURE_WINDOW_MS) run.scroller = gestureScroller(root, event.target);
      run.at = now;
      if (scrollerTakes(run.scroller, delta)) return;
      if (delta > 0) {
        signals.current.wheelUpAt = 0;
        // A notch down at the kept end moves nothing: the end goes on being kept.
        if (followingRef.current) return;
      } else {
        // The notch vouches for the scroll it makes; that scroll, once it moves the view off the end, lets go.
        signals.current.wheelUpAt = now;
      }
      markGesture();
      wheelAt.current = now;
      wheelMotionAt.current = 0;
    },
    [followingRef, markGesture, signals]
  );
  return { wheelAt, wheelMotionAt, wheelScrolling, handleWheel };
}

export function useTranscriptFollow({
  viewport,
  content,
  sessionKey,
  contentMounted = true,
  setAnchorBottomRef,
  scrollToEndRef,
}: {
  viewport: RefObject<HTMLDivElement | null>;
  content: RefObject<HTMLDivElement | null>;
  sessionKey: string;
  /** The timeline mounts only once its rows can be rendered for real, so the
   *  content observer has to re-attach when that mount finally happens. */
  contentMounted?: boolean;
  /** Flips the virtual timeline's bottom anchor in the SAME task as the
   *  reader's intent. React state reaches the timeline a render later, and the
   *  core's end anchor rolls back every frame it still owns — a wheel notch
   *  inside the core's end band was reversed before the release could land. */
  setAnchorBottomRef?: MutableRefObject<(bottom: boolean, held?: boolean) => void>;
  /** Bottom correction requests cross this boundary; the hook never writes
   *  scrollTop itself. TranscriptList resolves them through virtual-core. */
  scrollToEndRef?: MutableRefObject<(behavior?: ScrollBehavior) => void>;
}): TranscriptFollow {
  const [following, setFollowing] = useState(true);
  const followingRef = useRef(true);
  const gestureAt = useRef(0);
  const readerMotionAt = useRef(0);
  const { lastTop, lastNativeTop, lastExtent, keptTop, reseedBaselines } = useScrollBaselines();
  const {
    markProgrammaticScroll: markWrite,
    attributeScroll,
    settleWrites,
    lastWriteAt,
    forgetWrites,
  } = useProgrammaticWrites();
  // A write while following is where follow holds the view from now on: what the reader moves before the write's
  // own scroll event is judged from there, its direction too.
  const markProgrammaticScroll = useCallback(
    (top: number, intended?: number) => {
      markWrite(top, intended);
      if (!followingRef.current) return;
      const element = viewport.current;
      lastNativeTop.current = top;
      lastTop.current = top + (element ? transcriptScrollDeviation(element) : 0);
      keptTop.current = lastTop.current;
    },
    [keptTop, lastNativeTop, lastTop, markWrite, viewport]
  );
  const { signals, reset: resetSignals } = useFollowSignals();
  const sessionKeyRef = useRef(sessionKey);
  sessionKeyRef.current = sessionKey;
  // The session whose transcript holds a selection: it holds follow, writing no end under the text being selected. A
  // session entered starts with none.
  const heldSession = useRef<string | null>(null);
  const selectionHolds = useCallback(() => heldSession.current === sessionKeyRef.current, []);
  // A press on the scrollbar, held from its pointerdown until its pointer release.
  const barPressed = useRef(false);
  const pressHeld = useCallback(() => barPressed.current, []);
  // Disclosures the reader opened while the end was kept: `pending` of them still opening, and each opened row's height
  // when it was opened.
  const disclosureHold = useRef<{ pending: number; rows: Map<Element, number> } | null>(null);
  // Reader toggles whose change has not landed yet (each row's height as the timeline last took it in): a view with
  // follow off they bring to the end takes follow back once they land, not on the way there.
  const togglesLanding = useRef(new Set<{ row: Element; seen: number; released: boolean }>());
  // The rows whose opening took the end out of view and let go of follow (each at its height before): closed again,
  // with nothing of the reader's moving the view since, the end is the reader's again and follow goes on.
  const openedOverEnd = useRef<Map<Element, number> | null>(null);
  const followAfterClose = useRef<() => void>(() => {});
  const endHeld = useCallback(
    () => selectionHolds() || pressHeld() || disclosureHold.current !== null,
    [pressHeld, selectionHolds]
  );
  const settleAtEnd = useRef<() => boolean>(() => false);
  const hasNewerRef = useRef(false);
  const hasNewer = useCallback(() => hasNewerRef.current, []);
  const arrived = useCallback(() => signals.current.arrived, [signals]);
  const session = useCallback(() => sessionKeyRef.current, []);
  const { showJump, scheduleScrollState } = useJumpButtonState({
    followingRef,
    holds: endHeld,
    arrived,
    session,
    atEnd: settleAtEnd,
    hasNewer,
  });
  const setHasNewer = useCallback(
    (next: boolean) => {
      if (hasNewerRef.current === next) return;
      hasNewerRef.current = next;
      if (next) {
        signals.current.arrived = false;
        signals.current.heldArrival = false;
        signals.current.arrivedTop = null;
      }
      if (viewport.current) scheduleScrollState(viewport.current);
    },
    [scheduleScrollState, signals, viewport]
  );
  const { cancelJumpPin, startJumpPin } = useJumpPin({ viewport, followingRef, scrollToEndRef });
  const publish = useCallback(
    (next: boolean) => {
      const heldForDisclosure = disclosureHold.current !== null;
      disclosureHold.current = null;
      openedOverEnd.current = null;
      followingRef.current = next;
      // Follow taken back clears prior arrival and stale upward-input windows so a
      // pre-rearm wheel/key/touch timestamp cannot immediately unpin on a clamp.
      if (next) {
        signals.current.arrived = false;
        signals.current.heldArrival = false;
        signals.current.arrivedTop = null;
        signals.current.wheelUpAt = 0;
        signals.current.keyUpAt = 0;
        signals.current.touchEndUpAt = 0;
        signals.current.selectUp = false;
        signals.current.barPressed = false;
      }
      // The timeline anchor is part of the same decision, not a consequence of
      // the re-render that follows it. A held selection or scrollbar press keeps the end unwritten, and follow says so with it.
      const kept = next && !endHeld();
      // A disclosure already released the end and chose its row. Releasing again would replace that anchor.
      if (next || !heldForDisclosure) setAnchorBottomRef?.current?.(kept, next && !kept);
      setFollowing((current) => (current === kept ? current : kept));
      // The jump control follows the pinned flag.
      if (viewport.current) scheduleScrollState(viewport.current);
    },
    [endHeld, scheduleScrollState, setAnchorBottomRef, signals, viewport]
  );

  /** The jump owns the viewport only until the reader asks for it back. */
  const markGesture = useCallback(() => {
    cancelJumpPin();
    const now = Date.now();
    gestureAt.current = now;
    readerMotionAt.current = now;
  }, [cancelJumpPin]);

  const hasGesture = useCallback(() => Date.now() - gestureAt.current < GESTURE_WINDOW_MS, []);
  const { wheelAt, wheelMotionAt, wheelScrolling, handleWheel } = useFollowWheel({
    markGesture,
    signals,
    followingRef,
  });
  // A scroll key or the scrollbar moves the viewport natively too: a scrollTop write under it fights a key's smooth
  // scroll and a dragged thumb, so corrections are held through it as through a wheel ramp, until its scrolls go quiet.
  const nativeAt = useRef(0);
  const nativeMotionAt = useRef(0);
  // The scroll judge, built further down (it needs the touch hook); a press's release reaches it through this.
  const judgeRef = useRef<() => void>(() => {});
  const nativeScrolling = useCallback(() => {
    if (pressHeld()) return true;
    const started = nativeAt.current;
    if (!started) return false;
    if (Date.now() - Math.max(started, nativeMotionAt.current) < GESTURE_WINDOW_MS) return true;
    nativeAt.current = 0;
    return false;
  }, [pressHeld]);
  const scrollToBottom = useCallback(
    (force: boolean) => {
      const element = viewport.current;
      if (!element) return;
      if (force && !followingRef.current) publish(true);
      if (!force && (!followingRef.current || endHeld())) return;
      const metrics = scrollMetrics(element);
      if (distanceFromBottom(metrics) < 2) return;
      if (transcriptScrollDiagnosticsEnabled()) {
        logTranscriptScroll('follow-request', {
          force,
          top: metrics.top,
          distance: distanceFromBottom(metrics),
        });
      }
      scrollToEndRef?.current?.('auto');
    },
    [endHeld, publish, scrollToEndRef, viewport]
  );
  const restore = useCallback(() => scrollToBottom(false), [scrollToBottom]);
  // A press is held until its pointer is released, wherever that is: a drag that began on the scrollbar ends over the
  // composer or outside the window, where the viewport hears no pointerup.
  const releasePress = useRef<() => void>(() => undefined);
  const forgetPress = useRef<() => void>(() => undefined);
  const holdPress = useCallback(() => {
    // A new press takes the place of one whose release never came.
    forgetPress.current();
    const wasHeld = endHeld();
    barPressed.current = true;
    nativeAt.current = Date.now();
    nativeMotionAt.current = 0;
    if (followingRef.current && !wasHeld) {
      setAnchorBottomRef?.current?.(false, true);
      setFollowing(false);
      if (viewport.current) scheduleScrollState(viewport.current);
    }
    const forget = (): void => {
      unlisten();
      releasePress.current = () => undefined;
      forgetPress.current = () => undefined;
    };
    const release = (): void => {
      forget();
      if (!barPressed.current) return;
      const wasArmed = followingRef.current;
      // Judge any pending native scrollTop displacement while the press still vouches for it,
      // so a quick drag up released before its scroll event turns follow off instead of restoring.
      judgeRef.current();
      const heldBefore = endHeld();
      barPressed.current = false;
      signals.current.barPressed = false;
      nativeAt.current = Date.now();
      nativeMotionAt.current = 0;
      // A thumb let go near the end is the reader coming back: judge release without the press in flight.
      judgeRef.current();
      if (wasArmed && followingRef.current && heldBefore && !endHeld()) {
        nativeAt.current = 0;
        setAnchorBottomRef?.current?.(true);
        setFollowing(true);
        restore();
        if (viewport.current) scheduleScrollState(viewport.current);
      }
    };
    const unlisten = awaitPointerRelease(release);
    releasePress.current = release;
    forgetPress.current = forget;
  }, [endHeld, restore, scheduleScrollState, setAnchorBottomRef, signals, viewport]);
  useEffect(() => () => releasePress.current(), []);
  const markReaderMotion = useCallback(() => {
    const now = Date.now();
    openedOverEnd.current = null;
    readerMotionAt.current = now;
    if (wheelScrolling()) wheelMotionAt.current = now;
    if (nativeScrolling()) nativeMotionAt.current = now;
  }, [nativeScrolling, wheelMotionAt, wheelScrolling]);

  const stop = useCallback(
    (reason = 'gesture', previousTop = 0, observed?: ReleaseObservation) => {
      const element = viewport.current;
      if (!element || !followingRef.current) return;
      reportRelease(reason, scrollMetrics(element), previousTop, observed);
      publish(false);
    },
    [publish, viewport]
  );

  const pause = useCallback(() => stop('pause'), [stop]);

  // A disclosure opened at the kept end keeps its place on screen: the end is not kept while it opens. The room the
  // opened rows themselves took pushes the end out of view and lets go of follow where the view stands; anything else
  // growing meanwhile (a streaming reply) does not, and with every row landed without taking room follow goes on.
  const settleDisclosure = useCallback(
    (landed: boolean) => {
      const hold = disclosureHold.current;
      if (!hold) return;
      let grown = 0;
      for (const [row, height] of hold.rows) {
        if (row.isConnected) grown += rowHeight(row) - height;
      }
      if (grown > END_TOLERANCE_PX) {
        const rows = hold.rows;
        stop('disclosure');
        if (!followingRef.current) openedOverEnd.current = rows;
        return;
      }
      if (!landed || hold.pending > 0) return;
      disclosureHold.current = null;
      if (endHeld()) return;
      setAnchorBottomRef?.current?.(true);
      setFollowing(true);
      restore();
      if (viewport.current) scheduleScrollState(viewport.current);
    },
    [endHeld, restore, scheduleScrollState, setAnchorBottomRef, stop, viewport]
  );
  const contentResized = useRef<() => void>(() => {});
  contentResized.current = () => {
    for (const toggle of togglesLanding.current) {
      toggle.seen = rowHeight(toggle.row);
      if (toggle.released) togglesLanding.current.delete(toggle);
    }
    settleDisclosure(false);
    followAfterClose.current();
  };
  // biome-ignore lint/correctness/useExhaustiveDependencies: contentMounted and sessionKey are re-attach triggers
  useEffect(() => {
    const element = viewport.current;
    if (!element) return undefined;
    const holdForToggle = (event: Event) => {
      const toggle = (event as CustomEvent<TranscriptDisclosureToggle>).detail;
      const row = event.target;
      if (!(row instanceof Element)) return;
      const landing = { row, seen: rowHeight(row), released: false };
      togglesLanding.current.add(landing);
      // Another row opened meanwhile holds the reader's place as the first did.
      if (toggle.opening && openedOverEnd.current && !openedOverEnd.current.has(row)) {
        openedOverEnd.current.set(row, landing.seen);
      }
      // A closing at the kept end is followed as it is: the end it keeps is where the closed row leaves the view.
      let hold = toggle.opening ? disclosureHold.current : null;
      if (toggle.opening && !hold && followingRef.current && !endHeld()) {
        hold = { pending: 0, rows: new Map() };
        disclosureHold.current = hold;
        setAnchorBottomRef?.current?.(false);
        setFollowing(false);
        scheduleScrollState(element);
      }
      const held = hold;
      if (held) {
        if (!held.rows.has(row)) held.rows.set(row, landing.seen);
        held.pending += 1;
      }
      toggle.release = () => {
        // Landed once the timeline has taken in the row's last size: a change it has not seen yet lands with the
        // resize that brings it.
        landing.released = true;
        if (!row.isConnected || rowHeight(row) === landing.seen) togglesLanding.current.delete(landing);
        if (held && disclosureHold.current === held) {
          held.pending -= 1;
          settleDisclosure(true);
        }
        if (!toggle.opening) followAfterClose.current();
        if (viewport.current) scheduleScrollState(viewport.current);
      };
    };
    element.addEventListener(TRANSCRIPT_DISCLOSURE_TOGGLE_EVENT, holdForToggle);
    return () => element.removeEventListener(TRANSCRIPT_DISCLOSURE_TOGGLE_EVENT, holdForToggle);
  }, [contentMounted, endHeld, scheduleScrollState, sessionKey, setAnchorBottomRef, settleDisclosure, viewport]);

  // A finger lift judges the scroll it ended; the judge is built after the
  // touch hook (it needs the finger), so the lift reaches it through a ref.
  const liftRef = useRef<() => void>(() => {});
  const onLift = useCallback(() => liftRef.current(), []);
  const {
    fingerOnGlass,
    hasTouchScroll,
    holdsScrollCorrections: touchOrWheelHolds,
    touchHoldsCorrections,
    noteScroll,
    reset: resetTouch,
    handleTouchStart,
    handleTouchMove,
    handleTouchEnd,
  } = useFollowTouch({ viewport, markGesture, wheelScrolling, signals, lastWriteAt, onLift });

  const holdsScrollCorrections = useCallback(
    () => touchOrWheelHolds() || nativeScrolling(),
    [nativeScrolling, touchOrWheelHolds]
  );

  /** Reader ownership ends the instant the reader asks for the tail. A press still held on the scroller is not ended
   *  here: the thumb dragged to the end and back is one press, and the list writes no offset under it until it lifts. */
  const clearReaderGesture = useCallback(() => {
    gestureAt.current = 0;
    readerMotionAt.current = 0;
    wheelAt.current = 0;
    nativeAt.current = 0;
    resetSignals();
    resetTouch();
  }, [resetSignals, resetTouch, wheelAt]);
  // On a phone the compositor scrolls from the first move past the slop before the main thread handles touchmove.
  const hasReaderScroll = useCallback(
    () =>
      hasGesture() ||
      hasTouchScroll() ||
      fingerOnGlass() ||
      pressHeld() ||
      keyUpRecent({ keyUpAt: signals.current.keyUpAt, now: Date.now() }) ||
      Date.now() - readerMotionAt.current < READER_SCROLL_IDLE_MS,
    [fingerOnGlass, hasGesture, hasTouchScroll, pressHeld, signals]
  );
  const handleSelectionHold = useCallback(
    (held: boolean) => {
      const was = endHeld();
      heldSession.current = held ? sessionKeyRef.current : null;
      const nowHeld = endHeld();
      const element = viewport.current;
      if (element) scheduleScrollState(element);
      if (was === nowHeld || !followingRef.current) return;
      // Output that streamed under a held selection left the view above the end: the click that ends the selection
      // moves nothing, so the view stays there with follow off. A view still at the end goes on following.
      if (!nowHeld && element && !standsAtEnd(scrollMetrics(element))) {
        stop('selection');
        return;
      }
      setAnchorBottomRef?.current?.(!nowHeld, nowHeld);
      setFollowing(!nowHeld);
      if (!nowHeld) restore();
    },
    [endHeld, restore, scheduleScrollState, setAnchorBottomRef, stop, viewport]
  );
  const resetSessionKey = useRef(sessionKey);
  useEffect(() => {
    if (resetSessionKey.current === sessionKey) return;
    resetSessionKey.current = sessionKey;
    // A toggle still landing in the session left holds nothing in the one entered.
    if (disclosureHold.current && followingRef.current) publish(true);
    cancelJumpPin();
    forgetWrites();
    clearReaderGesture();
    reseedBaselines(viewport.current);
  }, [cancelJumpPin, clearReaderGesture, forgetWrites, publish, reseedBaselines, sessionKey, viewport]);
  const publishFromScroll = useCallback(
    (next: boolean) => {
      if (next && hasNewerRef.current) {
        keptTop.current = null;
        return;
      }
      publish(next);
    },
    [keptTop, publish]
  );
  const judge = useFollowScrollJudge({
    keptTop,
    viewport,
    followingRef,
    signals,
    lastTop,
    lastNativeTop,
    lastExtent,
    scheduleScrollState,
    noteScroll,
    attributeScroll,
    settleWrites,
    fingerOnGlass,
    hasTouchScroll,
    hasReaderScroll,
    markReaderMotion,
    publish: publishFromScroll,
    stop,
    restore,
  });
  const judgeScroll = useCallback(
    (scrollEvent: boolean) => {
      judge(scrollEvent);
      if (hasNewerRef.current) {
        signals.current.arrived = false;
        signals.current.heldArrival = false;
        signals.current.arrivedTop = null;
      }
    },
    [judge, signals]
  );
  const handleScroll = useCallback(() => judgeScroll(true), [judgeScroll]);
  judgeRef.current = () => judgeScroll(false);
  liftRef.current = () => {
    const element = viewport.current;
    if (!element) return;
    const state = signals.current;
    const metrics = scrollMetrics(element);
    if (liftLeftAboveEnd({ top: metrics.top, startTop: state.touchStartTop, distance: distanceFromBottom(metrics) })) {
      state.touchEndUpAt = Date.now();
    }
    if (
      touchLiftNeedsJudgement({
        scrolledNatively: state.touchScrolled,
        moved: state.touchMoved,
        top: metrics.top,
        startTop: state.touchStartTop,
        writesSinceStart: lastWriteAt() !== state.touchStartWriteAt,
      })
    ) {
      judgeScroll(false);
    }
    restore();
  };

  // A selection drag's press ends where its pointer is released, wherever that is.
  const selectionPress = useRef<(() => void) | null>(null);
  const handleSelectionAutoScroll = useCallback(
    (delta: number) => {
      if (!Number.isFinite(delta) || delta === 0) return;
      markGesture();
      signals.current.selectUp = delta < 0;
      selectionPress.current ??= awaitPointerRelease(() => {
        selectionPress.current = null;
        signals.current.selectUp = false;
      });
    },
    [markGesture, signals]
  );
  useEffect(() => () => selectionPress.current?.(), []);

  const handleInteraction = useCallback(() => {
    // A click, wherever it lands, leaves follow as it is.
  }, []);

  const handlePointerDown = useCallback(
    (event: PointerLike) => {
      const root = event.currentTarget;
      // A press on the scrollbar's track takes the scroll; one on the scroller's padding is no scroll at all.
      if (pressOnScrollbar(root, event) && (event.button ?? 0) === 0 && event.pointerType !== 'touch') {
        markGesture();
        signals.current.barPressed = true;
        // The press's moves are judged against the extent it began over, whatever the content did before it.
        lastExtent.current = root.clientHeight > 0 ? root.scrollHeight - root.clientHeight : 0;
        holdPress();
      }
    },
    [holdPress, lastExtent, markGesture, signals]
  );

  const handlePointerUp = useCallback(() => {
    releasePress.current();
    signals.current.barPressed = false;
  }, [signals]);

  const handleKeyDown = useCallback(
    (event: {
      key: string;
      shiftKey?: boolean;
      ctrlKey?: boolean;
      altKey?: boolean;
      metaKey?: boolean;
      target?: EventTarget | null;
    }) => {
      const direction = classifyScrollKey(event);
      if (direction === 'none') return;
      // An up key does not release by itself: the scroll it causes does, within the window, and the window keeps the
      // end pin off meanwhile. A down key closes it: the scroll it causes is the reader coming back.
      signals.current.keyUpAt = direction === 'up' ? Date.now() : 0;
      // A key down at the kept end moves nothing: the end goes on being kept.
      if (direction === 'down' && followingRef.current) return;
      markGesture();
      nativeAt.current = Date.now();
      nativeMotionAt.current = 0;
    },
    [markGesture, signals]
  );

  const rearm = useCallback(
    (reason: string) => {
      const element = viewport.current;
      if (element && !followingRef.current) reportRearm(reason, scrollMetrics(element));
      publish(true);
    },
    [publish, viewport]
  );
  const resume = useCallback(() => {
    cancelJumpPin();
    // Before any write: the timeline refuses every end write while a gesture
    // window is open, so the jump has to close that window itself.
    clearReaderGesture();
    // The reader asked for the end: a selection left above it holds nothing.
    heldSession.current = null;
    rearm('jump');
    scrollToBottom(true);
    startJumpPin();
    const element = viewport.current;
    if (element) scheduleScrollState(element);
  }, [cancelJumpPin, clearReaderGesture, rearm, scheduleScrollState, scrollToBottom, startJumpPin, viewport]);
  const arm = useCallback(() => {
    cancelJumpPin();
    clearReaderGesture();
    rearm('arm');
    const element = viewport.current;
    if (element) scheduleScrollState(element);
  }, [cancelJumpPin, clearReaderGesture, rearm, scheduleScrollState, viewport]);

  // Standing at the end is following: with nothing of the reader's in flight (a gesture, a press, a place the pane is
  // being opened at or still owes), a view with follow off that stands at the end takes follow back. A surface off
  // screen waits.
  const pane = useReaderPane();
  const active = useSurfaceActive();
  const activeRef = useRef(active);
  activeRef.current = active;
  settleAtEnd.current = () => {
    if (!activeRef.current || hasNewerRef.current) return false;
    if (
      hasReaderScroll() ||
      pressHeld() ||
      togglesLanding.current.size > 0 ||
      pendingReaderPlace(pane, sessionKeyRef.current) ||
      owedReaderPlace(pane, sessionKeyRef.current)
    ) {
      return true;
    }
    rearm('end');
    // What streamed in while the reader's input ended is the end's now.
    scrollToBottom(false);
    return false;
  };
  followAfterClose.current = () => {
    const rows = openedOverEnd.current;
    if (!rows || followingRef.current || hasNewerRef.current || endHeld() || togglesLanding.current.size > 0) return;
    for (const [row, height] of rows) {
      if (row.isConnected && rowHeight(row) - height > END_TOLERANCE_PX) return;
    }
    rearm('disclosure-closed');
    scrollToBottom(false);
  };
  useEffect(() => {
    if (active && viewport.current) scheduleScrollState(viewport.current);
  }, [active, scheduleScrollState, viewport]);

  useFollowContentObserver({
    viewport,
    content,
    contentMounted,
    sessionKey,
    scheduleScrollState,
    onResize: contentResized,
  });
  return {
    following,
    followingRef,
    showJump,
    hasScrollGesture: hasReaderScroll,
    hasTouchScroll,
    holdsScrollCorrections,
    touchHoldsCorrections,
    handleScroll,
    handleWheel,
    handlePointerDown,
    handlePointerUp,
    handleSelectionAutoScroll,
    handleSelectionHold,
    handleTouchStart,
    handleTouchMove,
    handleTouchEnd,
    handleInteraction,
    handleKeyDown,
    pause,
    resume,
    arm,
    setHasNewer,
    markProgrammaticScroll,
  };
}
