import type { VisualizePaneView, VisualizeTabView } from '../shared/visualize';
import type { VisualizeMediaPlace, VisualizePageField } from '../shared/visualize-feedback';
import { registerIdleReclaim } from './idle-reclaim';
import { registerBudgetedCache } from './renderer-cache-budget';
import { RendererLruCache } from './renderer-lru-cache';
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
  /** Where its players stood, and in which revision of the file. */
  media?: { places: readonly VisualizeMediaPlace[]; revision?: number };
  /** What came with the page from another window, for the element that shows it here first. */
  landing?: VisualizePageLanding;
}

/** Where something no page script tells of stood: a player, or markup in its own frame. */
export interface VisualizePageLanding {
  media?: { time: number; playing: boolean };
  scroll?: { x: number; y: number };
}

/** Pages remembered: eight tabs (the host's most per session) of the last eight conversations. A field's text is at most
 *  MAX_VISUALIZE_FIELD_CHARS, and the least recently used page goes first. */
const VISUALIZE_PAGES_REMEMBERED = 64;
/** The characters all remembered fields hold together: many long letters, and little beside the cache budget. */
const VISUALIZE_FIELDS_MAX_CHARS = 512 * 1024;
const EMPTY: PageRecord = { x: 0, y: 0, left: 0, top: 0, fields: [] };
const pages = new Map<string, PageRecord>();

const fieldChars = (record: PageRecord): number =>
  record.fields.reduce((sum, field) => sum + field.selector.length + ('value' in field ? field.value.length : 8), 0);
const recordChars = (key: string, record: PageRecord): number =>
  key.length + 40 + fieldChars(record) + (record.media?.places.length ?? 0) * 16;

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

/** Where the players of this very `revision` of the page stood. */
export function visualizePagePlaces(key: string, revision: number | undefined): readonly VisualizeMediaPlace[] {
  const media = pages.get(key)?.media;
  return media && media.revision === revision ? media.places : [];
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
const VISUALIZE_PAGE_PICTURES = 16;
const pictures = new RendererLruCache<string, string>({
  name: 'visualize-page-pictures',
  maxEntries: VISUALIZE_PAGE_PICTURES,
  maxChars: Number.POSITIVE_INFINITY,
  measure: (picture, key) => key.length + picture.length,
});

/** Keeps `picture` as the page's last one, unless the page was forgotten meanwhile (its tab or session is gone). */
export function rememberVisualizePagePicture(key: string, picture: string): void {
  if (pages.has(key)) pictures.set(key, picture);
}

export function visualizePagePicture(key: string): string | undefined {
  return pictures.peek(key);
}

registerIdleReclaim(() => pictures.clear());

export function takeVisualizePageLanding(key: string): VisualizePageLanding | undefined {
  const record = pages.get(key);
  if (!record?.landing) return undefined;
  const { landing, ...rest } = record;
  pages.set(key, rest);
  return landing;
}

/** Everything remembered of a session's pages, as it goes to another window (JSON). */
export interface VisualizePagesTaken {
  pages: Array<[string, PageRecord]>;
  pictures: Array<[string, string]>;
  drafts: Array<[string, KeptDraft]>;
}

export function visualizePagesOf(
  sessionId: string,
  moved: (tabId: string) => boolean,
  landings: ReadonlyMap<string, VisualizePageLanding> = new Map()
): VisualizePagesTaken {
  const goes = ([key]: [string, unknown]) => {
    const [session, tab] = key.split('\0');
    return session === sessionId && moved(tab);
  };
  const landed = [...landings].map(([key, landing]): [string, PageRecord] => [
    key,
    { ...(pages.get(key) ?? EMPTY), landing },
  ]);
  const taken = [...new Map([...pages, ...landed])].filter(goes);
  return {
    pages: taken,
    pictures: taken.flatMap(([key]) => {
      const picture = pictures.peek(key);
      return picture ? [[key, picture] as [string, string]] : [];
    }),
    drafts: [...drafts].filter(goes),
  };
}

export function takeVisualizePages(taken: VisualizePagesTaken): void {
  for (const [key, record] of taken.pages) rememberVisualizePage(key, record);
  for (const [key, picture] of taken.pictures) rememberVisualizePagePicture(key, picture);
  for (const [key, kept] of taken.drafts) drafts.set(key, kept);
}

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
  const gone = (key: string): boolean => {
    const [session, tab, pane] = key.split('\0');
    return session === sessionId && Number(pane) >= (counts.get(tab) ?? 0);
  };
  for (const map of [pages, drafts]) for (const key of [...map.keys()]) if (gone(key)) map.delete(key);
  pictures.deleteWhere(gone);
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
