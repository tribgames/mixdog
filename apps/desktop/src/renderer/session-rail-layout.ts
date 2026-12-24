// The session panel: a band at a pane's right edge beside the conversation,
// never over it. How wide it may be there, what the conversation gives up for
// it, and the slot its body is drawn into.
import { createContext, useSyncExternalStore } from 'react';
import { paneSideRoom, SESSION_RAIL_WIDTH_KEY } from './pane-side-dock-model';

export const SESSION_RAIL_MIN_WIDTH = 300;
/** Until the user widens it, the panel takes the least room it can. */
export const SESSION_RAIL_DEFAULT_WIDTH = SESSION_RAIL_MIN_WIDTH;
export const SESSION_RAIL_MAX_WIDTH = 560;
/** The panel's two 4px edges beside its width (session-rail.css). */
export const SESSION_RAIL_GAP = 8;

export function clampSessionRailWidth(width: number): number {
  const value = Number.isFinite(width) ? width : SESSION_RAIL_DEFAULT_WIDTH;
  return Math.round(Math.max(SESSION_RAIL_MIN_WIDTH, Math.min(SESSION_RAIL_MAX_WIDTH, value)));
}

/** `width` 0: the panel is not shown and the conversation gives up nothing. */
export type SessionRailFit = {
  width: number;
  reserve: number;
};

/** The panel in a pane cell `cellWidth` wide (the cell's width, not the
 *  window's): its `width` and the `reserve` the conversation gives up on its
 *  right for it, its whole band, so the conversation's column is centred
 *  between the pane's left edge and the panel's. The panel takes what the
 *  conversation at its floor (DESKTOP_WORKSPACE_MIN_WIDTH) leaves it, up to
 *  its preferred width; where that is less than its own minimum it gives way
 *  (width 0) instead of covering the conversation. */
export function sessionRailFit({ cellWidth, railPref }: { cellWidth: number; railPref: number }): SessionRailFit {
  const room = paneSideRoom(cellWidth, SESSION_RAIL_GAP);
  if (room < SESSION_RAIL_MIN_WIDTH) return { width: 0, reserve: 0 };
  const width = Math.min(clampSessionRailWidth(railPref), room);
  return { width, reserve: width + SESSION_RAIL_GAP };
}

/** Whether a pane can show its panel now: 'covered' by a dock at its side, or 'none', too narrow for it. */
export type SessionRailRoom = 'free' | 'covered' | 'none';
const rooms = new Map<string, () => SessionRailRoom>();

/** `room` answers for pane `leafId` when something asks to open in its panel, whether the panel is on or off. */
export function registerSessionRailRoom(leafId: string, room: () => SessionRailRoom): () => void {
  rooms.set(leafId, room);
  return () => {
    if (rooms.get(leafId) === room) rooms.delete(leafId);
  };
}

export function sessionRailRoom(leafId: string): SessionRailRoom {
  return rooms.get(leafId)?.() ?? 'none';
}

let railWidthPref: number | null = null;
const widthListeners = new Set<() => void>();

function readSessionRailWidth(): number {
  if (railWidthPref === null) {
    let stored = Number.NaN;
    try {
      stored = Number(window.localStorage.getItem(SESSION_RAIL_WIDTH_KEY) || Number.NaN);
    } catch {
      // No storage: the default.
    }
    railWidthPref = clampSessionRailWidth(Number.isFinite(stored) ? stored : SESSION_RAIL_DEFAULT_WIDTH);
  }
  return railWidthPref;
}

/** Sets the panel width in every pane at once; `persist` once a resize ends. */
export function setSessionRailWidth(width: number, persist: boolean): void {
  const next = clampSessionRailWidth(width);
  if (persist) {
    try {
      window.localStorage.setItem(SESSION_RAIL_WIDTH_KEY, String(next));
    } catch {
      // The width holds for this window.
    }
  }
  if (next === readSessionRailWidth()) return;
  railWidthPref = next;
  for (const listener of [...widthListeners]) listener();
}

/** For tests: forgets the width read from storage. */
export function resetSessionRailWidth(): void {
  railWidthPref = null;
}

export function useSessionRailWidth(): number {
  return useSyncExternalStore(
    (listener) => {
      widthListeners.add(listener);
      return () => widthListeners.delete(listener);
    },
    readSessionRailWidth,
    () => SESSION_RAIL_DEFAULT_WIDTH
  );
}

export type SessionRailIncoming = { sessionId: string; draftId: string; covered: boolean };

/** `sessionId`: the session the pane shows, the only one the panel draws;
 *  `draftId`: the New Task draft it shows instead ('' with a session);
 *  `covered`: a dock open at the pane's side covers the panel, which keeps
 *  what is drawn in it, scrolled where it was, for when the dock closes;
 *  `incoming`: while a pane hands over, the incoming conversation's future
 *  panel state so it lays out its composer controls before reveal while the
 *  pane's dock and panel stay frozen on the outgoing conversation. */
type SessionRailSlot = {
  element: HTMLElement | null;
  sessionId: string;
  draftId: string;
  covered?: boolean;
  incoming?: SessionRailIncoming;
};

const CLOSED_SLOT: SessionRailSlot = { element: null, sessionId: '', draftId: '' };
const slots = new Map<string, SessionRailSlot>();
const listeners = new Set<() => void>();

/** The panel of pane `leafId`, or null when it is gone. */
export function publishSessionRailSlot(leafId: string, slot: SessionRailSlot | null): void {
  const current = slots.get(leafId) ?? CLOSED_SLOT;
  const next = slot ?? CLOSED_SLOT;
  const sameIncoming =
    (!current.incoming && !next.incoming) ||
    (Boolean(current.incoming && next.incoming) &&
      current.incoming?.sessionId === next.incoming?.sessionId &&
      current.incoming?.draftId === next.incoming?.draftId &&
      current.incoming?.covered === next.incoming?.covered);
  if (
    current.element === next.element &&
    current.sessionId === next.sessionId &&
    current.draftId === next.draftId &&
    Boolean(current.covered) === Boolean(next.covered) &&
    sameIncoming
  ) {
    return;
  }
  if (slot) slots.set(leafId, slot);
  else slots.delete(leafId);
  for (const listener of [...listeners]) listener();
}

function subscribeSessionRailSlots(listener: () => void): () => void {
  listeners.add(listener);
  return () => listeners.delete(listener);
}

export function sessionRailSlot(leafId: string): SessionRailSlot {
  return slots.get(leafId) ?? CLOSED_SLOT;
}

/** The element one conversation draws the panel into, or null: only the
 *  pane's own, on-screen conversation of the session or New Task draft the
 *  pane shows owns the panel (not a retained one, a parked one or a
 *  sub-agent's in the dock). The panel takes that conversation's island and
 *  the controls under its composer; without it the composer keeps them. */
export function sessionRailHost(
  slot: SessionRailSlot,
  conversation: { sessionId: string; draftId?: string; onScreen: boolean }
): HTMLElement | null {
  const { sessionId, draftId = '', onScreen } = conversation;
  const shown = sessionId ? sessionId === slot.sessionId : Boolean(draftId) && draftId === slot.draftId;
  return onScreen && shown ? slot.element : null;
}

/** A conversation's part in its pane's hand-over (pane-surface-model.ts): the
 *  one switched to, laid out unseen until it can be shown (`incoming`), or the
 *  one the pane still shows meanwhile (`outgoing`). */
export type PaneHandOver = 'incoming' | 'outgoing' | null;

export const PaneHandOverContext = createContext<PaneHandOver>(null);

/** One conversation's part in its pane's panel: `host`, the element it draws
 *  the panel into, or null; `taken`, its composer leaves the panel its island
 *  and controls. The slot names the pane's active tab, which during a
 *  hand-over is already the conversation switched to while the pane still
 *  shows the one before it: that one keeps the panel until the pane hands
 *  over, and the one switched to is laid out as the panel will leave it,
 *  drawing nothing until then. A covered panel is still drawn in, and takes
 *  nothing from the composer. */
export function sessionRailPlace(
  slot: SessionRailSlot,
  conversation: { sessionId: string; draftId?: string; onScreen: boolean; handOver: PaneHandOver }
): { host: HTMLElement | null; taken: boolean } {
  if (conversation.handOver === 'outgoing') {
    const host = conversation.onScreen ? slot.element : null;
    return { host, taken: Boolean(host) && !slot.covered };
  }
  if (slot.incoming) {
    const { sessionId, draftId = '', onScreen } = conversation;
    const matches = sessionId
      ? sessionId === slot.incoming.sessionId
      : Boolean(draftId) && draftId === slot.incoming.draftId;
    if (matches) {
      const host = conversation.handOver !== 'incoming' && onScreen ? slot.element : null;
      return { host, taken: Boolean(onScreen && slot.element) && !slot.incoming.covered };
    }
  }
  const own = sessionRailHost(slot, conversation);
  return { host: conversation.handOver === 'incoming' ? null : own, taken: Boolean(own) && !slot.covered };
}

/** The session panel of the pane the caller is drawn in. */
export function useSessionRailSlot(leafId: string): SessionRailSlot {
  return useSyncExternalStore(
    subscribeSessionRailSlots,
    () => sessionRailSlot(leafId),
    () => CLOSED_SLOT
  );
}

/** Whether the pane's session panel is currently mounted and uncovered. */
export function isSessionRailOpen(leafId: string): boolean {
  const slot = sessionRailSlot(leafId);
  return Boolean(slot.element && !slot.covered);
}

/** Whether the pane's session panel is mounted and uncovered. */
export function useSessionRailOpen(leafId: string): boolean {
  return useSyncExternalStore(
    subscribeSessionRailSlots,
    () => isSessionRailOpen(leafId),
    () => false
  );
}
