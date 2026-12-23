import type { WebFrameMain } from 'electron';

import { framePinchScript } from '../../shared/frame-zoom-script';
import { MOVING_PICTURE_FRAME, SMIL_START_SCRIPT } from '../../shared/moving-picture';
import { visualizeOverlayScript } from './overlay-script';

/** A cascade layer: any unlayered rule of the page beats a layered one
 *  whatever its specificity or order. */
const PANE_SCROLLBAR_CSS = `@layer mixdog-scrollbar {
  *::-webkit-scrollbar { width: 8px; height: 8px; }
  *::-webkit-scrollbar-track { background: transparent; }
  *::-webkit-scrollbar-thumb {
    border: 2px solid transparent;
    border-radius: 999px;
    background: rgba(128, 128, 128, 0.5);
    background-clip: padding-box;
  }
  *::-webkit-scrollbar-thumb:hover {
    background: rgba(128, 128, 128, 0.75);
    background-clip: padding-box;
  }
  *::-webkit-scrollbar-corner { background: transparent; }
}`;

/** Adopts the stylesheet instead of inserting a `<style>`: a constructed
 *  stylesheet is not subject to the page's own `style-src` CSP, and it adds
 *  no DOM node or console output to the page. */
export const PANE_SCROLLBAR_SCRIPT = `(() => {
  const sheet = new CSSStyleSheet();
  sheet.replaceSync(${JSON.stringify(PANE_SCROLLBAR_CSS)});
  document.adoptedStyleSheets = [...document.adoptedStyleSheets, sheet];
})()`;

type PaneFrameSource = {
  isPaneFrame(url: string): boolean;
  marksForFrame(url: string): Array<{ selector: string; label: string }>;
};

const APP_FRAME_NAMES = `[...document.querySelectorAll('iframe')].map((frame) => frame.name)`;

/** Whether the app made `frame` for a moving picture: a srcdoc frame right in its window whose name its own document gave
 *  out. Nothing less will do: a page can take any name, and by going to about:srcdoc its frame gets that address too. */
async function isMovingPicture(frame: WebFrameMain): Promise<boolean> {
  const app = frame.parent;
  if (!app || app.parent || frame.url !== 'about:srcdoc' || !frame.name.startsWith(MOVING_PICTURE_FRAME)) return false;
  const names: unknown = await app.executeJavaScript(APP_FRAME_NAMES).catch(() => []);
  return Array.isArray(names) && !frame.isDestroyed() && names.includes(frame.name);
}

/** A frame of the main window loaded: a moving picture gets the app's own two scripts (its policy runs none), the relay of
 *  its pinches and the start of its SMIL; a pane page gets its scrollbars styled and the tab's marks redrawn (the overlay
 *  lives on the page's window). */
export async function preparePaneFrame(frame: WebFrameMain, source: PaneFrameSource): Promise<void> {
  if (frame.isDestroyed()) return;
  if (await isMovingPicture(frame))
    await frame.executeJavaScript(`${framePinchScript()}\n${SMIL_START_SCRIPT}`).catch(() => undefined);
  if (frame.isDestroyed() || !source.isPaneFrame(frame.url)) return;
  const marks = source.marksForFrame(frame.url);
  await Promise.all([
    frame.executeJavaScript(PANE_SCROLLBAR_SCRIPT).catch(() => undefined),
    marks.length ? frame.executeJavaScript(visualizeOverlayScript(marks)).catch(() => undefined) : undefined,
  ]);
}
