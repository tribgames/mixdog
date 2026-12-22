// Effect hooks of the per-pane right dock (PaneSideDock): cell measuring,
// expanded sheet geometry and the surface close request. Each takes only the values it reads.
import {
  type KeyboardEvent as ReactKeyboardEvent,
  type PointerEvent as ReactPointerEvent,
  type RefObject,
  useCallback,
  useEffect,
  useInsertionEffect,
  useLayoutEffect,
  useRef,
  useState,
  useSyncExternalStore,
} from 'react';
import { cancelLayoutFrame, scheduleLayoutFrame } from './interaction-frame-scheduler';
import { PANE_DOCK_CLOSE_EVENT } from './pane-dock-chrome';
import { paneOverlayRoom } from './pane-side-dock-model';
import {
  getSessionPanelShown,
  getSidePanelPosition,
  resolveSidePanelPlacement,
  subscribeSessionPanelShown,
  subscribeSidePanelPosition,
  type SidePanelPlacement,
} from './side-panel-preferences';
import { expandedDockRect } from './surface-slots';
import { isActiveResize, onActiveResizeEnd, useResizeGesture } from './resize-gesture';
import { SIDE_FILE_PROBLEMS_DEFAULT_HEIGHT } from './side-file-problems';
import type { SideFileChrome } from './side-surface-strip';

/**
 * Lazy panel mounting. The focused pane may hidden-mount its shell after
 * boot; every other pane stays lazy until first expand, and once opened a
 * panel remains mounted so tree expansions and scroll survive fold/unfold.
 * An open dock always carries its body: a cold dock mounts it in the opening
 * commit, so the sheet never paints empty. Only the closed prewarm attaches
 * the body a frame after its hidden shell.
 */
export function useDockMounting(openNow: boolean, prewarm: boolean) {
  const everOpened = useRef(openNow);
  if (openNow) everOpened.current = true;
  const panelMounted = openNow || everOpened.current || prewarm;
  const [warmed, setWarmed] = useState(false);
  const opened = everOpened.current;
  useEffect(() => {
    if (warmed || opened || !prewarm) return undefined;
    const frame = window.requestAnimationFrame(() => setWarmed(true));
    return () => window.cancelAnimationFrame(frame);
  }, [warmed, opened, prewarm]);
  return { panelMounted, dockBodyMounted: opened || warmed };
}

/**
 * The phone sheet's exit slide. A close keeps the sheet's last open body on
 * screen while the sheet's own transform transition carries it off: true from
 * the close commit until that transition ends or is cancelled (filtered to the
 * sheet and its transform), false at once on a reopen and whenever no such
 * transition runs (an instant close, reduced motion). The close itself stays
 * semantic and immediate; the caller keeps the closing body hidden, inert and
 * aria-hidden.
 */
export function useSheetExit(hostRef: RefObject<HTMLElement | null>, open: boolean, sheet: boolean): boolean {
  const [exit, setExit] = useState({ open, closing: false });
  let closing = exit.closing;
  if (exit.open !== open) {
    closing = sheet && !open;
    setExit({ open, closing });
  }
  useLayoutEffect(() => {
    if (!closing) return undefined;
    const host = hostRef.current;
    const end = () => setExit((current) => (current.closing ? { ...current, closing: false } : current));
    const sliding = host
      ?.getAnimations()
      .some((a) => a instanceof CSSTransition && a.transitionProperty === 'transform' && a.playState === 'running');
    if (!host || !sliding) {
      end();
      return undefined;
    }
    const settle = (event: TransitionEvent) => {
      if (event.target === host && event.propertyName === 'transform') end();
    };
    host.addEventListener('transitionend', settle);
    host.addEventListener('transitioncancel', settle);
    return () => {
      host.removeEventListener('transitionend', settle);
      host.removeEventListener('transitioncancel', settle);
    };
  }, [closing, hostRef]);
  return closing;
}

/** The side file tabs' strip chrome (one per mounted editor, keyed by file
 *  key; the setter of a key is stable) and the Problems split (open state +
 *  height). */
export function useSideFileProblems(hasSideFile: boolean) {
  const [fileChromes, setFileChromes] = useState<Readonly<Record<string, SideFileChrome | null>>>({});
  const chromeSetters = useRef(new Map<string, (chrome: SideFileChrome | null) => void>());
  const chromeSetter = useCallback((fileKey: string) => {
    let setter = chromeSetters.current.get(fileKey);
    if (!setter) {
      setter = (chrome) =>
        setFileChromes((current) => {
          if ((current[fileKey] ?? null) === chrome) return current;
          if (chrome === null) {
            const { [fileKey]: _gone, ...rest } = current;
            return rest;
          }
          return { ...current, [fileKey]: chrome };
        });
      chromeSetters.current.set(fileKey, setter);
    }
    return setter;
  }, []);
  const [fileProblemsOpen, setFileProblemsOpen] = useState(false);
  const [fileProblemsHeight, setFileProblemsHeight] = useState(SIDE_FILE_PROBLEMS_DEFAULT_HEIGHT);
  const toggleFileProblems = useCallback(() => setFileProblemsOpen((open) => !open), []);
  useEffect(() => {
    if (!hasSideFile) setFileProblemsOpen(false);
  }, [hasSideFile]);
  return {
    fileChromes,
    chromeSetter,
    fileProblemsOpen,
    setFileProblemsOpen,
    fileProblemsHeight,
    setFileProblemsHeight,
    toggleFileProblems,
  };
}
export type SideFileProblemsState = ReturnType<typeof useSideFileProblems>;

export const commitWidthPref = (key: string, value: number) => {
  try {
    window.localStorage.setItem(key, String(value));
  } catch {
    /* session-only */
  }
};

/**
 * Drag-resize of the panel column: every surface (panel, browser/file,
 * terminal) shares one width preference, which a gesture previews and
 * commits. A cancel restores the stored preference as it stood when the
 * gesture began, not the constrained rendered width it reports.
 */
export function usePanelWidthDrag({
  dockPref,
  setDockPref,
  storageKey,
  preview,
}: {
  dockPref: number;
  setDockPref: (width: number) => void;
  storageKey: string;
  preview?: (width: number | null) => void;
}) {
  // The stored preference as it stood when a panel resize gesture began: a
  // cancel restores it rather than the constrained rendered width.
  const panelWidthSnapshot = useRef<number | null>(null);
  return (next: number, phase: 'preview' | 'commit' | 'cancel') => {
    if (phase === 'preview' && panelWidthSnapshot.current === null) panelWidthSnapshot.current = dockPref;
    if (phase === 'cancel') {
      const snapshot = panelWidthSnapshot.current;
      panelWidthSnapshot.current = null;
      preview?.(null);
      if (snapshot !== null) setDockPref(snapshot);
      return;
    }
    if (phase === 'preview' && preview) {
      preview(next);
      return;
    }
    if (phase === 'commit') {
      panelWidthSnapshot.current = null;
      preview?.(null);
    }
    setDockPref(next);
    if (phase === 'commit') commitWidthPref(storageKey, next);
  };
}

/** How wide a diff drag may preview before the layout clamps it: the room the
 *  dock around `container` leaves its sibling column. */
function diffPreviewMax(container: HTMLElement | null, startWidth: number, minWidth: number, maxWidth: number): number {
  const dock = container?.closest<HTMLElement>('.pane-side-dock');
  if (!dock) return maxWidth;
  const dockWidth = dock.clientWidth;
  if (dock.dataset.expanded === 'true' && dockWidth > 0) {
    return Math.max(minWidth, Math.min(maxWidth, dockWidth - minWidth));
  }
  const cellWidth = dock.parentElement?.clientWidth ?? 0;
  if (cellWidth <= 0) return maxWidth;
  const siblingWidth = dockWidth > startWidth ? dockWidth - startWidth : minWidth;
  const overlayRoom = paneOverlayRoom(cellWidth);
  const bottom = dock.dataset.placement === 'bottom';
  const avail = bottom ? cellWidth - 2 : overlayRoom < minWidth * 2 ? cellWidth : overlayRoom;
  return Math.max(minWidth, Math.min(maxWidth, Math.round(avail - siblingWidth)));
}

/**
 * Drag-resize of the diff pair column. A cancel restores the preference as it
 * stood when the gesture began; a commit persists the dragged width through
 * `commitWidth`.
 */
export function useDiffColumnResize({
  diffPref,
  setDiffPref,
  getDiffWidth,
  minWidth,
  maxWidth,
  commitWidth,
  preview,
}: {
  diffPref: number;
  setDiffPref: (width: number) => void;
  getDiffWidth: () => number;
  minWidth: number;
  maxWidth: number;
  commitWidth: (width: number) => void;
  preview?: (width: number | null) => void;
}) {
  const diffResizeStart = useRef<{
    x: number;
    width: number;
    pref: number;
    previewMax: number;
    container: HTMLElement | null;
  } | null>(null);
  const diffDragPending = useRef<number | null>(null);
  const previewFrameKey = useRef({});
  const diffResizeGesture = useResizeGesture((commit) => {
    cancelLayoutFrame(previewFrameKey.current);
    const start = diffResizeStart.current;
    if (!start) return;
    diffResizeStart.current = null;
    const pending = diffDragPending.current;
    diffDragPending.current = null;
    // Always restore the React-controlled width before committing or cancelling:
    // if resolveDockLayout clamps diffWidth to the same value, React skips
    // writing the unchanged style prop, so leaving an imperative preview value
    // on the DOM would keep it permanently out of sync.
    if (preview) {
      preview(null);
    } else {
      const currentWidth = getDiffWidth();
      const restoredWidth = currentWidth > 0 ? currentWidth : start.width;
      start.container?.style.setProperty('--pane-dock-diff-width', `${restoredWidth}px`);
    }
    // Only a width the gesture changed is written: one that never left its
    // starting width, or came back to it, puts back the preference.
    if (pending === null) return;
    if (commit && pending !== start.width) {
      setDiffPref(pending);
      commitWidth(pending);
    } else {
      setDiffPref(start.pref);
    }
  });
  return {
    onPointerDown: (event: ReactPointerEvent<HTMLDivElement>) => {
      if (event.button !== 0) return;
      const container =
        event.currentTarget.closest<HTMLElement>('.pane-dock-diff-column') ?? event.currentTarget.parentElement;
      const startWidth = getDiffWidth();
      const previewMax = diffPreviewMax(container, startWidth, minWidth, maxWidth);
      diffResizeGesture.begin(event);
      diffResizeStart.current = { x: event.clientX, width: startWidth, pref: diffPref, previewMax, container };
      diffDragPending.current = null;
    },
    onPointerMove: (event: ReactPointerEvent<HTMLDivElement>) => {
      const start = diffResizeStart.current;
      if (!start || !event.currentTarget.hasPointerCapture(event.pointerId)) return;
      const next = Math.max(minWidth, Math.min(maxWidth, Math.round(start.width + (start.x - event.clientX))));
      // Movement that leaves the width where it started (straight along the edge) is no resize yet.
      if (diffDragPending.current === null && next === start.width) return;
      diffDragPending.current = next;
      scheduleLayoutFrame(previewFrameKey.current, () => {
        const width = diffDragPending.current;
        if (width === null) return;
        if (preview) {
          preview(width);
          return;
        }
        const clamped = Math.max(minWidth, Math.min(start.previewMax, width));
        start.container?.style.setProperty('--pane-dock-diff-width', `${clamped}px`);
      });
    },
    onKeyDown: (event: ReactKeyboardEvent<HTMLDivElement>) => {
      if (event.key !== 'ArrowLeft' && event.key !== 'ArrowRight') return;
      event.preventDefault();
      const step = event.shiftKey ? 48 : 24;
      const delta = event.key === 'ArrowLeft' ? step : -step;
      const current = getDiffWidth();
      const next = Math.max(minWidth, Math.min(maxWidth, Math.round(current + delta)));
      if (next === current) return;
      setDiffPref(next);
      commitWidth(next);
    },
    ...diffResizeGesture.handlers,
  };
}

function frameCoalesced(measure: () => void): { schedule(): void; cancel(): void } {
  let frame: number | null = null;
  const raf =
    typeof window.requestAnimationFrame === 'function'
      ? window.requestAnimationFrame.bind(window)
      : typeof globalThis.requestAnimationFrame === 'function'
        ? globalThis.requestAnimationFrame
        : null;
  const cancelRaf =
    typeof window.cancelAnimationFrame === 'function'
      ? window.cancelAnimationFrame.bind(window)
      : typeof globalThis.cancelAnimationFrame === 'function'
        ? globalThis.cancelAnimationFrame
        : null;
  return {
    schedule: () => {
      if (!raf) {
        measure();
        return;
      }
      if (frame !== null) return;
      frame = raf(() => {
        frame = null;
        measure();
      });
    },
    cancel: () => {
      if (frame !== null && cancelRaf) cancelRaf(frame);
    },
  };
}

/** The dock measures its own pane cell while mounted so opening a dock
 *  resolves exact inline/overlay geometry on the opening commit. The first
 *  measure runs in the layout effect before first paint; subsequent
 *  ResizeObserver updates coalesce onto an animation frame without forcing
 *  synchronous React flushes. `layoutAt` names the layout a width gives: a
 *  divider drag renders the dock only as that changes, and the width it ends
 *  at is taken in after it. */
export function useDockCellWidth(
  hostRef: RefObject<HTMLDivElement | null>,
  active: boolean,
  measureSignal?: unknown,
  layoutAt?: RefObject<(cellWidth: number) => string>
): number {
  const [cellWidth, setCellWidth] = useState(0);
  const shownWidth = useRef(cellWidth);
  shownWidth.current = cellWidth;
  useLayoutEffect(() => {
    if (!active) return undefined;
    const cell = hostRef.current?.parentElement;
    if (!cell) return undefined;
    const measure = () => setCellWidth((current) => (current === cell.clientWidth ? current : cell.clientWidth));
    measure();
    if (typeof ResizeObserver === 'undefined') return undefined;
    const follow = () => {
      if (layoutAt && isActiveResize() && layoutAt.current(cell.clientWidth) === layoutAt.current(shownWidth.current))
        return;
      measure();
    };
    const scheduled = frameCoalesced(follow);
    const observer = new ResizeObserver(scheduled.schedule);
    observer.observe(cell);
    const stopResizeEnd = onActiveResizeEnd(scheduled.schedule);
    return () => {
      observer.disconnect();
      stopResizeEnd();
      scheduled.cancel();
    };
  }, [hostRef, active, layoutAt]);
  // biome-ignore lint/correctness/useExhaustiveDependencies: `measureSignal` is not read inside; its change must re-measure the cell
  useLayoutEffect(() => {
    if (!active) return;
    const cell = hostRef.current?.parentElement;
    if (!cell) return;
    setCellWidth((current) => (current === cell.clientWidth ? current : cell.clientWidth));
  }, [hostRef, active, measureSignal]);
  return cellWidth;
}

const inlineDockClaims = new WeakMap<HTMLElement, Set<object>>();

function claimInlineDock(column: HTMLElement, claim: object): void {
  let claims = inlineDockClaims.get(column);
  if (!claims) {
    claims = new Set();
    inlineDockClaims.set(column, claims);
  }
  claims.add(claim);
  column.dataset.inlineDock = 'true';
}

function releaseInlineDock(column: HTMLElement, claim: object): void {
  const claims = inlineDockClaims.get(column);
  claims?.delete(claim);
  if (!claims?.size) delete column.dataset.inlineDock;
}

/** Marks the `.main-panel` around `hostRef` with `data-inline-dock="true"`
 *  while this dock is inline: `inline.current`, written by the dock's render
 *  as exactly what its own data-open / data-overlay / data-expanded say (open,
 *  not overlaying, not expanded). Several panes each own a dock; the flag
 *  holds while any of them is inline.
 *
 *  Written in an insertion effect: React runs every insertion effect of a
 *  commit (in its mutation phase, release on unmount included) before any
 *  layout effect of that commit, so no layout effect anywhere in the tree —
 *  the dock's own measurements, its children's, a sibling's — can measure the
 *  layout the flag is about to change, just as with the `:has()` it replaces.
 *  The one commit an insertion effect cannot reach the host is the one that
 *  creates it (React attaches refs in the layout phase); there the layout
 *  effect below claims it, so the caller calls this before its measuring
 *  hooks. */
export function useInlineDockFlag(
  hostRef: RefObject<HTMLDivElement | null>,
  inline: { readonly current: boolean }
): void {
  const claim = useRef<object>({});
  const held = useRef<HTMLElement | null>(null);
  const sync = () => {
    const host = hostRef.current;
    // Inline but not attached yet: the commit that creates the host (the layout effect syncs it).
    if (inline.current && !host) return;
    const column = inline.current && host ? host.closest<HTMLElement>('.main-panel') : null;
    if (column === held.current) return;
    if (held.current) releaseInlineDock(held.current, claim.current);
    if (column) claimInlineDock(column, claim.current);
    held.current = column;
  };
  useInsertionEffect(sync);
  // Known limit, the commit that creates the host only: the claim lands here,
  // so layout effects of earlier siblings and of the dock body's children in
  // that one commit can measure the pre-flag layout (their observers measure
  // again); the first paint is still flagged. Every later commit is exact.
  useLayoutEffect(sync);
  useInsertionEffect(
    () => () => {
      if (held.current) releaseInlineDock(held.current, claim.current);
      held.current = null;
    },
    []
  );
}

/** Bottom placement: the dock's own height preference, shared by every pane. */
export const PANE_SIDE_DOCK_HEIGHT_KEY = 'mixdog.desktop.pane-side-dock-height.v1';
export const PANE_SIDE_DOCK_MIN_HEIGHT = 160;
export const PANE_SIDE_DOCK_DEFAULT_HEIGHT = 320;
/** The chat keeps at least this much of the cell above a bottom dock. */
export const PANE_SIDE_DOCK_BOTTOM_CHAT_FLOOR = 200;

/** A bottom dock's rendered height: the preference, held between the dock
 *  floor and what leaves the chat its floor. `room` is the height the chat
 *  and the dock share (see paneDockRoom); null = not measured yet. A measured
 *  0 (fixed rows fill a short pane) holds the dock at its floor. */
export function clampPaneDockHeight(pref: number, room: number | null): number {
  const max =
    room === null
      ? Number.POSITIVE_INFINITY
      : Math.max(PANE_SIDE_DOCK_MIN_HEIGHT, room - PANE_SIDE_DOCK_BOTTOM_CHAT_FLOOR);
  const value = Number.isFinite(pref) ? pref : PANE_SIDE_DOCK_DEFAULT_HEIGHT;
  return Math.round(Math.min(max, Math.max(PANE_SIDE_DOCK_MIN_HEIGHT, value)));
}

/** The axis the dock's resize edge drags along: width beside the chat,
 *  height below it. */
export function paneDockResizeAxis(placement: SidePanelPlacement): 'width' | 'height' {
  return placement === 'bottom' ? 'height' : 'width';
}

function subscribeSidePanelPlacement(listener: () => void): () => void {
  const unsubscribe = subscribeSidePanelPosition(listener);
  // Dropped here too: this listener may run before the module's own one.
  const onResize = () => {
    dropPlacementViewport();
    listener();
  };
  window.addEventListener('resize', onResize);
  return () => {
    unsubscribe();
    window.removeEventListener('resize', onResize);
  };
}

/** The viewport the placement was resolved for, dropped on every resize.
 *  React reads the snapshot in each render and again inside the commit, and
 *  reading window.innerWidth lays the page out: every pane render after a DOM
 *  change paid a forced layout for an answer that only a resize can change. */
let placementViewport: { width: number; height: number } | null = null;
let placementViewportWatched = false;
function dropPlacementViewport(): void {
  placementViewport = null;
}
function viewportForPlacement(): { width: number; height: number } {
  if (!placementViewportWatched) {
    placementViewportWatched = true;
    window.addEventListener('resize', dropPlacementViewport);
  }
  placementViewport ??= { width: window.innerWidth, height: window.innerHeight };
  return placementViewport;
}

function sidePanelPlacementSnapshot(): SidePanelPlacement {
  const { width, height } = viewportForPlacement();
  return resolveSidePanelPlacement(getSidePanelPosition(), width, height);
}

/** The desktop placement of the pane docks: the stored position, with Auto
 *  following the window shape (re-renders only when the answer flips). */
export function useSidePanelPlacement(): SidePanelPlacement {
  return useSyncExternalStore(subscribeSidePanelPlacement, sidePanelPlacementSnapshot, () => 'right');
}

/** Whether the session panel shows on desktop (the pane header's toggle). */
export function useSessionPanelShown(): boolean {
  return useSyncExternalStore(subscribeSessionPanelShown, getSessionPanelShown, () => true);
}

/** The cell rows that share the chat's column and never yield to the dock:
 *  everything in flow except the chat stack itself and the dock (or its
 *  expanded spacer) — the tab strip, the Problems panel, the footer slot.
 *  The session rail is a column beside the chat, not a row above the dock. */
function isFixedPaneRow(child: Element, host: Element): child is HTMLElement {
  if (child === host || !(child instanceof HTMLElement)) return false;
  if (
    child.classList.contains('pane-surface-stack') ||
    child.classList.contains('pane-side-dock-spacer') ||
    child.classList.contains('session-rail')
  )
    return false;
  const position = window.getComputedStyle(child).position;
  return position !== 'absolute' && position !== 'fixed';
}

function paneDockRoom(host: HTMLElement): number {
  const cell = host.parentElement;
  if (!cell) return 0;
  let fixed = 0;
  for (const child of Array.from(cell.children)) {
    if (isFixedPaneRow(child, host)) fixed += child.offsetHeight;
  }
  const style = window.getComputedStyle(host);
  const margins = (Number.parseFloat(style.marginTop) || 0) + (Number.parseFloat(style.marginBottom) || 0);
  return Math.max(0, cell.clientHeight - fixed - margins);
}

/** Measures paneDockRoom while docked below the chat: again whenever the cell
 *  resizes (window shrink), a fixed row resizes (Problems drag) or a row
 *  mounts or unmounts (Problems opens or closes). */
export function useDockRoomHeight(hostRef: RefObject<HTMLDivElement | null>, active: boolean): number | null {
  const [room, setRoom] = useState<number | null>(null);
  useLayoutEffect(() => {
    if (!active) return undefined;
    const host = hostRef.current;
    const cell = host?.parentElement;
    if (!host || !cell) return undefined;
    const measure = () => {
      const next = paneDockRoom(host);
      setRoom((current) => (current === next ? current : next));
    };
    const scheduled = frameCoalesced(measure);
    const resizes = typeof ResizeObserver === 'undefined' ? null : new ResizeObserver(scheduled.schedule);
    const observeRows = () => {
      if (!resizes) return;
      resizes.disconnect();
      resizes.observe(cell);
      for (const child of Array.from(cell.children)) if (isFixedPaneRow(child, host)) resizes.observe(child);
    };
    const rows =
      typeof MutationObserver === 'undefined'
        ? null
        : new MutationObserver(() => {
            observeRows();
            measure();
          });
    rows?.observe(cell, { childList: true });
    observeRows();
    measure();
    return () => {
      rows?.disconnect();
      resizes?.disconnect();
      scheduled.cancel();
    };
  }, [hostRef, active]);
  return room;
}

/**
 * Drag-resize of a bottom dock's top edge. Dragging up grows the dock: its
 * element takes the height once per frame, the preference only at the end. A
 * cancel restores the preference as it stood when the gesture began, a
 * commit persists the dragged height.
 */
export function useDockHeightDrag({
  hostRef,
  heightPref,
  setHeightPref,
  renderedHeight,
  hostHeight,
  room,
  storageKey,
}: {
  hostRef: RefObject<HTMLDivElement | null>;
  heightPref: number;
  setHeightPref: (height: number) => void;
  renderedHeight: number;
  /** The height React writes on the host: none once the dock is closed or at the side. */
  hostHeight: number | undefined;
  /** See paneDockRoom. */
  room: number | null;
  storageKey: string;
}) {
  const start = useRef<{ y: number; height: number; pref: number } | null>(null);
  const pending = useRef<number | null>(null);
  const frameKey = useRef({});
  useEffect(() => () => cancelLayoutFrame(frameKey.current), []);
  const applyHeight = (height: number | undefined) => {
    if (hostRef.current) hostRef.current.style.height = height === undefined ? '' : `${height}px`;
  };
  const gesture = useResizeGesture((commit) => {
    cancelLayoutFrame(frameKey.current);
    const current = start.current;
    if (!current) return;
    start.current = null;
    const changed = pending.current;
    pending.current = null;
    // Only a height the gesture changed is written; otherwise the preference is put back.
    if (changed === null) return;
    // Back to the height React wrote, so its own write of the next one is not skipped.
    applyHeight(hostHeight);
    if (commit && changed !== current.height) {
      setHeightPref(changed);
      commitWidthPref(storageKey, changed);
    } else {
      setHeightPref(current.pref);
    }
  });
  return {
    onPointerDown: (event: ReactPointerEvent<HTMLDivElement>) => {
      if (event.button !== 0) return;
      gesture.begin(event);
      start.current = { y: event.clientY, height: renderedHeight, pref: heightPref };
      pending.current = null;
    },
    onPointerMove: (event: ReactPointerEvent<HTMLDivElement>) => {
      const current = start.current;
      if (!current || !event.currentTarget.hasPointerCapture(event.pointerId)) return;
      const next = clampPaneDockHeight(current.height + (current.y - event.clientY), room);
      // Movement that leaves the height where it started (sideways) is no resize yet.
      if (pending.current === null && next === current.height) return;
      if (pending.current === next) return;
      pending.current = next;
      scheduleLayoutFrame(frameKey.current, () => applyHeight(next));
    },
    ...gesture.handlers,
  };
}

/**
 * Expanded in-flow surfaces (file, diff, Changes): transient dock state, like
 * the browser/terminal roots. The dock sheet then covers the main panel
 * (fixed rect, same box and gaps as an expanded browser/terminal) while a
 * spacer keeps its column, so the conversation never reflows or unmounts.
 */
export function useDockExpansion(
  hostRef: RefObject<HTMLDivElement | null>,
  surface: string,
  view: string | null,
  openNow: boolean
) {
  const [expanded, setExpanded] = useState(false);
  const [expandedRect, setExpandedRect] = useState<ReturnType<typeof expandedDockRect>>(undefined);
  const restWidth = useRef(0);
  const restHeight = useRef(0);
  const toggleExpanded = useCallback(
    () =>
      setExpanded((value) => {
        if (!value) {
          const rect = hostRef.current?.getBoundingClientRect();
          restWidth.current = Math.round(rect?.width ?? 0);
          restHeight.current = Math.round(rect?.height ?? 0);
        }
        return !value;
      }),
    [hostRef]
  );
  // Switching surface/view or closing the dock resets expansion.
  // biome-ignore lint/correctness/useExhaustiveDependencies: the keys are the reset triggers, not values the body reads
  useEffect(() => {
    setExpanded(false);
  }, [surface, view, openNow]);
  useLayoutEffect(() => {
    const host = hostRef.current;
    if (!expanded || !openNow || !host) {
      setExpandedRect(undefined);
      return undefined;
    }
    const measure = () => setExpandedRect(expandedDockRect(host));
    measure();
    window.addEventListener('resize', measure);
    const panel = host.closest('.main-panel');
    const observer = panel && typeof ResizeObserver !== 'undefined' ? new ResizeObserver(measure) : null;
    if (panel) observer?.observe(panel);
    return () => {
      window.removeEventListener('resize', measure);
      observer?.disconnect();
    };
  }, [hostRef, expanded, openNow]);
  return { expanded, expandedRect, restWidth, restHeight, toggleExpanded };
}

/**
 * Surfaces live in their own React roots; their header X asks the dock
 * showing that surface to fold. A session surface (browser, terminal) floats
 * outside the dock, so clicking it never focuses the pane: the session it
 * names picks the dock. Without one, the focused dock takes it.
 */
export function useDockCloseRequest(
  active: boolean,
  surface: string,
  focused: boolean,
  onClose: () => void,
  sessionId = '',
  /** Another session whose surface this dock shows (a child's terminal): its X names that session. */
  shownSessionId = ''
) {
  useEffect(() => {
    if (!active) return undefined;
    const onCloseRequest = (event: Event) => {
      const detail = (event as CustomEvent<{ surface?: string; sessionId?: string }>).detail;
      if (detail?.surface !== surface) return;
      if (detail.sessionId ? detail.sessionId === sessionId || detail.sessionId === shownSessionId : focused) onClose();
    };
    window.addEventListener(PANE_DOCK_CLOSE_EVENT, onCloseRequest);
    return () => window.removeEventListener(PANE_DOCK_CLOSE_EVENT, onCloseRequest);
  }, [active, surface, focused, onClose, sessionId, shownSessionId]);
}
