/** Names the empty windows the app's renderer may open: what floats over a natively drawn page is repeated in one, a view
 *  above that page (renderer/over-page.ts, main/browser/over-page-view.ts). */
export const OVER_PAGE_FRAME = 'mixdog-over-page-';

/** Such a view and where it goes, in CSS pixels of its window. */
export interface OverPagePlace {
  name: string;
  rect: { x: number; y: number; width: number; height: number };
}
