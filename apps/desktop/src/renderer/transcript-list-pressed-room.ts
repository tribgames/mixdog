import { type MutableRefObject, type RefObject, useMemo, useRef } from 'react';
import { glideOffset } from './transcript-list-end-glide';
import type { TranscriptFlowModel } from './transcript-flow-virtualizer';

/** The room kept under the rows once the reader shuts something: the line he pressed stays where he pressed it, though the
 *  rows may then end over the foot of the view. */
interface PressedRoom {
  /** The row he pressed in, or the one something shuts under of itself. */
  key: unknown;
  /** The line he pressed, whatever over it in its row opens or shuts meanwhile. */
  line?: Element;
  /** How far under the top of the row that line was last seen, for when the row is taken off the page. */
  within: number;
  /** How far under the top of that line, or row, the foot of the view stood. */
  under: number;
  /** Its row stood out of the view, above it: `under` was cut to the view's height. */
  cut: boolean;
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
  followingRef,
  offTop,
}: {
  model: TranscriptFlowModel;
  viewport: RefObject<HTMLElement | null>;
  spacer: RefObject<HTMLElement | null>;
  bottomInset: MutableRefObject<number>;
  rowElementsRef: MutableRefObject<Map<unknown, HTMLDivElement>>;
  /** What has shut with its room kept and still eases. */
  shuttingRef: MutableRefObject<ReadonlySet<HTMLElement>>;
  /** The view is kept at the end of the rows. */
  followingRef: MutableRefObject<boolean>;
  /** How far the view's offset is held from the scroller's own. */
  offTop: () => number;
}) {
  const roomRef = useRef<PressedRoom | null>(null);
  return useMemo(() => {
    /** How far under `top`, where the rows' space begins, the line stands, or the row while no line of it is laid out. */
    const placeOf = (key: unknown, line: Element | undefined, top: number): number => {
      const node = line?.isConnected ? line : rowElementsRef.current.get(key);
      if (!node?.isConnected) return model.rowStart(model.indexOfKey(key));
      return node.getBoundingClientRect().top - (node === line ? glideOffset(line) : 0) - top;
    };
    const underOf = (key: unknown, line?: Element): number | undefined => {
      const view = viewport.current;
      const space = spacer.current;
      if (!view || !space) return undefined;
      const { top, height } = space.getBoundingClientRect();
      // The offset and the end are read in whole pixels.
      const beyond = view.scrollHeight - view.clientHeight - view.scrollTop - offTop();
      return height - (beyond < 1 ? 0 : beyond) - placeOf(key, line, top);
    };
    return {
      /** Something in the row `key`, or under it, is about to shut; returns what says that the page has taken it in. `line`:
       *  the one the reader pressed for it. `most`: how far under the top of that row the foot of the view is kept at most. */
      keep(
        key: unknown,
        { line, most = Number.POSITIVE_INFINITY }: { line?: Element; most?: number } = {}
      ): () => void {
        const held = roomRef.current;
        const heldAt = held && !held.committed ? model.indexOfKey(held.key) : -1;
        // What shuts in the same commit under a row in the view that has the room already is over the end of it.
        if (!line && held && !held.cut && heldAt >= 0 && heldAt < model.indexOfKey(key)) return () => {};
        const view = viewport.current;
        const under = view && (held || view.scrollHeight > view.clientHeight) ? underOf(key, line) : undefined;
        const room =
          under === undefined
            ? null
            : { key, line, within: 0, under: Math.min(under, most), cut: under > most, committed: false };
        roomRef.current = room;
        return () => {
          if (room) room.committed = true;
        };
      },
      /** `line`, of the row `key`, opens into the room. */
      open(key: unknown, line: Element): void {
        const room = roomRef.current;
        const under = room && underOf(key, line);
        if (room && under != null) Object.assign(room, { key, line, within: 0, under });
      },
      /** What of it the reader has scrolled out of the view, or the view no longer reaches, is let go. */
      trim(): void {
        const room = roomRef.current;
        const under = room && underOf(room.key, room.line);
        // Without its line on the page the row was measured, and the room still counts from the line.
        const within = room?.line && !room.line.isConnected ? room.within : 0;
        if (room && under != null) room.under = Math.min(room.under, under - within);
      },
      kept: () => roomRef.current !== null,
      /** How tall the rows' space stands at least. */
      floor(): number {
        const room = roomRef.current;
        if (!room) return 0;
        const index = model.indexOfKey(room.key);
        const start = index < 0 ? 0 : model.rowStart(index);
        if (room.line?.isConnected && spacer.current)
          room.within = placeOf(room.key, room.line, spacer.current.getBoundingClientRect().top) - start;
        // Off the end, the scroller's own lies up to a pixel short of the room, and would take that off the line's place at
        // every step.
        const slack = room.line && !followingRef.current ? 1 : 0;
        const floor = index < 0 ? 0 : start + room.within + slack + room.under;
        const filled =
          room.committed &&
          shuttingRef.current.size === 0 &&
          model.totalExtent(bottomInset.current) >= floor - slack - 0.5;
        if (index >= 0 && !filled) return floor;
        roomRef.current = null;
        return 0;
      },
    };
  }, [bottomInset, followingRef, model, offTop, rowElementsRef, shuttingRef, spacer, viewport]);
}
