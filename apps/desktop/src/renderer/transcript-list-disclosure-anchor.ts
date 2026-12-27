import type { MutableRefObject } from 'react';
import { TRANSCRIPT_DISCLOSURE_TOGGLE_EVENT, type TranscriptDisclosureToggle } from './transcript-disclosure-toggle';
import type { LiveAnchor } from './transcript-list-reading-anchor';
import type { TranscriptRowModel } from './transcript-rows';
import { keysBehind } from './turn-fold';

/** The line over a turn's work the reader pressed off the end: it stands where he pressed it until the rows behind it are
 *  done easing open or shut. */
export interface PressedLine {
  key: unknown;
  /** The rows behind it are on the page as the press left them. */
  committed: boolean;
  /** Lets the line go. */
  land(): void;
}

/** Keeps the row of a disclosure the reader toggles in `root` where it stands; returns the unbinding. At the followed end
 *  it is the end that is kept, until what opens would take the header it opened under out of the view (`holdHeader`). */
export function bindDisclosureToggleAnchor(
  root: HTMLElement,
  {
    still,
    rows,
    logicalTop,
    anchorRef,
    scrollClampedTopRef,
    followingRef,
    pressedLineRef,
    pressShutsRef,
    holdHeader,
    releaseFloors,
  }: {
    /** Runs `read` with the rows drawn at their places (transcript-list-end-glide.ts). */
    still: <T>(read: () => T) => T;
    rows: () => readonly TranscriptRowModel[];
    logicalTop: () => number;
    anchorRef: MutableRefObject<LiveAnchor[]>;
    scrollClampedTopRef: MutableRefObject<number | null>;
    followingRef: MutableRefObject<boolean>;
    pressedLineRef: MutableRefObject<PressedLine | null>;
    /** Set until the task the press came in has run, with the updates it set off. */
    pressShutsRef: MutableRefObject<((box: HTMLElement) => boolean) | null>;
    /** `header`, of the row `key`, opens what is under it at the followed end, or shuts it; `landed`: whether that is
     *  done. */
    holdHeader: (header: Element, key: unknown, opening: boolean, landed: () => boolean) => void;
    /** Lets go of the heights replies being written are kept at: the rows opened or shut change the step over one. */
    releaseFloors: () => void;
  }
): () => void {
  // A disclosure the reader toggles changes its row under the toggled header: that row's top is the edge kept, ahead
  // of the rows below it. Heard on the document, after the follow hook on the viewport has taken the toggle in.
  const onDisclosureToggle = (event: Event) => still(() => toggled(event));
  const toggled = (event: Event) => {
    const target = event.target;
    if (!(target instanceof Element) || !root.contains(target)) return;
    const rowEl = target.closest<HTMLDivElement>('.transcript-virtual-row');
    const index = Number(rowEl?.dataset.index);
    const row = rows()[index];
    if (!rowEl || !row || rowEl.dataset.pinnedOutside === 'true') return;
    const detail = (event as CustomEvent<TranscriptDisclosureToggle>).detail;
    if (detail && !detail.opening) {
      const behind = detail.overRows && row._tag === 'TurnWork' ? new Set(keysBehind(row).map(String)) : undefined;
      const shuts = (box: HTMLElement) => {
        const key = box.closest<HTMLElement>('.transcript-virtual-row')?.dataset.timelineKey;
        if (behind) return key !== undefined && behind.has(key);
        return target.contains(box);
      };
      pressShutsRef.current = shuts;
      setTimeout(() => {
        if (pressShutsRef.current === shuts) pressShutsRef.current = null;
      });
    }
    const viewportOffset = rowEl.getBoundingClientRect().top - root.getBoundingClientRect().top;
    const documentEdge = logicalTop() + viewportOffset;
    scrollClampedTopRef.current = null;
    anchorRef.current = [
      { key: row.key, index, documentEdge, viewportOffset, edge: 'top' },
      ...anchorRef.current.filter((candidate) => candidate.key !== row.key),
    ];
    if (detail && (!detail.opening || followingRef.current)) {
      let done = false;
      const release = detail.release;
      detail.release = () => {
        done = true;
        release?.();
      };
      holdHeader(target, row.key, detail.opening, () => done);
    }
    if (!detail?.overRows) return;
    if (followingRef.current) {
      releaseFloors();
      return;
    }
    pressedLineRef.current?.land();
    const landed = detail.release;
    const pressed: PressedLine = {
      key: row.key,
      committed: false,
      land: () => {
        if (pressedLineRef.current === pressed) pressedLineRef.current = null;
        landed?.();
      },
    };
    pressedLineRef.current = pressed;
    detail.release = () => {
      pressed.committed = true;
    };
  };
  const ownerDocument = root.ownerDocument;
  ownerDocument.addEventListener(TRANSCRIPT_DISCLOSURE_TOGGLE_EVENT, onDisclosureToggle);
  return () => {
    ownerDocument.removeEventListener(TRANSCRIPT_DISCLOSURE_TOGGLE_EVENT, onDisclosureToggle);
    pressedLineRef.current?.land();
  };
}
