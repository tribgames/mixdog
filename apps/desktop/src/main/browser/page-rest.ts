import type { IpcMain, IpcMainEvent, Session, WebContents } from 'electron';

/** The preload's question whether the page is not to notice the rest it is in; preload/browser-rest.ts names it too. */
const BROWSER_PAGE_REST_CHANNEL = 'mixdog-browser-page-rests';
/** The preload's frame is in a call, or records, until the port sent with it closes. */
const BROWSER_PAGE_LIVE_CHANNEL = 'mixdog-browser-page-live';
/** Tells the top page that the answer to its question changed; preload/browser-rest.ts names it too. */
const BROWSER_PAGE_REST_TOLD_CHANNEL = 'mixdog-browser-page-rests-changed';

/** Pages at rest, from before they are hidden until they have their focus back: whether they are not to notice.
 *  Written by `setPageRest` alone. */
export const pageRests = new WeakMap<WebContents, boolean>();

/** `undefined`: the page rests no longer. */
export function setPageRest(guest: WebContents, unnoticed: boolean | undefined): void {
  const before = pageRests.get(guest) === true;
  if (unnoticed === undefined) pageRests.delete(guest);
  else pageRests.set(guest, unnoticed);
  const now = unnoticed === true;
  if (now !== before && !guest.isDestroyed()) guest.send(BROWSER_PAGE_REST_TOLD_CHANNEL, now);
}

/** Serves the preload of every page of `partition`; returns the uninstall. `onLive`: a frame of the page
 *  is in a call, or records, until the release it returns (page-power's `live`). */
export function installBrowserPageRest(
  ipc: Pick<IpcMain, 'on' | 'removeListener'>,
  partition: Session,
  onLive?: (page: WebContents) => () => void
): () => void {
  const answer = (event: IpcMainEvent) => {
    event.returnValue = event.sender.session === partition && pageRests.get(event.sender) === true;
  };
  const live = ({ sender, ports: [port] }: IpcMainEvent) => {
    if (sender.session !== partition || !onLive) return;
    port.once('close', onLive(sender));
    // A port not started does not tell that it closed.
    port.start();
  };
  ipc.on(BROWSER_PAGE_REST_CHANNEL, answer);
  ipc.on(BROWSER_PAGE_LIVE_CHANNEL, live);
  return () => {
    ipc.removeListener(BROWSER_PAGE_REST_CHANNEL, answer);
    ipc.removeListener(BROWSER_PAGE_LIVE_CHANNEL, live);
  };
}
