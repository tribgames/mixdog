// Touch has no hover and no right button. Four consequences are corrected here,
// for touch input only (a mouse is never touched, a pen only where its long-press
// lifts a row, as a finger's does):
//
// - A tap leaves its emulated :hover, and at times its focus, on what it
//   pressed. From a finger's touch until a mouse or a navigation key is used the
//   root carries TOUCH_ATTRIBUTE. The build gives every stylesheet's :hover and
//   (hover) media query no say then (scripts/css-touch-hover.ts); a rule that
//   reveals a control on focus as well begins
//   `:where(html:not([data-mixdog-touch]))`: no tap reveals it, the long-press
//   menu has its action.
// - Tap through hidden controls. A tap may give focus or run a hover handler
//   before the browser hit-tests again for the click. A control that rests
//   hidden and becomes clickable only then takes the tap that revealed it. Such
//   a click is returned to the element the finger actually pressed.
// - The first finger after a mouse comes down on the page the mouse left. A
//   button that rests there unseen (opacity 0) does not take its tap: where the
//   root's mark puts it away, the browser gives the click to what stands there.
// - Long-press is the right-click. Android may fire `contextmenu` itself, iOS
//   never does; whichever comes first opens the menu and the other is dropped.
import { DRAWER_COMMITTED_EVENT, DRAWER_LIVE_ATTRIBUTE } from './drawer-intent';
import { TOUCH_LONG_PRESS_MS, TOUCH_SLOP_PX } from './remote-browser-touch';

const TOUCH_ATTRIBUTE = 'data-mixdog-touch';
/** The release after a menu opened lands its emulated mouse events on that
 *  menu; they still belong to the press. */
const RELEASE_WINDOW_MS = 800;
const CONTROL_SELECTOR = [
  'a[href]',
  'button',
  'input',
  'select',
  'textarea',
  'summary',
  'label',
  '[role="button"]',
  '[role="menuitem"]',
  '[role="tab"]',
  '[role="checkbox"]',
  '[role="switch"]',
  '[role="option"]',
].join(', ');
/** What is drawn by itself: a field may lie unseen over the face that stands for it. */
const BUTTON_SELECTOR = 'a[href], button, [role="button"]';
/** Text fields keep the platform's own long-press (selection, paste). */
const EDITABLE_SELECTOR = 'input, textarea, [contenteditable]:not([contenteditable="false"])';
/** A handle that lifts its row by the long-press (pointer-reorder.ts, touch: 'hold'). */
const HOLD_HANDLE_SELECTOR = '[data-drag-handle~="hold"]';

/** Whether a finger is behind `event`, which rests on nothing: neither its enter and focus nor the mouse events emulated
 *  after its tap are a hover. A mouse that comes back enters before it moves, so an event that names its device is believed
 *  over the page's mark (Chromium names it on mouse and focus events). */
export function byFinger(event?: Event | { nativeEvent: Event }): boolean {
  const { pointerType, sourceCapabilities } = (event && 'nativeEvent' in event ? event.nativeEvent : (event ?? {})) as {
    pointerType?: string;
    sourceCapabilities?: { firesTouchEvents: boolean } | null;
  };
  if (pointerType) return pointerType === 'touch';
  return sourceCapabilities?.firesTouchEvents ?? document.documentElement.hasAttribute(TOUCH_ATTRIBUTE);
}

/** `:hover`, but not the one a tap leaves behind. */
export function isHovered(element: Element | null): boolean {
  return element !== null && !byFinger() && element.matches(':hover');
}

interface Press {
  id: number;
  pointerType: string;
  origin: Element;
  /** The button it came down on, where that rests out of sight for a mouse to find. */
  unseen: Element | null;
  x: number;
  y: number;
  timer: number;
  /** A context menu opened for this press (ours or the platform's). */
  opened: boolean;
  endedAt: number;
}

export function installTouchGestures(
  win: Window & typeof globalThis = window,
  longPressMs = TOUCH_LONG_PRESS_MS
): () => void {
  const doc = win.document;
  const own = new WeakSet<Event>();
  let press: Press | null = null;
  let touching = false;

  const setTouching = (next: boolean): void => {
    if (next === touching) return;
    touching = next;
    doc.documentElement.toggleAttribute(TOUCH_ATTRIBUTE, next);
  };
  /** What comes after another input is that one's, no more the lifted finger's. */
  const dropEnded = (): void => {
    if (press?.endedAt) press = null;
  };
  // Not Enter or Space: a phone's on-screen keyboard types those.
  const onKeyDown = (event: KeyboardEvent): void => {
    dropEnded();
    if (/^(Tab|Arrow)/.test(event.key)) setTouching(false);
  };
  const stopTimer = (): void => {
    if (press?.timer) win.clearTimeout(press.timer);
    if (press) press.timer = 0;
  };
  const sameTouch = (event: Event): event is PointerEvent =>
    Boolean(press) &&
    (event as PointerEvent).pointerType === press?.pointerType &&
    (event as PointerEvent).pointerId === press?.id;
  /** The mouse events a touch press produces arrive after its pointerup. */
  const fromPress = (event: Event): boolean => {
    if (!press || own.has(event)) return false;
    const pointerType = (event as PointerEvent).pointerType;
    if (pointerType && pointerType !== press.pointerType) return false;
    return press.endedAt === 0 || Date.now() - press.endedAt < RELEASE_WINDOW_MS;
  };
  const swallow = (event: Event): void => {
    event.preventDefault();
    event.stopImmediatePropagation();
  };

  const openMenu = (): void => {
    const current = press;
    if (!current) return;
    current.timer = 0;
    if (!current.origin.isConnected) return;
    const event = new win.MouseEvent('contextmenu', {
      bubbles: true,
      cancelable: true,
      composed: true,
      clientX: current.x,
      clientY: current.y,
      button: 2,
      view: win,
    });
    own.add(event);
    current.origin.dispatchEvent(event);
    // Nothing handled it: the press keeps its native behavior.
    current.opened = event.defaultPrevented;
    if (current.opened) armScrollGuard();
  };

  const onPointerDown = (event: PointerEvent): void => {
    const origin = event.target instanceof win.Element ? event.target : null;
    const { pointerType } = event;
    // Asked before the root's mark brings up what a finger gets.
    const button = pointerType === 'touch' ? origin?.closest(BUTTON_SELECTOR) : null;
    const unseen = button?.checkVisibility?.({ opacityProperty: true }) === false ? button : null;
    setTouching(pointerType === 'touch');
    dropEnded();
    if (pointerType !== 'touch' && !(pointerType === 'pen' && origin?.closest(HOLD_HANDLE_SELECTOR))) return;
    // Beside a finger still resting on its menu or lifted row, another one changes nothing.
    if (!event.isPrimary && press?.opened && press.endedAt === 0) return;
    stopTimer();
    disarmScrollGuard();
    // A second finger makes a pinch or a pan, never a press.
    if (!event.isPrimary || !origin) {
      press = null;
      return;
    }
    press = {
      id: event.pointerId,
      pointerType,
      origin,
      unseen,
      x: event.clientX,
      y: event.clientY,
      timer: 0,
      opened: false,
      endedAt: 0,
    };
    if (!origin.closest(EDITABLE_SELECTOR)) press.timer = win.setTimeout(openMenu, longPressMs);
  };
  const onPointerMove = (event: PointerEvent): void => {
    setTouching(event.pointerType === 'touch');
    if (!sameTouch(event) || !press?.timer) return;
    if (Math.hypot(event.clientX - press.x, event.clientY - press.y) > TOUCH_SLOP_PX) stopTimer();
  };
  const onPointerEnd = (event: PointerEvent): void => {
    if (!sameTouch(event) || !press) return;
    stopTimer();
    press.endedAt = Date.now();
    disarmScrollGuard();
  };
  // An open menu closes on scroll; the finger still resting on it must not scroll.
  const onTouchMove = (event: TouchEvent): void => {
    if (press?.opened && press.endedAt === 0 && event.cancelable) event.preventDefault();
  };
  // A non-passive touchmove listener makes the page a blocking touch region, so it is armed only while a press's menu is up.
  let scrollGuardArmed = false;
  const armScrollGuard = (): void => {
    if (scrollGuardArmed) return;
    scrollGuardArmed = true;
    doc.addEventListener('touchmove', onTouchMove, { capture: true, passive: false });
  };
  const disarmScrollGuard = (): void => {
    if (!scrollGuardArmed) return;
    scrollGuardArmed = false;
    doc.removeEventListener('touchmove', onTouchMove, { capture: true });
  };
  const onContextMenu = (event: MouseEvent): void => {
    if (!fromPress(event) || !press) return;
    if (press.opened) {
      swallow(event);
      return;
    }
    // The platform recognized the long-press first: this is the press's menu.
    // Whether the app took it is known once the event finished dispatching.
    stopTimer();
    const current = press;
    current.opened = true;
    if (current.endedAt === 0) armScrollGuard();
    win.setTimeout(() => {
      current.opened = event.defaultPrevented;
      if (!current.opened && press === current) disarmScrollGuard();
    }, 0);
  };
  const onMouseButton = (event: MouseEvent): void => {
    if (press?.opened && fromPress(event)) swallow(event);
  };
  const onClick = (event: MouseEvent): void => {
    if (!fromPress(event) || !press) return;
    const current = press;
    press = null;
    if (current.opened) {
      swallow(event);
      return;
    }
    const target = event.target instanceof win.Element ? event.target : null;
    if (current.unseen) {
      if (current.unseen.contains(target)) swallow(event);
      return;
    }
    const control = target?.closest(CONTROL_SELECTOR);
    if (!control || control.contains(current.origin)) return;
    // The finger was on the control's box, yet the press did not hit it: it
    // was hidden then and became clickable during the tap. A control merely
    // NEAR the finger (the browser's touch target adjustment) stays clickable.
    const box = control.getBoundingClientRect();
    if (current.x < box.left || current.x > box.right || current.y < box.top || current.y > box.bottom) return;
    swallow(event);
    if (!current.origin.isConnected) return;
    const retarget = new win.MouseEvent('click', {
      bubbles: true,
      cancelable: true,
      composed: true,
      clientX: event.clientX,
      clientY: event.clientY,
      detail: event.detail,
      view: win,
    });
    own.add(retarget);
    current.origin.dispatchEvent(retarget);
  };

  const listeners: Array<[EventTarget, string, EventListener, AddEventListenerOptions]> = [
    [doc, 'pointerdown', onPointerDown as EventListener, { capture: true }],
    [doc, 'pointermove', onPointerMove as EventListener, { capture: true, passive: true }],
    [doc, 'pointerup', onPointerEnd as EventListener, { capture: true }],
    [doc, 'pointercancel', onPointerEnd as EventListener, { capture: true }],
    [doc, 'keydown', onKeyDown as EventListener, { capture: true }],
    [doc, 'contextmenu', onContextMenu as EventListener, { capture: true }],
    [doc, 'mousedown', onMouseButton as EventListener, { capture: true }],
    [doc, 'mouseup', onMouseButton as EventListener, { capture: true }],
    [doc, 'click', onClick as EventListener, { capture: true }],
  ];
  for (const [target, type, listener, options] of listeners) target.addEventListener(type, listener, options);
  return () => {
    stopTimer();
    disarmScrollGuard();
    press = null;
    setTouching(false);
    for (const [target, type, listener, options] of listeners) target.removeEventListener(type, listener, options);
  };
}

/** A finished touch drag counts as a swipe once it is this long and mostly horizontal. */
const SWIPE_DISTANCE_PX = 48;

/** The direction of a finished touch drag by its travel: 1 right, -1 left, 0 not a swipe. */
export function horizontalSwipe(dx: number, dy: number): -1 | 0 | 1 {
  if (Math.abs(dx) < SWIPE_DISTANCE_PX || Math.abs(dx) < Math.abs(dy) * 1.5) return 0;
  return dx > 0 ? 1 : -1;
}

/** Travel before a drag commits to horizontal (or is given up as vertical). */
const LOCK_PX = 10;
/** Release speed, in px/ms, that decides the snap on its own. */
const FLING_PX_PER_MS = 0.4;
const SAMPLE_WINDOW_MS = 100;
/** Inline end-state hold, so the snap animates before the class takes over. */
const SETTLE_HOLD_MS = 400;
const PHONE_MARKER = 'data-mixdog-mobile-tabs';
/** Surfaces that own horizontal drags: terminals, the browser pane, and
 *  dialogs over the page (the media viewer pages by swipe). */
const OWN_DRAG_SELECTOR = [
  '.dock-terminal',
  '.xterm',
  '.session-terminal-tab-panel',
  '.browser-remote-stage',
  '.browser-pane-content',
  '.studio-detail',
  '[role="dialog"]',
  '[role="slider"]',
  '[data-no-edge-swipe]',
].join(', ');

export interface DrawerControl {
  side: 'left' | 'right';
  isOpen(): boolean;
  setOpen(open: boolean): void;
  /** The sliding sheet; null while there is nothing to slide. */
  element(): HTMLElement | null;
  backdrop?(): HTMLElement | null;
}

interface Sample {
  v: number;
  t: number;
}

/** Signed speed (px/ms) over the most recent sample window. */
function velocityOf(samples: readonly Sample[]): number {
  const last = samples[samples.length - 1];
  if (!last) return 0;
  const first = samples.find((sample) => last.t - sample.t <= SAMPLE_WINDOW_MS) ?? last;
  return last.t === first.t ? 0 : (last.v - first.v) / (last.t - first.t);
}

function pushSample(samples: Sample[], v: number, t: number): void {
  samples.push({ v, t });
  while (samples.length > 2 && t - (samples[0]?.t ?? t) > SAMPLE_WINDOW_MS * 3) samples.shift();
}

function scrollsHorizontally(win: Window, element: Element): boolean {
  if (element.scrollWidth <= element.clientWidth + 1) return false;
  const overflow = win.getComputedStyle(element).overflowX;
  return overflow === 'auto' || overflow === 'scroll';
}

/** A strip a surface that owns every drag sets aside for the sheet's swipe:
 *  the phone's streamed browser page sends all its touches to the PC page. */
const SWIPE_GRIP_SELECTOR = '[data-edge-swipe-grip]';
/** Dispatched (cancelable, not bubbling) at a sheet that Back or its swipe
 *  is about to close; content inside it listens on the document. Cancelled:
 *  the content went back instead and the sheet stays open. */
export const SHEET_BACK_EVENT = 'mixdog:sheet-back';

/** Ask the content of `sheet` to go back instead of the sheet closing; true when it did. */
export function sheetWentBack(sheet: Element | null): boolean {
  const view = sheet?.ownerDocument.defaultView;
  return Boolean(view && sheet && !sheet.dispatchEvent(new view.CustomEvent(SHEET_BACK_EVENT, { cancelable: true })));
}

function hasTextSelection(win: Window): boolean {
  const selection = win.getSelection?.();
  return Boolean(selection && !selection.isCollapsed && selection.toString() !== '');
}

/** True where a horizontal drag belongs to the content, not the drawers. */
function ownsHorizontalDrag(win: Window, start: Element): boolean {
  if (start.closest(SWIPE_GRIP_SELECTOR)) return false;
  if (start.closest(OWN_DRAG_SELECTOR) || start.closest(EDITABLE_SELECTOR)) return true;
  if (hasTextSelection(win)) return true;
  const root = win.document.documentElement;
  for (let node: Element | null = start; node && node !== root; node = node.parentElement) {
    if (scrollsHorizontally(win, node)) return true;
  }
  return false;
}

const declaresRest = (win: Window, element: Element): boolean =>
  win.getComputedStyle(element).getPropertyValue('--mx-drawer-open-transform').trim() !== '';
const DRAG_OPTIONS: AddEventListenerOptions = { capture: true, passive: true };
interface Drag {
  id: number;
  /** Where the touch began. Its later events are dispatched here even once a
   *  render has taken it out of the document, where no document listener sees them. */
  target: Element;
  x: number;
  y: number;
  /** Both null until a swipe with every drawer closed shows its direction. */
  drawer: DrawerControl | null;
  element: HTMLElement | null;
  /** The sheet names its rest transforms. */
  declaresRest: boolean;
  /** 1 when the drag began on an open drawer. */
  base: number;
  width: number;
  locked: boolean;
  position: number;
  samples: Sample[];
}

/** A drag that has its drawer and sheet. */
type BoundDrag = Drag & { drawer: DrawerControl; element: HTMLElement };
const isBound = (drag: Drag): drag is BoundDrag => drag.drawer !== null && drag.element !== null;

interface PaintedDrawer {
  element: HTMLElement;
  scrim: HTMLElement | null | undefined;
}

const sign = (drawer: DrawerControl): number => (drawer.side === 'left' ? 1 : -1);

function paintDrawer(current: BoundDrag, position: number, animate: boolean): PaintedDrawer {
  const scrimElement = current.drawer.backdrop?.();
  const shift = (1 - position) * 100 * -sign(current.drawer);
  const hidden = position <= 0;
  current.element.setAttribute(DRAWER_LIVE_ATTRIBUTE, animate ? (hidden ? 'closed' : 'open') : 'drag');
  const sheet = current.element.style;
  sheet.transition = animate ? '' : 'none';
  const slid = `translateX(${shift}%)`;
  let rest: 'open' | 'closed' | null = null;
  if (position >= 1) rest = 'open';
  else if (position <= 0) rest = 'closed';
  sheet.transform = current.declaresRest && rest ? `var(--mx-drawer-${rest}-transform, ${slid})` : slid;
  sheet.visibility = animate && hidden ? 'hidden' : 'visible';
  const scrim = scrimElement?.style;
  if (scrim) {
    scrim.transition = animate ? '' : 'none';
    scrim.opacity = String(position);
    scrim.visibility = animate && hidden ? 'hidden' : 'visible';
  }
  return { element: current.element, scrim: scrimElement };
}

function clearPaint(element: HTMLElement, scrim: HTMLElement | null | undefined): void {
  element.removeAttribute(DRAWER_LIVE_ATTRIBUTE);
  for (const style of [element.style, scrim?.style]) {
    if (!style) continue;
    style.removeProperty('transition');
    style.removeProperty('transform');
    style.removeProperty('visibility');
    style.removeProperty('opacity');
  }
}

export interface EdgeSwipeOptions {
  now?: () => number;
  /** Dead band, in px, between each screen edge and its swipe band. A Safari
   *  tab owns the very edge for its back/forward swipe, so the band starts
   *  just inside it; an installed app has no such gesture and uses 0. */
  edgeInset?: number;
  /** False on an engine that runs no fling for a drag of ours (WebKit): every
   *  tap is then its own. */
  releaseTap?: boolean;
}

/** The longest a fling runs. Chromium's mobile curve lasts 2,567 ms at Android's
 *  top fling speed (8,000 dp/s); its desktop curve ends by 1,300 ms. */
const FLING_MAX_MS = 2600;
const PRESSED_SELECTOR = `${CONTROL_SELECTOR}, ${EDITABLE_SELECTOR}`;
/** What only the browser can finish: a caret, a picker, a slider. */
const FIELD_SELECTOR = `:is(${EDITABLE_SELECTOR}, select):not(${[
  'checkbox',
  'radio',
  'file',
  'button',
  'submit',
  'reset',
]
  .map((type) => `[type="${type}"]`)
  .join(', ')})`;
/** On a control that acts only on a trusted click, which nothing here can make. */
const TRUSTED_CLICK_SELECTOR = '[data-trusted-click]';

/** The tap after a drag of ours. A sideways drag inside `touch-action: pan-y`
 *  scrolls nothing, yet Chromium runs a fling for its release and spends the
 *  next tap on stopping it: the touch arrives, its click never does. `arm`
 *  gives the one touch after `release` that click, on the control the finger
 *  went down on; a touch that is anything but a plain tap stays the browser's. */
function createReleaseTap(win: Window & typeof globalThis): { arm(release: TouchEvent): void; disarm(): void } {
  const doc = win.document;
  let disarm = (): void => {};
  const arm = (release: TouchEvent): void => {
    disarm();
    if (!release.isTrusted) return;
    const wait = new win.AbortController();
    const { signal } = wait;
    const stop = (): void => wait.abort();
    disarm = stop;
    const strayed = (down: PointerEvent, { clientX, clientY }: Touch): boolean =>
      Math.hypot(clientX - down.clientX, clientY - down.clientY) > TOUCH_SLOP_PX;

    let down: PointerEvent | null = null;
    let control: Element | null = null;
    const onPointerDown = (event: PointerEvent): void => {
      if (!event.isTrusted || event.pointerType !== 'touch') return;
      const late = event.timeStamp - release.timeStamp > FLING_MAX_MS;
      if (down || late || !event.isPrimary || !(event.target instanceof win.Element)) {
        stop();
        return;
      }
      down = event;
      control = event.target.closest(PRESSED_SELECTOR) ?? event.target;
    };
    const onTouchMove = (event: TouchEvent): void => {
      const from = down;
      if (!from || Array.from(event.changedTouches).some((touch) => strayed(from, touch))) stop();
    };
    const onTouchEnd = (event: TouchEvent): void => {
      stop();
      const touch = event.changedTouches[0];
      if (!down || !control || !touch || event.touches.length > 0 || strayed(down, touch)) return;
      if (!event.isTrusted || !event.cancelable || event.defaultPrevented || hasTextSelection(win)) return;
      if (event.timeStamp - down.timeStamp >= TOUCH_LONG_PRESS_MS) return;
      if (control.matches(`:disabled, ${TRUSTED_CLICK_SELECTOR}`)) return;
      const under = doc.elementFromPoint(touch.clientX, touch.clientY);
      const label = under?.closest('label');
      if (!control.contains(under) && !(label && label.control === control)) {
        // Whatever is there now was not pressed.
        event.preventDefault();
        return;
      }
      const field = control instanceof win.HTMLLabelElement ? control.control : control;
      if (field?.matches(FIELD_SELECTOR)) {
        (field as HTMLElement).focus();
        return;
      }
      event.preventDefault();
      const { clientX, clientY } = touch;
      const init = { bubbles: true, cancelable: true, composed: true, clientX, clientY, detail: 1, view: win };
      control.dispatchEvent(new win.MouseEvent('click', init));
    };
    // Bubbling to the window: a surface that handles its own touches has cancelled them by then.
    const onTouchStart = (event: TouchEvent): void => {
      const { target } = event;
      if (!down || down.defaultPrevented || !event.isTrusted || event.defaultPrevented || event.touches.length > 1) {
        stop();
        return;
      }
      win.addEventListener('touchend', onTouchEnd, { passive: false, signal });
      // The touchend of an element taken out of the document never reaches the window.
      target?.addEventListener('touchend', () => (target as Node).isConnected || stop(), { passive: true, signal });
    };
    win.addEventListener('pointerdown', onPointerDown, { capture: true, signal });
    win.addEventListener('touchstart', onTouchStart, { passive: true, signal });
    win.addEventListener('touchmove', onTouchMove, { capture: true, passive: true, signal });
    for (const type of ['pointercancel', 'touchcancel', 'contextmenu'])
      win.addEventListener(type, stop, { capture: true, signal });
  };
  return { arm, disarm: () => disarm() };
}

export function installEdgeSwipe(
  win: Window & typeof globalThis,
  drawers: readonly DrawerControl[],
  options: EdgeSwipeOptions = {}
): () => void {
  const doc = win.document;
  const edgeInset = options.edgeInset ?? 0;
  const now = options.now ?? (() => win.performance.now());
  let drag: Drag | null = null;
  let settleTimer = 0;
  /** The sheet and scrim carrying inline paint: dragged or still settling. */
  let painted: PaintedDrawer | null = null;
  const releaseTap = options.releaseTap === false ? null : createReleaseTap(win);

  const paint = (current: BoundDrag, position: number, animate: boolean): void => {
    painted = paintDrawer(current, position, animate);
  };
  const clearLivePaint = (): void => {
    if (painted) clearPaint(painted.element, painted.scrim);
    painted = null;
  };
  // The commit that renders the drawer's new state reports itself on the sheet.
  // A paint at rest equals the class target, so it is handed over now instead
  // of at the end of the hold; one still gliding keeps it until the hold ends.
  const onCommitted = (event: Event): void => {
    if (!painted || drag || event.target !== painted.element) return;
    const gliding = painted.element
      .getAnimations()
      .some(
        (animation) =>
          (animation as CSSTransition).transitionProperty === 'transform' && animation.playState === 'running'
      );
    if (gliding) return;
    win.clearTimeout(settleTimer);
    clearLivePaint();
  };
  const settle = (current: BoundDrag, open: boolean): void => {
    paint(current, open ? 1 : 0, true);
    if (open !== current.drawer.isOpen()) current.drawer.setOpen(open);
    win.clearTimeout(settleTimer);
    settleTimer = win.setTimeout(clearLivePaint, SETTLE_HOLD_MS);
  };

  /** The open drawer a drag may close, or (null) one it opens once its
   *  direction shows; null itself when the drag is not ours. */
  const pick = (x: number): { drawer: DrawerControl | null; base: number } | null => {
    const openDrawer = drawers.find((drawer) => drawer.isOpen());
    if (openDrawer) {
      // The right sheet covers the screen and is pushed back to the right from
      // anywhere on it (bind() rejects other directions); the browser keeps its edge.
      if (openDrawer.side === 'right' && x < edgeInset) return null;
      return { drawer: openDrawer, base: 1 };
    }
    // The dead band at each edge stays the browser's.
    if (x < edgeInset || x > win.innerWidth - edgeInset) return null;
    return { drawer: null, base: 0 };
  };

  /** Give an unbound drag the drawer its direction `dx` moves toward; false
   *  when there is none to slide. */
  const bind = (current: Drag, dx: number): current is BoundDrag => {
    if (isBound(current)) return true;
    const drawer = drawers.find((candidate) => candidate.side === (dx > 0 ? 'left' : 'right'));
    const element = drawer?.element();
    if (!drawer || !element) return false;
    current.drawer = drawer;
    current.element = element;
    current.declaresRest = declaresRest(win, element);
    current.width = element.getBoundingClientRect().width || win.innerWidth;
    return true;
  };

  // Touch events, not pointer events: a browser that claims a touch for a pan cancels the pointer but keeps delivering touch events.
  const tracked = (event: TouchEvent): Touch | undefined => {
    if (!drag) return undefined;
    const id = drag.id;
    return Array.from(event.changedTouches).find((touch) => touch.identifier === id);
  };
  const follow = (current: Drag): void => {
    for (const [type, listener] of dragListeners) current.target.addEventListener(type, listener, DRAG_OPTIONS);
  };
  const release = (): Drag | null => {
    const current = drag;
    drag = null;
    if (current) {
      for (const [type, listener] of dragListeners) current.target.removeEventListener(type, listener, DRAG_OPTIONS);
    }
    return current;
  };
  /** The drag ends with no release of its own: the sheet goes back where it started. */
  const abandon = (): void => {
    const current = release();
    if (current?.locked && isBound(current)) settle(current, current.base === 1);
  };
  const onDown = (event: TouchEvent): void => {
    // A second finger ends the drag.
    abandon();
    const touch = event.touches[0];
    if (!touch || event.touches.length > 1) return;
    if (!doc.documentElement.hasAttribute(PHONE_MARKER)) return;
    const picked = pick(touch.clientX);
    if (!picked) return;
    const element = picked.drawer ? picked.drawer.element() : null;
    if (picked.drawer && !element) return;
    const start = event.target instanceof win.Element ? event.target : null;
    if (!start || ownsHorizontalDrag(win, start)) return;
    win.clearTimeout(settleTimer);
    clearLivePaint();
    drag = {
      id: touch.identifier,
      target: start,
      x: touch.clientX,
      y: touch.clientY,
      drawer: picked.drawer,
      element,
      declaresRest: element ? declaresRest(win, element) : false,
      base: picked.base,
      width: element?.getBoundingClientRect().width || win.innerWidth,
      locked: false,
      position: picked.base,
      samples: [{ v: touch.clientX, t: now() }],
    };
    follow(drag);
  };
  const onMove = (event: TouchEvent): void => {
    const touch = tracked(event);
    if (!drag || !touch) return;
    const dx = touch.clientX - drag.x;
    const dy = touch.clientY - drag.y;
    const current = drag;
    if (!current.locked) {
      if (Math.abs(dx) < LOCK_PX && Math.abs(dy) < LOCK_PX) return;
      // Vertical, nothing to slide that way, or against the sheet's direction: not ours.
      // The vertical test runs first: bind() measures the sheet (a forced layout).
      const toward =
        Math.abs(dy) * 1.5 <= Math.abs(dx) &&
        bind(current, dx) &&
        (current.base === 0 ? dx * sign(current.drawer) > 0 : dx * sign(current.drawer) < 0);
      if (!toward) {
        release();
        return;
      }
      current.locked = true;
    }
    if (!isBound(current)) return;
    const delta = (dx * sign(current.drawer)) / current.width;
    current.position = Math.min(1, Math.max(0, current.base + delta));
    pushSample(current.samples, touch.clientX, now());
    paint(current, current.position, false);
  };
  const onUp = (event: TouchEvent): void => {
    const current = drag;
    const touch = tracked(event);
    if (!current || !touch) return;
    release();
    if (!current.locked || !isBound(current)) return;
    releaseTap?.arm(event);
    // The release is a sample too: a finger held still has no speed left.
    pushSample(current.samples, touch.clientX, now());
    const speed = velocityOf(current.samples) * sign(current.drawer);
    const open = Math.abs(speed) >= FLING_PX_PER_MS ? speed > 0 : current.position > 0.5;
    settle(current, open || (current.base === 1 && sheetWentBack(current.element)));
  };
  // The platform took the gesture (its back swipe).
  const onCancel = (event: TouchEvent): void => {
    if (tracked(event)) abandon();
  };
  // Locked or backgrounded mid-drag, a page may get no touch end at all.
  const onVisibility = (): void => {
    if (doc.visibilityState !== 'hidden') return;
    abandon();
    releaseTap?.disarm();
  };

  // WebKit may send a detached node's touch events to the document element
  // instead (bug 203232), so the drag listens on both; each event counts once.
  const handled = new WeakSet<Event>();
  const once =
    (handler: (event: TouchEvent) => void): EventListener =>
    (event) => {
      if (handled.has(event)) return;
      handled.add(event);
      handler(event as TouchEvent);
    };
  const dragListeners: Array<[string, EventListener]> = [
    ['touchmove', once(onMove)],
    ['touchend', once(onUp)],
    ['touchcancel', once(onCancel)],
  ];
  doc.addEventListener('touchstart', onDown as EventListener, DRAG_OPTIONS);
  for (const [type, listener] of dragListeners) doc.addEventListener(type, listener, DRAG_OPTIONS);
  doc.addEventListener('visibilitychange', onVisibility);
  doc.addEventListener(DRAWER_COMMITTED_EVENT, onCommitted);
  return () => {
    doc.removeEventListener(DRAWER_COMMITTED_EVENT, onCommitted);
    doc.removeEventListener('visibilitychange', onVisibility);
    win.clearTimeout(settleTimer);
    release();
    releaseTap?.disarm();
    clearLivePaint();
    doc.removeEventListener('touchstart', onDown as EventListener, DRAG_OPTIONS);
    for (const [type, listener] of dragListeners) doc.removeEventListener(type, listener, DRAG_OPTIONS);
  };
}

// A quick downward flick over the transcript or the Studio's gallery puts the soft keyboard away.
// Touch events keep coming while it scrolls.
const FLICK_SURFACE_SELECTOR = '.transcript, .studio-results';
/** Only the composer's own field gives up the keyboard. */
const COMPOSER_FIELD_SELECTOR = '.composer textarea';
const FLICK_MIN_PX = 30;
const FLICK_PX_PER_MS = 0.6;

export function installKeyboardFlick(
  win: Window & typeof globalThis,
  now: () => number = () => win.performance.now()
): () => void {
  const doc = win.document;
  let track: { x: number; y: number; samples: Sample[] } | null = null;

  const point = (event: TouchEvent): Touch | undefined => event.touches[0] ?? event.changedTouches[0];
  const onStart = (event: TouchEvent): void => {
    track = null;
    if (!doc.documentElement.hasAttribute(PHONE_MARKER)) return;
    const touch = point(event);
    const target = event.target instanceof win.Element ? event.target : null;
    if (!touch || event.touches.length > 1 || !target?.closest(FLICK_SURFACE_SELECTOR)) return;
    track = { x: touch.clientX, y: touch.clientY, samples: [{ v: touch.clientY, t: now() }] };
  };
  const onMove = (event: TouchEvent): void => {
    const touch = point(event);
    if (!track || !touch) return;
    pushSample(track.samples, touch.clientY, now());
    const dy = touch.clientY - track.y;
    const dx = touch.clientX - track.x;
    if (dy < FLICK_MIN_PX || dy < Math.abs(dx) * 2 || velocityOf(track.samples) < FLICK_PX_PER_MS) return;
    track = null;
    const active = doc.activeElement;
    if (active instanceof win.HTMLElement && active.matches(COMPOSER_FIELD_SELECTOR)) active.blur();
  };
  const onEnd = (): void => {
    track = null;
  };

  const listeners: Array<[string, EventListener]> = [
    ['touchstart', onStart as EventListener],
    ['touchmove', onMove as EventListener],
    ['touchend', onEnd],
    ['touchcancel', onEnd],
  ];
  for (const [type, listener] of listeners) doc.addEventListener(type, listener, { capture: true, passive: true });
  return () => {
    track = null;
    for (const [type, listener] of listeners) doc.removeEventListener(type, listener, { capture: true });
  };
}
