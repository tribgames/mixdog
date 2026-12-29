import { screen, type WebContents } from 'electron';

import { browserPageHolder, browserPageView, browserPageWindow } from './page-window';

/** Device pixels per DIP of a page in its own parked window, which may take any size; null while one of this PC's windows shows
 *  the page, or may (an offscreen page is copied into them). */
export function parkedPagePixelRatio(guest: WebContents): number | null {
  const window = browserPageWindow(guest);
  if (!window || !browserPageView(guest) || browserPageHolder(guest) !== window) return null;
  return screen.getDisplayMatching(window.getBounds()).scaleFactor;
}
