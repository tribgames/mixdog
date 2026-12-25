import { MEDIA_JOBS_FEED_ID } from '../shared/contract-sections';
import { scopedFeedSignalOf } from '../shared/core-lanes/scoped-sections';
import { sectionStoreFor } from './section-store';
import { ASSET_PAGE_SIZE } from './studio-asset-gallery';
import {
  removeStudioAssetReferences,
  writeStudioAssetMask,
  writeStudioAssetReferences,
  type StudioReferenceStore,
} from './studio-draft-cache';
import type { QueuedMediaRequest, StudioMediaJob } from './studio-media-types';
import { acquireScopedFeed, subscribeScopedFeedPushes, type ScopedFeedLeaseHandle } from './studio-scoped-feed';
import { callCapability, type MediaAsset, type MediaKind, mediaJobInFlight, type StudioApi } from './studio-support';
import { onStudioNote, tellStudioWindows } from './studio-windows';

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

/** A clip run's regeneration inputs the asset store cannot give back (its clips; pictures and mask are kept on each
 *  result in the reference store), the results that still name them, and whether more results may come. */
type RunInputs = { request: QueuedMediaRequest; results: Set<string>; whole: boolean };

type LoadedWorks = () => readonly Pick<MediaAsset, 'id' | 'jobId'>[];

/** A late write for a deleted result can only follow its deletion by the lifetime of one start answer or one run in
 *  flight, and thousands of later deletions cannot fit in that window; past it, the worst a forgotten id can get is a
 *  reference entry of a work that no longer exists, which nothing reads. 10,000 ids are a few hundred KB of strings. */
export const MAX_DELETED_RESULTS = 10_000;

export type MediaJobHostState = {
  pendingRequests: Map<string, PendingJobRequest>;
  /** Runs whose every result holds its references and mask. */
  cachedReferenceJobs: Set<string>;
  /** Results whose run's references and mask are written or on their way, with that run. */
  writtenReferenceAssets: Map<string, string>;
  inFlightReferenceWrites: Map<string, Promise<void>>;
  completedAssetIds: Map<string, string[]>;
  /** The latest deleted results, oldest first, that no write may bring back. */
  deletedResults: Set<string>;
  /** Each clip run's inputs while a pane is open and a result of it survives, or more may come. */
  runInputs: Map<string, RunInputs>;
  /** The run whose inputs each surviving result is made from. */
  inputsByResult: Map<string, string>;
  /** The Studio panes open now, each with the way to read the works its gallery has loaded. */
  panes: Map<object, LoadedWorks>;
  /** The runs as the feed knows them, from the pane opened last. */
  sections?: ReturnType<typeof sectionStoreFor>;
  deleteListeners: Set<() => void>;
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
      writtenReferenceAssets: new Map(),
      inFlightReferenceWrites: new Map(),
      completedAssetIds: new Map(),
      deletedResults: new Set(),
      runInputs: new Map(),
      inputsByResult: new Map(),
      panes: new Map(),
      deleteListeners: new Set(),
    };
    mediaJobHosts.set(key, state);
  }
  return state;
}

/** Calls `listener` whenever results are deleted; answers the way to stop. */
export function onHostResultsDeleted(host: MediaJobHostState, listener: () => void): () => void {
  host.deleteListeners.add(listener);
  return () => {
    host.deleteListeners.delete(listener);
  };
}

function runInFlight(host: MediaJobHostState, jobId: string): boolean {
  if (host.pendingRequests.has(jobId)) return true;
  const live = host.sections?.get('mediaJobs', jobId)?.value as StudioMediaJob | undefined;
  return Boolean(live && mediaJobInFlight(live));
}

/** Keeps run `jobId`'s inputs only while a pane is open and a result of it survives or more may come. */
function dropSpentRun(host: MediaJobHostState, jobId: string): void {
  const run = host.runInputs.get(jobId);
  if (!run || (host.panes.size && (run.results.size || (!run.whole && runInFlight(host, jobId))))) return;
  host.runInputs.delete(jobId);
  for (const assetId of run.results) host.inputsByResult.delete(assetId);
}

/** Pane `owner` opens; `sections` holds the runs as the feed knows them, `loadedWorks` reads the works its gallery has
 *  loaded now. */
export function openHostPane(
  host: MediaJobHostState,
  owner: object,
  sections: ReturnType<typeof sectionStoreFor>,
  loadedWorks: LoadedWorks
): void {
  host.panes.set(owner, loadedWorks);
  host.sections = sections;
}

/** Pane `owner` closed. The last one to close lets go of every kept input, as the panes that held them did. */
export function releaseHostPane(host: MediaJobHostState, owner: object): void {
  if (!host.panes.delete(owner) || host.panes.size) return;
  host.runInputs.clear();
  host.inputsByResult.clear();
}

/** Results `assetIds` of run `jobId` are known to exist, however that became known (the run's answer, a store search,
 *  the gallery, a Regenerate that found them through the run): each one not deleted counts among the run's surviving
 *  results from then on. */
export function registerRunResults(host: MediaJobHostState, jobId: string, assetIds: readonly string[]): void {
  const run = host.runInputs.get(jobId);
  if (!run) return;
  for (const assetId of assetIds) {
    if (!assetId || host.deletedResults.has(assetId)) continue;
    run.results.add(assetId);
    host.inputsByResult.set(assetId, jobId);
  }
}

/** Names `request`'s inputs on run `jobId`'s results `assetIds`, deleted ones left out; with no request, the inputs
 *  the run already has. Inputs first held count every result of the run any open pane has loaded among their
 *  survivors. `whole`: no other result will come. */
function attachRunInputs(
  host: MediaJobHostState,
  jobId: string,
  assetIds: readonly string[],
  request: QueuedMediaRequest | undefined,
  whole: boolean
): void {
  const clips = request?.clips ?? [];
  if (!host.runInputs.has(jobId) && request && clips.length) {
    host.runInputs.set(jobId, {
      request: { ...request, references: [], clips: clips.map((clip) => ({ ...clip })) },
      results: new Set(),
      whole: false,
    });
    for (const loadedWorks of host.panes.values()) {
      const loaded = loadedWorks().filter((asset) => asset.jobId === jobId);
      registerRunResults(
        host,
        jobId,
        loaded.map((asset) => asset.id)
      );
    }
  }
  const run = host.runInputs.get(jobId);
  if (!run) return;
  registerRunResults(host, jobId, assetIds);
  if (whole) run.whole = true;
  dropSpentRun(host, jobId);
}

/** Run `jobId` ended with no result besides the ones known: it keeps inputs only for those that survive. */
export function endHostRun(host: MediaJobHostState, jobId: string): void {
  const run = host.runInputs.get(jobId);
  if (!run) return;
  run.whole = true;
  dropSpentRun(host, jobId);
}

/** The inputs result `asset` was made from that the asset store cannot give back, or null. A result found through its
 *  run counts among the run's surviving results from then on. */
export function studioResultInputs(
  host: MediaJobHostState,
  asset: Pick<MediaAsset, 'id' | 'jobId'>
): QueuedMediaRequest | null {
  if (host.deletedResults.has(asset.id)) return null;
  const jobId = host.inputsByResult.get(asset.id) ?? asset.jobId;
  const run = jobId ? host.runInputs.get(jobId) : undefined;
  if (!jobId || !run) return null;
  registerRunResults(host, jobId, [asset.id]);
  return run.request;
}

/** Applies deletion batch `removed` whole: every id joins the deleted results, the inputs they named are let go, the
 *  panes look at their runs again and the references and mask are forgotten; only then do the oldest past
 *  `MAX_DELETED_RESULTS` go. */
export async function removeHostResults(
  host: MediaJobHostState,
  removed: readonly string[],
  referenceStore: StudioReferenceStore | undefined
): Promise<void> {
  tellStudioWindows({ type: 'deleted', ids: removed.filter(Boolean) });
  await forgetHostResults(host, removed, referenceStore);
}

// Its own late writes are this window's to keep out, whichever window deleted the results.
onStudioNote('deleted', ({ ids }) => {
  if (window.mixdogDesktop) void forgetHostResults(mediaJobHostFor(window.mixdogDesktop), ids, undefined);
});

async function forgetHostResults(
  host: MediaJobHostState,
  removed: readonly string[],
  referenceStore: StudioReferenceStore | undefined
): Promise<void> {
  const batch = new Set(removed.filter(Boolean));
  for (const id of batch) {
    host.deletedResults.delete(id);
    host.deletedResults.add(id);
  }
  for (const id of batch) {
    const jobId = host.inputsByResult.get(id);
    host.inputsByResult.delete(id);
    if (!jobId) continue;
    host.runInputs.get(jobId)?.results.delete(id);
    dropSpentRun(host, jobId);
  }
  for (const listener of host.deleteListeners) listener();
  try {
    await Promise.all([...batch].map((id) => removeStudioAssetReferences(id, referenceStore)));
  } finally {
    for (const id of host.deletedResults) {
      if (host.deletedResults.size <= MAX_DELETED_RESULTS) break;
      host.deletedResults.delete(id);
    }
  }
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

/** Run `jobId`'s results `assetIds` are known: names its inputs on them and writes the references and mask of its
 *  request onto each that lacks them, deleted ones left out. `whole`: these are all of the run's results, so its
 *  request is let go once they hold them. */
export async function cacheHostJobOutputs(
  host: MediaJobHostState,
  jobId: string,
  assetIds: readonly string[],
  request: QueuedMediaRequest | undefined,
  referenceStore: StudioReferenceStore | undefined,
  whole: boolean
): Promise<void> {
  const kept = assetIds.filter((assetId) => !host.deletedResults.has(assetId));
  const pending = host.pendingRequests.get(jobId);
  const resolvedRequest = request ?? pending?.request;
  const resolvedStore = pending?.referenceStore ?? referenceStore;
  attachRunInputs(host, jobId, kept, resolvedRequest, whole);
  if (!resolvedRequest || !assetIds.length || host.cachedReferenceJobs.has(jobId)) return;
  await Promise.all(
    kept.map((assetId) => {
      if (host.writtenReferenceAssets.has(assetId)) return host.inFlightReferenceWrites.get(assetId);
      host.writtenReferenceAssets.set(assetId, jobId);
      // A result deleted while its write was on the way loses what the write left.
      const write = writeJobReferences([assetId], resolvedRequest, resolvedStore).finally(async () => {
        if (host.deletedResults.has(assetId)) await removeStudioAssetReferences(assetId, resolvedStore);
      });
      host.inFlightReferenceWrites.set(assetId, write);
      const settled = () => {
        if (host.inFlightReferenceWrites.get(assetId) === write) host.inFlightReferenceWrites.delete(assetId);
      };
      write.then(settled, () => {
        settled();
        if (host.writtenReferenceAssets.get(assetId) === jobId) host.writtenReferenceAssets.delete(assetId);
      });
      return write;
    })
  );
  if (!whole) return;
  host.cachedReferenceJobs.add(jobId);
  host.pendingRequests.delete(jobId);
  // The run's own mark stands for its results from here on.
  host.completedAssetIds.delete(jobId);
  forgetJobWrites(host, jobId);
  host.syncWatcher?.();
}

function forgetJobWrites(host: MediaJobHostState, jobId: string): void {
  for (const [assetId, owner] of host.writtenReferenceAssets) {
    if (owner === jobId) host.writtenReferenceAssets.delete(assetId);
  }
}

/** Forgets run `jobId`'s result ids, written results and settled mark once its request is no longer pending. A write
 *  still on its way finishes on its own. */
export function retireHostJob(host: MediaJobHostState, jobId: string): void {
  if (host.pendingRequests.has(jobId)) return;
  host.completedAssetIds.delete(jobId);
  host.cachedReferenceJobs.delete(jobId);
  forgetJobWrites(host, jobId);
}

/** A run that ended failed or canceled: the results it saved first are its results, and nothing more comes. */
export function hostRunFailed(
  host: MediaJobHostState,
  value: StudioMediaJob,
  request: QueuedMediaRequest | undefined,
  referenceStore: StudioReferenceStore | undefined
): Promise<void> {
  const saved = outputAssetIdsOf(value);
  if (saved.length) return cacheHostJobOutputs(host, value.id, saved, request, referenceStore, true);
  endHostRun(host, value.id);
  host.pendingRequests.delete(value.id);
  retireHostJob(host, value.id);
  return Promise.resolve();
}

/** What a window knows of the Studio's runs beside the runs themselves. */
export interface StudioHostHandover {
  /** Runs no pane lists whose references or mask are still to be written. */
  pending: [jobId: string, Pick<PendingJobRequest, 'request' | 'startedAt'>][];
  inputs: [jobId: string, { request: QueuedMediaRequest; results: string[]; whole: boolean }][];
  deleted: string[];
}

/** `listed`: the runs that go with their pane, each with its request. */
export function hostHandover(host: MediaJobHostState, listed: ReadonlySet<string>): StudioHostHandover {
  return {
    pending: [...host.pendingRequests].flatMap(([jobId, { request, startedAt }]) =>
      listed.has(jobId) ? [] : [[jobId, { request, startedAt }]]
    ),
    inputs: [...host.runInputs].map(([jobId, run]) => [jobId, { ...run, results: [...run.results] }]),
    deleted: [...host.deletedResults],
  };
}

/** Takes over what another window's host knew. A pane is open, or the inputs would be let go again. */
export function takeHostHandover(
  api: StudioApi,
  host: MediaJobHostState,
  taken: StudioHostHandover,
  referenceStore: StudioReferenceStore | undefined
): void {
  for (const id of taken.deleted) host.deletedResults.add(id);
  for (const [jobId, { request, results, whole }] of taken.inputs) {
    attachRunInputs(
      host,
      jobId,
      results.filter((id) => !host.deletedResults.has(id)),
      request,
      whole
    );
  }
  for (const [jobId, pending] of taken.pending) {
    if (host.pendingRequests.has(jobId) || host.cachedReferenceJobs.has(jobId)) continue;
    host.pendingRequests.set(jobId, { ...pending, referenceStore });
  }
  ensurePendingRequestWatcher(api, host);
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

  const releasePerJobLeases = () => {
    for (const lease of perJobLeases.values()) lease.release();
    perJobLeases.clear();
  };

  const teardown = () => {
    host.syncWatcher = undefined;
    unsubscribeMedia();
    unsubscribePushes();
    allJobsLease?.release();
    allJobsLease = null;
    releasePerJobLeases();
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
        if (lease.isSnapshotReady()) releasePerJobLeases();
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
        endHostRun(host, jobId);
        retireHostJob(host, jobId);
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
        void hostRunFailed(host, value, pending.request, pending.referenceStore).catch(() => undefined);
        host.pendingRequests.delete(jobId);
        retireHostJob(host, jobId);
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
        releasePerJobLeases();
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
