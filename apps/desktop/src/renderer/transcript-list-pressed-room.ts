import { type MutableRefObject, type RefObject, useMemo, useRef } from 'react';
import type { TranscriptFlowModel } from './transcript-flow-virtualizer';

/** The room kept under the rows once the reader shuts something: the line he pressed stays where he pressed it, though the
 *  rows may then end over the foot of the view. */
interface PressedRoom {
  /** The row he pressed in. */
  key: unknown;
  /** How far under the top of that row the foot of the view stood. */
  under: number;
  /** What he shut is on its way, or has shut. */
  committed: boolean;
}

/** Keeps the foot of the view within the rows' space from a press that shuts something until the rows reach it again, or the
 *  reader scrolls it away: a scroller that ended higher would bring every row down with it. */
export function usePressedRoom({
  model,
  viewport,
  spacer,
  bottomInset,
  rowElementsRef,
  shuttingRef,
  offTop,
}: {
  model: TranscriptFlowModel;
  viewport: RefObject<HTMLElement | null>;
  spacer: RefObject<HTMLElement | null>;
  bottomInset: MutableRefObject<number>;
  rowElementsRef: MutableRefObject<Map<unknown, HTMLDivElement>>;
  /** What the reader has shut and still eases. */
  shuttingRef: MutableRefObject<ReadonlySet<HTMLElement>>;
  /** How far the view's offset is held from the scroller's own. */
  offTop: () => number;
}) {
  const roomRef = useRef<PressedRoom | null>(null);
  return useMemo(() => {
    const underOf = (key: unknown): number | undefined => {
      const view = viewport.current;
      const space = spacer.current;
      if (!view || !space) return undefined;
      const { top, height } = space.getBoundingClientRect();
      const row = rowElementsRef.current.get(key);
      const at = row?.isConnected ? row.getBoundingClientRect().top - top : model.rowStart(model.indexOfKey(key));
      // The offset and the end are read in whole pixels.
      const beyond = view.scrollHeight - view.clientHeight - view.scrollTop - offTop();
      return height - (beyond < 1 ? 0 : beyond) - at;
    };
    return {
      /** The reader shuts something in the row `key`; returns what says that the page has taken it in. */
      keep(key: unknown): () => void {
        const view = viewport.current;
        const under = view && view.scrollHeight > view.clientHeight ? underOf(key) : undefined;
        const room = under === undefined ? null : { key, under, committed: false };
        roomRef.current = room;
        return () => {
          if (room) room.committed = true;
        };
      },
      /** What of it the reader has scrolled out of the view, or the view no longer reaches, is let go. */
      trim(): void {
        const room = roomRef.current;
        const under = room && underOf(room.key);
        if (room && under != null) room.under = Math.min(room.under, under);
      },
      kept: () => roomRef.current !== null,
      /** How tall the rows' space stands at least. */
      floor(): number {
        const room = roomRef.current;
        if (!room) return 0;
        const index = model.indexOfKey(room.key);
        const floor = index < 0 ? 0 : model.rowStart(index) + room.under;
        const filled =
          room.committed && shuttingRef.current.size === 0 && model.totalExtent(bottomInset.current) >= floor - 0.5;
        if (index >= 0 && !filled) return floor;
        roomRef.current = null;
        return 0;
      },
    };
  }, [bottomInset, model, offTop, rowElementsRef, shuttingRef, spacer, viewport]);
}
