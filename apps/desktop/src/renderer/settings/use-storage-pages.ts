import { useCallback, useEffect, useMemo, useRef, useState } from 'react';
import type { StorageItem, StorageItemsQuery } from '../../../../../packages/protocol/src/index.ts';
import { storageLink } from '../storage-link';
import { MAX_PAGE } from './storage-model';

/** Rows of a page read while scrolling. */
const PAGE = 100;

export interface StoragePages {
  readonly items: readonly StorageItem[];
  /** Those of them that were not in the list when it was shown. */
  readonly added: ReadonlySet<string>;
  /** Those that were, but not as they are now. */
  readonly changed: ReadonlySet<string>;
  /** The first page is there, or its reading failed. */
  readonly ready: boolean;
  /** The core has rows after the ones read. */
  readonly more: boolean;
  readonly loading: boolean;
  /** Sizes were being taken while it was read: rows may be missing. */
  readonly measuring: boolean;
  /** That measurement has ended: the list is read anew. */
  readonly stale: boolean;
  readonly error: unknown;
}

const EMPTY: StoragePages = {
  items: [],
  added: new Set(),
  changed: new Set(),
  ready: false,
  more: true,
  loading: false,
  measuring: false,
  stale: false,
  error: null,
};
const NONE: StoragePages = { ...EMPTY, ready: true, more: false };

/** `read` with the rows held: those after them, or the list anew. An item keeps its place however it is listed now; one that
 *  could be chosen and is not there any more stays in sight, refused. A list read in part does not tell a new row from one it
 *  had not reached. */
function withRead(
  held: StoragePages,
  read: readonly StorageItem[],
  anew: boolean
): Pick<StoragePages, 'items' | 'added' | 'changed'> {
  const now = new Map(read.map((item) => [item.subject, item]));
  const added = new Set(held.added);
  const changed = new Set(held.changed);
  const rows: { item: StorageItem; place: number }[] = [];
  for (const was of held.items) {
    const item = now.get(was.subject);
    now.delete(was.subject);
    if (!item) {
      if (!anew) rows.push({ item: was, place: was.bytes });
      else if (!was.inUse || was.inUse === 'changed')
        rows.push({ item: { ...was, safe: false, inUse: 'changed' }, place: was.bytes });
    } else if (item.id === was.id && (!was.inUse || item.inUse)) rows.push({ item, place: item.bytes });
    else {
      changed.add(item.id);
      if (added.has(was.id)) added.add(item.id);
      rows.push({ item, place: was.bytes });
    }
  }
  for (const item of now.values()) {
    if (anew && !held.more) added.add(item.id);
    rows.push({ item, place: item.bytes });
  }
  if (anew) rows.sort((left, right) => right.place - left.place);
  return { items: rows.map(({ item }) => item), added, changed };
}

/** The items of `query`, page by page: the next one on `loadMore`, or all of them with `whole`. The list is read anew
 *  when a measurement it was read during has ended (`measured`). */
export function useStoragePages(
  query: Pick<StorageItemsQuery, 'kind' | 'safe'> | null,
  { whole, measured }: { whole: boolean; measured: boolean }
): StoragePages & { loadMore(): void } {
  const [pages, setPages] = useState(query ? EMPTY : NONE);
  const latest = useRef(pages);
  latest.current = pages;
  const cursor = useRef<string | undefined>(undefined);
  const reading = useRef(0);
  const asked = useRef(query);

  const read = useCallback(async (limit: number, anew = false) => {
    const mine = ++reading.current;
    const held = latest.current;
    setPages({ ...held, loading: true, error: null });
    try {
      const rows: StorageItem[] = [];
      let next = anew ? undefined : cursor.current;
      let measuring = !anew && held.measuring;
      // Largest first: the rows on show are all read again once a page ends below the smallest of them.
      const least = held.more ? held.items.reduce((bytes, item) => Math.min(bytes, item.bytes), Infinity) : 0;
      do {
        const page = await storageLink().call('storage/listStorageItems', {
          query: { ...asked.current, limit, ...(next === undefined ? {} : { cursor: next }) },
        });
        if (mine !== reading.current) return;
        rows.push(...page.items);
        next = page.nextCursor;
        measuring ||= page.measuring;
      } while (anew && next !== undefined && rows[rows.length - 1].bytes >= least);
      cursor.current = next;
      setPages((now) => ({
        ...withRead(held, rows, anew),
        ready: true,
        more: next !== undefined,
        loading: false,
        measuring,
        stale: !anew && now.stale,
        error: null,
      }));
    } catch (error) {
      if (mine === reading.current) setPages((now) => ({ ...now, ready: true, loading: false, error }));
    }
  }, []);

  useEffect(
    () => () => {
      reading.current += 1;
    },
    []
  );
  useEffect(() => {
    if (measured) setPages((held) => (held.measuring ? { ...held, stale: true } : held));
  }, [measured]);
  useEffect(() => {
    if (pages.loading || pages.error) return;
    if (!pages.ready || (whole && pages.more)) void read(whole ? MAX_PAGE : PAGE);
    else if (pages.stale) void read(MAX_PAGE, true);
  }, [read, whole, pages]);

  const loadMore = useCallback(() => {
    const held = latest.current;
    if (held.loading) return;
    if (held.more) void read(PAGE);
    else if (held.error) setPages({ ...held, error: null });
  }, [read]);
  return useMemo(() => ({ ...pages, loadMore }), [pages, loadMore]);
}
