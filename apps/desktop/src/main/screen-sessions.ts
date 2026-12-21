// Which sessions a window actually shows. A completion is only worth hiding
// when the user is looking at that very session; a focused window showing
// another chat (or a bot's relay chat) must not swallow it.

import { DESKTOP_IPC } from '../shared/contract-ipc';

export interface ScreenWindow {
  isDestroyed(): boolean;
  isVisible(): boolean;
  isMinimized(): boolean;
  isFocused(): boolean;
}

/** Session ids each renderer last reported as painted (one active tab per pane). */
const reported = new WeakMap<object, ReadonlySet<string>>();
/** Session ids in its panes that a modal or an expanded sheet covers. */
const covered = new WeakMap<object, ReadonlySet<string>>();

const sessionIdSet = (value: unknown): ReadonlySet<string> =>
  new Set(Array.isArray(value) ? value.filter((id): id is string => typeof id === 'string' && id !== '') : []);

/** Store a window's painted and covered sessions; anything but an array of ids is
 *  ignored down to the valid ids, never widened. */
export function reportScreenSessions(window: object, value: unknown, coveredValue?: unknown): void {
  reported.set(window, sessionIdSet(value));
  covered.set(window, sessionIdSet(coveredValue));
  const set = watchers.get(window);
  if (set) for (const listener of [...set]) listener();
}

/** Forget what a window reported: its page is gone, so nothing is painted. */
export function clearScreenSessions(window: object): void {
  reported.delete(window);
  covered.delete(window);
  const set = watchers.get(window);
  if (set) for (const listener of [...set]) listener();
}

const watchers = new WeakMap<object, Set<() => void>>();

/** Calls `listener` after every report or clear for `window`; returns the stop. */
export function watchScreenSessions(window: object, listener: () => void): () => void {
  let set = watchers.get(window);
  if (!set) {
    set = new Set();
    watchers.set(window, set);
  }
  set.add(listener);
  return () => {
    const current = watchers.get(window);
    if (!current) return;
    current.delete(listener);
    if (!current.size) watchers.delete(window);
  };
}

/** The sessions `window` is painting right now: empty when hidden or minimized,
 *  even if another app currently has OS focus. */
export function paintedSessionIds(window: ScreenWindow | null | undefined): string[] {
  if (!window || window.isDestroyed() || !window.isVisible() || window.isMinimized()) return [];
  return [...(reported.get(window) ?? [])];
}

/** The sessions `isSessionOnScreen` would answer true for: empty unless the window is up, in front and focused. */
export function screenSessionIds(window: ScreenWindow | null | undefined): string[] {
  if (!window || window.isDestroyed() || !window.isVisible() || window.isMinimized() || !window.isFocused()) return [];
  return [...(reported.get(window) ?? [])];
}

interface ScreenWindowContents {
  on(event: string, listener: (...args: any[]) => void): unknown;
  removeListener(event: string, listener: (...args: any[]) => void): unknown;
}

interface ScreenWindowIpc {
  on(channel: string, listener: (event: { sender: unknown }, ...reports: unknown[]) => void): unknown;
  removeListener(channel: string, listener: (event: { sender: unknown }, ...reports: unknown[]) => void): unknown;
}

/** Wires one window's report channel. A report describes the page that sent
 *  it, so it is dropped when that page is replaced (reload, navigation) or
 *  its renderer dies; the next page reports afresh. Returns the teardown. */
export function registerScreenSessions(
  window: object & { webContents: ScreenWindowContents },
  ipcMain: ScreenWindowIpc
): () => void {
  const { webContents } = window;
  const onReport = (event: { sender: unknown }, sessionIds?: unknown, coveredIds?: unknown): void => {
    if (event.sender === webContents) reportScreenSessions(window, sessionIds, coveredIds);
  };
  const onNavigation = (details: { isMainFrame?: boolean; isSameDocument?: boolean }): void => {
    if (details.isMainFrame && !details.isSameDocument) clearScreenSessions(window);
  };
  const onGone = (): void => clearScreenSessions(window);
  ipcMain.on(DESKTOP_IPC.reportScreenSessions, onReport);
  webContents.on('did-start-navigation', onNavigation);
  webContents.on('render-process-gone', onGone);
  return () => {
    ipcMain.removeListener(DESKTOP_IPC.reportScreenSessions, onReport);
    webContents.removeListener('did-start-navigation', onNavigation);
    webContents.removeListener('render-process-gone', onGone);
    clearScreenSessions(window);
  };
}

/** True only while the window is up, in front and painting `sessionId`. */
export function isSessionOnScreen(window: ScreenWindow | null | undefined, sessionId: string): boolean {
  if (!window || window.isDestroyed() || !window.isVisible() || window.isMinimized() || !window.isFocused()) {
    return false;
  }
  return reported.get(window)?.has(sessionId) === true;
}

/** Whether a pane of the window has `sessionId` open: covered, minimized or behind another app included. */
export function windowHasSessionOpen(window: object, sessionId: string): boolean {
  return reported.get(window)?.has(sessionId) === true || covered.get(window)?.has(sessionId) === true;
}
