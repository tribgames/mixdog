import type { BrowserWindow, Event, Input, WebContents } from 'electron';

interface PageFullscreenHost {
  /** The window the page is shown in. */
  shellOf(guest: WebContents): BrowserWindow;
  /** Who shows the page: the session's panel, or a part of it in a window of its own (part-views). */
  viewerOf(guest: WebContents): string | null | undefined;
  currentGuest(viewer: string): WebContents | null;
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

  function hold(shell: BrowserWindow): FullscreenShell {
    const pages = new Set<WebContents>();
    const exitAll = (): void => {
      for (const guest of pages) exit(guest);
    };
    /** Esc is the person's, not the page's: it leaves fullscreen and goes no further. */
    const onShellInput = (event: Event, input: Input): void => {
      if (input.type !== 'keyDown' || input.key !== 'Escape') return;
      event.preventDefault();
      exitAll();
    };
    const before = shell.isFullScreen();
    shell.webContents.on('before-input-event', onShellInput);
    // Leaving the window's fullscreen by hand leaves the page's too.
    shell.on('leave-full-screen', exitAll);
    return {
      pages,
      before,
      release() {
        shell.webContents.off('before-input-event', onShellInput);
        shell.off('leave-full-screen', exitAll);
      },
    };
  }

  function enter(guest: WebContents): void {
    const viewer = host.viewerOf(guest);
    // A page nobody is looking at has no window to fill.
    if (!viewer || host.currentGuest(viewer) !== guest) return;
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
        if (place.viewer === viewer && host.currentGuest(viewer) !== guest) exit(guest);
      }
    },
    /** The pages go to another window: they fill neither. */
    moved(guests: readonly WebContents[]): void {
      for (const guest of guests) {
        if (!shown.has(guest)) continue;
        exit(guest);
        leave(guest);
      }
    },
  };
}
