import { useCallback, useEffect, useMemo, useRef, useState } from 'react';

import { callCapability, MEDIA_KINDS, type MediaAsset, type MediaKind, type StudioApi } from './studio-support';

export const ASSET_PAGE_SIZE = 60;
/** Pages an external-change sync reads looking for the loaded set. */
const SYNC_PAGE_LIMIT = 5;

interface MediaAssetPage {
  /** The board the page was read for ('' = all). */
  board: string;
  assets: MediaAsset[];
  total: number;
}

interface MediaAssetPaging {
  initialized: boolean;
  loadingMore: boolean;
  nextOffset: number;
  total: number;
}

/** The loaded pages as another window's gallery can go on from them. */
export interface StudioGallerySnapshot {
  board: string;
  assets: MediaAsset[];
  paging: Record<MediaKind, MediaAssetPaging>;
}

function emptyMediaAssetPaging(): MediaAssetPaging {
  return { initialized: false, loadingMore: false, nextOffset: 0, total: 0 };
}

function initialMediaAssetPaging(): Record<MediaKind, MediaAssetPaging> {
  return {
    image: emptyMediaAssetPaging(),
    video: emptyMediaAssetPaging(),
    audio: emptyMediaAssetPaging(),
  };
}

/** Each kind's count behind its loaded pages, once its first page is read. */
function pagingTotals(paging: Record<MediaKind, MediaAssetPaging>): Partial<Record<MediaKind, number>> {
  return Object.fromEntries(
    MEDIA_KINDS.filter((entry) => paging[entry].initialized).map((entry) => [entry, paging[entry].total])
  );
}

/** `current` without the rows `drop` names, with `incoming` folded in, newest first. A row that reads the same keeps
 *  its object and a fold that changes nothing returns `current`: a re-read of unchanged pages restarts no thumbnail. */
function mergeMediaAssets(
  current: MediaAsset[],
  incoming: MediaAsset[],
  drop?: (asset: MediaAsset) => boolean
): MediaAsset[] {
  const held = new Map(current.map((asset) => [asset.id, asset]));
  const byId = new Map<string, MediaAsset>();
  for (const asset of current) if (!drop?.(asset)) byId.set(asset.id, asset);
  for (const asset of incoming) {
    const known = held.get(asset.id);
    byId.set(asset.id, known && JSON.stringify(known) === JSON.stringify(asset) ? known : asset);
  }
  const merged = Array.from(byId.values()).sort(
    (left, right) => Number(right.createdAt || 0) - Number(left.createdAt || 0)
  );
  return merged.length === current.length && merged.every((asset, index) => asset === current[index])
    ? current
    : merged;
}

/** The gallery's pages: every result, or only board `boardId`'s ('' = all).
 *  Switching boards drops what was loaded; a page still in flight for the
 *  previous board is discarded when it lands. */
export function useStudioAssetGallery(
  api: StudioApi,
  kind: MediaKind,
  boardId = '',
  initial: StudioGallerySnapshot | null = null
) {
  const [arrived] = useState(() => (initial?.board === boardId ? initial : null));
  const [assets, setAssets] = useState<MediaAsset[]>(() => arrived?.assets ?? []);
  const assetsRef = useRef(assets);
  assetsRef.current = assets;
  const visibleAssets = useMemo(() => assets.filter((asset) => asset.kind === kind), [assets, kind]);
  const pagingRef = useRef<Record<MediaKind, MediaAssetPaging>>(arrived?.paging ?? initialMediaAssetPaging());
  const [kindTotals, setKindTotals] = useState<Partial<Record<MediaKind, number>>>(() =>
    arrived ? pagingTotals(arrived.paging) : {}
  );
  const pageRequests = useRef<Map<string, Promise<MediaAssetPage>>>(new Map());
  const boardRef = useRef(boardId);
  if (boardRef.current !== boardId) {
    boardRef.current = boardId;
    pagingRef.current = initialMediaAssetPaging();
    pageRequests.current = new Map();
  }
  const [shownBoard, setShownBoard] = useState(boardId);
  if (shownBoard !== boardId) {
    setShownBoard(boardId);
    setAssets([]);
    setKindTotals({});
  }
  // Every paging write: the kind toggle shows the counts it holds.
  const commitPaging = useCallback((next: Record<MediaKind, MediaAssetPaging>) => {
    pagingRef.current = next;
    setKindTotals((current) => {
      const totals = pagingTotals(next);
      return MEDIA_KINDS.every((entry) => current[entry] === totals[entry]) ? current : totals;
    });
  }, []);

  /** `fresh`: the read must see what was saved after one already on its way started, so it does not join it. */
  const requestAssetPage = useCallback(
    (assetKind: MediaKind, offset: number, fresh = false): Promise<MediaAssetPage> => {
      const board = boardRef.current;
      const key = `${board}:${assetKind}:${offset}`;
      const existing = pageRequests.current.get(key);
      if (existing && !fresh) return existing;
      const requests = pageRequests.current;
      const request = (async () => {
        const result = (await callCapability(api, 'listMediaAssets', [
          {
            kind: assetKind,
            limit: ASSET_PAGE_SIZE,
            offset,
            ...(board ? { boardId: board } : {}),
          },
        ])) as { assets?: MediaAsset[]; total?: number } | undefined;
        const rows = Array.isArray(result?.assets) ? result.assets : [];
        const reportedTotal = Number(result?.total);
        return {
          board,
          assets: rows,
          total:
            Number.isFinite(reportedTotal) && reportedTotal >= 0
              ? Math.max(offset + rows.length, Math.trunc(reportedTotal))
              : offset + rows.length,
        };
      })();
      requests.set(key, request);
      const cleanup = () => {
        if (requests.get(key) === request) {
          requests.delete(key);
        }
      };
      void request.then(cleanup, cleanup);
      return request;
    },
    [api]
  );

  const refreshAssetKind = useCallback(
    async (assetKind: MediaKind, fresh = false): Promise<MediaAsset[]> => {
      const page = await requestAssetPage(assetKind, 0, fresh);
      if (page.board !== boardRef.current) return [];
      const paging = pagingRef.current[assetKind];
      setAssets((current) =>
        mergeMediaAssets(
          current,
          page.assets,
          !paging.initialized || page.total === 0 ? (asset) => asset.kind === assetKind : undefined
        )
      );
      const nextOffset = paging.initialized
        ? Math.min(page.total, Math.max(paging.nextOffset, page.assets.length))
        : Math.min(page.total, page.assets.length);
      commitPaging({
        ...pagingRef.current,
        [assetKind]: {
          initialized: true,
          loadingMore: false,
          nextOffset,
          total: page.total,
        },
      });
      return page.assets;
    },
    [commitPaging, requestAssetPage]
  );

  const loadMoreAssets = useCallback(
    async (assetKind: MediaKind): Promise<MediaAsset[]> => {
      const paging = pagingRef.current[assetKind];
      if (!paging.initialized) return refreshAssetKind(assetKind);
      if (paging.loadingMore || paging.nextOffset >= paging.total) return [];
      const offset = paging.nextOffset;
      commitPaging({
        ...pagingRef.current,
        [assetKind]: { ...paging, loadingMore: true },
      });
      try {
        const page = await requestAssetPage(assetKind, offset);
        if (page.board !== boardRef.current) return [];
        setAssets((current) => mergeMediaAssets(current, page.assets));
        const latest = pagingRef.current[assetKind];
        const consumedOffset = page.assets.length ? offset + page.assets.length : page.total;
        commitPaging({
          ...pagingRef.current,
          [assetKind]: {
            initialized: true,
            loadingMore: false,
            nextOffset: Math.min(page.total, Math.max(latest.nextOffset, consumedOffset)),
            total: page.total,
          },
        });
        return page.assets;
      } catch (reason) {
        commitPaging({
          ...pagingRef.current,
          [assetKind]: {
            ...pagingRef.current[assetKind],
            loadingMore: false,
          },
        });
        throw reason;
      }
    },
    [commitPaging, refreshAssetKind, requestAssetPage]
  );

  const removeAsset = useCallback(
    (asset: MediaAsset): void => {
      setAssets((current) => current.filter((entry) => entry.id !== asset.id));
      const paging = pagingRef.current[asset.kind];
      commitPaging({
        ...pagingRef.current,
        [asset.kind]: {
          ...paging,
          nextOffset: Math.max(0, paging.nextOffset - 1),
          total: Math.max(0, paging.total - 1),
        },
      });
    },
    [commitPaging]
  );

  /** After a bulk delete the loaded pages no longer line up with the store's
   *  offsets, so the kind restarts from its first page. */
  const reloadAssetKind = useCallback(
    (assetKind: MediaKind, removedIds: readonly string[]): Promise<MediaAsset[]> => {
      const gone = new Set(removedIds);
      setAssets((current) => current.filter((asset) => !gone.has(asset.id)));
      commitPaging({ ...pagingRef.current, [assetKind]: emptyMediaAssetPaging() });
      for (const key of pageRequests.current.keys()) {
        if (key.startsWith(`${boardRef.current}:${assetKind}:`)) pageRequests.current.delete(key);
      }
      return refreshAssetKind(assetKind);
    },
    [commitPaging, refreshAssetKind]
  );

  /** Results moved to `targetBoardId`: a board view drops the ones that left it
   *  (and reloads to pick up arrivals); "전체" just records the new board. */
  const moveAssets = useCallback(
    (ids: readonly string[], targetBoardId: string): void => {
      const board = boardRef.current;
      const moved = new Set(ids);
      if (!board) {
        setAssets((current) =>
          current.map((asset) => (moved.has(asset.id) ? { ...asset, boardId: targetBoardId || undefined } : asset))
        );
        return;
      }
      if (targetBoardId === board) {
        for (const assetKind of MEDIA_KINDS) void reloadAssetKind(assetKind, []).catch(() => {});
        return;
      }
      for (const asset of assetsRef.current) if (moved.has(asset.id)) removeAsset(asset);
    },
    [reloadAssetKind, removeAsset]
  );

  // Set on unmount: syncs then drop their queued follow-up and late results.
  const disposedRef = useRef(false);
  useEffect(() => {
    disposedRef.current = false;
    return () => {
      disposedRef.current = true;
    };
  }, []);
  const runAssetSync = useCallback(
    async (assetKind: MediaKind): Promise<void> => {
      const board = boardRef.current;
      const known = new Set(assetsRef.current.filter((asset) => asset.kind === assetKind).map((asset) => asset.id));
      if (!pagingRef.current[assetKind].initialized || !known.size) {
        await refreshAssetKind(assetKind);
        return;
      }
      const fetched: MediaAsset[] = [];
      let total = 0;
      let reachedEnd = false;
      let anchored = false;
      for (let offset = 0; offset < ASSET_PAGE_SIZE * SYNC_PAGE_LIMIT; offset += ASSET_PAGE_SIZE) {
        const page = await requestAssetPage(assetKind, offset);
        if (disposedRef.current || page.board !== boardRef.current) return;
        fetched.push(...page.assets);
        total = page.total;
        reachedEnd = !page.assets.length || offset + page.assets.length >= page.total;
        anchored = page.assets.some((asset) => known.has(asset.id));
        if (anchored || reachedEnd) break;
      }
      if (board !== boardRef.current) return;
      if (!anchored && !reachedEnd) {
        await reloadAssetKind(assetKind, []);
        return;
      }
      const fetchedIds = new Set(fetched.map((asset) => asset.id));
      const floor = fetched.length ? Number(fetched[fetched.length - 1].createdAt || 0) : Number.POSITIVE_INFINITY;
      const gone = new Set(
        assetsRef.current
          .filter(
            (asset) =>
              asset.kind === assetKind &&
              !fetchedIds.has(asset.id) &&
              (reachedEnd || Number(asset.createdAt || 0) > floor)
          )
          .map((asset) => asset.id)
      );
      const added = fetched.filter((asset) => !known.has(asset.id)).length;
      const merge = (current: MediaAsset[]) => mergeMediaAssets(current, fetched, (asset) => gone.has(asset.id));
      // The next run snapshots the loaded rows before React re-renders.
      assetsRef.current = merge(assetsRef.current);
      setAssets(merge);
      const latest = pagingRef.current[assetKind];
      commitPaging({
        ...pagingRef.current,
        [assetKind]: {
          ...latest,
          initialized: true,
          total,
          nextOffset: reachedEnd ? total : Math.min(total, Math.max(0, latest.nextOffset + added - gone.size)),
        },
      });
    },
    [commitPaging, refreshAssetKind, reloadAssetKind, requestAssetPage]
  );

  /** One sync per kind at a time: overlapping runs would each count the same
   *  additions and push the paging offset past rows never loaded. A change
   *  during a run queues one follow-up that reads again once it ends. */
  const syncFlights = useRef(new Map<MediaKind, { running: Promise<void>; queued: Promise<void> | null }>());
  const syncAssetKind = useCallback(
    (assetKind: MediaKind): Promise<void> => {
      // An unmounted gallery starts no read; a queued follow-up is dropped.
      if (disposedRef.current) return Promise.resolve();
      const flights = syncFlights.current;
      const flight = flights.get(assetKind);
      if (flight) {
        flight.queued ??= flight.running.catch(() => {}).then(() => syncAssetKind(assetKind));
        return flight.queued;
      }
      const running: Promise<void> = runAssetSync(assetKind).finally(() => {
        if (flights.get(assetKind)?.running === running) flights.delete(assetKind);
      });
      flights.set(assetKind, { running, queued: null });
      return running;
    },
    [runAssetSync]
  );

  /** The store's count behind the loaded pages (every kind), or null until
   *  each kind has its first page. */
  const loadedTotal = useCallback((): number | null => {
    let sum = 0;
    for (const assetKind of MEDIA_KINDS) {
      const paging = pagingRef.current[assetKind];
      if (!paging.initialized) return null;
      sum += paging.total;
    }
    return sum;
  }, []);

  const snapshot = useCallback((): StudioGallerySnapshot => {
    const paging = Object.fromEntries(
      MEDIA_KINDS.map((entry) => [entry, { ...pagingRef.current[entry], loadingMore: false }])
    ) as Record<MediaKind, MediaAssetPaging>;
    return { board: boardRef.current, assets: assetsRef.current, paging };
  }, []);

  return {
    assets,
    kindTotals,
    loadedTotal,
    moveAssets,
    loadMoreAssets,
    reloadAssetKind,
    removeAsset,
    refreshAssetKind,
    snapshot,
    syncAssetKind,
    visibleAssets,
  };
}
