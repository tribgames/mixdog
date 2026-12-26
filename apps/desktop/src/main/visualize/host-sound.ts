import type { WebContents, WebFrameMain } from 'electron';

import { visualizeSoundScript } from '../../shared/visualize-sound';

/** Whether `frame` shows a pane's page or lies inside one. */
function inPane(frame: WebFrameMain, isPaneFrame: (url: string) => boolean): boolean {
  for (let one: WebFrameMain | null = frame; one?.parent; one = one.parent) if (isPaneFrame(one.url)) return true;
  return false;
}

/** Runs the sound script (visualize-sound.ts) in every pane page and every frame inside it, whatever its site, as soon as
 *  its document is there: before the page's load, and whether its tab is shown or not. */
export function watchPaneSound(contents: WebContents, isPaneFrame: (url: string) => boolean): void {
  contents.on('did-frame-navigate', (_event, _url, _code, _status, isMainFrame, processId, routingId) => {
    if (isMainFrame) return;
    const frame = contents.mainFrame?.framesInSubtree.find(
      (one) => !one.isDestroyed() && one.processId === processId && one.routingId === routingId
    );
    if (!frame || !inPane(frame, isPaneFrame)) return;
    // A frame that is gone or navigating again takes no script: its next document gets its own.
    void frame.executeJavaScript(visualizeSoundScript()).catch(() => undefined);
  });
}
