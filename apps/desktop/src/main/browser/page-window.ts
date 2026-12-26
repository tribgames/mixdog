import { BaseWindow, WebContentsView, type WebContents } from 'electron';

import { BrowserWindow } from '../browser-window';
import { watchGuestTeardown } from './guest-teardown';

interface PageHost {
  window: BaseWindow;
  view: WebContentsView | null;
  /** The app's window that has the view meanwhile. */
  holder?: BaseWindow | null;
}

const hosts = new WeakMap<WebContents, PageHost>();

/** Register a page window Electron created itself (an offscreen page's popup). */
export function adoptBrowserPageWindow(window: BrowserWindow): BaseWindow {
  hosts.set(window.webContents, { window, view: null });
  watchGuestTeardown(window.webContents);
  return window;
}

/** A new page and its window. A hosted page is a view inside a frameless
 *  window, sized to fill it whenever the window holds it; `webContents` hosts
 *  a page Chromium already created (a popup). */
export function createBrowserPageWindow(
  options: Electron.BrowserWindowConstructorOptions,
  hosted = false,
  webContents?: WebContents
): { window: BaseWindow; guest: WebContents } {
  if (!hosted) {
    const window = new BrowserWindow(options);
    return { window: adoptBrowserPageWindow(window), guest: window.webContents };
  }
  const { webPreferences, ...windowOptions } = options;
  const window = new BaseWindow(windowOptions);
  // Electron resets an adopted popup to default preferences unless the view gets them again;
  // its dialogs then become OS message boxes owned by this hidden window and the page hangs.
  const view = new WebContentsView(webContents ? { webContents, webPreferences } : { webPreferences });
  const guest = view.webContents;
  // While a resized page has not yet drawn at its new size, the uncovered
  // strip shows this colour instead of the shell beneath: a page's default.
  view.setBackgroundColor('#ffffff');
  window.contentView.addChildView(view);
  const fit = () => {
    if (window.isDestroyed() || !window.contentView.children.includes(view)) return;
    const [width, height] = window.getContentSize();
    view.setBounds({ x: 0, y: 0, width, height });
  };
  fit();
  window.on('resize', fit);
  hosts.set(guest, { window, view });
  watchGuestTeardown(guest);
  // Neither outlives the other: a page that closes itself takes its window,
  // and a destroyed window its page.
  guest.once('destroyed', () => {
    if (!window.isDestroyed()) window.destroy();
  });
  window.once('closed', () => {
    if (!guest.isDestroyed()) guest.close();
  });
  return { window, guest };
}

export function browserPageWindow(guest: WebContents): BaseWindow | null {
  const window = hosts.get(guest)?.window;
  return window && !window.isDestroyed() ? window : null;
}

/** The view a hosted page draws in; null for a page that is its window. */
export function browserPageView(guest: WebContents): WebContentsView | null {
  return hosts.get(guest)?.view ?? null;
}

/** The app's window that has the page's view now; null: its own has it again. */
export function holdBrowserPage(guest: WebContents, holder: BaseWindow | null): void {
  const host = hosts.get(guest);
  if (host) host.holder = holder;
}

/** The window the page is drawn in, on whose display its pixels are counted. */
export function browserPageHolder(guest: WebContents): BaseWindow | null {
  const holder = hosts.get(guest)?.holder;
  return holder && !holder.isDestroyed() ? holder : browserPageWindow(guest);
}
