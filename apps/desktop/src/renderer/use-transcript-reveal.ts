import { useLayoutEffect, useRef, useState, type RefObject } from 'react';
import { flushSync } from 'react-dom';
import { dockInsetMatches, transcriptDockInset } from './transcript-list-dock-inset';
import { ceilRowHeight, transcriptThreadInset } from './transcript-list-geometry';
import { TRANSCRIPT_BOTTOM_SPACER, TRANSCRIPT_RELEARN_ATTRIBUTE } from './transcript-virtual-cache';
import { transcriptScrollPosition } from './use-transcript-follow';

// The island slot easing its height: a transition or WAAPI animation, which ends by itself.
const DOCK_SLOT = '.composer-island-slot';
// A turn's changes read never blocks session reveal (desktop or phone): frame 1 draws from `turndone.changes` or the
// turn's own records, and a late read never resizes or swaps a visible row.
const BODY_PENDING = '[data-transcript-pending]:not([data-transcript-pending="read"])';
const ROW = '.transcript-virtual-row';
// A reply still streaming: its box and what it parses change for as long as it streams, and are never waited for.
const STREAMING = '.message.streaming';
// Well under a device pixel at any ratio (1/3 px at 3x).
const OFFSET_SLACK_PX = 0.01;

/** Whether dock chrome under `scope` is still to settle: a module loading (`entry`), or the island slot easing its
 *  height. */
function chromeUnsettled(scope: Element | null | undefined, entry: boolean): boolean {
  if (!scope) return false;
  if (entry && scope.querySelector('[data-entry-pending]')) return true;
  for (const slot of scope.querySelectorAll<HTMLElement>(DOCK_SLOT)) {
    const hasMark = slot.hasAttribute('data-motion');
    const engine = slot.ownerDocument.defaultView as (Window & { CSSTransition?: unknown }) | null;
    if (typeof slot.getAnimations !== 'function' || typeof engine?.CSSTransition !== 'function') {
      if (hasMark) return true;
      continue;
    }
    const moving = slot
      .getAnimations()
      .some(
        (animation) =>
          animation.playState === 'running' ||
          (hasMark && animation.playState === 'paused') ||
          (animation as CSSTransition).transitionProperty === '--island-slot-height'
      );
    if (moving) return true;
  }
  return false;
}

/** Whether a visible row (or a marker outside any row) under `root` that is not streaming still holds a pending body. */
function settlingPending(root: Element, visibleRows: ReadonlySet<HTMLElement>): boolean {
  for (const marker of root.querySelectorAll(BODY_PENDING)) {
    const row = marker.closest<HTMLElement>(ROW);
    if (row) {
      if (!visibleRows.has(row)) continue;
      if (row.querySelector(STREAMING)) continue;
    }
    return true;
  }
  return false;
}

const readerPlaced = () => true;
const notAsking = () => false;

/**
 * Data readiness is not layout readiness: a virtual range can still contain
 * estimates or a suspended Markdown body. Each visit (the timeline put up to
 * be presented: a first entry, or a return to a list kept mounted) is
 * revealed once its reader is where the visit puts it and the rows in view
 * hold their final boxes: in the visit's own commit when they read back at
 * exactly the extents the list gave them, else in the first frame they
 * agree across two samples. What is waited for is work that ends by itself
 * inside the renderer, from data it holds: a body parsed (or failed, which
 * shows its text), a module loaded, a motion ended, the fonts. Neither a
 * turn's changes read nor the visualize panel's state is waited on: each
 * turn's cards are drawn from its own record on frame 1, and late reads never
 * move visible rows. No elapsed time presents a view. No scroll is written here.
 */
export function useTranscriptReveal({
  identity,
  visit = 0,
  enabled,
  draft,
  viewport,
  content,
  scope,
  hasScrollGesture,
  eager = false,
  relayed = false,
  pinned = false,
  placed = readerPlaced,
  growing = false,
  asking = notAsking,
  provisional = false,
}: {
  identity: string;
  /** Counts the times the timeline was put up to be presented: each is revealed anew. */
  visit?: number;
  /** The timeline follows its end: its end pin must have landed. */
  pinned?: boolean;
  /** A timeline off its end: its reader is on the row the visit puts it on. */
  placed?: () => boolean;
  /** A read of older rows is out: its page lands above the rows shown and changes the extent they are presented in
   *  (the scrollbar), and while the rows do not fill the viewport it moves every row in view. No frame is sampled
   *  while that holds; the read's answer, whatever it is, samples again. A `relayed` timeline waits only while the rows
   *  do not fill. */
  growing?: boolean;
  /** The transcript is read over the relay (a phone, a browser tab, another PC's window), where a page takes seconds;
   *  else from the local core. */
  relayed?: boolean;
  /** A read of older rows may still be asked for the rows shown (read at each sample): held like `growing`, sampling
   *  on until it is decided. */
  asking?: () => boolean;
  /** True while showing a provisional stored preview: rows parse and measure behind the cover,
   *  and reveal stays held until the authoritative live frame arrives. */
  provisional?: boolean;
  enabled: boolean;
  draft: boolean;
  /** The phone: reveal in the first frame the rows in view hold their content (no pending body) at the extents
   *  the list gave them, without waiting on dock chrome or a stable frame. */
  eager?: boolean;
  viewport: RefObject<HTMLDivElement | null>;
  content: RefObject<HTMLDivElement | null>;
  /** Conversation root: undecided chrome marks `data-entry-pending`; the
   *  island slot marks `data-motion` or `data-reserved`. */
  scope?: RefObject<HTMLElement | null>;
  hasScrollGesture(): boolean;
}): boolean {
  const visitKey = `${identity}\n${visit}`;
  const [revealedVisit, setRevealedVisit] = useState(draft ? visitKey : '');
  const [currentVisit, setCurrentVisit] = useState(visitKey);
  if (currentVisit !== visitKey) {
    setCurrentVisit(visitKey);
    setRevealedVisit('');
  }
  // The timelines this hook revealed: a later visit of one is a return to rows that held their boxes.
  const [revealedTimelines] = useState(() => new Set<string>());
  // Read at the commit's microtask and at each sample: where the reader must be.
  const pinnedRef = useRef(pinned);
  pinnedRef.current = pinned;
  const placedRef = useRef(placed);
  placedRef.current = placed;
  const askingRef = useRef(asking);
  askingRef.current = asking;
  useLayoutEffect(() => {
    if (revealedVisit === visitKey) return undefined;
    if (draft) {
      setRevealedVisit(visitKey);
      return undefined;
    }
    if (!enabled || provisional) return undefined;
    const warm = revealedTimelines.has(identity);
    // A revisit's undecided segments paint into the room the island reserves
    // for them; holding the rows for their reads replayed the pane's cover.
    const chromePendingNow = (): boolean => chromeUnsettled(scope?.current, !warm);
    let frame = 0;
    let cancelled = false;
    let previous = '';
    const reveal = () => {
      revealedTimelines.add(identity);
      // Committed before this frame paints: a scheduled update landed after
      // it, so every visit painted at least one more blank (hidden) frame.
      flushSync(() => setRevealedVisit(visitKey));
    };
    /** The reader is where the visit puts it: on the end (by the list's own extent, or by the document's while the
     *  list still holds the viewport height it first observed), or on its row. */
    const readerSet = (root: HTMLDivElement, position: { top: number; maxScrollTop: number }) =>
      pinnedRef.current
        ? position.maxScrollTop - position.top <= 1 || root.scrollHeight - root.clientHeight - root.scrollTop <= 1
        : placedRef.current();
    const measure = (root: HTMLDivElement, space: HTMLDivElement) => {
      const position = transcriptScrollPosition(root);
      // Row offsets are spacer-relative; `space.offsetTop` includes both `.thread`
      // top padding and any leading sibling notice above the virtual space.
      const inset = space.offsetTop || (space.parentElement ? transcriptThreadInset(space.parentElement) : 0);
      const top = position.top - inset;
      const bottom = top + position.viewportHeight;
      const explicitTotal = Number.parseFloat(space.style.height) || 0;
      const rows = space.querySelectorAll<HTMLElement>('.transcript-virtual-row:not([data-pinned-outside="true"])');
      // The boxes that settle: the rows in view that are not streaming. A streaming reply, and with it the list's
      // extent, changes for as long as it streams.
      const signature: number[] = [position.viewportHeight];
      // The list's own end padding: the spacer below the last row, and the dock's height floating over it.
      const endPadding = TRANSCRIPT_BOTTOM_SPACER + transcriptDockInset(root);
      const spaceBox = space.getBoundingClientRect();
      let visible = 0;
      const visibleRows: HTMLElement[] = [];
      const visibleRowSet = new Set<HTMLElement>();
      const closedEnds: number[] = [];
      const absoluteMode = explicitTotal > 0 && rows[0]?.style.top !== '';
      let mountedAbovePending = false;
      rows.forEach((row, index) => {
        let start: number;
        let end: number;
        if (absoluteMode) {
          start = Number.parseFloat(row.style.top) || 0;
          const next = rows[index + 1];
          end = next ? Number.parseFloat(next.style.top) || 0 : explicitTotal;
          if (end <= top || start >= bottom) return;
          visible++;
          visibleRows.push(row);
          visibleRowSet.add(row);
          closedEnds.push(next ? end : end - endPadding);
        } else {
          const rect = row.getBoundingClientRect();
          const height = ceilRowHeight(rect.height);
          start = rect.width > 0 || rect.height > 0 ? rect.top - spaceBox.top : row.offsetTop;
          end = start + height;
          const zeroPending = height === 0 && Boolean(row.querySelector(BODY_PENDING));
          const aboveViewport = zeroPending ? start < top : end <= top;
          if (aboveViewport) {
            if (!row.querySelector(STREAMING) && row.querySelector(BODY_PENDING)) {
              mountedAbovePending = true;
            }
            return;
          }
          if (zeroPending ? start > bottom : start >= bottom) return;
          visible++;
          visibleRows.push(row);
          visibleRowSet.add(row);
          closedEnds.push(end);
        }
        if (row.querySelector(STREAMING)) return;
        signature.push(Number(row.dataset.index), Math.round(start * 4) / 4, Math.round(end * 4) / 4);
      });
      const rowsPending = mountedAbovePending || settlingPending(space, visibleRowSet);
      const flowLayoutPending = space.getAttribute('data-flow-layout') === 'pending';
      return {
        position,
        visible,
        visibleRows,
        closedEnds,
        absoluteMode,
        rowsPending,
        flowLayoutPending,
        current: JSON.stringify(signature),
      };
    };
    /** An eager reveal needs its reader placed and the rows in view (not offscreen overscan rows) final: no body
     *  pending, and each at the extent the list gave it. A body that just rendered grows its row in layout a frame
     *  before the list moves the rows for it. */
    const olderPageOut = (position: { maxScrollTop: number }) => growing && (!relayed || position.maxScrollTop < 1);
    const unfilledAsking = (position: { maxScrollTop: number }) => position.maxScrollTop < 1 && askingRef.current();
    const eagerReady = (root: HTMLDivElement, measured: ReturnType<typeof measure>, set: boolean): boolean =>
      !olderPageOut(measured.position) &&
      !unfilledAsking(measured.position) &&
      eager &&
      measured.visible > 0 &&
      set &&
      !measured.rowsPending &&
      !measured.flowLayoutPending &&
      isExact(root, measured.visibleRows, measured.closedEnds, measured.absoluteMode);
    const sample = () => {
      const root = viewport.current;
      const space = content.current;
      if (!root || !space) return;
      const measured = measure(root, space);
      const { position, visible, absoluteMode, rowsPending, flowLayoutPending, current } = measured;
      if (olderPageOut(position)) {
        previous = '';
        return;
      }
      const chromePending = chromePendingNow();
      const insetStale = !absoluteMode && !dockInsetMatches(root);
      const pending =
        rowsPending ||
        flowLayoutPending ||
        chromePending ||
        insetStale ||
        document.fonts?.status === 'loading' ||
        unfilledAsking(position);
      const readerOwnsPosition = hasScrollGesture();
      const set = readerSet(root, position) || readerOwnsPosition;
      const settled = visible > 0 && !pending && set && current === previous;
      if (eagerReady(root, measured, set)) {
        reveal();
        return;
      }
      if (!chromePending && !flowLayoutPending && !insetStale && (settled || readerOwnsPosition)) {
        reveal();
        return;
      }
      previous = pending ? '' : current;
      frame = requestAnimationFrame(sample);
    };
    queueMicrotask(() => {
      const root = viewport.current;
      const space = content.current;
      if (cancelled || !root || !space) return;
      const measured = measure(root, space);
      const { position, visible, visibleRows, closedEnds, absoluteMode, rowsPending, flowLayoutPending, current } =
        measured;
      if (eagerReady(root, measured, readerSet(root, position))) {
        cancelled = true;
        cancelAnimationFrame(frame);
        reveal();
        return;
      }
      const pending =
        rowsPending ||
        flowLayoutPending ||
        (!absoluteMode && !dockInsetMatches(root)) ||
        chromePendingNow() ||
        document.fonts?.status === 'loading' ||
        olderPageOut(position) ||
        unfilledAsking(position);
      if (
        !pending &&
        (warm || absoluteMode) &&
        visible > 0 &&
        readerSet(root, position) &&
        isExact(root, visibleRows, closedEnds, absoluteMode) &&
        !hasScrollGesture()
      ) {
        cancelled = true;
        cancelAnimationFrame(frame);
        reveal();
        return;
      }
      if (!pending) previous = current;
    });
    frame = requestAnimationFrame(sample);
    return () => {
      cancelled = true;
      cancelAnimationFrame(frame);
    };
  }, [
    content,
    draft,
    eager,
    enabled,
    growing,
    hasScrollGesture,
    identity,
    provisional,
    relayed,
    revealedTimelines,
    revealedVisit,
    scope,
    viewport,
    visitKey,
  ]);
  return draft || !enabled || revealedVisit === visitKey;
}

/** In Normal-Flow mode every row sits natively at its real layout box, so rows
 *  are exact once no estimate relearn is queued. In legacy absolute mode each
 *  row's box must match the virtualizer's slot extent. */
function isExact(
  root: HTMLElement,
  rows: readonly HTMLElement[],
  ends: readonly number[],
  absoluteMode = true
): boolean {
  if (root.hasAttribute(TRANSCRIPT_RELEARN_ATTRIBUTE)) {
    return false;
  }
  if (!absoluteMode) {
    return dockInsetMatches(root);
  }
  return rows.every(
    (row, index) =>
      Math.abs(
        ceilRowHeight(row.getBoundingClientRect().height) - (ends[index] - (Number.parseFloat(row.style.top) || 0))
      ) < OFFSET_SLACK_PX
  );
}
