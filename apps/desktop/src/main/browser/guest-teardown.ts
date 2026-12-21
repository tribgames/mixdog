/** Chromium detaches a closing page's view from its contents before it shuts
 *  the frame tree down, and that shutdown detaches the debugger: the commands
 *  it rejects and its 'detach' settle while isDestroyed() is still false. A
 *  native call (capturePage, setBackgroundThrottling) on a non-offscreen view
 *  in that window reads the missing delegate and crashes the main process. */
import type { WebContents } from 'electron';

const watched = new WeakSet<object>();
const closing = new WeakSet<object>();
const detaching = new WeakMap<object, number>();

export function watchGuestTeardown(guest: WebContents): void {
  if (watched.has(guest)) return;
  watched.add(guest);
  const mark = () => closing.add(guest);
  // Electron emits 'close' when the page closes itself, ahead of destruction;
  // its typings list no such WebContents event.
  (guest as NodeJS.EventEmitter).once('close', mark);
  guest.once('destroyed', mark);
}

/** The debugger detached: the page may be mid-teardown until this turn ends.
 *  A page that survives (a deliberate or DevTools detach) is usable again on
 *  the next one. */
export function markGuestDetaching(guest: WebContents): void {
  detaching.set(guest, (detaching.get(guest) ?? 0) + 1);
  setImmediate(() => {
    const remaining = (detaching.get(guest) ?? 1) - 1;
    if (remaining > 0) detaching.set(guest, remaining);
    else detaching.delete(guest);
  });
}

/** Whether a native call on the page must be refused. */
export function guestTearingDown(guest: object): boolean {
  return closing.has(guest) || detaching.has(guest);
}

/** Whether the page is closing or destroyed, never to be usable again. */
export function guestClosing(guest: object): boolean {
  return closing.has(guest);
}
