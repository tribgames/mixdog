import type React from 'react';
import { useCallback, useEffect, useLayoutEffect, useReducer, useRef } from 'react';
import type { DesktopSessionSummary } from '../shared/contract';
import { sessionListInsertedAtTop, sessionListKeepsExistingTopInsert } from './first-submit-stability';
import type { NavigationSelection } from './nav-types';
import type { ProjectSessionGroup } from './session-sidebar-sections';
import type { SidebarStatusPlacement } from './session-sidebar-status-groups';
import type { OpenMap } from './sidebar-open-state';
import { sessionRowPitch } from './session-sidebar-virtual-rows';

export const RECENT_SESSION_INITIAL_ROWS = 24;
export const RECENT_SESSION_PAGE_ROWS = 32;
const RECENT_SENTINEL_REVEAL_LEAD_VIEWPORTS = 4;
/** The lead's floor, for a scroller without a box yet. */
const RECENT_SENTINEL_REVEAL_MIN_PX = 240;

/** How close a session list's end sentinel has to come to the bottom of a
 *  scroller viewport this tall before the next page is revealed. */
function sessionListRevealLead(viewportHeight: number): number {
  return Math.max(RECENT_SENTINEL_REVEAL_MIN_PX, viewportHeight * RECENT_SENTINEL_REVEAL_LEAD_VIEWPORTS);
}

/** A paged list's row limit after revealing the `wanted` rows the lead
 *  reaches: a page at least, never past the list's `total`. */
export function nextSessionRowLimit(current: number, wanted: number, total: number): number {
  return Math.min(total, current + Math.max(RECENT_SESSION_PAGE_ROWS, wanted));
}
/** A reader's scroll (a finger on the list and the fling after it, or a wheel
 *  burst) is over once this long passes with no finger down and no scroll
 *  event. */
const USER_SCROLL_IDLE_MS = 200;

interface UserScrollHold {
  /** Returns `value` as it stood when the reader started scrolling, until that
   *  scroll is over; every held slot lands together in one commit. */
  hold<T>(slot: string, value: T): T;
}

/** Shared hold controller for one scroller: multiple derived values (catalog
 *  rows and status placement) freeze the last committed values on the same
 *  gesture and release together in one commit when the scroll settles. */
export function useUserScrollHold(scrollerRef: React.RefObject<HTMLDivElement | null>): UserScrollHold {
  const state = useRef({
    active: false,
    committed: new Map<string, unknown>(),
    frozen: new Map<string, unknown>(),
    latest: new Map<string, unknown>(),
    rendered: new Map<string, unknown>(),
    shown: new Map<string, unknown>(),
  });
  const [, landLatest] = useReducer((count: number) => count + 1, 0);
  // Promote rendered slots only on actual commit so an abandoned concurrent
  // render never overwrites what is on screen. If a gesture began after render
  // returned a live value (V2) and that render still committed, adopt V2 into
  // `frozen` so subsequent mid-scroll renders never snap backward to V1.
  useLayoutEffect(() => {
    const current = state.current;
    for (const [slot, value] of current.shown) {
      current.committed.set(slot, value);
      if (current.active) current.frozen.set(slot, value);
    }
    for (const [slot, value] of current.rendered) {
      current.latest.set(slot, value);
    }
  });
  useEffect(() => {
    let touching = false;
    let timer = 0;
    const activate = () => {
      const current = state.current;
      if (current.active) return;
      current.active = true;
      current.frozen = new Map(current.committed);
    };
    const settle = () => {
      timer = 0;
      if (touching) return;
      const current = state.current;
      current.active = false;
      for (const [slot, next] of current.latest) {
        if (!Object.is(current.frozen.get(slot), next)) {
          landLatest();
          return;
        }
      }
    };
    const arm = () => {
      window.clearTimeout(timer);
      timer = window.setTimeout(settle, USER_SCROLL_IDLE_MS);
    };
    const inList = (event: Event) => {
      const scroller = scrollerRef.current;
      const target = event.target as Node | null;
      return Boolean(scroller && target && scroller.contains(target));
    };
    const onTouchStart = (event: Event) => {
      if (!inList(event)) return;
      touching = true;
      activate();
      arm();
    };
    const onTouchEnd = (event: Event) => {
      if (!touching || (event as TouchEvent).touches.length > 0) return;
      touching = false;
      arm();
    };
    const onWheel = (event: Event) => {
      if (!inList(event)) return;
      activate();
      arm();
    };
    const onScroll = (event: Event) => {
      if (state.current.active && event.target === scrollerRef.current) arm();
    };
    const options = { capture: true, passive: true };
    document.addEventListener('touchstart', onTouchStart, options);
    document.addEventListener('touchend', onTouchEnd, options);
    document.addEventListener('touchcancel', onTouchEnd, options);
    document.addEventListener('wheel', onWheel, options);
    document.addEventListener('scroll', onScroll, options);
    return () => {
      window.clearTimeout(timer);
      document.removeEventListener('touchstart', onTouchStart, options);
      document.removeEventListener('touchend', onTouchEnd, options);
      document.removeEventListener('touchcancel', onTouchEnd, options);
      document.removeEventListener('wheel', onWheel, options);
      document.removeEventListener('scroll', onScroll, options);
    };
  }, [scrollerRef]);
  const hold = useCallback(<T>(slot: string, value: T): T => {
    const current = state.current;
    current.rendered.set(slot, value);
    if (!current.active) {
      current.shown.set(slot, value);
      return value;
    }
    current.latest.set(slot, value);
    if (!current.frozen.has(slot)) {
      current.frozen.set(slot, value);
      current.shown.set(slot, value);
      return value;
    }
    const heldValue = current.frozen.get(slot) as T;
    current.shown.set(slot, heldValue);
    return heldValue;
  }, []);
  return { hold };
}

/** `value` as it stood when the reader started scrolling the list, until that
 *  scroll is over; the newest value then lands in one commit. iOS WebKit stops
 *  a momentum scroll on a scrollTop write, so anchor compensation must not run
 *  mid-fling. */
export function useHeldDuringUserScroll<T>(scrollerRef: React.RefObject<HTMLDivElement | null>, value: T): T {
  return useUserScrollHold(scrollerRef).hold('value', value);
}

/** The nearest session row before (-1) or after (1) `row` in its list. */
function sessionRowNeighbour(row: Element, direction: -1 | 1): Element | null {
  let sibling = direction < 0 ? row.previousElementSibling : row.nextElementSibling;
  while (sibling && !sibling.matches('.session-row[data-session-id]'))
    sibling = direction < 0 ? sibling.previousElementSibling : sibling.nextElementSibling;
  return sibling;
}

interface AnchorRow {
  row: HTMLElement;
  list: Element | null;
  offset: number;
  previous: Element | null;
  next: Element | null;
}

function useSessionListPaging(
  scrollerRef: React.RefObject<HTMLDivElement | null>,
  sentinelRef: React.RefObject<HTMLDivElement | null>,
  enabled: boolean,
  visibleCount: number,
  /** Reveals `rows` more rows (a page at least). */
  revealMore: (rows: number) => void
) {
  const revealWhenNear = useCallback(() => {
    if (!enabled) return;
    const scroller = scrollerRef.current;
    const sentinel = sentinelRef.current;
    if (!scroller || !sentinel) return;
    const viewport = scroller.getBoundingClientRect();
    // How far the lead reaches past the revealed rows (the sentinel's top):
    // one check reveals all of it, however far the reader got since the last
    // one (a fling on a busy main thread, a jump to the end).
    const reach = viewport.bottom + sessionListRevealLead(viewport.height) - sentinel.getBoundingClientRect().top;
    if (reach < 0) return;
    revealMore(Math.ceil(reach / sessionRowPitch()));
  }, [enabled, scrollerRef, sentinelRef, revealMore]);
  // No IntersectionObserver: while one exists, Chromium runs a main-thread
  // frame on every vsync during any compositor animation in the window.
  // biome-ignore lint/correctness/useExhaustiveDependencies: visibleCount re-checks after each revealed page
  useEffect(() => {
    const scroller = scrollerRef.current;
    if (!enabled || !scroller || typeof ResizeObserver !== 'function') return;
    const observer = new ResizeObserver(revealWhenNear);
    observer.observe(scroller);
    return () => observer.disconnect();
  }, [enabled, scrollerRef, revealWhenNear, visibleCount]);
  return revealWhenNear;
}

interface SidebarListScrollInput {
  /** The Sessions scroller (also the one useHeldDuringUserScroll watches). */
  scrollerRef: React.RefObject<HTMLDivElement | null>;
  open: boolean;
  panelActive: boolean;
  selection: NavigationSelection;
  rows: readonly DesktopSessionSummary[];
  visibleRecentRowCount: number;
  /** Reveals `rows` more Recent rows (a page at least). */
  revealMoreRecentRows: (rows: number) => void;
  recentOpen: boolean;
  /** Each section's fold and the hidden sections: a fold or hide by hand
   *  above the reader keeps the reader's row in place. */
  agentsOpen: boolean;
  favoritesOpen: boolean;
  needsOpen: boolean;
  workingOpen: boolean;
  hiddenSections: ReadonlySet<string>;
  archivedOpen: boolean;
  archivedRows: readonly DesktopSessionSummary[];
  archivedRowLimit: number;
  setArchivedRowLimit: React.Dispatch<React.SetStateAction<number>>;
  allRows: readonly DesktopSessionSummary[];
  projectOpen: OpenMap;
  projectGroups: readonly ProjectSessionGroup[];
  projectRowLimits: ReadonlyMap<string, number>;
  sectionOrder: { orderedIds: readonly string[] };
  /** The status groups' sessions: a session moving between groups keeps the reader's row in place. */
  statusPlacement?: SidebarStatusPlacement;
  /** Every row that comes, goes or moves on its own, bots and rooms included: one arriving above keeps the reader's row in place. */
  rowOrder?: readonly string[];
  /** Cancels any active category FLIP transforms before measuring layout geometry. */
  cancelMotion?: () => void;
}

/** The Sessions scroller: sentinel paging of Recent and Archived, and the
 *  scroll anchor that keeps the reader's row in place across list changes.
 *  The layout-input values only feed the anchor compensation's dependencies. */
export function useSidebarListScroll({
  scrollerRef: recentScrollerRef,
  open,
  panelActive,
  selection,
  rows,
  visibleRecentRowCount,
  revealMoreRecentRows,
  recentOpen,
  agentsOpen,
  favoritesOpen,
  needsOpen,
  workingOpen,
  hiddenSections,
  archivedOpen,
  archivedRows,
  archivedRowLimit,
  setArchivedRowLimit,
  allRows,
  projectOpen,
  projectGroups,
  projectRowLimits,
  sectionOrder,
  statusPlacement,
  rowOrder,
  cancelMotion,
}: SidebarListScrollInput) {
  const recentSentinelRef = useRef<HTMLDivElement | null>(null);
  const recentScrollAnchorRef = useRef<{ rows: AnchorRow[]; scrollTop: number } | null>(null);
  const recentRowIdsRef = useRef<string[]>([]);
  const hasMoreRecentRows = visibleRecentRowCount < rows.length;
  const archivedSentinelRef = useRef<HTMLDivElement | null>(null);
  const visibleArchivedRows = archivedRows.slice(0, archivedRowLimit);
  const hasMoreArchivedRows = visibleArchivedRows.length < archivedRows.length;
  const revealMoreArchivedRows = useCallback(
    (wanted: number) => {
      setArchivedRowLimit((current) => nextSessionRowLimit(current, wanted, archivedRows.length));
    },
    [archivedRows.length, setArchivedRowLimit]
  );
  useEffect(() => {
    if (!archivedOpen || selection.kind !== 'session') return;
    const selectedIndex = archivedRows.findIndex((session) => session.id === selection.id);
    if (selectedIndex >= archivedRowLimit) setArchivedRowLimit(selectedIndex + 1);
  }, [archivedOpen, archivedRows, archivedRowLimit, selection, setArchivedRowLimit]);
  const captureRecentScrollAnchor = useCallback(() => {
    const scroller = recentScrollerRef.current;
    if (!scroller || scroller.scrollTop <= 1) {
      recentScrollAnchorRef.current = null;
      return;
    }
    // Every visible row, by element: a session moving to another group
    // renders a new row, so its id does not name the reader's row.
    const scrollerRect = scroller.getBoundingClientRect();
    const rows: AnchorRow[] = [];
    for (const row of scroller.querySelectorAll<HTMLElement>('.session-row[data-session-id]')) {
      const rect = row.getBoundingClientRect();
      if (rect.bottom <= scrollerRect.top || rect.top >= scrollerRect.bottom) continue;
      rows.push({
        row,
        list: row.parentElement,
        offset: rect.top - scrollerRect.top,
        previous: sessionRowNeighbour(row, -1),
        next: sessionRowNeighbour(row, 1),
      });
    }
    recentScrollAnchorRef.current = rows.length ? { rows, scrollTop: scroller.scrollTop } : null;
  }, [recentScrollerRef]);
  const revealWhenSentinelNear = useSessionListPaging(
    recentScrollerRef,
    recentSentinelRef,
    open && !panelActive && recentOpen && hasMoreRecentRows,
    visibleRecentRowCount,
    revealMoreRecentRows
  );
  const revealWhenArchivedSentinelNear = useSessionListPaging(
    recentScrollerRef,
    archivedSentinelRef,
    open && !panelActive && archivedOpen && hasMoreArchivedRows,
    visibleArchivedRows.length,
    revealMoreArchivedRows
  );
  const handleRecentScroll = useCallback(() => {
    const scroller = recentScrollerRef.current;
    // An async scroll event echoing our own scrollTop compensation while a
    // category FLIP animation is running must not overwrite the settled layout
    // anchor with mid-transform coordinates.
    const echo =
      scroller &&
      scroller.dataset.sidebarMotion === '1' &&
      recentScrollAnchorRef.current &&
      Math.abs(scroller.scrollTop - recentScrollAnchorRef.current.scrollTop) <= 0.5;
    if (!echo) {
      cancelMotion?.();
      captureRecentScrollAnchor();
    }
    revealWhenSentinelNear();
    revealWhenArchivedSentinelNear();
  }, [
    cancelMotion,
    captureRecentScrollAnchor,
    recentScrollerRef,
    revealWhenSentinelNear,
    revealWhenArchivedSentinelNear,
  ]);
  // biome-ignore lint/correctness/useExhaustiveDependencies: list layout inputs (sections, counts, rows) trigger scroll-anchor compensation
  useLayoutEffect(() => {
    if (!open || panelActive) return;
    const scroller = recentScrollerRef.current;
    const previousIds = recentRowIdsRef.current;
    const nextIds = rows.map((session) => session.id);
    recentRowIdsRef.current = nextIds;
    const anchor = recentScrollAnchorRef.current;
    if (!anchor) return;
    if (
      scroller &&
      scroller.scrollTop <= 1 &&
      (sessionListInsertedAtTop(previousIds, nextIds) || sessionListKeepsExistingTopInsert(previousIds, nextIds))
    ) {
      recentScrollAnchorRef.current = null;
      return;
    }
    if (scroller && scroller.scrollTop > 1) {
      cancelMotion?.();
      // The reader's row is the first visible one that stayed in place in its
      // list (still beside a neighbour, or still the first/last row of that
      // list): a row re-sorted by activity left both neighbours and its edge,
      // while a 1–2 row category whose neighbour moved to a status group keeps
      // its remaining row anchored instead of jumping to the next section.
      const inList = anchor.rows.filter(({ row }) => row.isConnected && scroller.contains(row));
      const kept = inList.find(({ row, list, previous, next }) => {
        if (row.parentElement !== list) return false;
        const currentPrevious = sessionRowNeighbour(row, -1);
        const currentNext = sessionRowNeighbour(row, 1);
        return (
          (previous !== null && currentPrevious === previous) ||
          (next !== null && currentNext === next) ||
          (previous === null && currentPrevious === null) ||
          (next === null && currentNext === null)
        );
      });
      const reader = kept ?? inList[0];
      if (reader) {
        const { row } = reader;
        // WebKit applies an async/momentum scroll position before reporting it
        // in a scroll event, so scrollTop may already be past the anchor: that
        // move is the reader's. Only a clamp (content shrank under a list at
        // its end) lowers scrollTop without the reader.
        const moved = scroller.scrollTop - anchor.scrollTop;
        const clamped = moved < 0 && scroller.scrollTop >= scroller.scrollHeight - scroller.clientHeight - 1;
        const expectedOffset = reader.offset - (clamped ? 0 : moved);
        const delta = row.getBoundingClientRect().top - scroller.getBoundingClientRect().top - expectedOffset;
        if (Number.isFinite(delta) && Math.abs(delta) > 0.5) {
          scroller.scrollTop = Math.max(0, scroller.scrollTop + delta);
        }
      }
    }
    // Store the settled geometry for the next catalog insertion/reorder. The
    // browser's native anchor is disabled on this scroller, so this is the only
    // compensation and the same row stays at the same screen coordinate.
    captureRecentScrollAnchor();
  }, [
    allRows,
    archivedOpen,
    agentsOpen,
    cancelMotion,
    favoritesOpen,
    needsOpen,
    workingOpen,
    hiddenSections,
    captureRecentScrollAnchor,
    projectOpen,
    projectGroups,
    projectRowLimits,
    sectionOrder.orderedIds,
    open,
    panelActive,
    recentOpen,
    rows,
    statusPlacement,
    rowOrder,
    visibleRecentRowCount,
  ]);
  return {
    recentScrollerRef,
    recentSentinelRef,
    hasMoreRecentRows,
    archivedSentinelRef,
    visibleArchivedRows,
    hasMoreArchivedRows,
    handleRecentScroll,
  };
}
