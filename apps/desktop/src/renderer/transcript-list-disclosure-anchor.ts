import type { MutableRefObject } from 'react';
import { TRANSCRIPT_DISCLOSURE_TOGGLE_EVENT, type TranscriptDisclosureToggle } from './transcript-disclosure-toggle';
import { glideOffset } from './transcript-list-end-glide';
import { type LiveAnchor, standsWhereHeld } from './transcript-list-reading-anchor';
import type { TranscriptRowModel } from './transcript-rows';
import { keysBehind } from './turn-fold';

/** The header the reader pressed last: off the end it stands where he pressed it until nothing eases any more, be it what
 *  he pressed before it. */
export interface PressedLine {
  /** The row it stands in. */
  key: unknown;
  node: HTMLElement;
  /** What it opens or shuts is on the page as the press left it. */
  committed: boolean;
  /** Tells, once, that its own change has landed: the rows a line opens go on easing after they are on the page. */
  release(): void;
  /** Lets the line go. */
  land(): void;
}

/** What the reader has just pressed. */
export interface Press {
  opening: boolean;
  /** Whether it opens or shuts `box`. */
  moves(box: HTMLElement): boolean;
}

/** Keeps the row of a disclosure the reader toggles in `root` where it stands; returns the unbinding. At the followed end
 *  too: what opens goes on under the view (`holdHeader`), and what shuts leaves its room there (`keepRoom`). */
export function bindDisclosureToggleAnchor(
  root: HTMLElement,
  {
    still,
    landGlide,
    rows,
    logicalTop,
    anchorRef,
    scrollClampedTopRef,
    followingRef,
    pressedLineRef,
    pressRef,
    holdHeader,
    keepRoom,
    openInRoom,
    releaseFloors,
    onCommitted,
  }: {
    /** Runs `read` with the rows drawn at their places (transcript-list-end-glide.ts). */
    still: <T>(read: () => T) => T;
    /** Draws every row at its place from now on. */
    landGlide: () => void;
    rows: () => readonly TranscriptRowModel[];
    logicalTop: () => number;
    anchorRef: MutableRefObject<LiveAnchor[]>;
    scrollClampedTopRef: MutableRefObject<number | null>;
    followingRef: MutableRefObject<boolean>;
    pressedLineRef: MutableRefObject<PressedLine | null>;
    /** Set until the task the press came in has run, with the updates it set off. */
    pressRef: MutableRefObject<Press | null>;
    /** `header`, of the row `key`, opens what is under it at the followed end, or shuts it; `landed`: whether that is
     *  done. */
    holdHeader: (header: Element, key: unknown, opening: boolean, landed: () => boolean) => void;
    /** `header`, of the row `key`, shuts what is under it; returns what is told as the page has taken that in. */
    keepRoom: (key: unknown, header: Element) => () => void;
    /** `header`, of the row `key`, opens what is under it into the room kept, if any is. */
    openInRoom: (key: unknown, header: Element) => void;
    /** Lets go of the heights replies being written are kept at: the rows opened or shut change the step over one. */
    releaseFloors: () => void;
    /** What the last press opened or shut in its own row stands as it stays. */
    onCommitted: () => void;
  }
): () => void {
  // A disclosure the reader toggles changes its row under the toggled header: that row's top is the edge kept, ahead
  // of the rows below it. Heard on the document, after the follow hook on the viewport has taken the toggle in.
  const onDisclosureToggle = (event: Event) => {
    if (!root.contains(event.target as Node)) return;
    // Off the end a row still gliding there is held where it was pressed, and not where it was going.
    const glided = followingRef.current ? 0 : glideOffset(event.target as Node);
    if (glided !== 0) landGlide();
    still(() => toggled(event, glided));
  };
  const toggled = (event: Event, glided: number) => {
    const target = event.target as HTMLElement;
    if (!(target instanceof Element)) return;
    const rowEl = target.closest<HTMLDivElement>('.transcript-virtual-row');
    const index = Number(rowEl?.dataset.index);
    const row = rows()[index];
    if (!rowEl || !row || rowEl.dataset.pinnedOutside === 'true') return;
    const detail = (event as CustomEvent<TranscriptDisclosureToggle>).detail;
    if (detail) {
      const behind = detail.overRows && row._tag === 'TurnWork' ? new Set(keysBehind(row).map(String)) : undefined;
      const press: Press = {
        opening: detail.opening,
        moves: (box) => {
          const key = box.closest<HTMLElement>('.transcript-virtual-row')?.dataset.timelineKey;
          if (behind) return key !== undefined && behind.has(key);
          return target.contains(box);
        },
      };
      pressRef.current = press;
      setTimeout(() => {
        if (pressRef.current === press) pressRef.current = null;
      });
    }
    const viewTop = root.getBoundingClientRect().top;
    // What the view, scrolled by whole pixels, misses the place of the line pressed before by: passed on, or every press
    // would leave the rows that much off.
    const before = pressedLineRef.current?.node;
    const held = anchorRef.current.find(({ inner }) => before && inner?.node === before)?.viewportOffset;
    const stands = before ? before.getBoundingClientRect().top - viewTop : 0;
    const missed = held !== undefined && standsWhereHeld(held, stands) ? held - stands : 0;
    const edgeAt = (box: Element) => {
      const viewportOffset = box.getBoundingClientRect().top - viewTop + glided + missed;
      return { key: row.key, index, documentEdge: logicalTop() + viewportOffset, viewportOffset };
    };
    const line = edgeAt(target);
    scrollClampedTopRef.current = null;
    anchorRef.current = [
      { ...line, edge: 'line', inner: { node: target, viewportOffset: line.viewportOffset } },
      { ...edgeAt(rowEl), edge: 'top' },
      ...anchorRef.current.filter((candidate) => candidate.key !== row.key),
    ];
    if (detail?.opening) openInRoom(row.key, target);
    if (detail && (!detail.opening || followingRef.current)) {
      let done = false;
      const release = detail.release;
      const shut = detail.opening ? undefined : keepRoom(row.key, target);
      detail.release = () => {
        done = true;
        shut?.();
        release?.();
      };
      holdHeader(target, row.key, detail.opening, () => done);
    }
    pressedLineRef.current?.land();
    if (!detail) return;
    if (detail.overRows && followingRef.current) releaseFloors();
    let landed = detail.release;
    // Off the end the press of a line has landed once the rows it opens have.
    const waits = Boolean(detail.overRows) && !followingRef.current;
    const pressed: PressedLine = {
      key: row.key,
      node: target,
      committed: false,
      release: () => {
        landed?.();
        landed = undefined;
      },
      land: () => {
        if (pressedLineRef.current === pressed) pressedLineRef.current = null;
        if (waits) pressed.release();
      },
    };
    pressedLineRef.current = pressed;
    detail.release = () => {
      pressed.committed = true;
      if (!waits) pressed.release();
      // The rows of a line are looked at once the list has laid them out.
      if (!detail.overRows && pressedLineRef.current === pressed) onCommitted();
    };
  };
  const ownerDocument = root.ownerDocument;
  ownerDocument.addEventListener(TRANSCRIPT_DISCLOSURE_TOGGLE_EVENT, onDisclosureToggle);
  return () => {
    ownerDocument.removeEventListener(TRANSCRIPT_DISCLOSURE_TOGGLE_EVENT, onDisclosureToggle);
    pressedLineRef.current?.land();
  };
}
