import { useLayoutEffect, useMemo, useRef, useSyncExternalStore } from 'react';

import { separateKey } from '../shared/separate-window';
import type { VisualizeSessionState } from '../shared/visualize';
import { isElectronRenderer } from './remote-ui-projection';
import type { VisualizeFeedback } from './visualize-feedback-store';

/** The Visualize `SeparatePart`: a session's whole panel, or the tabs taken out of it. */
export interface VisualizePart {
  kind: 'visualize';
  sessionId: string;
  tabIds?: string[];
}

/** What one window of a connection tells the others about its Visualize panels. The tabs themselves come to each from main. */
type VisualizeNote =
  | { type: 'ask' }
  | { type: 'stands'; part: VisualizePart; on: boolean }
  /** The user chose this tab, in a window it does not stand in. */
  | { type: 'pick'; sessionId: string; tabId: string }
  | { type: 'preview'; sessionId: string; target: string; exact: boolean; silent: boolean }
  | { type: 'missing'; sessionId: string; target: string }
  | { type: 'link'; sessionId: string; url: string }
  | { type: 'feedback'; sessionId: string; feedback: VisualizeFeedback }
  | { type: 'pin-open'; sessionId: string; pinId: string };
type NoteOf<T extends VisualizeNote['type']> = Extract<VisualizeNote, { type: T }>;

const readers = new Map<string, Set<(note: VisualizeNote) => void>>();
const listeners = new Set<() => void>();
/** The part this window shows alone; null in the main window. */
let own: VisualizePart | null = null;
/** The parts that stand in other windows. */
const away = new Map<string, VisualizePart>();
let revision = 0;
let channel: BroadcastChannel | null = null;
let stopClosed: (() => void) | undefined;

function placesChanged(): void {
  revision += 1;
  for (const listener of listeners) listener();
}

function take(note: VisualizeNote): void {
  if (note.type === 'ask') {
    if (own) tellVisualizeWindows({ type: 'stands', part: own, on: true });
  } else if (note.type === 'stands') {
    if (note.on) away.set(separateKey(note.part), note.part);
    else if (!away.delete(separateKey(note.part))) return;
    placesChanged();
  } else for (const read of readers.get(note.type) ?? []) read(note);
}

function connected(): BroadcastChannel | null {
  if (channel || typeof window === 'undefined' || !window.BroadcastChannel || !isElectronRenderer()) return channel;
  channel = new window.BroadcastChannel('mixdog:visualize');
  channel.onmessage = (event: MessageEvent) => take(event.data as VisualizeNote);
  // A window that is closed is gone before its page can say so.
  const separate = window.mixdogDesktop?.separate;
  if (separate && !separate.self)
    stopClosed = separate.on((event) => {
      const part = event.type === 'closed' && away.get(event.key);
      if (!part) return;
      takeVisualizePartBack(part);
      tellVisualizeWindows({ type: 'stands', part, on: false });
    });
  // A window that loaded again learns what stands apart from it.
  channel.postMessage({ type: 'ask' } satisfies VisualizeNote);
  return channel;
}

export function tellVisualizeWindows(note: VisualizeNote): void {
  connected()?.postMessage(note);
}

export function onVisualizeNote<T extends VisualizeNote['type']>(type: T, read: (note: NoteOf<T>) => void): void {
  connected();
  const reading = readers.get(type) ?? new Set();
  reading.add(read as (note: VisualizeNote) => void);
  readers.set(type, reading);
}

/** This window shows `part` alone, until the returned call or the window's end. */
export function standVisualizePart(part: VisualizePart): () => void {
  own = part;
  placesChanged();
  tellVisualizeWindows({ type: 'stands', part, on: true });
  const leave = () => tellVisualizeWindows({ type: 'stands', part, on: false });
  window.addEventListener('pagehide', leave);
  return () => {
    window.removeEventListener('pagehide', leave);
    leave();
    if (own === part) own = null;
    placesChanged();
  };
}

/** `part` is shown in this window again, before the one it stood in says that it ended. */
export function takeVisualizePartBack(part: VisualizePart): void {
  if (away.delete(separateKey(part))) placesChanged();
}

export const visualizeStandsApart = (): boolean => own !== null;

/** Whether this window is the one to show the tab; without one, a tab the session opens next. */
export function visualizeStandsHere(sessionId: string, tabId = ''): boolean {
  if (own) return own.sessionId === sessionId && (!own.tabIds || own.tabIds.includes(tabId));
  for (const part of away.values())
    if (part.sessionId === sessionId && (!part.tabIds || part.tabIds.includes(tabId))) return false;
  return true;
}

/** `state` with the tabs this window's panel shows. While the session's selected tab stands elsewhere, the panel stays on
 *  the one it had, at first `arrived`. */
export function useVisualizeTabsHere(state: VisualizeSessionState, arrived?: string): VisualizeSessionState {
  const places = useSyncExternalStore(
    (listener) => {
      listeners.add(listener);
      return () => {
        listeners.delete(listener);
      };
    },
    () => revision,
    () => 0
  );
  const last = useRef(arrived ?? null);
  // biome-ignore lint/correctness/useExhaustiveDependencies: where the parts stand is read here
  const shown = useMemo(() => {
    const parted = own
      ? own.tabIds
      : [...away.values()].some((part) => part.sessionId === state.sessionId && part.tabIds);
    if (!parted) return state;
    const tabs = state.tabs.filter((tab) => visualizeStandsHere(state.sessionId, tab.id));
    const has = (id: string | null) => tabs.some((tab) => tab.id === id);
    const active = [state.active, last.current].find(has) ?? tabs.at(-1)?.id ?? null;
    return { ...state, tabs, active };
  }, [state, places]);
  useLayoutEffect(() => {
    if (shown.active) last.current = shown.active;
  }, [shown.active]);
  return shown;
}

/** Test seam. */
export function resetVisualizeWindows(): void {
  channel?.close();
  channel = null;
  stopClosed?.();
  stopClosed = undefined;
  own = null;
  away.clear();
  placesChanged();
}
