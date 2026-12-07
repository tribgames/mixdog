import { type MutableRefObject, useEffect, useLayoutEffect } from 'react';
import type { createTranscriptEndPin } from './transcript-end-pin';
import { SCROLL_END_THRESHOLD_PX, type TranscriptVirtualizer } from './transcript-list-geometry';
import { rememberTranscriptVirtualMeasurements } from './transcript-virtual-cache';
import type { TranscriptRowModel } from './transcript-rows';
import { attachTranscriptSelectionDrag, type TranscriptSelectionPin } from './transcript-selection-drag';
import { useSurfaceActive } from './surface-activity';

/** On leave, lands held and gesture-deferred sizes and remembers the
 *  measurements. */
export function useRememberVirtualMeasurements({
  sessionKey,
  viewport,
  virtualizerRef,
  flushDeferredResizes,
  settleHeldShrinks,
}: {
  sessionKey: string;
  viewport: { readonly current: HTMLDivElement | null };
  virtualizerRef: MutableRefObject<TranscriptVirtualizer>;
  flushDeferredResizes: () => void;
  settleHeldShrinks: (force?: boolean) => void;
}) {
  // biome-ignore lint/correctness/useExhaustiveDependencies: viewport is an intentional re-run trigger (the snapshot is taken when the pane element changes); the virtualizer is read through its ref
  useLayoutEffect(
    () => () => {
      settleHeldShrinks(true);
      flushDeferredResizes();
      rememberTranscriptVirtualMeasurements(sessionKey, virtualizerRef.current.takeSnapshot());
    },
    [flushDeferredResizes, settleHeldShrinks, sessionKey, viewport]
  );
}

/** Publishes the end-pin scroll and the immediate anchor flip to the parent. */
export function useTranscriptHandles({
  endPin,
  scrollToEndRef,
  setAnchorBottomRef,
  virtualizerRef,
  anchorOverride,
  settleHeldShrinks,
  holdEndExtent,
}: {
  endPin: ReturnType<typeof createTranscriptEndPin>;
  scrollToEndRef: MutableRefObject<(behavior?: ScrollBehavior) => void>;
  setAnchorBottomRef?: MutableRefObject<(bottom: boolean, held?: boolean) => void>;
  virtualizerRef: MutableRefObject<TranscriptVirtualizer>;
  anchorOverride: MutableRefObject<boolean | null>;
  settleHeldShrinks: () => void;
  holdEndExtent: (held: boolean) => void;
}) {
  useLayoutEffect(() => {
    const scrollToEnd = () => {
      endPin.request();
    };
    scrollToEndRef.current = scrollToEnd;
    return () => {
      if (scrollToEndRef.current === scrollToEnd) {
        scrollToEndRef.current = () => {};
      }
    };
  }, [endPin, scrollToEndRef]);

  useLayoutEffect(() => {
    if (!setAnchorBottomRef) return undefined;
    // `held`: the end is not kept only because a selection or the scrollbar thumb holds it; follow is still on.
    const setAnchorBottom = (bottom: boolean, held = false) => {
      anchorOverride.current = bottom;
      const instance = virtualizerRef.current;
      const anchorTo = bottom ? 'end' : 'start';
      const takenBack = bottom && instance.options.anchorTo !== 'end';
      if (
        instance.options.anchorTo !== anchorTo ||
        instance.options.followOnAppend !== bottom ||
        instance.options.scrollEndThreshold !== SCROLL_END_THRESHOLD_PX
      ) {
        instance.setOptions({
          ...instance.options,
          anchorTo,
          followOnAppend: bottom,
          scrollEndThreshold: SCROLL_END_THRESHOLD_PX,
        });
      }
      // Held at the end, the extent keeps the view: a shrink waits rather than drop it under the reader.
      holdEndExtent(!bottom && held);
      // Follow taken back where the view may not stand at the end (the place it was opened at let go, the end moved
      // while a selection held it): the list lands the end it keeps from now on, with the shrinks the hold kept.
      if (takenBack) {
        settleHeldShrinks();
        endPin.request();
      }
      // Released, a slot held for the followed tail is the reader's geometry now: clear any queued end-pin and stale
      // target immediately, and land held shrinks in this same task rather than waiting for the next render.
      if (!bottom) {
        endPin.cancel();
        if (!held) settleHeldShrinks();
      }
    };
    setAnchorBottomRef.current = setAnchorBottom;
    return () => {
      if (setAnchorBottomRef.current === setAnchorBottom) {
        setAnchorBottomRef.current = () => {};
      }
    };
  }, [setAnchorBottomRef, anchorOverride, virtualizerRef, settleHeldShrinks, holdEndExtent, endPin]);
}

/** Chromium owns the drag range; transcript-selection-drag.ts only pins the
 *  rows it spans and reports native autoscroll to the follow hook. */
export function useSelectionDrag({
  viewport,
  sessionKey,
  rowsRef,
  setSelectionPin,
  onSelectionAutoScroll,
  onSelectionHold,
}: {
  viewport: { readonly current: HTMLDivElement | null };
  sessionKey: string;
  rowsRef: MutableRefObject<readonly TranscriptRowModel[]>;
  setSelectionPin: (next: TranscriptSelectionPin | null) => void;
  onSelectionAutoScroll(delta: number): void;
  /** A selection covers transcript text (true), or no longer does (false). */
  onSelectionHold(held: boolean): void;
}) {
  // An off-screen transcript (retained or parked conversation) watches no
  // document pointer or selection: every selection made in the shown one
  // would otherwise make it read the document's Selection (a forced layout).
  const surfaceActive = useSurfaceActive();
  // biome-ignore lint/correctness/useExhaustiveDependencies: sessionKey is an intentional re-attach trigger per session; rowsRef is read through its ref
  useEffect(() => {
    const root = viewport.current;
    if (!root || !surfaceActive) return undefined;
    return attachTranscriptSelectionDrag({
      root,
      rowKeyAt: (index) => rowsRef.current[index]?.key,
      setPin: setSelectionPin,
      onAutoScroll: onSelectionAutoScroll,
      onHold: onSelectionHold,
    });
  }, [onSelectionAutoScroll, onSelectionHold, sessionKey, setSelectionPin, surfaceActive, viewport]);
}
