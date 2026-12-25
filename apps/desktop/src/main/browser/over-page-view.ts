import { type BrowserWindow, type WebContents, WebContentsView } from 'electron';
import { OVER_PAGE_FRAME, type OverPagePlace } from '../../shared/browser-over-page';

/** Each window's views over its native pages, by the name the renderer opened them under. */
const views = new WeakMap<BrowserWindow, Map<string, WebContentsView>>();

/** The one kind of window the app's renderer may open: an empty document it fills itself, hosted as a view over
 *  `window`. Null for any other. */
export function overPageWindow(
  window: BrowserWindow,
  { url, frameName }: { url: string; frameName: string }
): Electron.WindowOpenHandlerResponse | null {
  if (url !== 'about:blank' || !frameName.startsWith(OVER_PAGE_FRAME)) return null;
  return {
    action: 'allow',
    createWindow: (options) => {
      const view = new WebContentsView({
        webContents: (options as { webContents?: WebContents }).webContents,
        webPreferences: options.webPreferences,
      });
      const contents = view.webContents;
      view.setBackgroundColor('#00000000');
      // Seen once it has a place.
      view.setBounds({ x: 0, y: 0, width: 0, height: 0 });
      contents.setWindowOpenHandler(() => ({ action: 'deny' }));
      contents.on('will-navigate', (event) => event.preventDefault());
      // A press on it takes the keyboard from nobody, as one on the app's own floating controls does not.
      let typing: WebContents | null = null;
      contents.on('before-mouse-event', () => {
        const shown = window.contentView.children.map((child) => (child as WebContentsView).webContents);
        const focused = [window.webContents, ...shown].find((candidate) => candidate?.isFocused());
        if (focused && focused !== contents) typing = focused;
      });
      contents.on('focus', () => {
        // Chromium is still moving the focus here.
        setImmediate(() => {
          if (typing && !typing.isDestroyed()) typing.focus();
        });
      });
      const named = views.get(window) ?? new Map<string, WebContentsView>();
      views.set(window, named.set(frameName, view));
      window.contentView.addChildView(view);
      const close = () => {
        if (!contents.isDestroyed()) contents.close();
      };
      const opener = window.webContents;
      // The document that opened it is the only one to close it.
      const onNavigation = (details: { isMainFrame: boolean; isSameDocument: boolean }) => {
        if (details.isMainFrame && !details.isSameDocument) close();
      };
      window.once('closed', close);
      opener.on('did-start-navigation', onNavigation);
      opener.on('render-process-gone', close);
      contents.once('destroyed', () => {
        named.delete(frameName);
        if (window.isDestroyed()) return;
        window.off('closed', close);
        opener.off('did-start-navigation', onNavigation);
        opener.off('render-process-gone', close);
        window.contentView.removeChildView(view);
      });
      return contents;
    },
  };
}

export function placeOverPage(window: BrowserWindow, places: readonly OverPagePlace[]): void {
  const zoom = window.webContents.getZoomFactor();
  for (const { name, rect } of places) {
    const view = views.get(window)?.get(name);
    if (!view) continue;
    if (view.webContents.getZoomFactor() !== zoom) view.webContents.setZoomFactor(zoom);
    view.setBounds({
      x: Math.round(rect.x * zoom),
      y: Math.round(rect.y * zoom),
      width: Math.round(rect.width * zoom),
      height: Math.round(rect.height * zoom),
    });
  }
}
