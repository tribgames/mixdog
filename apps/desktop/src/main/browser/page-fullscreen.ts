import type { BrowserWindow, Event, Input, WebContents } from 'electron';

interface PageFullscreenHost {
  /** The window the page is shown in. */
  shellOf(guest: WebContents): BrowserWindow;
  /** Who shows the page: the session's panel, or a part of it in a window of its own (part-views). */
  viewerOf(guest: WebContents): string | null | undefined;
  currentGuest(viewer: string): WebContents | null;
  /** Whether a pane on this PC shows the page. */
  isShown(guest: WebContents): boolean;
  /** The pane of `viewer` fills `shell` (or gives it back). */
  changed(viewer: string, active: boolean, shell: BrowserWindow): void;
}

interface FullscreenShell {
  pages: Set<WebContents>;
  /** The person had it fullscreen already. */
  before: boolean;
  release(): void;
}

export function createPageFullscreen(host: PageFullscreenHost) {
  /** Each window that is fullscreen for a page. */
  const shells = new Map<BrowserWindow, FullscreenShell>();
  /** The pages that are fullscreen, with who shows each, and where. */
  const shown = new Map<WebContents, { viewer: string; shell: BrowserWindow }>();

  const exit = (guest: WebContents): void => {
    if (!guest.isDestroyed()) void guest.executeJavaScript('document.exitFullscreen()').catch(() => {});
  };

  /** The window is given back at once: a page that hangs never answers. */
  const drop = (guest: WebContents): void => {
    exit(guest);
    leave(guest);
  };

  function hold(shell: BrowserWindow): FullscreenShell {
    const pages = new Set<WebContents>();
    const exitAll = (): void => {
      for (const guest of pages) drop(guest);
    };
    /** The pane that filled the window goes with its document. */
    const onNavigation = (details: { isMainFrame: boolean; isSameDocument: boolean }): void => {
      if (details.isMainFrame && !details.isSameDocument) exitAll();
    };
    /** Esc is the person's, not the page's: it leaves fullscreen and goes no further. */
    const onShellInput = (event: Event, input: Input): void => {
      if (input.type !== 'keyDown' || input.key !== 'Escape') return;
      event.preventDefault();
      exitAll();
    };
    const before = shell.isFullScreen();
    // A page shown natively covers all of the window, which Chromium then takes for hidden and draws no more: its
    // document could neither make room for the page's own size again nor for what the app has to show.
    const { backgroundThrottling } = shell.webContents;
    shell.webContents.backgroundThrottling = false;
    shell.webContents.on('before-input-event', onShellInput);
    shell.webContents.on('did-start-navigation', onNavigation);
    shell.webContents.on('render-process-gone', exitAll);
    // Leaving the window's fullscreen by hand leaves the page's too.
    shell.on('leave-full-screen', exitAll);
    return {
      pages,
      before,
      release() {
        shell.webContents.backgroundThrottling = backgroundThrottling;
        shell.webContents.off('before-input-event', onShellInput);
        shell.webContents.off('did-start-navigation', onNavigation);
        shell.webContents.off('render-process-gone', exitAll);
        shell.off('leave-full-screen', exitAll);
      },
    };
  }

  function enter(guest: WebContents): void {
    const viewer = host.viewerOf(guest);
    // A page nobody is looking at has no window to fill.
    if (!viewer || host.currentGuest(viewer) !== guest || !host.isShown(guest)) return;
    const shell = host.shellOf(guest);
    if (shell.isDestroyed() || !shell.isVisible()) return;
    let held = shells.get(shell);
    if (!held) {
      held = hold(shell);
      shells.set(shell, held);
      if (!held.before) shell.setFullScreen(true);
    }
    held.pages.add(guest);
    shown.set(guest, { viewer, shell });
    host.changed(viewer, true, shell);
  }

  function leave(guest: WebContents): void {
    const place = shown.get(guest);
    if (!place) return;
    const { viewer, shell } = place;
    shown.delete(guest);
    host.changed(viewer, false, shell);
    const held = shells.get(shell);
    held?.pages.delete(guest);
    if (!held || held.pages.size) return;
    shells.delete(shell);
    if (shell.isDestroyed()) return;
    held.release();
    if (!held.before) shell.setFullScreen(false);
  }

  return {
    watch(guest: WebContents): void {
      guest.on('enter-html-full-screen', () => enter(guest));
      guest.on('leave-html-full-screen', () => leave(guest));
      guest.once('destroyed', () => leave(guest));
    },
    /** A tab switch took the viewer off the fullscreen page: it leaves. */
    reconcile(viewer: string): void {
      for (const [guest, place] of shown) {
        if (place.viewer === viewer && host.currentGuest(viewer) !== guest) drop(guest);
      }
    },
    /** Something of the app needs the window: the viewer's page gives it back. */
    leave(viewer: string): void {
      for (const [guest, place] of shown) if (place.viewer === viewer) drop(guest);
    },
    /** The pages go to another window: they fill neither. */
    moved(guests: readonly WebContents[]): void {
      for (const guest of guests) if (shown.has(guest)) drop(guest);
    },
  };
}
