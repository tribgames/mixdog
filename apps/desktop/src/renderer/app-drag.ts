import type { BrowserPageDrag } from '../shared/browser-drag';
import { isElectronRenderer } from './remote-ui-projection';

// Whether something is dragged that a page shown natively must not take: such a page is a window of its own to the
// system, gets the drag events meant for the app, and takes the drop. Known in every window of the app, for a drag goes
// from one to the other.

/** A drag that goes on from the page into the app leaves the one and enters the other at once, but is told of here by two
 *  ways: how long the slower one may take. */
const OUT_DELAY_MS = 100;

/** What a pointer holds in this window without a drag of the system's (separate/carry.ts, drag-lift.ts). */
const held = new Set<symbol>();
/** A drag of the system's: one that began in this window, or came into it from outside the app or an unknown window. */
let dragged: 'here' | 'came' | null = null;
/** One from outside is over a page shown here, and was not over this document since. */
let overPage = false;
/** A page shown here is dragging something of its own, which it can only take back while it is shown. */
let pageDrags = false;
/** The other windows something is dragged from. */
const elsewhere = new Set<number>();
const listeners = new Set<() => void>();
let channel: BroadcastChannel | null = null;
const self = Math.random();
let told = false;
let was = false;

export const appDragging = (): boolean => held.size > 0 || dragged !== null || overPage || elsewhere.size > 0;

export function onAppDrag(changed: () => void): () => void {
  listeners.add(changed);
  return () => {
    listeners.delete(changed);
  };
}

function settle(): void {
  const mine = held.size > 0 || dragged === 'here';
  if (mine !== told) {
    told = mine;
    channel?.postMessage([self, mine]);
  }
  if (appDragging() === was) return;
  was = !was;
  for (const listener of listeners) listener();
}

/** Something is held by the pointer until the returned call. */
export function holdAppDrag(): () => void {
  const hold = Symbol('held');
  held.add(hold);
  settle();
  return () => {
    if (held.delete(hold)) settle();
  };
}

function watch(): void {
  const on = <K extends keyof WindowEventMap>(types: K[], hear: (event: WindowEventMap[K]) => void) => {
    for (const type of types) window.addEventListener(type, hear, true);
  };
  let begins: ReturnType<typeof setTimeout> | undefined;
  let leaves: ReturnType<typeof setTimeout> | undefined;
  const drag = (next: typeof dragged) => {
    clearTimeout(begins);
    clearTimeout(leaves);
    overPage = false;
    dragged = next;
    settle();
  };
  on(['dragstart'], (event) => {
    clearTimeout(begins);
    // Whether it is one is known once every listener had it.
    begins = setTimeout(() => {
      if (!event.defaultPrevented) drag('here');
    });
  });
  on(['dragenter'], () => {
    if (!dragged && !pageDrags) drag('came');
  });
  on(['dragleave'], (event) => {
    if (dragged === 'came' && !event.relatedTarget) drag(null);
  });
  on(['drop', 'dragend'], () => drag(null));
  // No pointer event comes during a drag: the first one ends any whose end was not heard here.
  on(['pointermove', 'pointerdown'], () => {
    pageDrags = false;
    elsewhere.clear();
    drag(null);
  });
  window.mixdogDesktop?.onBrowserPageDrag?.((change: BrowserPageDrag) => {
    if (change === 'own' || change === 'end') {
      pageDrags = change === 'own';
      return;
    }
    clearTimeout(leaves);
    if (change === 'over') {
      overPage = !dragged;
      settle();
    } else if (overPage) leaves = setTimeout(() => drag(dragged), OUT_DELAY_MS);
  });
  if (!window.BroadcastChannel || !isElectronRenderer()) return;
  channel = new window.BroadcastChannel('mixdog:drag');
  channel.onmessage = ({ data: [from, on] }: MessageEvent<[number, boolean]>) => {
    if (on) elsewhere.add(from);
    else elsewhere.delete(from);
    settle();
  };
  window.addEventListener('pagehide', () => {
    if (told) channel?.postMessage([self, false]);
  });
}
if (typeof window !== 'undefined') watch();
