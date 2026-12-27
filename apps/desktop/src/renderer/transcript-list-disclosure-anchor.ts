import type { MutableRefObject } from 'react';
import { TRANSCRIPT_DISCLOSURE_TOGGLE_EVENT, type TranscriptDisclosureToggle } from './transcript-disclosure-toggle';
import type { LiveAnchor } from './transcript-list-reading-anchor';
import type { TranscriptRowModel } from './transcript-rows';

/** The header of a disclosure the reader opened at the followed end, until its change lands, its row, and how far above
 *  the view's top it stood then (0 when in view): the end is not kept past it. Once the view stopped at it (`yielded`),
 *  its row is the reading anchor while the rest opens, ahead of rows below that would push it up. */
export interface OpenedHeader {
  header: Element;
  key: unknown;
  floor: number;
  yielded: boolean;
  /** Its change has landed: the next pin takes it in and lets the header go. */
  landed: boolean;
  /** For a change no reader made: whether it has landed. */
  until?: () => boolean;
}

/** The line over a turn's work the reader pressed: it stands where he pressed it until the rows behind it are done easing
 *  open or shut, though the end goes on without it. */
export interface PressedLine {
  line: Element;
  key: unknown;
  /** How far under the view's top it stood. */
  top: number;
  /** The rows behind it are on the page as the press left them. */
  committed: boolean;
  /** Lets the line go. */
  land(): void;
}

/** Keeps the row of a disclosure the reader toggles in `root` where it stands; returns the unbinding. */
export function bindDisclosureToggleAnchor(
  root: HTMLElement,
  {
    still,
    rows,
    logicalTop,
    anchorRef,
    scrollClampedTopRef,
    yieldedKeyRef,
    followingRef,
    onFollowReturnRef,
    openedHeaderRef,
    pressedLineRef,
  }: {
    /** Runs `read` with the rows drawn at their places (transcript-list-end-glide.ts). */
    still: <T>(read: () => T) => T;
    rows: () => readonly TranscriptRowModel[];
    logicalTop: () => number;
    anchorRef: MutableRefObject<LiveAnchor[]>;
    scrollClampedTopRef: MutableRefObject<number | null>;
    yieldedKeyRef: MutableRefObject<unknown>;
    followingRef: MutableRefObject<boolean>;
    onFollowReturnRef: MutableRefObject<(() => void) | undefined>;
    openedHeaderRef: MutableRefObject<OpenedHeader | null>;
    pressedLineRef: MutableRefObject<PressedLine | null>;
  }
): () => void {
  // What the reader last activated in the view (a header, a toggle), until the frame after: a toggle it makes is
  // announced within its own commit, before that frame.
  let activated: Element | null = null;
  let activatedFrame = 0;
  const onActivate = (event: Event) => {
    activated = event.target instanceof Element ? event.target : null;
    if (activatedFrame) cancelAnimationFrame(activatedFrame);
    activatedFrame = requestAnimationFrame(() => {
      activated = null;
      activatedFrame = 0;
    });
  };
  root.addEventListener('click', onActivate, true);

  // A disclosure the reader toggles changes its row under the toggled header: that row's top is the edge kept, ahead
  // of the rows below it. Heard on the document, after the follow hook on the viewport has taken the toggle in. One the
  // reader opens at the followed end is followed while its header stays in view (`pinEndNow`) until its change lands.
  const onDisclosureToggle = (event: Event) => still(() => toggled(event));
  const toggled = (event: Event) => {
    const target = event.target;
    if (!(target instanceof Element) || !root.contains(target)) return;
    const rowEl = target.closest<HTMLDivElement>('.transcript-virtual-row');
    const index = Number(rowEl?.dataset.index);
    const row = rows()[index];
    if (!rowEl || !row || rowEl.dataset.pinnedOutside === 'true') return;
    const viewTop = root.getBoundingClientRect().top;
    const viewportOffset = rowEl.getBoundingClientRect().top - viewTop;
    const documentEdge = logicalTop() + viewportOffset;
    scrollClampedTopRef.current = null;
    anchorRef.current = [
      { key: row.key, index, documentEdge, viewportOffset, edge: 'top' },
      ...anchorRef.current.filter((candidate) => candidate.key !== row.key),
    ];
    const detail = (event as CustomEvent<TranscriptDisclosureToggle>).detail;
    if (detail?.overRows) {
      pressedLineRef.current?.land();
      const landed = detail.release;
      const pressed: PressedLine = {
        line: target,
        key: row.key,
        top: target.getBoundingClientRect().top - viewTop,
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
      return;
    }
    if (detail && !detail.opening && yieldedKeyRef.current === row.key && !followingRef.current) {
      // Closed again where the view stopped at its opening: back to the end once the close has landed, unless the
      // reader scrolled away meanwhile (which lets go of the row) or the row left the page.
      const closed = detail.release;
      detail.release = () => {
        closed?.();
        if (yieldedKeyRef.current !== row.key) return;
        yieldedKeyRef.current = null;
        if (rowEl.isConnected) onFollowReturnRef.current?.();
      };
      return;
    }
    if (!detail?.opening || !followingRef.current) return;
    // The header kept in view is the top of what holds both the control the reader activated and what it opens, or of
    // the card around them (a card's heading sits above its list, its "more" toggle below); what opens when nothing
    // was activated in this row.
    let header: Element = target;
    if (activated && rowEl.contains(activated)) {
      let holder: Element | null = activated;
      while (holder && holder !== rowEl && !holder.contains(target)) holder = holder.parentElement;
      if (holder && holder !== rowEl) {
        const card = holder.closest('section');
        header = card && rowEl.contains(card) ? card : holder;
      }
    }
    const guard = {
      header,
      key: row.key,
      floor: Math.min(0, header.getBoundingClientRect().top - viewTop),
      yielded: false,
      landed: false,
    };
    openedHeaderRef.current = guard;
    const landed = detail.release;
    detail.release = () => {
      // Said as the change commits, before the resize that brings it to the list (and the pin that takes it in) in
      // the next frame: the header is let go by that pin, or after that frame when none comes.
      guard.landed = true;
      requestAnimationFrame(() =>
        requestAnimationFrame(() => {
          if (openedHeaderRef.current === guard) openedHeaderRef.current = null;
        })
      );
      landed?.();
    };
  };
  const ownerDocument = root.ownerDocument;
  ownerDocument.addEventListener(TRANSCRIPT_DISCLOSURE_TOGGLE_EVENT, onDisclosureToggle);
  return () => {
    root.removeEventListener('click', onActivate, true);
    if (activatedFrame) cancelAnimationFrame(activatedFrame);
    ownerDocument.removeEventListener(TRANSCRIPT_DISCLOSURE_TOGGLE_EVENT, onDisclosureToggle);
    pressedLineRef.current?.land();
  };
}
