import type { BrowserWindow, WebContents } from 'electron';
import { browserEditingKey } from '../../shared/browser-input-policy';
import { agentInputInFlight } from './agent-input';
import { browserPageView, browserPageWindow } from './page-window';
import { placeOverPage } from './over-page-view';
import type { OverPagePlace } from '../../shared/browser-over-page';

/** Parked page windows sit here, outside every display. */
const PARK_POSITION = -32_000;

/** The key events among them; only those that edit text count as typing. */
const TYPING_INPUT = new Set<string>(['rawKeyDown', 'keyDown']);

/** Deliberate gestures that take a page over from the agent: presses, keys,
 *  wheel and touchpad/touch scrolling, and touches. */
const TAKEOVER_INPUT = new Set<string>([
  'mouseDown',
  'mouseWheel',
  'rawKeyDown',
  'keyDown',
  'gestureScrollBegin',
  'gestureTapDown',
  'touchStart',
]);
/** A press holds the page from the agent until its release, however long the person keeps still. */
const PRESS_INPUT = new Set<string>(['mouseDown', 'touchStart']);
const RELEASE_INPUT = new Set<string>(['mouseUp', 'touchEnd', 'touchCancel']);
/** Input that scrolls, or that may yet turn out to. */
const SCROLL_OR_TOUCH = new Set<string>(['mouseWheel', 'gestureScrollBegin', 'gestureTapDown', 'touchStart']);

export interface BrowserNativeRect {
  x: number;
  y: number;
  width: number;
  height: number;
}

interface BrowserNativeViewHost {
  /** The main window. */
  shell: BrowserWindow;
  /** The window of `viewer`, whose pane shows the page: the session's panel, or a part of it in a window of its own
   *  (part-views). The main one when absent. */
  shellOf?(viewer: string): BrowserWindow | null;
  currentGuest(viewer: string): WebContents | null;
  /** Whether the page stands with `viewer`; another window's pane only mirrors it, in pixels. */
  has?(viewer: string, guest: WebContents): boolean;
  /** A person pressed, dragged, scrolled or typed on a presented page. `pointer` true: a press, which holds the page
   *  until the call with false (its release). `acts`: more than looking; scrolling the page is not, and a touch says
   *  so as it ends. */
  humanInput(guest: WebContents, typing: boolean, pointer?: boolean, acts?: boolean): Promise<void> | void;
}

/** What the pane asks with a rectangle. */
export interface BrowserNativePlacement {
  /** The page takes the keyboard: it was typed on in its picture. */
  focus?: boolean;
  /** What floats over the page. */
  over?: readonly OverPagePlace[];
}

export function createBrowserNativeViews(host: BrowserNativeViewHost) {
  interface Presented {
    guest: WebContents;
    bounds: BrowserNativeRect;
    shell: BrowserWindow;
  }
  /** Each viewer's shown page and where, in its window's content DIPs. */
  const presented = new Map<string, Presented>();
  /** The windows pages are adopted into. */
  const shells = new Set<BrowserWindow>();
  /** The page each window's keyboard was last in: a window is left before it is minimised, so its page no longer has the
   *  focus then. */
  const typedIn = new Map<BrowserWindow, WebContents>();
  /** The page that went while its window was left so, and gets the keyboard back with it, unless the shell is used first. */
  const owed = new Map<BrowserWindow, WebContents>();
  /** The window each page in fullscreen fills: above everything of it until the page leaves fullscreen. */
  const filling = new Map<WebContents, BrowserWindow>();
  const fill = (guest: WebContents, shell: BrowserWindow): void => {
    const view = browserPageView(guest);
    if (!view || shell.isDestroyed()) return;
    const [width, height] = shell.getContentSize();
    shell.contentView.addChildView(view);
    view.setBounds({ x: 0, y: 0, width, height });
  };
  /** The window that has the page's view, unless its own does. */
  const adopter = (guest: WebContents): BrowserWindow | null => {
    const view = browserPageView(guest);
    if (!view) return null;
    for (const shell of shells) if (!shell.isDestroyed() && shell.contentView.children.includes(view)) return shell;
    return null;
  };

  /** Return a page to its window, off every display. A hidden native window
   *  commits a new renderer (a cross-site navigation) without frames — in the
   *  app it then drew once a second, stalling the agent and the pixel
   *  display. So a page window is never hidden: from creation on it is shown,
   *  unfocusable, far outside the desktop, and as a tool window never listed
   *  in Alt+Tab or the taskbar. True when the page had the keyboard. */
  function park(guest: WebContents): boolean {
    const owner = guest.isDestroyed() || filling.has(guest) ? null : browserPageWindow(guest);
    const view = owner && browserPageView(guest);
    if (!owner || !view) return false;
    const shell = adopter(guest);
    const focused = !!shell && guest.isFocused();
    if (shell) {
      // Keyboard focus must not stay with a page nobody can see.
      if (focused) shell.webContents.focus();
      else if (typedIn.get(shell) === guest) owed.set(shell, guest);
      const { width, height } = view.getBounds();
      shell.contentView.removeChildView(view);
      owner.contentView.addChildView(view);
      owner.setContentSize(width, height);
      view.setBounds({ x: 0, y: 0, width, height });
    }
    const [width, height] = owner.getContentSize();
    owner.setBounds({ x: PARK_POSITION, y: PARK_POSITION, width, height });
    if (!owner.isVisible()) owner.showInactive();
    return focused;
  }

  /** Adopt a presented page into the shell over the pane, or keep it parked
   *  while the shell itself cannot be seen (it returns with the shell). */
  function place({ guest, bounds, shell }: Presented): boolean {
    const owner = guest.isDestroyed() ? null : browserPageWindow(guest);
    const view = owner && browserPageView(guest);
    if (!owner || !view || shell.isDestroyed()) return false;
    if (!shell.isVisible() || shell.isMinimized()) {
      park(guest);
      return true;
    }
    if (filling.has(guest)) return filling.get(guest) === shell;
    const holder = adopter(guest);
    if (holder !== shell) {
      (holder ?? owner).contentView.removeChildView(view);
      // Under what floats over the page.
      shell.contentView.addChildView(view, 0);
    }
    view.setBounds(bounds);
    // The page's window keeps its page size for display reads and restores.
    const [width, height] = owner.getContentSize();
    if (width !== bounds.width || height !== bounds.height) owner.setContentSize(bounds.width, bounds.height);
    if (owed.get(shell) === guest && shell.isFocused()) {
      owed.delete(shell);
      // Chromium is still moving the focus into the window.
      setImmediate(() => {
        if (adopter(guest) === shell) guest.focus();
      });
    }
    return true;
  }

  /** `shell` shows the page no more; one that another window took from it stays there. */
  function leave(guest: WebContents, shell: BrowserWindow): boolean {
    if (guest.isDestroyed()) return false;
    const holder = adopter(guest);
    return (!holder || holder === shell) && park(guest);
  }

  /** The page where its viewer wants it; false, and not in this window, while it stands in another. */
  function settle(viewer: string, entry: Presented): boolean {
    if (host.has?.(viewer, entry.guest) !== false) return place(entry);
    leave(entry.guest, entry.shell);
    return false;
  }

  function parkAll(of?: BrowserWindow): void {
    for (const [viewer, { guest, shell }] of presented) {
      if (of && shell !== of) continue;
      presented.delete(viewer);
      leave(guest, shell);
    }
  }

  function adoptInto(shell: BrowserWindow): void {
    if (shells.has(shell)) return;
    shells.add(shell);
    // A reloading or crashed shell cannot report its pane geometry any more;
    // its pages must not stay painted over whatever it shows next.
    shell.webContents.on('did-start-navigation', (_event, _url, isInPlace, isMainFrame) => {
      if (isMainFrame && !isInPlace) parkAll(shell);
    });
    shell.webContents.on('render-process-gone', () => parkAll(shell));
    shell.webContents.on('focus', () => typedIn.delete(shell));
    shell.webContents.on('input-event', (_event, { type }) => {
      if (TAKEOVER_INPUT.has(type)) owed.delete(shell);
    });
    // An adopted page moves and resizes with the shell. A hidden or minimized
    // shell would stop drawing it, so it is parked meanwhile and adopted again
    // when the shell returns.
    const follow = () => {
      for (const [viewer, entry] of presented) if (entry.shell === shell) settle(viewer, entry);
    };
    // Of these, the focus comes last to a window brought back, and goes to the shell's own page.
    for (const event of ['show', 'restore', 'hide', 'minimize', 'focus'] as const) shell.on(event as 'show', follow);
    shell.on('resize', () => {
      for (const [guest, filled] of filling) if (filled === shell) fill(guest, shell);
    });
    shell.once('closed', () => {
      shells.delete(shell);
      typedIn.delete(shell);
      owed.delete(shell);
    });
  }
  adoptInto(host.shell);

  return {
    /** Show the viewer's current page at `rect` (its window's CSS pixels), or
     *  park it. `shown`: the page is now presented natively; `focused`: the
     *  page that left had the keyboard. */
    present(
      viewer: string,
      rect: BrowserNativeRect | null,
      { focus = false, over = [] }: BrowserNativePlacement = {}
    ): { shown: boolean; focused: boolean } {
      const guest = rect ? host.currentGuest(viewer) : null;
      const shell = host.shellOf ? host.shellOf(viewer) : host.shell;
      const previous = presented.get(viewer);
      presented.delete(viewer);
      const focused = !!previous && (previous.guest !== guest || !rect) && leave(previous.guest, previous.shell);
      const parked = { shown: false, focused };
      if (!rect || !guest || guest.isDestroyed() || guest.isOffscreen() || !shell || shell.isDestroyed()) return parked;
      adoptInto(shell);
      const zoom = shell.webContents.getZoomFactor();
      const entry: Presented = {
        guest,
        shell,
        bounds: {
          x: Math.round(rect.x * zoom),
          y: Math.round(rect.y * zoom),
          width: Math.max(1, Math.round(rect.width * zoom)),
          height: Math.max(1, Math.round(rect.height * zoom)),
        },
      };
      if (!browserPageWindow(guest) || !browserPageView(guest)) return parked;
      presented.set(viewer, entry);
      const shown = settle(viewer, entry);
      placeOverPage(shell, over);
      if (shown && focus && shell.isFocused()) guest.focus();
      return { shown, focused };
    },
    /** Pages went to another window, or came back from it. */
    moved(): void {
      for (const [viewer, entry] of presented) settle(viewer, entry);
    },
    /** Park a new page at once (see park), and attribute native input on it
     *  to the person using it. Agent and phone input arrive through CDP on the
     *  same browser-side path (they raise the same input events as a physical
     *  device) and are excluded while in flight. Hover alone never takes over. */
    watch(guest: WebContents): void {
      park(guest);
      guest.on('focus', () => {
        const shell = adopter(guest);
        if (shell) typedIn.set(shell, guest);
      });
      guest.on('enter-html-full-screen', () => {
        const shell = adopter(guest);
        if (!shell) return;
        filling.set(guest, shell);
        fill(guest, shell);
      });
      guest.on('leave-html-full-screen', () => {
        const shell = filling.get(guest);
        const view = browserPageView(guest);
        if (!shell || !view) return;
        filling.delete(guest);
        const focused = guest.isFocused();
        if (!shell.isDestroyed()) shell.contentView.addChildView(view, 0);
        const wanted = [...presented].find(([, entry]) => entry.guest === guest);
        if (wanted) settle(...wanted);
        else park(guest);
        // A view that changes its place among the others loses the keyboard.
        if (focused && wanted) guest.focus();
      });
      guest.once('destroyed', () => {
        filling.delete(guest);
        for (const [viewer, entry] of presented) if (entry.guest === guest) presented.delete(viewer);
        const view = browserPageView(guest);
        if (view) adopter(guest)?.contentView.removeChildView(view);
      });
      let pressing = false;
      // A finger that has scrolled nothing so far: lifted like that, it pressed the page.
      let touching = false;
      guest.on('input-event', (_event, input) => {
        if (agentInputInFlight(guest)) return;
        const pressed = input.modifiers?.some((modifier) => modifier.endsWith('buttondown'));
        if (input.type === 'gestureScrollBegin') touching = false;
        // A move with no button down also ends a press whose release happened outside the page.
        if (pressing && (RELEASE_INPUT.has(input.type) || (input.type === 'mouseMove' && !pressed))) {
          pressing = false;
          const acts = touching && input.type === 'touchEnd';
          touching = false;
          void Promise.resolve(host.humanInput(guest, false, false, acts)).catch(() => undefined);
          return;
        }
        if (TAKEOVER_INPUT.has(input.type) || (input.type === 'mouseMove' && pressed)) {
          const key = (input as { keyCode?: string }).keyCode;
          const chord = input.modifiers?.some((modifier) => modifier === 'control' || modifier === 'meta')
            ? 'control+'
            : '';
          // A second finger goes down in the press, or the scroll, of the first.
          if (input.type === 'touchStart' && !pressing) touching = true;
          if (PRESS_INPUT.has(input.type)) pressing = true;
          void Promise.resolve(
            host.humanInput(
              guest,
              TYPING_INPUT.has(input.type) && browserEditingKey(`${chord}${key ?? ''}`),
              // Input during a press leaves the page held: only the release lets it go.
              pressing || undefined,
              !SCROLL_OR_TOUCH.has(input.type)
            )
          ).catch(() => undefined);
        }
      });
    },
    parkAll: () => parkAll(),
  };
}
