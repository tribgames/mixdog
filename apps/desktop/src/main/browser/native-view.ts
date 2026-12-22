import type { BrowserWindow, WebContents } from 'electron';
import { browserEditingKey } from '../../shared/browser-input-policy';
import { agentInputInFlight } from './agent-input';
import { browserPageView, browserPageWindow } from './page-window';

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
  shell: BrowserWindow;
  currentGuest(sessionId: string): WebContents | null;
  /** A person pressed, dragged, scrolled or typed on a presented page. `pointer` true: a press, which holds the page
   *  until the call with false (its release). `acts`: more than looking; scrolling the page is not, and a touch says
   *  so as it ends. */
  humanInput(guest: WebContents, typing: boolean, pointer?: boolean, acts?: boolean): Promise<void> | void;
}

export function createBrowserNativeViews(host: BrowserNativeViewHost) {
  const { shell } = host;
  /** Each session's shown page and where, in shell content DIPs. */
  const presented = new Map<string, { guest: WebContents; bounds: BrowserNativeRect }>();
  const adopted = (guest: WebContents) => {
    const view = browserPageView(guest);
    return view && !shell.isDestroyed() && shell.contentView.children.includes(view) ? view : null;
  };

  /** Return a page to its window, off every display. A hidden native window
   *  commits a new renderer (a cross-site navigation) without frames — in the
   *  app it then drew once a second, stalling the agent and the pixel
   *  display. So a page window is never hidden: from creation on it is shown,
   *  unfocusable, far outside the desktop, and as a tool window never listed
   *  in Alt+Tab or the taskbar. */
  function park(guest: WebContents): void {
    const owner = guest.isDestroyed() ? null : browserPageWindow(guest);
    const view = owner && browserPageView(guest);
    if (!owner || !view) return;
    if (adopted(guest)) {
      // Keyboard focus must not stay with a page nobody can see.
      if (guest.isFocused()) shell.webContents.focus();
      const { width, height } = view.getBounds();
      shell.contentView.removeChildView(view);
      owner.contentView.addChildView(view);
      owner.setContentSize(width, height);
      view.setBounds({ x: 0, y: 0, width, height });
    }
    const [width, height] = owner.getContentSize();
    owner.setBounds({ x: PARK_POSITION, y: PARK_POSITION, width, height });
    if (!owner.isVisible()) owner.showInactive();
  }

  /** Adopt a presented page into the shell over the pane, or keep it parked
   *  while the shell itself cannot be seen (it returns with the shell). */
  function place({ guest, bounds }: { guest: WebContents; bounds: BrowserNativeRect }): boolean {
    const owner = guest.isDestroyed() ? null : browserPageWindow(guest);
    const view = owner && browserPageView(guest);
    if (!owner || !view || shell.isDestroyed()) return false;
    if (!shell.isVisible() || shell.isMinimized()) {
      park(guest);
      return true;
    }
    if (!adopted(guest)) {
      owner.contentView.removeChildView(view);
      shell.contentView.addChildView(view);
    }
    view.setBounds(bounds);
    // The page's window keeps its page size for display reads and restores.
    const [width, height] = owner.getContentSize();
    if (width !== bounds.width || height !== bounds.height) owner.setContentSize(bounds.width, bounds.height);
    return true;
  }

  function parkAll(): void {
    for (const { guest } of presented.values()) park(guest);
    presented.clear();
  }

  // A reloading or crashed shell cannot report its pane geometry any more;
  // its pages must not stay painted over whatever it shows next.
  shell.webContents.on('did-start-navigation', (_event, _url, isInPlace, isMainFrame) => {
    if (isMainFrame && !isInPlace) parkAll();
  });
  shell.webContents.on('render-process-gone', parkAll);
  // An adopted page moves and resizes with the shell. A hidden or minimized
  // shell would stop drawing it, so it is parked meanwhile and adopted again
  // when the shell returns.
  const follow = () => {
    for (const entry of presented.values()) place(entry);
  };
  for (const event of ['show', 'restore', 'hide', 'minimize'] as const) shell.on(event as 'show', follow);

  return {
    /** Show the session's current page at `rect` (shell CSS pixels), or park
     *  it. Returns whether the page is now presented natively. */
    present(sessionId: string, rect: BrowserNativeRect | null): boolean {
      const guest = rect ? host.currentGuest(sessionId) : null;
      const previous = presented.get(sessionId);
      presented.delete(sessionId);
      if (previous && (previous.guest !== guest || !rect)) park(previous.guest);
      if (!rect || !guest || guest.isDestroyed() || guest.isOffscreen() || shell.isDestroyed()) return false;
      const zoom = shell.webContents.getZoomFactor();
      const entry = {
        guest,
        bounds: {
          x: Math.round(rect.x * zoom),
          y: Math.round(rect.y * zoom),
          width: Math.max(1, Math.round(rect.width * zoom)),
          height: Math.max(1, Math.round(rect.height * zoom)),
        },
      };
      if (!place(entry)) return false;
      presented.set(sessionId, entry);
      return true;
    },
    /** Park a new page at once (see park), and attribute native input on it
     *  to the person using it. Agent and phone input arrive through CDP on the
     *  same browser-side path (they raise the same input events as a physical
     *  device) and are excluded while in flight. Hover alone never takes over. */
    watch(guest: WebContents): void {
      park(guest);
      guest.once('destroyed', () => {
        for (const [sessionId, entry] of presented) if (entry.guest === guest) presented.delete(sessionId);
        const view = adopted(guest);
        if (view) shell.contentView.removeChildView(view);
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
    parkAll,
  };
}
