import type { BrowserWindow } from 'electron';

import type { VisualizeTabView } from '../../shared/visualize';
import { visualizeInspectScript } from '../../shared/visualize-inspect';
import { htmlFrames, paneFrames, retry, shownBody } from './host-frames';
import { type VisualizeAnnotation, visualizePaneMarks } from '../../shared/visualize-annotations';
import { type VisualizeOverlayResult, visualizeOverlayScript } from './overlay-script';

/** The tab's HTML-pane frames once at least one is on screen. */
export function shownHtmlFrames(window: BrowserWindow, tab: VisualizeTabView) {
  return retry(() => {
    const found = htmlFrames(window, tab);
    return found.length ? found : null;
  });
}

/** The window with the tab's body on screen. When it is not, only a remote
 *  device being the sole viewer changes what the error says. */
export async function requireShownWindow(
  sessionId: string,
  tab: VisualizeTabView,
  viewer: {
    requireWindow(sessionId: string, tabId: string): Promise<BrowserWindow> | BrowserWindow;
    remoteViewing(sessionId: string): Promise<boolean>;
  },
  remoteOnlyMessage: string
): Promise<BrowserWindow> {
  try {
    const window = await viewer.requireWindow(sessionId, tab.id);
    await shownBody(window, sessionId, tab);
    return window;
  } catch (error) {
    if (await viewer.remoteViewing(sessionId)) throw new Error(remoteOnlyMessage);
    throw error;
  }
}

/** Shows exactly each HTML pane's marks of `marks` in that pane's frames. */
export async function annotatePanes(window: BrowserWindow, tab: VisualizeTabView, marks: VisualizeAnnotation[]) {
  const frames = await shownHtmlFrames(window, tab);
  return Promise.all(
    frames.map(async ({ pane, index, frame }) => ({
      pane,
      result: (await frame.executeJavaScript(
        visualizeOverlayScript(visualizePaneMarks(marks, index))
      )) as VisualizeOverlayResult,
    }))
  );
}

/** Reads every HTML pane of the tab as the panel lays it out. */
export async function inspectPanes(window: BrowserWindow, tab: VisualizeTabView) {
  const frames = await retry(() => {
    const found = paneFrames(window, tab);
    return found.length ? found : null;
  });
  const script = visualizeInspectScript({});
  return Promise.all(
    frames.map(async ({ pane, frame }) => ({ pane, result: (await frame.executeJavaScript(script)) as unknown }))
  );
}
