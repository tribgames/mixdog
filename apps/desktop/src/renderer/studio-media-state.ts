import { useCallback, useEffect, useMemo, useRef, useState, type Dispatch, type SetStateAction } from 'react';

import { MEDIA_JOBS_FEED_ID, type DesktopSectionEntry, type DesktopSectionsPush } from '../shared/contract-sections';
import { scopedFeedSignalOf } from '../shared/core-lanes/scoped-sections';
import { t } from './i18n';
import { sectionStoreFor } from './section-store';
import { writeStudioAssetMask, writeStudioAssetReferences, type StudioReferenceStore } from './studio-draft-cache';
import {
  callCapability,
  MEDIA_KINDS,
  mediaTransportIsLocal,
  mediaUrl,
  mediaVariantKey,
  probeMediaLane,
  type MediaAsset,
  type MediaJob,
  type MediaKind,
  mediaJobInFlight,
  type StudioApi,
  type StudioClip,
  type StudioEdit,
} from './studio-support';
import { rawNotice, type ScreenNotice } from './ErrorNotice';

const ASSET_PAGE_SIZE = 60;
/** Pages an external-change sync reads looking for the loaded set. */
const SYNC_PAGE_LIMIT = 5;
/** Node's job-status cadence: the gap between a first null read and the second that marks a job lost. */
const MEDIA_RECHECK_MS = 1_500;

function jobStatusRank(status: MediaJob['status']): number {
  if (status === 'queued') return 0;
  return status === 'running' ? 1 : 2;
}

function mergeDuplicateJob(first: StudioMediaJob, duplicate: StudioMediaJob): StudioMediaJob {
  const request = first.request ?? duplicate.request;
  const firstRank = jobStatusRank(first.status);
  const duplicateRank = jobStatusRank(duplicate.status);
  const duplicateFresher =
    duplicateRank > firstRank ||
    (duplicateRank === firstRank && (Number(duplicate.progress) || 0) > (Number(first.progress) || 0));
  const merged = duplicateFresher ? { ...first, ...duplicate } : { ...duplicate, ...first };
  return request ? { ...merged, request } : merged;
}

function dedupeJobs(list: StudioMediaJob[]): StudioMediaJob[] {
  const indexById = new Map<string, number>();
  let result: StudioMediaJob[] | null = null;
  for (let index = 0; index < list.length; index++) {
    const entry = list[index];
    const existingIndex = indexById.get(entry.id);
    if (existingIndex === undefined) {
      indexById.set(entry.id, result ? result.length : index);
      if (result) result.push(entry);
      continue;
    }
    if (!result) result = list.slice(0, index);
    result[existingIndex] = mergeDuplicateJob(result[existingIndex], entry);
  }
  return result ?? list;
}

type ScopedFeedLease = {
  count: number;
  absent: boolean;
  snapshotReady: boolean;
  subscribe: Promise<{ absent?: boolean }>;
};
type ScopedFeedLeaseHandle = {
  subscribe: Promise<{ absent?: boolean }>;
  isSnapshotReady: () => boolean;
  markDropped: () => void;
  release: () => void;
};
type ScopedFeedHost = {
  leases: Map<string, ScopedFeedLease>;
  listeners: Set<(push: DesktopSectionsPush) => void>;
  unsubscribe?: () => void;
};
const scopedFeedHosts = new WeakMap<object, ScopedFeedHost>();

function getScopedFeedHost(sectionsApi: NonNullable<StudioApi['sections']>): ScopedFeedHost {
  let host = scopedFeedHosts.get(sectionsApi);
  if (!host) {
    host = { leases: new Map(), listeners: new Set() };
    scopedFeedHosts.set(sectionsApi, host);
  }
  return host;
}

function attachScopedFeedHost(sectionsApi: NonNullable<StudioApi['sections']>, host: ScopedFeedHost): void {
  if (host.unsubscribe || typeof sectionsApi.subscribe !== 'function') return;
  let attaching = true;
  host.unsubscribe = sectionsApi.subscribe((push) => {
    if (attaching) return;
    if (push.kind === 'status' && push.status !== 'ready') {
      for (const lease of host.leases.values()) lease.snapshotReady = false;
    } else {
      const signal = scopedFeedSignalOf(push);
      if (signal) {
        const lease = host.leases.get(signal.feedId);
        if (lease) {
          if (signal.event === 'snapshot') lease.snapshotReady = true;
          else if (signal.event === 'reset') lease.snapshotReady = false;
          else if (signal.event === 'absent') {
            lease.absent = true;
            lease.snapshotReady = false;
            host.leases.delete(signal.feedId);
          }
        }
      }
    }
    for (const listener of [...host.listeners]) listener(push);
  });
  attaching = false;
}

function detachScopedFeedHostIfIdle(host: ScopedFeedHost): void {
  if (host.leases.size > 0 || host.listeners.size > 0) return;
  host.unsubscribe?.();
  host.unsubscribe = undefined;
}

function subscribeScopedFeedPushes(
  sectionsApi: StudioApi['sections'],
  listener: (push: DesktopSectionsPush) => void
): () => void {
  if (!sectionsApi || typeof sectionsApi.subscribe !== 'function') return () => undefined;
  const host = getScopedFeedHost(sectionsApi);
  host.listeners.add(listener);
  attachScopedFeedHost(sectionsApi, host);
  return () => {
    host.listeners.delete(listener);
    detachScopedFeedHostIfIdle(host);
  };
}

// A window's connection tracks scoped feed watchers per window, not per pane; refcount per (sections host, feedId)
// so closing one split Studio pane does not unsubscribe a feed out from under another.
function acquireScopedFeed(sectionsApi: StudioApi['sections'], feedId: string): ScopedFeedLeaseHandle {
  if (!sectionsApi || typeof sectionsApi.call !== 'function') {
    return {
      subscribe: Promise.resolve({ absent: false }),
      isSnapshotReady: () => false,
      markDropped: () => undefined,
      release: () => undefined,
    };
  }
  const host = getScopedFeedHost(sectionsApi);
  const hostLeases = host.leases;
  attachScopedFeedHost(sectionsApi, host);
  const existing = hostLeases.get(feedId);
  let lease: ScopedFeedLease;
  if (existing) {
    existing.count += 1;
    lease = existing;
  } else {
    const entry: ScopedFeedLease = {
      count: 1,
      absent: false,
      snapshotReady: false,
      subscribe: Promise.resolve({ absent: false }),
    };
    hostLeases.set(feedId, entry);
    entry.subscribe = Promise.resolve(sectionsApi.call('feed/subscribe', { feedId })).then(
      (answer) => {
        const result = (answer as { absent?: boolean } | undefined) ?? { absent: false };
        if (result.absent) entry.absent = true;
        return result;
      },
      (reason: unknown) => {
        if (hostLeases.get(feedId) === entry) hostLeases.delete(feedId);
        detachScopedFeedHostIfIdle(host);
        throw reason;
      }
    );
    lease = entry;
  }
  let released = false;
  return {
    subscribe: lease.subscribe,
    isSnapshotReady: () => lease.snapshotReady,
    markDropped: () => {
      lease.absent = true;
      lease.snapshotReady = false;
      if (hostLeases.get(feedId) === lease) hostLeases.delete(feedId);
      detachScopedFeedHostIfIdle(host);
    },
    release: () => {
      if (released) return;
      released = true;
      lease.count -= 1;
      if (lease.count > 0) return;
      if (hostLeases.get(feedId) === lease) hostLeases.delete(feedId);
      detachScopedFeedHostIfIdle(host);
      if (lease.absent) return;
      void Promise.resolve(sectionsApi.call('feed/unsubscribe', { feedId })).catch(() => undefined);
    },
  };
}

function outputAssetIdsOf(job: Pick<StudioMediaJob, 'assetId' | 'assetIds'>): string[] {
  return Array.from(
    new Set(
      [...(Array.isArray(job.assetIds) ? job.assetIds : []), job.assetId].filter(
        (id): id is string => typeof id === 'string' && id.length > 0
      )
    )
  );
}

function hasRequestAssetMetadata(request: QueuedMediaRequest | undefined): request is QueuedMediaRequest {
  return Boolean(request && (request.references.length > 0 || request.edit?.mask));
}

async function writeJobReferences(
  assetIds: readonly string[],
  request: QueuedMediaRequest,
  referenceStore: StudioReferenceStore | undefined
): Promise<void> {
  const mask = request.edit?.mask;
  await Promise.all(
    assetIds.flatMap((assetId) => [
      writeStudioAssetReferences(assetId, request.references, referenceStore),
      ...(mask ? [writeStudioAssetMask(assetId, mask, referenceStore)] : []),
    ])
  );
}

type PendingJobRequest = {
  request: QueuedMediaRequest;
  referenceStore?: StudioReferenceStore;
  /** When the run started, as far as this window saw: its results are saved after it. */
  startedAt?: number | null;
};

type MediaJobHostState = {
  pendingRequests: Map<string, PendingJobRequest>;
  /** Runs whose every result holds its references and mask. */
  cachedReferenceJobs: Set<string>;
  /** Results that hold their run's references and mask, and the writes still on their way, by result. */
  writtenReferenceAssets: Set<string>;
  inFlightReferenceWrites: Map<string, Promise<void>>;
  completedAssetIds: Map<string, string[]>;
  syncWatcher?: () => void;
};

const mediaJobHosts = new WeakMap<object, MediaJobHostState>();

function mediaJobHostFor(api: StudioApi): MediaJobHostState {
  const key = (api.sections ?? api) as object;
  let state = mediaJobHosts.get(key);
  if (!state) {
    state = {
      pendingRequests: new Map(),
      cachedReferenceJobs: new Set(),
      writtenReferenceAssets: new Set(),
      inFlightReferenceWrites: new Map(),
      completedAssetIds: new Map(),
    };
    mediaJobHosts.set(key, state);
  }
  return state;
}

/** Run `jobId`'s saved results as the store lists them, newest first, and whether that read was whole: a failed read
 *  proves nothing about a run that left the feed. Results are saved after their run started, so the read ends there. */
async function findJobResults(
  api: StudioApi,
  jobId: string,
  kind: MediaKind,
  startedAt: number | null | undefined
): Promise<{ ids: string[]; whole: boolean }> {
  const found = new Set<string>();
  if (typeof api.invokeCapability !== 'function') return { ids: [], whole: false };
  const since = Number(startedAt);
  for (let offset = 0; ; offset += ASSET_PAGE_SIZE) {
    let page: { assets?: MediaAsset[]; total?: number } | undefined;
    try {
      page = (await callCapability(api, 'listMediaAssets', [{ kind, limit: ASSET_PAGE_SIZE, offset }])) as typeof page;
    } catch {
      return { ids: [...found], whole: false };
    }
    const rows = Array.isArray(page?.assets) ? page.assets : [];
    for (const asset of rows) if (asset.jobId === jobId) found.add(asset.id);
    const total = Number(page?.total);
    const oldest = Number(rows.at(-1)?.createdAt);
    if (!rows.length || (Number.isFinite(total) && offset + rows.length >= total) || (since > 0 && oldest < since)) {
      return { ids: [...found], whole: true };
    }
  }
}

/** Writes the references and mask of run `jobId`'s request onto each of `assetIds` that lacks them. `whole`: these are
 *  all of the run's results, so its request is let go once they hold them. */
async function cacheHostJobOutputs(
  host: MediaJobHostState,
  jobId: string,
  assetIds: readonly string[],
  request: QueuedMediaRequest | undefined,
  referenceStore: StudioReferenceStore | undefined,
  whole: boolean
): Promise<void> {
  const pending = host.pendingRequests.get(jobId);
  const resolvedRequest = request ?? pending?.request;
  const resolvedStore = pending?.referenceStore ?? referenceStore;
  if (!resolvedRequest || !assetIds.length || host.cachedReferenceJobs.has(jobId)) return;
  await Promise.all(
    assetIds.map((assetId) => {
      if (host.writtenReferenceAssets.has(assetId)) return undefined;
      const known = host.inFlightReferenceWrites.get(assetId);
      if (known) return known;
      const write = writeJobReferences([assetId], resolvedRequest, resolvedStore).then(() => {
        host.writtenReferenceAssets.add(assetId);
      });
      host.inFlightReferenceWrites.set(assetId, write);
      const done = () => {
        if (host.inFlightReferenceWrites.get(assetId) === write) host.inFlightReferenceWrites.delete(assetId);
      };
      write.then(done, done);
      return write;
    })
  );
  if (!whole) return;
  host.cachedReferenceJobs.add(jobId);
  host.pendingRequests.delete(jobId);
  host.syncWatcher?.();
}

/** Keeps pending referenced runs' references/mask writable even if the pane that started them closes before completion. */
function ensurePendingRequestWatcher(api: StudioApi, host: MediaJobHostState): void {
  if (!host.pendingRequests.size) {
    host.syncWatcher?.();
    return;
  }
  if (host.syncWatcher) {
    host.syncWatcher();
    return;
  }
  const sections = sectionStoreFor(api);
  if (!sections) return;
  let allJobsAbsent = false;
  let allJobsSubscribing = false;
  let allJobsSubscribed = false;
  let allJobsLease: ScopedFeedLeaseHandle | null = null;
  let sawNotReady = false;
  const perJobLeases = new Map<string, ScopedFeedLeaseHandle>();
  // Runs whose own feed answered absent, and the ones being looked for in the store.
  const gone = new Set<string>();
  const searching = new Set<string>();

  const teardown = () => {
    host.syncWatcher = undefined;
    unsubscribeMedia();
    unsubscribePushes();
    allJobsLease?.release();
    allJobsLease = null;
    for (const lease of perJobLeases.values()) lease.release();
    perJobLeases.clear();
  };

  const syncPerJobLeases = () => {
    if (!allJobsAbsent) return;
    for (const [id, lease] of [...perJobLeases]) {
      if (host.pendingRequests.has(id)) continue;
      perJobLeases.delete(id);
      lease.release();
    }
    for (const id of host.pendingRequests.keys()) {
      if (perJobLeases.has(id) || gone.has(id)) continue;
      const lease = acquireScopedFeed(api.sections, `media:${id}`);
      perJobLeases.set(id, lease);
      void lease.subscribe.then(
        (result) => {
          if (perJobLeases.get(id) !== lease) return;
          if (result?.absent) {
            perJobLeases.delete(id);
            lease.release();
            gone.add(id);
            check();
          }
        },
        () => {
          if (perJobLeases.get(id) === lease) {
            perJobLeases.delete(id);
            lease.release();
          }
        }
      );
    }
  };

  const subscribeAll = () => {
    if (allJobsSubscribed || allJobsSubscribing || allJobsAbsent || !host.pendingRequests.size) return;
    allJobsSubscribing = true;
    const lease = acquireScopedFeed(api.sections, MEDIA_JOBS_FEED_ID);
    allJobsLease = lease;
    void lease.subscribe.then(
      (result) => {
        if (allJobsLease !== lease) return;
        allJobsSubscribing = false;
        if (result?.absent) {
          allJobsAbsent = true;
          allJobsLease = null;
          lease.release();
          check();
          return;
        }
        allJobsSubscribed = true;
        if (lease.isSnapshotReady()) {
          for (const perLease of perJobLeases.values()) perLease.release();
          perJobLeases.clear();
        }
        check();
      },
      () => {
        if (allJobsLease !== lease) return;
        allJobsSubscribing = false;
        allJobsLease = null;
        lease.release();
      }
    );
  };

  // A run that left the feed while no pane followed it: its results are read from the store instead.
  const lookUp = (jobId: string, pending: PendingJobRequest) => {
    if (searching.has(jobId)) return;
    searching.add(jobId);
    void findJobResults(api, jobId, pending.request.kind, pending.startedAt)
      .then(async ({ ids, whole }) => {
        if (!whole || !host.pendingRequests.has(jobId)) return;
        if (ids.length) {
          await cacheHostJobOutputs(host, jobId, ids, pending.request, pending.referenceStore, true);
          return;
        }
        host.pendingRequests.delete(jobId);
        host.syncWatcher?.();
      })
      .catch(() => undefined)
      .finally(() => searching.delete(jobId));
  };

  const check = () => {
    for (const [jobId, pending] of [...host.pendingRequests]) {
      const value = sections.get('mediaJobs', jobId)?.value as StudioMediaJob | undefined;
      if (!value) {
        const left = allJobsAbsent ? gone.has(jobId) : allJobsSubscribed && Boolean(allJobsLease?.isSnapshotReady());
        if (left) lookUp(jobId, pending);
        continue;
      }
      if (value.status === 'done') {
        const assetIds = outputAssetIdsOf(value);
        if (assetIds.length) {
          host.completedAssetIds.set(jobId, assetIds);
          void cacheHostJobOutputs(host, jobId, assetIds, pending.request, pending.referenceStore, true).catch(
            () => undefined
          );
        }
      } else if (value.status === 'failed' || value.status === 'canceled') {
        host.pendingRequests.delete(jobId);
      }
    }
    if (!host.pendingRequests.size) {
      teardown();
      return;
    }
    if (allJobsAbsent) syncPerJobLeases();
    else subscribeAll();
  };

  const unsubscribeMedia = sections.subscribe('mediaJobs', check);
  const unsubscribePushes = subscribeScopedFeedPushes(api.sections, (push) => {
    if (push.kind === 'status') {
      if (push.status !== 'ready') {
        sawNotReady = true;
      } else if (sawNotReady) {
        sawNotReady = false;
        allJobsAbsent = false;
        subscribeAll();
      }
      return;
    }
    if (push.kind === 'replace' && push.stage === 'commit') {
      if (sections.status() === 'ready' && allJobsAbsent) {
        allJobsAbsent = false;
        subscribeAll();
      }
      return;
    }
    const signal = scopedFeedSignalOf(push);
    if (!signal) return;
    if (signal.feedId === MEDIA_JOBS_FEED_ID) {
      if (signal.event === 'snapshot' && allJobsSubscribed) {
        for (const lease of perJobLeases.values()) lease.release();
        perJobLeases.clear();
        // The store folds a snapshot before its lease turns ready, and a snapshot without the run changes nothing there.
        check();
      } else if (signal.event === 'absent') {
        allJobsLease?.markDropped();
        allJobsLease?.release();
        allJobsLease = null;
        allJobsSubscribed = false;
        allJobsSubscribing = false;
        allJobsAbsent = true;
        check();
      }
    } else if (signal.feedId.startsWith('media:') && signal.event === 'absent') {
      const jobId = signal.feedId.slice('media:'.length);
      const lease = perJobLeases.get(jobId);
      if (lease) {
        perJobLeases.delete(jobId);
        lease.markDropped();
        lease.release();
        gone.add(jobId);
        check();
      }
    }
  });
  host.syncWatcher = check;
  check();
}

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

export interface StudioReference {
  base64: string;
  mime: string;
  url: string;
  /** The gallery work the picture was read from. */
  assetId?: string;
}

export function studioReferenceChip(reference: Omit<StudioReference, 'url'>): StudioReference {
  return { ...reference, url: `data:${reference.mime};base64,${reference.base64}` };
}

export interface QueuedMediaRequest {
  lane: string;
  kind: MediaKind;
  model: string;
  prompt: string;
  options: Record<string, unknown>;
  references: StudioReference[];
  /** The video and audio clips the run follows or reworks. */
  clips?: StudioClip[];
  /** The board the result joins ('' = none); unset takes the open board. */
  boardId?: string;
  /** The run edits a studio picture instead of making a new one. */
  edit?: StudioEdit;
}

export type StudioMediaJob = MediaJob & {
  prompt?: string;
  boardId?: string;
  request?: QueuedMediaRequest;
};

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
export function useStudioAssetGallery(api: StudioApi, kind: MediaKind, boardId = '') {
  const [assets, setAssets] = useState<MediaAsset[]>([]);
  const assetsRef = useRef(assets);
  assetsRef.current = assets;
  const visibleAssets = useMemo(() => assets.filter((asset) => asset.kind === kind), [assets, kind]);
  const pagingRef = useRef<Record<MediaKind, MediaAssetPaging>>(initialMediaAssetPaging());
  const [kindTotals, setKindTotals] = useState<Partial<Record<MediaKind, number>>>({});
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

  return {
    assets,
    kindTotals,
    loadedTotal,
    moveAssets,
    loadMoreAssets,
    reloadAssetKind,
    removeAsset,
    refreshAssetKind,
    syncAssetKind,
    visibleAssets,
  };
}

export function useStudioMediaUrls(api: StudioApi, active: boolean) {
  const localTransport = useMemo(() => mediaTransportIsLocal(), []);
  const [laneReady, setLaneReady] = useState<boolean | null>(localTransport ? true : null);
  const [urlBroken, setUrlBroken] = useState<Record<string, boolean>>({});
  const urlBrokenRef = useRef<Record<string, boolean>>({});
  const failCounts = useRef<Record<string, number>>({});
  const probing = useRef(false);

  const assetUrl = useCallback(
    (assetId: string, variant: string): string =>
      laneReady === true && !urlBroken[mediaVariantKey(assetId, variant)] ? mediaUrl(api, assetId, variant) : '',
    [api, laneReady, urlBroken]
  );

  const markUrlBroken = useCallback(
    (assetId: string, variant: string): void => {
      const key = mediaVariantKey(assetId, variant);
      failCounts.current[key] = (failCounts.current[key] || 0) + 1;
      if (!urlBrokenRef.current[key]) {
        urlBrokenRef.current = { ...urlBrokenRef.current, [key]: true };
        setUrlBroken(urlBrokenRef.current);
      }
      if (localTransport || probing.current) return;
      probing.current = true;
      void probeMediaLane(api).then((ok) => {
        probing.current = false;
        if (!ok) {
          setLaneReady(false);
          return;
        }
        const retry = Object.keys(urlBrokenRef.current).filter((failedKey) => (failCounts.current[failedKey] || 0) < 2);
        if (!retry.length) return;
        const next = { ...urlBrokenRef.current };
        for (const failedKey of retry) delete next[failedKey];
        urlBrokenRef.current = next;
        setUrlBroken(next);
      });
    },
    [api, localTransport]
  );

  useEffect(() => {
    if (!active) return undefined;
    const clearBroken = () => {
      if (!Object.keys(urlBrokenRef.current).length) return;
      failCounts.current = {};
      urlBrokenRef.current = {};
      setUrlBroken({});
    };
    // A broken byte-lane URL is one failed attempt, not a permanent verdict.
    // Local IPC has no lane to probe, so re-entering Studio simply clears the
    // record and lets those tiles request their rendition again.
    if (localTransport) {
      clearBroken();
      return undefined;
    }
    let stopped = false;
    void probeMediaLane(api)
      .then((ok) => {
        if (stopped) return;
        setLaneReady(ok);
        if (ok) clearBroken();
      })
      .catch(() => {
        if (!stopped) setLaneReady(false);
      });
    return () => {
      stopped = true;
    };
  }, [active, api, localTransport]);

  return { assetUrl, laneReady, localTransport, markUrlBroken };
}

export function useStudioMediaJobs({
  active,
  api,
  assets,
  referenceStore,
  refreshAssetKind,
  setError,
}: {
  active: boolean;
  api: StudioApi;
  assets: MediaAsset[];
  referenceStore?: StudioReferenceStore;
  refreshAssetKind: (kind: MediaKind, fresh?: boolean) => Promise<MediaAsset[]>;
  setError: Dispatch<SetStateAction<ScreenNotice>>;
}) {
  const [jobs, setJobsRaw] = useState<StudioMediaJob[]>([]);
  const jobsRef = useRef<StudioMediaJob[]>([]);
  jobsRef.current = jobs;
  const assetsRef = useRef(assets);
  assetsRef.current = assets;
  const dismissedRef = useRef(new Set<string>());
  const appliedRevisionsRef = useRef(new Map<string, number>());
  const followRef = useRef<(() => void) | null>(null);
  const ensureSubscribedRef = useRef<((retryAllJobs: boolean) => void) | null>(null);
  const apiRef = useRef(api);
  apiRef.current = api;
  const refreshAssetKindRef = useRef(refreshAssetKind);
  refreshAssetKindRef.current = refreshAssetKind;
  const referenceStoreRef = useRef(referenceStore);
  referenceStoreRef.current = referenceStore;
  const setErrorRef = useRef(setError);
  setErrorRef.current = setError;

  const cacheJobOutputs = useCallback(
    async (
      jobId: string,
      assetIds: readonly string[],
      request: QueuedMediaRequest | undefined,
      whole: boolean
    ): Promise<void> => {
      const host = mediaJobHostFor(apiRef.current);
      await cacheHostJobOutputs(host, jobId, assetIds, request, referenceStoreRef.current, whole);
    },
    []
  );

  const setJobs = useCallback<Dispatch<SetStateAction<StudioMediaJob[]>>>(
    (action) => {
      setJobsRaw((current) => {
        const raw = typeof action === 'function' ? action(current) : action;
        const next = dedupeJobs(raw);
        const prevIds = new Set(current.map((entry) => entry.id));
        const nextIds = new Set(next.map((entry) => entry.id));
        for (const id of prevIds) {
          if (!nextIds.has(id)) dismissedRef.current.add(id);
        }
        for (const id of nextIds) {
          if (!prevIds.has(id)) {
            dismissedRef.current.delete(id);
            appliedRevisionsRef.current.delete(id);
          }
        }
        const host = mediaJobHostFor(apiRef.current);
        const sections = sectionStoreFor(apiRef.current);
        let registeredPending = false;
        for (const entry of next) {
          if (!entry.request || host.cachedReferenceJobs.has(entry.id)) continue;
          const live = sections?.get('mediaJobs', entry.id)?.value as StudioMediaJob | undefined;
          // Every result of the run, from its own answer or the feed; else the ones the gallery shows so far.
          let assetIds = entry.status === 'done' ? outputAssetIdsOf(entry) : [];
          if (!assetIds.length) assetIds = host.completedAssetIds.get(entry.id) ?? [];
          if (!assetIds.length && live?.status === 'done') assetIds = outputAssetIdsOf(live);
          const whole = assetIds.length > 0;
          if (!whole) assetIds = assetsRef.current.filter((asset) => asset.jobId === entry.id).map((asset) => asset.id);
          if (assetIds.length) {
            void cacheJobOutputs(entry.id, assetIds, entry.request, whole).catch((reason: unknown) => {
              setErrorRef.current(rawNotice(reason));
            });
          }
          if (!whole && hasRequestAssetMetadata(entry.request) && (assetIds.length > 0 || mediaJobInFlight(entry))) {
            host.pendingRequests.set(entry.id, {
              request: entry.request,
              referenceStore: referenceStoreRef.current,
              startedAt: entry.startedAt,
            });
            registeredPending = true;
          }
        }
        if (registeredPending) ensurePendingRequestWatcher(apiRef.current, host);
        return next;
      });
    },
    [cacheJobOutputs]
  );

  const runningKey = jobs
    .filter(mediaJobInFlight)
    .map((entry) => entry.id)
    .join(',');

  useEffect(() => {
    if (!active) return undefined;
    const sections = sectionStoreFor(api);
    if (!sections) return undefined;
    const hostState = mediaJobHostFor(api);
    let stopped = false;
    let feedReady = false;
    let storeReady = false;
    let sawNotReady = false;
    let allJobsSubscribed = false;
    let allJobsSubscribing = false;
    let allJobsSnapshotReady = false;
    let allJobsAbsent = false;
    let allJobsLease: ScopedFeedLeaseHandle | null = null;
    const perJobFeeds = new Map<
      string,
      { subscribed: boolean; snapshotReady: boolean; lease: ScopedFeedLeaseHandle }
    >();
    const ignoredTerminalIds = new Set<string>();
    const firstNullReads = new Set<string>();
    const secondReadTimers = new Map<string, ReturnType<typeof setTimeout>>();
    // A loss check per run, by the attempt that holds it: one a reset outdated never answers for a newer one.
    const checkingLost = new Map<string, symbol>();
    // Runs whose own feed answered absent and was asked for once more.
    const refetchedFeeds = new Set<string>();
    const landingDoneIds = new Set<string>();
    appliedRevisionsRef.current.clear();

    const clearNullRead = (id: string) => {
      firstNullReads.delete(id);
      refetchedFeeds.delete(id);
      checkingLost.delete(id);
      clearTimeout(secondReadTimers.get(id));
      secondReadTimers.delete(id);
    };

    const clearAllNullReads = () => {
      for (const timeout of secondReadTimers.values()) clearTimeout(timeout);
      secondReadTimers.clear();
      firstNullReads.clear();
      refetchedFeeds.clear();
      checkingLost.clear();
    };

    const resetSnapshotReadiness = () => {
      allJobsSnapshotReady = false;
      feedReady = false;
      for (const record of perJobFeeds.values()) record.snapshotReady = false;
    };

    const releasePerJobFeeds = () => {
      for (const record of perJobFeeds.values()) record.lease.release();
      perJobFeeds.clear();
    };

    type SectionJobUpdate = { entry: DesktopSectionEntry; value: StudioMediaJob };
    const applyBatch = ({
      updates,
      adopted,
      canceledIds,
      lost,
    }: {
      updates: SectionJobUpdate[];
      adopted: SectionJobUpdate[];
      canceledIds: Set<string>;
      lost: string[];
    }) => {
      const byId = new Map<string, StudioMediaJob>();
      for (const { entry, value } of [...updates, ...adopted]) {
        const applied = appliedRevisionsRef.current.get(value.id);
        if (applied !== undefined && applied > entry.revision) continue;
        appliedRevisionsRef.current.set(value.id, entry.revision);
        byId.set(value.id, value);
      }
      setJobsRaw((current) => {
        const presentIds = new Set<string>();
        const updated: StudioMediaJob[] = [];
        for (const entry of current) {
          if (canceledIds.has(entry.id)) continue;
          presentIds.add(entry.id);
          const next = byId.get(entry.id);
          if (next) {
            updated.push(entry.request ? { ...entry, ...next, request: entry.request } : { ...entry, ...next });
            continue;
          }
          if (mediaJobInFlight(entry) && lost.includes(entry.id)) {
            updated.push({
              ...entry,
              status: 'failed' as const,
              error: t('Lost track of this run — the runtime restarted.'),
              errorWorded: true,
            });
            continue;
          }
          updated.push(entry);
        }
        const fresh = adopted
          .map(({ value }) => value)
          .filter((value) => !dismissedRef.current.has(value.id) && !presentIds.has(value.id))
          .sort(
            (left, right) =>
              Number(right.startedAt ?? Number.MAX_SAFE_INTEGER) - Number(left.startedAt ?? Number.MAX_SAFE_INTEGER)
          );
        return fresh.length ? [...fresh, ...updated] : updated;
      });
    };

    const settle = (batch: {
      updates: SectionJobUpdate[];
      adopted: SectionJobUpdate[];
      landedDone: SectionJobUpdate[];
      canceledIds: Set<string>;
      lost: string[];
    }) => {
      if (stopped) return;
      if (
        !batch.updates.length &&
        !batch.adopted.length &&
        !batch.landedDone.length &&
        !batch.canceledIds.size &&
        !batch.lost.length
      ) {
        return;
      }
      const completedUpdates = batch.updates.filter(
        ({ value }) =>
          value.status === 'done' &&
          !landingDoneIds.has(value.id) &&
          jobsRef.current.find((candidate) => candidate.id === value.id)?.status !== 'done'
      );
      const completedLanded = batch.landedDone.filter(({ value }) => !landingDoneIds.has(value.id));
      const completed = [...completedUpdates, ...completedLanded];
      if (!completed.length) {
        applyBatch(batch);
        return;
      }
      for (const { value } of completed) {
        landingDoneIds.add(value.id);
        const assetIds = outputAssetIdsOf(value);
        if (assetIds.length) hostState.completedAssetIds.set(value.id, assetIds);
      }
      void (async () => {
        try {
          const landedKinds = Array.from(new Set(completed.map(({ value }) => value.kind)));
          const cacheCompleted = () =>
            completed.map(({ value }) => {
              const queued = jobsRef.current.find((candidate) => candidate.id === value.id);
              return cacheJobOutputs(value.id, outputAssetIdsOf(value), queued?.request, true);
            });
          // A page read already on its way may have started before these results were saved.
          await Promise.all([
            ...landedKinds.map((assetKind) => refreshAssetKindRef.current(assetKind, true)),
            ...cacheCompleted(),
          ]);
          if (stopped) return;
          // If startMediaJob resolved and attached `request` while refreshAssetKind was in flight, cache now before landing.
          await Promise.all(cacheCompleted());
          if (stopped) return;
          for (const { entry, value } of completedLanded) {
            appliedRevisionsRef.current.set(value.id, entry.revision);
            ignoredTerminalIds.add(value.id);
          }
          applyBatch(batch);
        } catch (reason) {
          if (!stopped) setErrorRef.current(rawNotice(reason));
        } finally {
          for (const { value } of completed) landingDoneIds.delete(value.id);
        }
      })();
    };

    const lose = (id: string) => {
      clearNullRead(id);
      hostState.pendingRequests.delete(id);
      hostState.syncWatcher?.();
      settle({ updates: [], adopted: [], landedDone: [], canceledIds: new Set(), lost: [id] });
    };

    const checkAndLose = (id: string) => {
      if (stopped || checkingLost.has(id)) return;
      const existing = jobsRef.current.find((candidate) => candidate.id === id);
      if (!existing || !mediaJobInFlight(existing)) {
        clearNullRead(id);
        return;
      }
      const attempt = Symbol(id);
      checkingLost.set(id, attempt);
      void (async () => {
        try {
          const { ids, whole } = await findJobResults(apiRef.current, id, existing.kind, existing.startedAt);
          if (stopped || checkingLost.get(id) !== attempt) return;
          if (sections.status() !== 'ready' || sections.get('mediaJobs', id)) {
            clearNullRead(id);
            return;
          }
          if (ids.length) {
            clearNullRead(id);
            if (whole) hostState.completedAssetIds.set(id, ids);
            try {
              await Promise.all([
                refreshAssetKindRef.current(existing.kind, true),
                cacheJobOutputs(id, ids, existing.request, whole),
              ]);
            } catch (reason) {
              if (!stopped) setErrorRef.current(rawNotice(reason));
            }
            if (stopped) return;
            setJobsRaw((current) => current.filter((entry) => entry.id !== id));
            return;
          }
          // A read that failed proves nothing: the run is looked for again on the feed's next change.
          if (!whole) {
            clearNullRead(id);
            return;
          }
          lose(id);
        } finally {
          if (checkingLost.get(id) === attempt) checkingLost.delete(id);
        }
      })();
    };

    const takeSecondRead = (id: string) => {
      secondReadTimers.delete(id);
      if (!firstNullReads.has(id)) return;
      if (sections.status() !== 'ready') {
        clearNullRead(id);
        return;
      }
      if (sections.get('mediaJobs', id)) {
        clearNullRead(id);
      } else if (allJobsAbsent && !perJobFeeds.has(id) && !refetchedFeeds.has(id)) {
        // An older core opens a run's own feed when it pushes the run, which can trail the start answer: ask
        // once more before counting the run as lost.
        firstNullReads.delete(id);
        refetchedFeeds.add(id);
        syncPerJobFeeds();
      } else {
        checkAndLose(id);
      }
    };

    const recordFirstNullRead = (id: string) => {
      if (sections.status() !== 'ready' || firstNullReads.has(id) || checkingLost.has(id)) return;
      firstNullReads.add(id);
      secondReadTimers.set(
        id,
        setTimeout(() => takeSecondRead(id), MEDIA_RECHECK_MS)
      );
    };

    const follow = () => {
      if (stopped) return;
      const currentJobs = jobsRef.current;
      const currentById = new Map(currentJobs.map((entry) => [entry.id, entry]));
      const updates: SectionJobUpdate[] = [];
      const adopted: SectionJobUpdate[] = [];
      const landedDone: SectionJobUpdate[] = [];
      const canceledIds = new Set<string>();
      for (const entry of sections.list('mediaJobs')) {
        const value = entry.value as StudioMediaJob | null | undefined;
        if (!value || typeof value.id !== 'string') continue;
        const id = value.id;
        if (value.status === 'done' && hostState.pendingRequests.has(id) && !hostState.cachedReferenceJobs.has(id)) {
          const assetIds = outputAssetIdsOf(value);
          if (assetIds.length) {
            hostState.completedAssetIds.set(id, assetIds);
            void cacheJobOutputs(id, assetIds, undefined, true).catch((reason: unknown) => {
              if (!stopped) setErrorRef.current(rawNotice(reason));
            });
          }
        } else if ((value.status === 'failed' || value.status === 'canceled') && hostState.pendingRequests.has(id)) {
          hostState.pendingRequests.delete(id);
          hostState.syncWatcher?.();
        }
        if (dismissedRef.current.has(id) || landingDoneIds.has(id)) continue;
        const existing = currentById.get(id);
        if (existing) {
          clearNullRead(id);
          if (value.status === 'canceled') canceledIds.add(id);
          else if (appliedRevisionsRef.current.get(id) !== entry.revision) updates.push({ entry, value });
        } else if (mediaJobInFlight(value)) {
          clearNullRead(id);
          adopted.push({ entry, value });
        } else if (!feedReady || entry.fromSnapshot === true) {
          ignoredTerminalIds.add(id);
        } else if (value.status === 'failed' && !ignoredTerminalIds.has(id)) {
          clearNullRead(id);
          adopted.push({ entry, value });
        } else if (value.status === 'done' && !ignoredTerminalIds.has(id)) {
          if (appliedRevisionsRef.current.get(id) !== entry.revision) {
            clearNullRead(id);
            landedDone.push({ entry, value });
          }
        }
      }
      if (sections.status() === 'ready') {
        for (const existing of currentJobs) {
          if (!mediaJobInFlight(existing)) continue;
          const perJob = perJobFeeds.get(existing.id);
          const missingReady = allJobsAbsent
            ? storeReady && Boolean(perJob?.subscribed && perJob.snapshotReady)
            : feedReady;
          if (!sections.get('mediaJobs', existing.id) && missingReady) {
            recordFirstNullRead(existing.id);
          }
        }
      }
      settle({ updates, adopted, landedDone, canceledIds, lost: [] });
    };

    const syncPerJobFeeds = () => {
      if (stopped || !allJobsAbsent) return;
      const activeIds = new Set(jobsRef.current.filter(mediaJobInFlight).map((entry) => entry.id));
      for (const [id, record] of [...perJobFeeds]) {
        if (activeIds.has(id)) continue;
        perJobFeeds.delete(id);
        record.lease.release();
      }
      for (const id of activeIds) {
        if (perJobFeeds.has(id)) continue;
        const lease = acquireScopedFeed(api.sections, `media:${id}`);
        const record = { subscribed: false, snapshotReady: lease.isSnapshotReady(), lease };
        perJobFeeds.set(id, record);
        void lease.subscribe.then(
          (result) => {
            if (stopped || perJobFeeds.get(id) !== record) return;
            if (result?.absent) {
              perJobFeeds.delete(id);
              record.lease.release();
              if (refetchedFeeds.has(id)) checkAndLose(id);
              else recordFirstNullRead(id);
              return;
            }
            record.subscribed = true;
            if (lease.isSnapshotReady()) record.snapshotReady = true;
            follow();
          },
          (reason: unknown) => {
            if (stopped || perJobFeeds.get(id) !== record) return;
            perJobFeeds.delete(id);
            record.lease.release();
            setErrorRef.current(rawNotice(reason));
          }
        );
      }
    };

    const markReady = () => {
      if (stopped || !storeReady || !allJobsSubscribed || !allJobsSnapshotReady) return;
      if (!feedReady) {
        // Record pre-existing terminal jobs before enabling live adoption and null reads.
        follow();
        feedReady = true;
      }
      if (perJobFeeds.size > 0) releasePerJobFeeds();
      follow();
    };

    const subscribeAllJobs = () => {
      if (stopped || allJobsSubscribed || allJobsSubscribing || allJobsAbsent) return;
      allJobsSubscribing = true;
      const lease = acquireScopedFeed(api.sections, MEDIA_JOBS_FEED_ID);
      allJobsLease = lease;
      void lease.subscribe.then(
        (result) => {
          if (stopped || allJobsLease !== lease) return;
          allJobsSubscribing = false;
          if (result?.absent) {
            allJobsAbsent = true;
            allJobsLease = null;
            lease.release();
            syncPerJobFeeds();
            follow();
            return;
          }
          allJobsSubscribed = true;
          if (lease.isSnapshotReady()) allJobsSnapshotReady = true;
          markReady();
        },
        (reason: unknown) => {
          if (stopped || allJobsLease !== lease) return;
          allJobsSubscribing = false;
          allJobsLease = null;
          lease.release();
          if (perJobFeeds.size > 0) allJobsAbsent = true;
          setErrorRef.current(rawNotice(reason));
        }
      );
    };

    const onReconnectReady = () => {
      if (stopped) return;
      if (allJobsAbsent) {
        allJobsAbsent = false;
        subscribeAllJobs();
        return;
      }
      if (!allJobsSubscribed && !allJobsSubscribing) subscribeAllJobs();
      else if (allJobsSubscribed && allJobsSnapshotReady) markReady();
    };

    const ensureSubscribed = (retryAllJobs: boolean) => {
      if (stopped) return;
      if (allJobsAbsent) syncPerJobFeeds();
      else if (retryAllJobs && !allJobsSubscribed && !allJobsSubscribing) subscribeAllJobs();
    };

    followRef.current = follow;
    ensureSubscribedRef.current = ensureSubscribed;
    const unsubscribe = sections.subscribe('mediaJobs', follow);
    const unsubscribePushes = subscribeScopedFeedPushes(api.sections, (push) => {
      if (stopped) return;
      if (push.kind === 'status') {
        if (push.status !== 'ready') {
          sawNotReady = true;
          clearAllNullReads();
          resetSnapshotReadiness();
          return;
        }
        if (!sawNotReady) return;
        sawNotReady = false;
        storeReady = true;
        onReconnectReady();
        return;
      }
      if (push.kind === 'replace' && push.stage === 'commit') {
        if (sections.status() !== 'ready') {
          sawNotReady = true;
          clearAllNullReads();
          resetSnapshotReadiness();
          return;
        }
        if (allJobsAbsent) {
          clearAllNullReads();
          allJobsAbsent = false;
          subscribeAllJobs();
        }
        return;
      }
      const signal = scopedFeedSignalOf(push);
      if (!signal) return;
      if (signal.feedId === MEDIA_JOBS_FEED_ID) {
        if (signal.event === 'reset') {
          clearAllNullReads();
          allJobsSnapshotReady = false;
          feedReady = false;
          return;
        }
        if (signal.event === 'snapshot') {
          if (allJobsSubscribed || allJobsSubscribing) {
            allJobsSnapshotReady = true;
            if (allJobsSubscribed) markReady();
          }
          return;
        }
        if (signal.event === 'absent') {
          clearAllNullReads();
          allJobsLease?.markDropped();
          allJobsLease?.release();
          allJobsLease = null;
          allJobsSubscribed = false;
          allJobsSubscribing = false;
          allJobsSnapshotReady = false;
          feedReady = false;
          allJobsAbsent = true;
          syncPerJobFeeds();
        }
        return;
      }
      if (signal.feedId.startsWith('media:')) {
        const jobId = signal.feedId.slice('media:'.length);
        const record = perJobFeeds.get(jobId);
        if (!record) return;
        if (signal.event === 'reset') {
          clearNullRead(jobId);
          record.snapshotReady = false;
          return;
        }
        if (signal.event === 'snapshot') {
          record.snapshotReady = true;
          follow();
          return;
        }
        if (signal.event === 'absent') {
          perJobFeeds.delete(jobId);
          record.lease.markDropped();
          record.lease.release();
          if (allJobsAbsent && jobsRef.current.some((entry) => entry.id === jobId && mediaJobInFlight(entry))) {
            if (refetchedFeeds.has(jobId)) checkAndLose(jobId);
            else recordFirstNullRead(jobId);
          }
        }
      }
    });
    const unsubscribeFeedErrors = sections.onFeedError((feedId, message) => {
      if (!stopped && (feedId === MEDIA_JOBS_FEED_ID || (allJobsAbsent && feedId.startsWith('media:')))) {
        setErrorRef.current(rawNotice(message));
      }
    });
    subscribeAllJobs();
    void sections.ready().then(
      () => {
        if (stopped) return;
        storeReady = true;
        if (sections.status() !== 'ready') {
          sawNotReady = true;
          clearAllNullReads();
          resetSnapshotReadiness();
        } else if (sawNotReady) {
          sawNotReady = false;
          onReconnectReady();
        }
        if (allJobsAbsent) follow();
        else markReady();
      },
      (reason: unknown) => {
        if (stopped) return;
        sawNotReady = true;
        clearAllNullReads();
        resetSnapshotReadiness();
        setErrorRef.current(rawNotice(reason));
      }
    );
    follow();
    return () => {
      stopped = true;
      if (followRef.current === follow) followRef.current = null;
      if (ensureSubscribedRef.current === ensureSubscribed) ensureSubscribedRef.current = null;
      clearAllNullReads();
      unsubscribe();
      unsubscribePushes();
      unsubscribeFeedErrors();
      allJobsLease?.release();
      allJobsLease = null;
      releasePerJobFeeds();
    };
  }, [active, api, cacheJobOutputs]);

  useEffect(() => {
    if (!active) return;
    ensureSubscribedRef.current?.(Boolean(runningKey));
    if (runningKey) followRef.current?.();
  }, [active, runningKey]);

  useEffect(() => {
    const byJobId = new Map<string, string[]>();
    const assetIds = new Set<string>();
    for (const asset of assets) {
      assetIds.add(asset.id);
      if (!asset.jobId) continue;
      const list = byJobId.get(asset.jobId);
      if (list) list.push(asset.id);
      else byJobId.set(asset.jobId, [asset.id]);
    }
    setJobsRaw((current) => {
      const next = current.filter((entry) => {
        const landedForJob = byJobId.get(entry.id);
        if (landedForJob?.length) {
          // The loaded pages may show only some of the run's results; the rest get theirs from the run's answer.
          void cacheJobOutputs(entry.id, landedForJob, entry.request, false).catch((reason: unknown) => {
            setErrorRef.current(rawNotice(reason));
          });
          return false;
        }
        return entry.status !== 'done' || Boolean(entry.assetId && !assetIds.has(entry.assetId));
      });
      return next.length === current.length ? current : next;
    });
  }, [assets, cacheJobOutputs]);

  return { jobs, runningKey, setJobs };
}
