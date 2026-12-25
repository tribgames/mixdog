import type { DesktopBrowserPageList } from './contract-browser';

/** The page's preload (preload/browser-list.ts) and the host (main/browser/page-lists.ts) talk here about open lists. */
export const BROWSER_LIST_CHANNEL = 'mixdog-browser-list';

export type BrowserListBox = DesktopBrowserPageList['box'];
export type BrowserListOption = DesktopBrowserPageList['options'][number];

/** Where a frame's document stands in its parent's: the box it shows through, and its scale. */
export interface BrowserFramePlace extends BrowserListBox {
  scaleX: number;
  scaleY: number;
}

export type BrowserListReport =
  | ({ type: 'open'; id: number } & Pick<DesktopBrowserPageList, 'kind' | 'box' | 'options' | 'selected' | 'rtl'>)
  | { type: 'moved'; id: number; box: BrowserListBox }
  | { type: 'closed'; id: number }
  /** What the list stands in scrolled, in its own frame or one around it. */
  | { type: 'scrolled' }
  | { type: 'answer'; ask: number; answer: unknown };

export type BrowserListRequest =
  | { type: 'place' }
  /** `index` null: none is chosen. */
  | { type: 'choose'; id: number; index: number | null }
  | { type: 'settle' };

/** The keys that carry a choice out in the engine's own list; null when the page did it itself or the list is gone. */
export type BrowserListAnswer = { taken: false } | { taken: true; keys: string[] | null };
