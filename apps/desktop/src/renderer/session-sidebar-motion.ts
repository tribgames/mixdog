// Smooth vertical FLIP motion when a session's status moves it between sidebar
// categories (확인 필요, 작업 중, 최근, project folders), or new activity re-sorts
// a list: travelling rows glide to their new place and surrounding
// headers/rows slide to make or close space instead of jumping in one frame.
import React, { useCallback, useEffect, useLayoutEffect, useRef } from 'react';
import type { SidebarStatusPlacement } from './session-sidebar-status-groups';

/** Dispatched on the Sessions scroller whenever active category FLIP
 *  animations finish or are cancelled, so any deferred layout measurement
 *  (such as virtualized row geometry) replays on clean layout coordinates. */
export const SIDEBAR_MOTION_SETTLED_EVENT = 'mixdog:sidebar-motion-settled';

const DURATION_MS = 180;
const EASING = 'cubic-bezier(0.2, 0.8, 0.2, 1)';
const VIEWPORT_MARGIN_PX = 120;
const MIN_TRAVEL_PX = 0.5;
const ENTER_OFFSET_PX = 6;
const MAX_TRAVEL_FALLBACK_PX = 420;
const MOTION_SELECTOR = '.sidebar-category-header, .session-subheading, .session-row, .sidebar-section-empty';

interface CapturedItem {
  element: HTMLElement;
  top: number;
  sectionKey: string;
}

interface MotionSnapshot {
  to: SidebarStatusPlacement;
  order: readonly string[];
  byElement: Map<HTMLElement, CapturedItem>;
  bySessionId: Map<string, CapturedItem[]>;
  byKey: Map<string, CapturedItem>;
}

interface ActiveMotion {
  animation: Animation;
  restoreZIndex: (() => void) | null;
}

interface MotionGate {
  open: boolean;
  panelActive: boolean;
  sessionsReady: boolean;
  statusPlacement: SidebarStatusPlacement;
  /** The rows that change lists or places on their own (sessions, bots, rooms): any change glides the list. */
  rowOrder: readonly string[];
}

function motionLive(gate: Pick<MotionGate, 'open' | 'panelActive' | 'sessionsReady'>): boolean {
  return gate.open && !gate.panelActive && gate.sessionsReady;
}

function sameOrder(left: readonly string[], right: readonly string[]): boolean {
  return left === right || (left.length === right.length && left.every((id, index) => id === right[index]));
}

/** `order` as one array for as long as its ids stand: the list re-anchors and ends its motion on a new one. */
export function useKeptOrder(order: readonly string[]): readonly string[] {
  const committed = useRef(order);
  const kept = sameOrder(committed.current, order) ? committed.current : order;
  useLayoutEffect(() => {
    committed.current = kept;
  }, [kept]);
  return kept;
}

function snapshotOf(snapshot: MotionSnapshot, gate: Pick<MotionGate, 'statusPlacement' | 'rowOrder'>): boolean {
  return snapshot.to === gate.statusPlacement && snapshot.order === gate.rowOrder;
}

function sectionKeyOf(section: Element | null): string {
  if (!section) return '';
  const status = section.getAttribute('data-status-group');
  if (status) return `status:${status}`;
  const project = section.getAttribute('data-project-key');
  if (project) return `project:${project}`;
  if (section.classList.contains('sidebar-agents')) return 'agents';
  if (section.classList.contains('sidebar-favorites')) return 'favorites';
  if (section.classList.contains('sidebar-archived')) return 'archived';
  return 'recent';
}

function motionKeyOf(
  element: HTMLElement
): { key: string; sectionKey: string; sessionId: string; isSessionRow: boolean } | null {
  const sectionKey = sectionKeyOf(element.closest('section.sidebar-recent'));
  if (element.classList.contains('sidebar-category-header')) {
    return sectionKey ? { key: `hdr:${sectionKey}`, sectionKey, sessionId: '', isSessionRow: false } : null;
  }
  if (element.classList.contains('session-subheading')) {
    const label = element.querySelector('.session-subheading-name')?.textContent?.trim() ?? '';
    return sectionKey ? { key: `sub:${sectionKey}:${label}`, sectionKey, sessionId: '', isSessionRow: false } : null;
  }
  if (element.classList.contains('session-row')) {
    const sessionId = element.dataset.sessionId;
    if (sessionId) return { key: `row:${sessionId}`, sectionKey, sessionId, isSessionRow: true };
    const agentId = element.dataset.agentContact;
    if (agentId) return { key: `agent:${agentId}`, sectionKey, sessionId: '', isSessionRow: false };
    const roomId = element.dataset.agentRoom;
    if (roomId) return { key: `room:${roomId}`, sectionKey, sessionId: '', isSessionRow: false };
    if (element.classList.contains('project-group-more')) {
      return sectionKey ? { key: `more:${sectionKey}`, sectionKey, sessionId: '', isSessionRow: false } : null;
    }
  }
  if (element.classList.contains('sidebar-section-empty')) {
    return sectionKey ? { key: `empty:${sectionKey}`, sectionKey, sessionId: '', isSessionRow: false } : null;
  }
  return null;
}

function prefersReducedMotion(scroller: HTMLElement): boolean {
  const view = scroller.ownerDocument.defaultView;
  return view?.matchMedia?.('(prefers-reduced-motion: reduce)')?.matches === true;
}

function collectVisibleItems(scroller: HTMLElement) {
  const scrollerRect = scroller.getBoundingClientRect();
  const minY = -VIEWPORT_MARGIN_PX;
  const maxY = scrollerRect.height + VIEWPORT_MARGIN_PX;
  const elements: Array<{
    element: HTMLElement;
    key: string;
    sectionKey: string;
    sessionId: string;
    isSessionRow: boolean;
    top: number;
  }> = [];
  for (const element of scroller.querySelectorAll<HTMLElement>(MOTION_SELECTOR)) {
    const rect = element.getBoundingClientRect();
    if (rect.height <= 0) continue;
    const top = rect.top - scrollerRect.top;
    const bottom = rect.bottom - scrollerRect.top;
    if (bottom < minY || top > maxY) continue;
    const info = motionKeyOf(element);
    if (!info) continue;
    elements.push({ element, ...info, top });
  }
  return { scrollerHeight: scrollerRect.height, elements };
}

interface SidebarCategoryMotionHandle extends MotionGate {
  cancel(): void;
  /** Pre-commit snapshot invoked from `SidebarMotionCapture.getSnapshotBeforeUpdate`. */
  captureBeforeUpdate(prev: MotionGate, next: MotionGate): MotionSnapshot | null;
  /** Post-mutation cancel invoked from `SidebarMotionCapture.componentDidUpdate`
   *  ahead of sibling virtual-row and parent scroll-anchor layout effects. */
  prepareAfterMutation(snapshot: MotionSnapshot | null, next: MotionGate): void;
  /** Runs after scroll-anchor compensation to launch the FLIP pass. */
  playAfterScrollAnchor(): void;
}

interface SidebarMotionCaptureProps extends MotionGate {
  motion: SidebarCategoryMotionHandle;
}

/** Commit-boundary companion rendered immediately before the Sessions scroller:
 *  `getSnapshotBeforeUpdate` captures live visual geometry right before React
 *  mutates the DOM (never during interrupted concurrent renders), and
 *  `componentDidUpdate` cancels prior transforms before sibling virtual-row
 *  measurement and parent scroll-anchor compensation run. */
export class SidebarMotionCapture extends React.Component<SidebarMotionCaptureProps> {
  override getSnapshotBeforeUpdate(prevProps: SidebarMotionCaptureProps): MotionSnapshot | null {
    return this.props.motion.captureBeforeUpdate(prevProps, this.props);
  }

  override componentDidUpdate(
    _prevProps: SidebarMotionCaptureProps,
    _prevState: unknown,
    snapshot: MotionSnapshot | null
  ) {
    this.props.motion.prepareAfterMutation(snapshot, this.props);
  }

  override render() {
    return null;
  }
}

/** Creates the category-motion controller; pair with `<SidebarMotionCapture>`
 *  ahead of the scroller and `useSidebarCategoryMotionPlay` after
 *  `useSidebarListScroll`. */
export function useSidebarCategoryMotionCapture({
  scrollerRef,
  open,
  panelActive,
  sessionsReady,
  statusPlacement,
  rowOrder,
}: {
  scrollerRef: React.RefObject<HTMLDivElement | null>;
} & MotionGate): SidebarCategoryMotionHandle {
  const pendingSnapshotRef = useRef<MotionSnapshot | null>(null);
  const activeRef = useRef<Map<HTMLElement, ActiveMotion>>(new Map());

  const syncMarker = useCallback(() => {
    const scroller = scrollerRef.current;
    if (!scroller) return;
    const active = activeRef.current.size > 0;
    const wasActive = scroller.dataset.sidebarMotion === '1';
    if (active) {
      scroller.dataset.sidebarMotion = '1';
    } else if (wasActive) {
      delete scroller.dataset.sidebarMotion;
      const EventCtor = scroller.ownerDocument.defaultView?.Event ?? Event;
      scroller.dispatchEvent(new EventCtor(SIDEBAR_MOTION_SETTLED_EVENT));
    }
  }, [scrollerRef]);

  const cancel = useCallback(() => {
    if (activeRef.current.size === 0) return;
    for (const [element, entry] of [...activeRef.current]) {
      activeRef.current.delete(element);
      entry.restoreZIndex?.();
      try {
        entry.animation.cancel();
      } catch {
        // Ignore already-settled animations in detached subtrees.
      }
    }
    syncMarker();
  }, [syncMarker]);

  const captureBeforeUpdate = useCallback(
    (prev: MotionGate, next: MotionGate): MotionSnapshot | null => {
      const unmoved = prev.statusPlacement === next.statusPlacement && sameOrder(prev.rowOrder, next.rowOrder);
      if (!motionLive(prev) || !motionLive(next) || unmoved) return null;
      const scroller = scrollerRef.current;
      if (!scroller || scroller.clientHeight <= 0 || prefersReducedMotion(scroller)) return null;
      const { elements } = collectVisibleItems(scroller);
      if (elements.length === 0) return null;
      const byElement = new Map<HTMLElement, CapturedItem>();
      const bySessionId = new Map<string, CapturedItem[]>();
      const byKey = new Map<string, CapturedItem>();
      for (const item of elements) {
        const captured: CapturedItem = {
          element: item.element,
          top: item.top,
          sectionKey: item.sectionKey,
        };
        byElement.set(item.element, captured);
        if (item.sessionId) {
          const list = bySessionId.get(item.sessionId);
          if (list) list.push(captured);
          else bySessionId.set(item.sessionId, [captured]);
        } else {
          byKey.set(item.key, captured);
        }
      }
      return { to: next.statusPlacement, order: next.rowOrder, byElement, bySessionId, byKey };
    },
    [scrollerRef]
  );

  const prepareAfterMutation = useCallback(
    (snapshot: MotionSnapshot | null, next: MotionGate) => {
      if (!motionLive(next)) {
        pendingSnapshotRef.current = null;
        cancel();
        return;
      }
      if (snapshot && snapshotOf(snapshot, next)) {
        pendingSnapshotRef.current = snapshot;
        cancel();
      } else {
        pendingSnapshotRef.current = null;
      }
    },
    [cancel]
  );

  const playAfterScrollAnchor = useCallback(() => {
    const snapshot = pendingSnapshotRef.current;
    pendingSnapshotRef.current = null;
    const current = { statusPlacement, rowOrder };
    if (!snapshot || !snapshotOf(snapshot, current) || !motionLive({ open, panelActive, sessionsReady })) return;
    const scroller = scrollerRef.current;
    if (!scroller || scroller.clientHeight <= 0 || prefersReducedMotion(scroller)) return;
    cancel();
    const { scrollerHeight, elements } = collectVisibleItems(scroller);
    const maxTravel = Math.max(scrollerHeight, MAX_TRAVEL_FALLBACK_PX);

    // Pass 1: Match surviving DOM nodes directly so duplicate visible copies
    // of a session (e.g. Favorites + folder) never animate from each other.
    const matchedBefore = new Set<CapturedItem>();
    const matchedTarget = new Map<HTMLElement, { before: CapturedItem; crossCategory: boolean }>();
    const unmatchedAfterBySession = new Map<string, typeof elements>();

    for (const item of elements) {
      const sameElement = snapshot.byElement.get(item.element);
      if (sameElement) {
        matchedBefore.add(sameElement);
        matchedTarget.set(item.element, {
          before: sameElement,
          crossCategory: item.isSessionRow && sameElement.sectionKey !== item.sectionKey,
        });
        continue;
      }
      if (item.sessionId) {
        const list = unmatchedAfterBySession.get(item.sessionId);
        if (list) list.push(item);
        else unmatchedAfterBySession.set(item.sessionId, [item]);
      }
    }

    // Pass 2: Unmatched session rows match by sessionId only when there is an
    // unambiguous 1-to-1 source and destination.
    for (const [sessionId, destinations] of unmatchedAfterBySession) {
      if (destinations.length !== 1) continue;
      const sources = (snapshot.bySessionId.get(sessionId) ?? []).filter((entry) => !matchedBefore.has(entry));
      if (sources.length !== 1) continue;
      const source = sources[0];
      const destination = destinations[0];
      matchedBefore.add(source);
      matchedTarget.set(destination.element, {
        before: source,
        crossCategory: source.sectionKey !== destination.sectionKey,
      });
    }

    for (const item of elements) {
      const { element, key, top } = item;
      if (typeof element.animate !== 'function') continue;
      let match = matchedTarget.get(element);
      if (!match && !item.sessionId) {
        const prior = snapshot.byKey.get(key);
        if (prior && !matchedBefore.has(prior)) {
          matchedBefore.add(prior);
          match = { before: prior, crossCategory: false };
        }
      }

      let keyframes: Keyframe[] | null = null;
      let crossCategory = false;

      if (match) {
        const rawDelta = match.before.top - top;
        if (Math.abs(rawDelta) >= MIN_TRAVEL_PX) {
          const dy = Math.max(-maxTravel, Math.min(maxTravel, rawDelta));
          keyframes = [{ transform: `translateY(${dy}px)` }, { transform: 'translateY(0px)' }];
          crossCategory = match.crossCategory;
        }
      } else {
        // A row at full ink at once would print over the row still gliding out of its place.
        const offset = element.classList.contains('session-row') ? ENTER_OFFSET_PX : -ENTER_OFFSET_PX;
        keyframes = [
          { opacity: 0, transform: `translateY(${offset}px)` },
          { opacity: 1, transform: 'translateY(0px)' },
        ];
      }

      if (!keyframes) continue;
      let restoreZIndex: (() => void) | null = null;
      if (crossCategory) {
        const priorZIndex = element.style.zIndex;
        element.style.zIndex = '2';
        restoreZIndex = () => {
          if (priorZIndex) element.style.zIndex = priorZIndex;
          else element.style.removeProperty('z-index');
        };
      }
      const animation = element.animate(keyframes, { duration: DURATION_MS, easing: EASING });
      const entry: ActiveMotion = { animation, restoreZIndex };
      activeRef.current.set(element, entry);
      const cleanup = () => {
        if (activeRef.current.get(element) !== entry) return;
        activeRef.current.delete(element);
        entry.restoreZIndex?.();
        syncMarker();
      };
      animation.onfinish = cleanup;
      animation.oncancel = cleanup;
    }
    syncMarker();
  }, [cancel, open, panelActive, rowOrder, scrollerRef, sessionsReady, statusPlacement, syncMarker]);

  useEffect(() => {
    const view = scrollerRef.current?.ownerDocument.defaultView ?? (typeof window !== 'undefined' ? window : null);
    const reduced = view?.matchMedia?.('(prefers-reduced-motion: reduce)');
    const onReduced = () => {
      if (reduced?.matches) cancel();
    };
    reduced?.addEventListener?.('change', onReduced);
    return () => {
      reduced?.removeEventListener?.('change', onReduced);
      cancel();
    };
  }, [cancel, scrollerRef]);

  return {
    cancel,
    captureBeforeUpdate,
    prepareAfterMutation,
    playAfterScrollAnchor,
    open,
    panelActive,
    sessionsReady,
    statusPlacement,
    rowOrder,
  };
}

/** Runs after `useSidebarListScroll` so FLIP starts from the post-anchor
 *  resting coordinates. */
export function useSidebarCategoryMotionPlay(motion: SidebarCategoryMotionHandle): void {
  const { playAfterScrollAnchor, open, panelActive, sessionsReady, statusPlacement, rowOrder } = motion;
  // biome-ignore lint/correctness/useExhaustiveDependencies: placement, order and visibility gates drive each FLIP pass
  useLayoutEffect(() => {
    playAfterScrollAnchor();
  }, [playAfterScrollAnchor, open, panelActive, sessionsReady, statusPlacement, rowOrder]);
}
