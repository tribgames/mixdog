import type { BaseWindow, WebContents, WebContentsView } from 'electron';

import type { PageActivity } from './page-power';
import { pageRests } from './page-rest';

/** Each page's window and view (page-window makes them), and whether it is in one. */
interface PageHost {
  window: BaseWindow;
  view: WebContentsView | null;
  /** The app's window that has the view meanwhile. */
  holder?: BaseWindow | null;
  activity?: PageActivity;
  /** The page has not drawn since it rested. */
  rested?: boolean;
  /** From a wake until the page has drawn, or cannot. */
  waking?: { drawn: Promise<void>; stop: AbortController } | null;
}

export const pageHosts = new WeakMap<WebContents, PageHost>();

export function browserPageWindow(guest: WebContents): BaseWindow | null {
  const window = pageHosts.get(guest)?.window;
  return window && !window.isDestroyed() ? window : null;
}

/** The view a hosted page draws in; null for a page that is its window. */
export function browserPageView(guest: WebContents): WebContentsView | null {
  return pageHosts.get(guest)?.view ?? null;
}

/** The app's window that has the page's view now; null: its own has it again. */
export function holdBrowserPage(guest: WebContents, holder: BaseWindow | null): void {
  const host = pageHosts.get(guest);
  if (host) host.holder = holder;
}

/** Taking a window holds this process up for some 10 ms: a page woken for a
 *  command that only reads has answered it by then. */
const WINDOW_DELAY_MS = 15;

const inOwnWindow = ({ window, view }: PageHost): boolean =>
  view !== null && window.contentView.children.includes(view);

/** Settles once two frames began, the first of them drawn; at once in a document that is hidden, or becomes so, which
 *  draws none. */
const FRAMES_DRAWN = `new Promise((done) => {
  const end = () => { document.removeEventListener('visibilitychange', unseen); done(); };
  const unseen = () => { if (document.hidden) end(); };
  document.addEventListener('visibilitychange', unseen);
  requestAnimationFrame(() => requestAnimationFrame(end));
  unseen();
})`;
/** Away from the page's own `requestAnimationFrame`, which it may have replaced. */
const FRAME_WORLD = 991;

const DOCUMENT_ENDS = ['did-navigate', 'render-process-gone', 'destroyed'] as const;

/** Settles once the page has drawn what it holds now, or cannot; at the latest as `stop` aborts. */
async function firstFrames(guest: WebContents, stop: AbortSignal): Promise<void> {
  let answered = false;
  // A document that goes takes the answer with it: the next one is asked.
  while (!answered && !stop.aborted && !guest.isDestroyed() && !guest.isCrashed()) {
    answered = await new Promise<boolean>((resolve) => {
      const settle = (answer: boolean) => {
        for (const event of DOCUMENT_ENDS) guest.removeListener(event as 'destroyed', gone);
        stop.removeEventListener('abort', gone);
        resolve(answer);
      };
      const gone = () => settle(false);
      for (const event of DOCUMENT_ENDS) guest.once(event as 'destroyed', gone);
      stop.addEventListener('abort', gone);
      const answer = () => settle(true);
      guest.executeJavaScriptInIsolatedWorld(FRAME_WORLD, [{ code: FRAMES_DRAWN }]).then(answer, answer);
    });
  }
}

/** Whether `drawn` settled within `ms`: a page that hangs is not waited for without end. */
export async function browserPageDrawnWithin(
  drawn: Promise<void> | null,
  ms: number,
  signal?: AbortSignal
): Promise<boolean> {
  if (!drawn) return true;
  signal?.throwIfAborted();
  let timer: ReturnType<typeof setTimeout> | undefined;
  let aborted = (): void => {};
  try {
    return await Promise.race([
      drawn.then(() => true),
      new Promise<boolean>((resolve, reject) => {
        timer = setTimeout(() => resolve(false), ms);
        aborted = () => reject(signal?.reason);
        signal?.addEventListener('abort', aborted, { once: true });
      }),
    ]);
  } finally {
    clearTimeout(timer);
    signal?.removeEventListener('abort', aborted);
  }
}

/** The page draws from here on: what it drew before its rest is old. */
function wake(guest: WebContents, host: PageHost): void {
  if (!host.rested) return;
  host.rested = false;
  const stop = new AbortController();
  const drawn = firstFrames(guest, stop.signal).then(() => {
    if (host.waking?.stop === stop) host.waking = null;
  });
  host.waking = { drawn, stop };
}

/** The page woken from its rest has its window now, if it was still to get it. */
export function giveBrowserPageWindow(guest: WebContents): void {
  const host = pageHosts.get(guest);
  if (!host?.view || host.activity !== 'drawn' || host.holder || host.window.isDestroyed()) return;
  if (inOwnWindow(host)) return;
  host.window.contentView.addChildView(host.view);
  wake(guest, host);
}

/** Settles once a page just woken has drawn, or cannot; null: nothing is to be waited for. */
export function browserPageDrawn(guest: WebContents): Promise<void> | null {
  giveBrowserPageWindow(guest);
  return pageHosts.get(guest)?.waking?.drawn ?? null;
}

/** A hosted page does what `activity` says. In no window a page draws nothing,
 *  and is shown and hidden at no cost. */
export function setBrowserPageActivity(guest: WebContents, activity: PageActivity): void {
  const host = pageHosts.get(guest);
  if (!host || host.window.isDestroyed()) return;
  host.activity = activity;
  host.view?.setVisible(activity !== 'hidden');
  if (activity !== 'drawn') {
    if (host.view && inOwnWindow(host)) host.window.contentView.removeChildView(host.view);
    host.rested = true;
    host.waking?.stop.abort();
    host.waking = null;
  } else if (!host.view || inOwnWindow(host) || host.holder) {
    wake(guest, host);
  } else if (pageRests.get(guest)) {
    setTimeout(() => {
      if (!guest.isDestroyed()) giveBrowserPageWindow(guest);
    }, WINDOW_DELAY_MS);
  } else {
    // It was told that it is hidden, and reads that it is seen from its first command on.
    giveBrowserPageWindow(guest);
  }
}

/** The page can be pictured: it is in a window. */
export function browserPageInWindow(guest: WebContents): boolean {
  const host = pageHosts.get(guest);
  return !host?.view || Boolean(host.holder) || inOwnWindow(host);
}

/** The window the page is drawn in, on whose display its pixels are counted. */
export function browserPageHolder(guest: WebContents): BaseWindow | null {
  const holder = pageHosts.get(guest)?.holder;
  return holder && !holder.isDestroyed() ? holder : browserPageWindow(guest);
}
