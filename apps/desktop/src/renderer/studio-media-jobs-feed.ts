import type { Dispatch, MutableRefObject, SetStateAction } from 'react';

import { MEDIA_JOBS_FEED_ID, type DesktopSectionEntry } from '../shared/contract-sections';
import { scopedFeedSignalOf } from '../shared/core-lanes/scoped-sections';
import { rawNotice, type ScreenNotice } from './ErrorNotice';
import { t } from './i18n';
import { sectionStoreFor } from './section-store';
import { pruneDismissedStudioJobs } from './studio-dismissed-jobs';
import { endHostRun, findJobResults, mediaJobHostFor, outputAssetIdsOf, retireHostJob } from './studio-media-job-host';
import type { QueuedMediaRequest, StudioMediaJob } from './studio-media-types';
import { acquireScopedFeed, subscribeScopedFeedPushes, type ScopedFeedLeaseHandle } from './studio-scoped-feed';
import { mediaJobInFlight, type MediaAsset, type MediaKind, type StudioApi } from './studio-support';

/** Node's job-status cadence: the gap between a first null read and the second that marks a job lost. */
const MEDIA_RECHECK_MS = 1_500;

function sectionJobValue(raw: unknown): StudioMediaJob | null {
  if (!raw || typeof raw !== 'object') return null;
  const value = raw as StudioMediaJob;
  if (typeof value.id !== 'string') return null;
  const errorCode = typeof value.errorCode === 'string' && value.errorCode.trim() ? value.errorCode.trim() : null;
  const known = value.errorCode === errorCode ? value : { ...value, errorCode };
  // A push is laid over the tile's job: a wait that is over must not stay on it.
  if (value.status !== 'queued' || value.waitReason) return known;
  return { ...known, waitReason: undefined, waitUntil: undefined };
}

export function subscribeMediaJobsFeed({
  api,
  apiRef,
  appliedRevisionsRef,
  cacheJobOutputs,
  dismissedRef,
  ensureSubscribedRef,
  followRef,
  jobsRef,
  refreshAssetKindRef,
  setErrorRef,
  setJobsRaw,
}: {
  api: StudioApi;
  apiRef: MutableRefObject<StudioApi>;
  appliedRevisionsRef: MutableRefObject<Map<string, number>>;
  cacheJobOutputs: (
    jobId: string,
    assetIds: readonly string[],
    request: QueuedMediaRequest | undefined,
    whole: boolean
  ) => Promise<void>;
  dismissedRef: MutableRefObject<Set<string>>;
  ensureSubscribedRef: MutableRefObject<((retryAllJobs: boolean) => void) | null>;
  followRef: MutableRefObject<(() => void) | null>;
  jobsRef: MutableRefObject<StudioMediaJob[]>;
  refreshAssetKindRef: MutableRefObject<(kind: MediaKind, fresh?: boolean) => Promise<MediaAsset[]>>;
  setErrorRef: MutableRefObject<Dispatch<SetStateAction<ScreenNotice>>>;
  setJobsRaw: Dispatch<SetStateAction<StudioMediaJob[]>>;
}): (() => void) | undefined {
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
  const perJobFeeds = new Map<string, { subscribed: boolean; snapshotReady: boolean; lease: ScopedFeedLeaseHandle }>();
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

  const enterNotReady = () => {
    sawNotReady = true;
    clearAllNullReads();
    resetSnapshotReadiness();
  };

  const reportUnlessStopped = (reason: unknown) => {
    if (!stopped) setErrorRef.current(rawNotice(reason));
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
            error: t('Interrupted by restart.'),
            errorCode: null,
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
        // One that landed before and is told again has another result, or another warning on them.
        (appliedRevisionsRef.current.has(value.id) ||
          jobsRef.current.find((candidate) => candidate.id === value.id)?.status !== 'done')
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
        reportUnlessStopped(reason);
      } finally {
        for (const { value } of completed) landingDoneIds.delete(value.id);
      }
    })();
  };

  const lose = (id: string) => {
    clearNullRead(id);
    hostState.pendingRequests.delete(id);
    endHostRun(hostState, id);
    retireHostJob(hostState, id);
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
            reportUnlessStopped(reason);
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
      const value = sectionJobValue(entry.value);
      if (!value) continue;
      const id = value.id;
      if (value.status === 'done' && hostState.pendingRequests.has(id) && !hostState.cachedReferenceJobs.has(id)) {
        const assetIds = outputAssetIdsOf(value);
        if (assetIds.length) {
          hostState.completedAssetIds.set(id, assetIds);
          void cacheJobOutputs(id, assetIds, undefined, true).catch(reportUnlessStopped);
        }
      } else if ((value.status === 'failed' || value.status === 'canceled') && !hostState.cachedReferenceJobs.has(id)) {
        // The results a run saved before it failed are its results; nothing more comes.
        const saved = outputAssetIdsOf(value);
        if (saved.length) {
          const queued = jobsRef.current.find((candidate) => candidate.id === id)?.request;
          void cacheJobOutputs(id, saved, queued, true).catch(reportUnlessStopped);
        } else {
          endHostRun(hostState, id);
        }
        if (hostState.pendingRequests.has(id)) {
          hostState.pendingRequests.delete(id);
          retireHostJob(hostState, id);
          hostState.syncWatcher?.();
        }
      }
      if (landingDoneIds.has(id)) continue;
      if (dismissedRef.current.has(id)) {
        // Its tile stays away, but a result that comes late belongs in the open gallery.
        if (value.status !== 'done' || appliedRevisionsRef.current.get(id) === entry.revision) continue;
        if (feedReady && entry.fromSnapshot !== true) landedDone.push({ entry, value });
        else appliedRevisionsRef.current.set(id, entry.revision);
        continue;
      }
      const existing = currentById.get(id);
      if (existing) {
        clearNullRead(id);
        if (value.status === 'canceled') canceledIds.add(id);
        else if (appliedRevisionsRef.current.get(id) !== entry.revision) updates.push({ entry, value });
      } else if (mediaJobInFlight(value)) {
        clearNullRead(id);
        adopted.push({ entry, value });
      } else if (value.status === 'failed' && value.recovered === true && !ignoredTerminalIds.has(id)) {
        clearNullRead(id);
        adopted.push({ entry, value });
      } else if (!feedReady || entry.fromSnapshot === true) {
        ignoredTerminalIds.add(id);
        appliedRevisionsRef.current.set(id, entry.revision);
      } else if (value.status === 'failed' && !ignoredTerminalIds.has(id)) {
        clearNullRead(id);
        adopted.push({ entry, value });
      } else if (value.status === 'done') {
        // Also of a run ignored as ended: a batch that ended without one of its results brings it later.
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
      // A run gone from the feed and from this pane can no longer meet its request here.
      if (feedReady || (allJobsAbsent && storeReady)) {
        const settled = new Set([
          ...hostState.cachedReferenceJobs,
          ...hostState.completedAssetIds.keys(),
          ...hostState.writtenReferenceAssets.values(),
        ]);
        for (const id of settled) {
          if (!currentById.has(id) && !landingDoneIds.has(id) && !sections.get('mediaJobs', id)) {
            retireHostJob(hostState, id);
          }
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
      if (sections.status() === 'ready') {
        const liveIds = new Set<string>();
        for (const entry of sections.list('mediaJobs')) {
          const value = sectionJobValue(entry.value);
          if (value) liveIds.add(value.id);
        }
        pruneDismissedStudioJobs(liveIds);
      }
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
        enterNotReady();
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
        enterNotReady();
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
        enterNotReady();
      } else if (sawNotReady) {
        sawNotReady = false;
        onReconnectReady();
      }
      if (allJobsAbsent) follow();
      else markReady();
    },
    (reason: unknown) => {
      if (stopped) return;
      enterNotReady();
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
}
