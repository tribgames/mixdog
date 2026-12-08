import { type MutableRefObject, useCallback, useEffect, useRef, useState } from 'react';
import { useSurfaceActive } from './surface-activity';
import type { TranscriptRowModel } from './transcript-rows';
import {
  attachTranscriptSelectionDrag,
  type TranscriptSelectionEndpoint,
  type TranscriptSelectionPin,
} from './transcript-selection-drag';

/** Chromium reconnects a selection range to an unrelated node when an endpoint
 *  unmounts mid-drag, so the selected row span stays mounted until it collapses. */
export function useSelectionPin(rowsRef: MutableRefObject<readonly TranscriptRowModel[]>) {
  const selectionPinned = useRef<TranscriptSelectionPin | null>(null);
  const [, invalidateSelectionPin] = useState(0);
  const setSelectionPin = useCallback((next: TranscriptSelectionPin | null) => {
    const current = selectionPinned.current;
    if (
      current === next ||
      (current &&
        next &&
        Object.is(current.anchor.key, next.anchor.key) &&
        Object.is(current.focus.key, next.focus.key))
    )
      return;
    selectionPinned.current = next;
    invalidateSelectionPin((version) => version + 1);
  }, []);
  const selectionPinnedIndexes = useCallback(() => {
    const pin = selectionPinned.current;
    if (!pin) return [];
    const resolve = (endpoint: TranscriptSelectionEndpoint) => {
      if (Object.is(rowsRef.current[endpoint.index]?.key, endpoint.key)) {
        return endpoint.index;
      }
      return rowsRef.current.findIndex((row) => Object.is(row.key, endpoint.key));
    };
    const anchor = resolve(pin.anchor);
    const focus = resolve(pin.focus);
    if (anchor < 0 || focus < 0) return [];
    const start = Math.min(anchor, focus);
    const end = Math.max(anchor, focus);
    return Array.from({ length: end - start + 1 }, (_, offset) => start + offset);
  }, [rowsRef]);
  return { setSelectionPin, selectionPinnedIndexes };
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
