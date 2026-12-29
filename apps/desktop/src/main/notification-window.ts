import type { BrowserWindow, Notification } from 'electron';
import { DESKTOP_IPC } from '../shared/contract-ipc';

/** Shared by ordinary activation and notification clicks; never toggles a
 * visible window closed or leaves a minimized/tray window behind the app. */
export function activateDesktopWindow(window: BrowserWindow | null): boolean {
  if (!window || window.isDestroyed()) return false;
  // Shown before it is restored: `restore` puts a hidden window on the screen without telling its page, which stays
  // `document.hidden` and draws no frame.
  if (!window.isVisible()) window.show();
  if (window.isMinimized()) window.restore();
  window.focus();
  return true;
}

type RaisableWindow = Pick<
  BrowserWindow,
  | 'isDestroyed'
  | 'isMinimized'
  | 'restore'
  | 'isVisible'
  | 'show'
  | 'focus'
  | 'isFocused'
  | 'setAlwaysOnTop'
  | 'moveTop'
  | 'flashFrame'
  | 'once'
>;

/** activateDesktopWindow for a moment the user is in another app (the
 *  browser after a sign-in). Windows' foreground lock may refuse focus() to a
 *  background process; a brief topmost toggle still raises the window above
 *  the browser, and the taskbar button flashes until the user focuses it. */
export function raiseDesktopWindow(window: RaisableWindow | null, platform = process.platform): boolean {
  if (!activateDesktopWindow(window as BrowserWindow | null) || !window) return false;
  if (platform !== 'win32' || window.isFocused()) return true;
  window.setAlwaysOnTop(true);
  window.moveTop();
  window.setAlwaysOnTop(false);
  window.focus();
  if (!window.isFocused()) {
    window.flashFrame(true);
    window.once('focus', () => {
      if (!window.isDestroyed()) window.flashFrame(false);
    });
  }
  return true;
}

/** What asked for the session: a notification click, or a `mixdog://session/<id>` link the OS
 *  handed over (the renderer tells the user when a link names a session this PC lacks). */
export type SessionOpenSource = 'notification' | 'link';

const SESSION_OPEN_CHANNEL = {
  notification: DESKTOP_IPC.notificationOpenSession,
  link: DESKTOP_IPC.sessionLinkOpen,
} as const;

export function openDesktopNotificationSession(
  window: BrowserWindow | null,
  sessionId: string,
  source: SessionOpenSource = 'notification'
): boolean {
  if (!activateDesktopWindow(window) || !window || window.webContents.isDestroyed()) return false;
  window.webContents.send(SESSION_OPEN_CHANNEL[source], sessionId);
  return true;
}

/** Brings this PC's window forward, to a session when the click or link names
 *  one. One that finds no window (it is being rebuilt, was closed for real, or
 *  the app is still starting) is remembered with its session and carried out
 *  by `flush` once the window it asked for exists. A later plain activation
 *  (tray, taskbar, a second launch) is the user's newer request: it shows the
 *  window as it is and the remembered session is dropped, never opened then. */
export function createPrimaryWindowActivation(
  getWindow: () => BrowserWindow | null,
  /** Builds the window again when a click finds none; its caller then `flush`es. */
  recreate?: () => void
) {
  type Target = { sessionId: string; source: SessionOpenSource };
  let pending: Target | null = null;
  const run = ({ sessionId, source }: Target): boolean => {
    const window = getWindow();
    return sessionId ? openDesktopNotificationSession(window, sessionId, source) : activateDesktopWindow(window);
  };
  return {
    activate(sessionId = '', source: SessionOpenSource = 'notification'): void {
      const target = { sessionId, source };
      pending = null;
      if (run(target)) return;
      if (sessionId) pending = target;
      recreate?.();
    },
    flush(): void {
      if (pending === null) return;
      const target = pending;
      pending = null;
      if (!run(target)) pending = target;
    },
  };
}

/** A native notification only fires 'click' while its object is alive: the
 *  platform toast holds no strong reference to it, so one the caller drops is
 *  garbage collected and a later click does nothing. Keep it until it is
 *  clicked, closed or failed. */
export function retainNotification(live: Set<unknown>, notification: Pick<Notification, 'on'>): void {
  live.add(notification);
  const release = () => {
    live.delete(notification);
  };
  notification.on('click', release);
  notification.on('close', release);
  notification.on('failed', release);
}
