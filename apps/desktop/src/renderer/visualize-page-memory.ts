import type { VisualizePaneView, VisualizeTabView } from '../shared/visualize';
import type { VisualizePageField } from '../shared/visualize-feedback';
import { registerIdleReclaim } from './idle-reclaim';
import { enforceRendererCacheBudget, registerBudgetedCache } from './renderer-cache-budget';
import type { CommentDraft } from './visualize-comment-draft';

/** What a page nobody sees leaves behind when its frame goes, given back to the frame that shows it next. */
interface PageRecord {
  /** The document's own scroll position. */
  x: number;
  y: number;
  /** The pane's, around a zoomed page. */
  left: number;
  top: number;
  fields: readonly VisualizePageField[];
  /** The revision of the file `fields` were filled in: another one may be a different form. */
  revision?: number;
}

/** Pages remembered: eight tabs (the host's most per session) of the last eight conversations. A field's text is at most
 *  MAX_VISUALIZE_FIELD_CHARS, and the least recently used page goes first. */
export const VISUALIZE_PAGES_REMEMBERED = 64;
/** The characters all remembered fields hold together: many long letters, and little beside the cache budget. */
export const VISUALIZE_FIELDS_MAX_CHARS = 512 * 1024;
const EMPTY: PageRecord = { x: 0, y: 0, left: 0, top: 0, fields: [] };
const pages = new Map<string, PageRecord>();

const fieldChars = (record: PageRecord): number =>
  record.fields.reduce(
    (sum, field) => sum + field.selector.length + ('value' in field ? field.value.length : 8),
    0
  );
const recordChars = (key: string, record: PageRecord): number => key.length + 40 + fieldChars(record);

/** Where a pane's page is remembered: one entry per file and kept version, so another file never takes its place. */
export function visualizePageKey(
  sessionId: string,
  tabId: string,
  index: number,
  pane: Pick<VisualizePaneView, 'target' | 'version'>
): string {
  return `${sessionId}\0${tabId}\0${index}\0${pane.target}\0${pane.version ?? ''}`;
}

export function visualizePageRecord(key: string): PageRecord | undefined {
  return pages.get(key);
}

/** What the user filled in on this very `revision` of the page. */
export function visualizePageFields(key: string, revision: number | undefined): readonly VisualizePageField[] {
  const record = pages.get(key);
  return record && record.revision === revision ? record.fields : EMPTY.fields;
}

export function rememberVisualizePage(key: string, part: Partial<PageRecord>): void {
  const record = { ...(pages.get(key) ?? EMPTY), ...part };
  pages.delete(key);
  pages.set(key, record);
  let chars = 0;
  for (const kept of pages.values()) chars += fieldChars(kept);
  for (const [oldest, kept] of pages) {
    if (oldest === key || (pages.size <= VISUALIZE_PAGES_REMEMBERED && chars <= VISUALIZE_FIELDS_MAX_CHARS)) break;
    chars -= fieldChars(kept);
    pages.delete(oldest);
  }
}

/** Return pictures remembered, about 50 KB each: the tabs of a few panels switched among. They show the page as the user
 *  left it, his own text included, so they are kept in this window's memory only, never on the disk. */
export const VISUALIZE_PAGE_PICTURES = 16;
const pictures = new Map<string, string>();

const pictureChars = (): number => {
  let chars = 0;
  for (const [key, picture] of pictures) chars += key.length + picture.length;
  return chars;
};

/** Keeps `picture` as the page's last one, unless the page was forgotten meanwhile (its tab or session is gone). */
export function rememberVisualizePagePicture(key: string, picture: string): void {
  if (!pages.has(key)) return;
  pictures.delete(key);
  pictures.set(key, picture);
  while (pictures.size > VISUALIZE_PAGE_PICTURES) pictures.delete(pictures.keys().next().value as string);
  enforceRendererCacheBudget();
}

export function visualizePagePicture(key: string): string | undefined {
  return pictures.get(key);
}

registerBudgetedCache({
  name: 'visualize-page-pictures',
  chars: pictureChars,
  trim: (target) => {
    for (const key of [...pictures.keys()]) {
      if (pictureChars() <= target) return;
      pictures.delete(key);
    }
  },
});
registerIdleReclaim(() => pictures.clear());

/** Comments being written, by pane: a few at a time, one open card per pane. */
const DRAFTS_REMEMBERED = 32;
interface KeptDraft {
  draft: CommentDraft;
  note: string;
}
const drafts = new Map<string, KeptDraft>();
const draftKey = (sessionId: string, tabId: string, index: number): string => `${sessionId}\0${tabId}\0${index}`;

/** The comment `index`'s card is writing, kept while its page is not shown; null once it is saved, closed or empty. */
export function keepCommentDraft(sessionId: string, tabId: string, index: number, kept: KeptDraft | null): void {
  const key = draftKey(sessionId, tabId, index);
  drafts.delete(key);
  if (!kept) return;
  drafts.set(key, kept);
  while (drafts.size > DRAFTS_REMEMBERED) drafts.delete(drafts.keys().next().value as string);
}

export function keptCommentDraft(sessionId: string, tabId: string, index: number): KeptDraft | undefined {
  return drafts.get(draftKey(sessionId, tabId, index));
}

export function hasKeptCommentDraft(sessionId: string, tabId: string): boolean {
  const prefix = `${sessionId}\0${tabId}\0`;
  return [...drafts.keys()].some((key) => key.startsWith(prefix));
}

/** The pages of closed tabs and gone panes are forgotten; no tabs: the whole session. */
export function pruneVisualizePages(sessionId: string, tabs: readonly Pick<VisualizeTabView, 'id' | 'panes'>[]): void {
  const counts = new Map(tabs.map((tab) => [tab.id, tab.panes.length]));
  for (const map of [pages, drafts, pictures]) {
    for (const key of [...map.keys()]) {
      const [session, tab, pane] = key.split('\0');
      if (session === sessionId && Number(pane) >= (counts.get(tab) ?? 0)) map.delete(key);
    }
  }
}

const memoryChars = (): number => {
  let chars = 0;
  for (const [key, record] of pages) chars += recordChars(key, record);
  for (const [key, { note }] of drafts) chars += key.length + note.length;
  return chars;
};

// Counted in the budget and never trimmed by it, nor by the idle reclaim: a place or a text of the user's cannot be made again.
registerBudgetedCache({ name: 'visualize-pages', chars: memoryChars, pinned: memoryChars, trim: () => undefined });

export function visualizePageMemoryStats(): { pages: number; drafts: number; chars: number; pictures: number } {
  return { pages: pages.size, drafts: drafts.size, chars: memoryChars(), pictures: pictures.size };
}

/** Test seam. */
export function resetVisualizePageMemory(): void {
  pages.clear();
  drafts.clear();
  pictures.clear();
}
