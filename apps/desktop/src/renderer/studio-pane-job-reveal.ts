import { useEffect, useLayoutEffect, useRef, useState, type RefObject } from 'react';

import type { QueuedMediaRequest, StudioMediaJob } from './studio-media-types';
import type { StudioGridSection } from './studio-pane-layout';
import { scrollStudioGallery } from './studio-row-window';
import type { MediaKind } from './studio-support';

export function useStudioJobReveal({
  boardId,
  boardJobs,
  dismissJob,
  jobs,
  kind,
  layoutSections,
  resultsRef,
  startQueuedRequest,
}: {
  boardId: string;
  boardJobs: readonly StudioMediaJob[];
  dismissJob: (jobId: string) => void;
  jobs: readonly StudioMediaJob[];
  kind: MediaKind;
  layoutSections: readonly StudioGridSection[];
  resultsRef: RefObject<HTMLDivElement | null>;
  startQueuedRequest: (request: QueuedMediaRequest) => Promise<boolean>;
}) {
  // Only a run this pane queued can be asked again; another window's or the agent's run has no request here.
  // The failed tile, with its reason, stays until the new run has started.
  const retrying = useRef(new Set<string>());
  const retryJob = (entry: StudioMediaJob) => {
    if (!entry.request || retrying.current.has(entry.id)) return;
    retrying.current.add(entry.id);
    void startQueuedRequest(entry.request).then((started) => {
      retrying.current.delete(entry.id);
      if (started) dismissJob(entry.id);
    });
  };
  // A run started here, from the composer or the viewer, brings its tile into view. It is known by the request
  // this pane holds for it, whether the job feed or the start's answer brought the run in first.
  const startedJobs = useRef<ReadonlySet<string> | null>(null);
  const [revealId, setRevealId] = useState('');
  useEffect(() => {
    const known = startedJobs.current;
    const started = jobs.filter((entry) => entry.request);
    startedJobs.current = new Set(started.map((entry) => entry.id));
    const fresh = known ? started.find((entry) => !known.has(entry.id)) : undefined;
    if (fresh) setRevealId(fresh.id);
  }, [jobs]);
  // biome-ignore lint/correctness/useExhaustiveDependencies: the tile lands once the rows are laid out again
  useLayoutEffect(() => {
    const results = resultsRef.current;
    if (!revealId || !results) return;
    const run = boardJobs.find((entry) => entry.id === revealId);
    // A run gone, or one this view does not show (another kind or board), is not waited for.
    if (!run?.request || run.request.kind !== kind) {
      setRevealId('');
      return;
    }
    const tile = [...results.querySelectorAll<HTMLElement>('.studio-tile[data-studio-asset-id]')].find(
      (node) => node.dataset.studioAssetId === revealId
    );
    if (!tile) return;
    setRevealId('');
    const box = results.getBoundingClientRect();
    const place = tile.getBoundingClientRect();
    if (place.top >= box.top && place.bottom <= box.bottom) return;
    // Its day heading comes into view with it.
    scrollStudioGallery(results, Math.max(0, results.scrollTop + place.top - box.top - 40));
  }, [revealId, layoutSections, kind, boardId]);

  return { retryJob };
}
