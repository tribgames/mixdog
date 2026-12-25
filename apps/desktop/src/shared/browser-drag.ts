/** The page's preload (preload/browser-drag.ts) tells the host (main/browser/page-drags.ts) here of drags over the page. */
export const BROWSER_DRAG_CHANNEL = 'mixdog-browser-drag';

/** `own`, `end`: a drag of the page's own began, or is over. `over`: one that began elsewhere is over the page. */
export type BrowserPageDrag = 'own' | 'end' | 'over';
