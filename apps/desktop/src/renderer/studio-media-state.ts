import { useCallback, useEffect, useRef, useState, type Dispatch, type SetStateAction } from 'react';

import { rawNotice, type ScreenNotice } from './ErrorNotice';
import { sectionStoreFor } from './section-store';
import type { StudioReferenceStore } from './studio-draft-cache';
import type { StudioHostHandover } from './studio-media-job-host';
import {
  cacheHostJobOutputs,
  ensurePendingRequestWatcher,
  hasRequestAssetMetadata,
  mediaJobHostFor,
  onHostResultsDeleted,
  openHostPane,
  outputAssetIdsOf,
  registerRunResults,
  releaseHostPane,
  takeHostHandover,
} from './studio-media-job-host';
import { subscribeMediaJobsFeed } from './studio-media-jobs-feed';
import type { QueuedMediaRequest, StudioMediaJob } from './studio-media-types';
import { readDismissedStudioJobs, updateDismissedStudioJobs } from './studio-pane-persisted';
import { mediaJobInFlight, type MediaAsset, type MediaJob, type MediaKind, type StudioApi } from './studio-support';

/** A run that ended with results saved: done, or failed or canceled after saving some. */
function endedWithResults(job: StudioMediaJob | undefined): boolean {
  return Boolean(job && !mediaJobInFlight(job) && outputAssetIdsOf(job).length);
}

/** Every result of run `entry` once all of them are known, from its own answer, its host or the feed; else none. */
function knownResultsOf(api: StudioApi, entry: StudioMediaJob): string[] {
  if (endedWithResults(entry)) return outputAssetIdsOf(entry);
  const completed = mediaJobHostFor(api).completedAssetIds.get(entry.id);
  if (completed?.length) return completed;
  const live = sectionStoreFor(api)?.get('mediaJobs', entry.id)?.value as StudioMediaJob | undefined;
  return live && endedWithResults(live) ? outputAssetIdsOf(live) : [];
}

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
  if (merged.status === 'failed' && merged.errorCode == null) {
    const code = first.errorCode ?? duplicate.errorCode;
    if (code) merged.errorCode = code;
  }
  return request ? { ...merged, request } : merged;
}

export function dedupeStudioJobs(list: StudioMediaJob[]): StudioMediaJob[] {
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

export function useStudioMediaJobs({
  active,
  api,
  arrived = null,
  assets,
  referenceStore,
  refreshAssetKind,
  setError,
}: {
  active: boolean;
  api: StudioApi;
  /** The runs another window's pane listed, with their requests, and what its host knew. */
  arrived?: { jobs: StudioMediaJob[]; host: StudioHostHandover } | null;
  assets: MediaAsset[];
  referenceStore?: StudioReferenceStore;
  refreshAssetKind: (kind: MediaKind, fresh?: boolean) => Promise<MediaAsset[]>;
  setError: Dispatch<SetStateAction<ScreenNotice>>;
}) {
  const [jobs, setJobsRaw] = useState<StudioMediaJob[]>(() => arrived?.jobs ?? []);
  const arrivedRef = useRef(arrived);
  const jobsRef = useRef<StudioMediaJob[]>([]);
  jobsRef.current = jobs;
  // This pane as its host knows it, from its opening until it closes.
  const [pane] = useState(() => ({}));
  const assetsRef = useRef(assets);
  assetsRef.current = assets;
  const [dismissed] = useState<Set<string>>(readDismissedStudioJobs);
  const dismissedRef = useRef(dismissed);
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

  /** Has the references and mask each run's request holds written on its results, now or as they come. */
  const keepRequests = useCallback(
    (list: readonly StudioMediaJob[]) => {
      const host = mediaJobHostFor(apiRef.current);
      let registeredPending = false;
      for (const entry of list) {
        if (!entry.request || host.cachedReferenceJobs.has(entry.id)) continue;
        let assetIds = knownResultsOf(apiRef.current, entry);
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
    },
    [cacheJobOutputs]
  );

  const setJobs = useCallback<Dispatch<SetStateAction<StudioMediaJob[]>>>(
    (action) => {
      setJobsRaw((current) => {
        const raw = typeof action === 'function' ? action(current) : action;
        const next = dedupeStudioJobs(raw);
        const prevById = new Map(current.map((entry) => [entry.id, entry]));
        const nextIds = new Set(next.map((entry) => entry.id));
        const addedDismissed: string[] = [];
        const removedDismissed: string[] = [];
        for (const [id, entry] of prevById) {
          if (!nextIds.has(id)) {
            dismissedRef.current.add(id);
            // Only recovered failures are re-adopted from snapshots across reopens/reloads;
            // keeping ordinary cancellations out prevents them from evicting dismissed recoveries.
            if (entry.status === 'failed' && entry.recovered === true) {
              addedDismissed.push(id);
            }
          }
        }
        for (const id of nextIds) {
          if (!prevById.has(id)) {
            dismissedRef.current.delete(id);
            removedDismissed.push(id);
            appliedRevisionsRef.current.delete(id);
          }
        }
        updateDismissedStudioJobs(addedDismissed, removedDismissed);
        keepRequests(next);
        return next;
      });
    },
    [keepRequests]
  );

  useEffect(() => {
    const host = mediaJobHostFor(api);
    openHostPane(host, pane, sectionStoreFor(api), () => assetsRef.current);
    const taken = arrivedRef.current;
    if (taken) {
      arrivedRef.current = null;
      takeHostHandover(api, host, taken.host, referenceStoreRef.current);
      keepRequests(taken.jobs);
    }
    return () => releaseHostPane(host, pane);
  }, [api, keepRequests, pane]);

  // A run whose every known result is among the latest deleted, wherever they were deleted, leaves the list with its
  // request; it is looked at again whenever results are deleted and whenever the list changes, as the list does when
  // a run's results become known.
  const releaseDeletedRuns = useCallback(() => {
    const deleted = mediaJobHostFor(apiRef.current).deletedResults;
    const emptied = jobsRef.current.filter((entry) => {
      const results = knownResultsOf(apiRef.current, entry);
      return results.length > 0 && results.every((id) => deleted.has(id));
    });
    if (emptied.length) setJobs((current) => current.filter((entry) => !emptied.includes(entry)));
  }, [setJobs]);
  useEffect(() => onHostResultsDeleted(mediaJobHostFor(api), releaseDeletedRuns), [api, releaseDeletedRuns]);
  useEffect(() => {
    if (jobs.length) releaseDeletedRuns();
  }, [jobs, releaseDeletedRuns]);

  const runningKey = jobs
    .filter(mediaJobInFlight)
    .map((entry) => entry.id)
    .join(',');

  useEffect(() => {
    if (!active) return undefined;
    return subscribeMediaJobsFeed({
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
    });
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
    const host = mediaJobHostFor(apiRef.current);
    for (const [jobId, ids] of byJobId) registerRunResults(host, jobId, ids);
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

  return { jobs, keepRequests, runningKey, setJobs };
}
