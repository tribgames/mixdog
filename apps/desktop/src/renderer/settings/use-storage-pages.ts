import { useCallback, useEffect, useRef, useState } from 'react';
import type { StorageItem, StorageItemsQuery } from '../../../../../packages/protocol/src/index.ts';
import { storageLink } from '../storage-link';

/** Rows of a page read while scrolling, and of one read because the whole list is wanted. */
const PAGE = 100;
const WHOLE_PAGE = 500;

export interface StoragePages {
  readonly items: readonly StorageItem[];
  /** The first page is there, or its reading failed. */
  readonly ready: boolean;
  /** The core has rows after the ones read. */
  readonly more: boolean;
  readonly loading: boolean;
  /** Sizes are still being taken: rows may be missing. */
  readonly measuring: boolean;
  readonly error: unknown;
}

const EMPTY: StoragePages = { items: [], ready: false, more: true, loading: false, measuring: false, error: null };
const NONE: StoragePages = { ...EMPTY, ready: true, more: false };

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

  const read = useCallback(async (first: boolean, limit: number) => {
    const mine = ++reading.current;
    setPages((held) => ({ ...held, loading: true, error: null }));
    try {
      const page = await storageLink().call('storage/listStorageItems', {
        query: { ...asked.current, limit, ...(first ? {} : { cursor: cursor.current }) },
      });
      if (mine !== reading.current) return;
      cursor.current = page.nextCursor;
      setPages((held) => {
        const before = first ? [] : held.items;
        const known = new Set(before.map(({ id }) => id));
        return {
          items: [...before, ...page.items.filter(({ id }) => !known.has(id))],
          ready: true,
          more: page.nextCursor !== undefined,
          loading: false,
          measuring: page.measuring,
          error: null,
        };
      });
    } catch (error) {
      if (mine === reading.current) setPages((held) => ({ ...held, ready: true, loading: false, error }));
    }
  }, []);

  useEffect(
    () => () => {
      reading.current += 1;
    },
    []
  );
  useEffect(() => {
    if (pages.loading || pages.error || !pages.more) return;
    if (!pages.ready) void read(true, whole ? WHOLE_PAGE : PAGE);
    else if (whole) void read(false, WHOLE_PAGE);
  }, [read, whole, pages]);
  useEffect(() => {
    if (measured && latest.current.measuring) void read(true, PAGE);
  }, [read, measured]);

  const loadMore = useCallback(() => {
    const held = latest.current;
    if (held.more && !held.loading) void read(!held.items.length, PAGE);
  }, [read]);
  return { ...pages, loadMore };
}
