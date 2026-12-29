import type { IpcMain, IpcMainEvent, MessagePortMain, Session, WebContents } from 'electron';

/** The preload's question whether the page is not to notice the rest it is in; preload/browser-rest.ts names it too. */
const BROWSER_PAGE_REST_CHANNEL = 'mixdog-browser-page-rests';
/** The preload's frame records a camera, a microphone or a screen until the port sent with it closes. */
const BROWSER_PAGE_CAPTURE_CHANNEL = 'mixdog-browser-page-captures';

/** Pages at rest, from before they are hidden until they have their focus back: whether they are not to notice. */
export const pageRests = new WeakMap<WebContents, boolean>();

/** Serves the preload of every page of `partition`; returns the uninstall. `onCapture`: the page began or ceased to record. */
export function installBrowserPageRest(
  ipc: Pick<IpcMain, 'on' | 'removeListener'>,
  partition: Session,
  onCapture?: (page: WebContents, on: boolean) => void
): () => void {
  /** One port for each frame that records. */
  const recording = new WeakMap<WebContents, Set<MessagePortMain>>();
  const answer = (event: IpcMainEvent) => {
    event.returnValue = event.sender.session === partition && pageRests.get(event.sender) === true;
  };
  const captures = ({ sender, ports: [port] }: IpcMainEvent) => {
    if (sender.session !== partition || !port) return;
    const frames = recording.get(sender) ?? new Set();
    recording.set(sender, frames);
    frames.add(port);
    port.once('close', () => {
      frames.delete(port);
      if (!frames.size) onCapture?.(sender, false);
    });
    // A port not started does not tell that it closed.
    port.start();
    onCapture?.(sender, true);
  };
  ipc.on(BROWSER_PAGE_REST_CHANNEL, answer);
  ipc.on(BROWSER_PAGE_CAPTURE_CHANNEL, captures);
  return () => {
    ipc.removeListener(BROWSER_PAGE_REST_CHANNEL, answer);
    ipc.removeListener(BROWSER_PAGE_CAPTURE_CHANNEL, captures);
  };
}
