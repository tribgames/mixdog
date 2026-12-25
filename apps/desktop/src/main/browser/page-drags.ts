import type { IpcMain, IpcMainEvent, Session, WebContents, WebFrameMain } from 'electron';

import { BROWSER_DRAG_CHANNEL, type BrowserPageDrag } from '../../shared/browser-drag';
import { agentInputInFlight } from './agent-input';

/** Tells the window that shows a page of the drags over it, for the app to take those that are not the page's own. */
export function watchBrowserPageDrags(host: {
  ipc: Pick<IpcMain, 'on' | 'removeListener'>;
  /** The Browser Use partition's session, asked for only once a page speaks. */
  partition(): Session;
  tell(guest: WebContents, drag: BrowserPageDrag): void;
}): () => void {
  /** Where the page's own drag began. Over its other frames, and other pages, it stays a page's. */
  let own: WebFrameMain | null = null;
  /** Where one from elsewhere is. It enters the next frame before it leaves the last. */
  let over: WebFrameMain | null = null;
  const hear = ({ sender: guest, senderFrame: frame }: IpcMainEvent, drag: BrowserPageDrag): void => {
    if (!frame || guest.session !== host.partition()) return;
    if (drag === 'own') own = frame;
    else if (drag === 'end') {
      if (own === frame) own = null;
    } else if (drag === 'out') {
      if (over !== frame) return;
      over = null;
    } else if (drag !== 'over' || (own && !own.isDestroyed()) || agentInputInFlight(guest)) return;
    else over = frame;
    host.tell(guest, drag);
  };
  host.ipc.on(BROWSER_DRAG_CHANNEL, hear);
  return () => host.ipc.removeListener(BROWSER_DRAG_CHANNEL, hear);
}
