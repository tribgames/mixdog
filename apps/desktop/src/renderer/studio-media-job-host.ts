import { MEDIA_JOBS_FEED_ID } from '../shared/contract-sections';
import { scopedFeedSignalOf } from '../shared/core-lanes/scoped-sections';
import { sectionStoreFor } from './section-store';
import { ASSET_PAGE_SIZE } from './studio-asset-gallery';
import { writeStudioAssetMask, writeStudioAssetReferences, type StudioReferenceStore } from './studio-draft-cache';
import type { QueuedMediaRequest, StudioMediaJob } from './studio-media-types';
import { acquireScopedFeed, subscribeScopedFeedPushes, type ScopedFeedLeaseHandle } from './studio-scoped-feed';
import { callCapability, type MediaAsset, type MediaKind, type StudioApi } from './studio-support';

export function outputAssetIdsOf(job: Pick<StudioMediaJob, 'assetId' | 'assetIds'>): string[] {
  return Array.from(
    new Set(
      [...(Array.isArray(job.assetIds) ? job.assetIds : []), job.assetId].filter(
        (id): id is string => typeof id === 'string' && id.length > 0
      )
    )
  );
}

export function hasRequestAssetMetadata(request: QueuedMediaRequest | undefined): request is QueuedMediaRequest {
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

export type MediaJobHostState = {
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

export function mediaJobHostFor(api: StudioApi): MediaJobHostState {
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
export async function findJobResults(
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
export async function cacheHostJobOutputs(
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
export function ensurePendingRequestWatcher(api: StudioApi, host: MediaJobHostState): void {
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
