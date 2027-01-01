// The Studio gallery's thumbnails (StudioView.tsx): the landed thumbnails,
// failures, renderer fallbacks, video durations and frame ratios, and the
// hydration loop that fills them for the visible tiles.
import { useCallback, useEffect, useRef, useState } from 'react';
import { subscribeRemoteReturn } from './remote-connection-state';
import type { posterFromVideo } from './studio-media-decode';
import type { useStudioMediaUrls } from './studio-media-urls';
import { useStudioThumbRatios } from './studio-pane-persisted';
import { startStudioThumbnailHydration } from './studio-pane-support';
import type { MediaAsset, StudioApi } from './studio-support';

type StudioMediaUrls = ReturnType<typeof useStudioMediaUrls>;

/** The record without keys `keep` rejects; the same object when nothing is dropped. */
export function retainRecordKeys<T>(record: Record<string, T>, keep: (key: string) => boolean): Record<string, T> {
  const kept = Object.entries(record).filter(([key]) => keep(key));
  return kept.length === Object.keys(record).length ? record : Object.fromEntries(kept);
}

export function useStudioThumbnailState() {
  const [thumbs, setThumbs] = useState<Record<string, string>>({});
  const [failedThumbs, setFailedThumbs] = useState<Record<string, boolean>>({});
  const failedThumbsRef = useRef<Record<string, boolean>>({});
  // A cold local rendition may take longer than the tile's stall threshold.
  // Start the renderer fallback without invalidating the still-live direct
  // request: dropping that URL produced an empty frame until fallback landed.
  const [thumbFallbacks, setThumbFallbacks] = useState<Record<string, true>>({});
  const [durations, setDurations] = useState<Record<string, number>>({});
  const [ratios, rememberRatio] = useStudioThumbRatios();
  // Mirror of the thumbnail cache: the hydration loop reads it without taking
  // a state dependency, so a landed thumbnail never restarts the loop.
  const thumbsRef = useRef<Record<string, string>>({});
  const loadedThumbsRef = useRef<Record<string, boolean>>({});
  const reset = useCallback(() => {
    failedThumbsRef.current = {};
    setFailedThumbs({});
    setThumbFallbacks({});
  }, []);
  /** Thumbnails, durations and failures belong to the assets still on the board. */
  const retain = useCallback((ids: ReadonlySet<string>) => {
    const keep = (key: string) => ids.has(key);
    thumbsRef.current = retainRecordKeys(thumbsRef.current, keep);
    failedThumbsRef.current = retainRecordKeys(failedThumbsRef.current, keep);
    loadedThumbsRef.current = retainRecordKeys(loadedThumbsRef.current, keep);
    setThumbs((current) => retainRecordKeys(current, keep));
    setFailedThumbs((current) => retainRecordKeys(current, keep));
    setThumbFallbacks((current) => retainRecordKeys(current, keep));
    setDurations((current) => retainRecordKeys(current, keep));
  }, []);
  return {
    thumbs,
    failedThumbs,
    durations,
    ratios,
    reset,
    retain,
    /** Whether a work's thumbnail has been shown before: a tile drawn again needs no spinner. */
    wasLoaded: (assetId: string) => Boolean(loadedThumbsRef.current[assetId]),
    /** A tile's thumbnail decoded: its frame ratio is now known. */
    onLoad(asset: MediaAsset) {
      loadedThumbsRef.current[asset.id] = true;
      rememberRatio(asset);
    },
    /** A tile's direct thumbnail stalled: start the renderer fallback beside it. */
    onStall(assetId: string) {
      setThumbFallbacks((current) => (current[assetId] ? current : { ...current, [assetId]: true }));
    },
    hydration: {
      failedThumbsRef,
      loadedThumbsRef,
      thumbsRef,
      thumbFallbacks,
      setDurations,
      setFailedThumbs,
      setThumbs,
    },
  };
}

/** The hydration loop over the visible tiles, once the media lane is known.
 *  Reading the cache through a ref keeps it from restarting on every landed
 *  thumbnail (each restart re-rendered the whole grid). */
export function useStudioThumbnailHydration({
  state,
  active,
  api,
  assetUrl,
  captureVideoPoster,
  laneReady,
  localTransport,
  visibleAssets,
}: {
  state: ReturnType<typeof useStudioThumbnailState>['hydration'];
  active: boolean;
  api: StudioApi;
  assetUrl: StudioMediaUrls['assetUrl'];
  captureVideoPoster: typeof posterFromVideo;
  laneReady: StudioMediaUrls['laneReady'];
  localTransport: StudioMediaUrls['localTransport'];
  visibleAssets: MediaAsset[];
}): void {
  const { thumbFallbacks, failedThumbsRef, setFailedThumbs } = state;
  // A read that failed with the link, or timed out under it, is asked again once the PC can be reached; reads under way go on.
  const [returned, setReturned] = useState(0);
  useEffect(() => {
    if (!active || localTransport) return undefined;
    return subscribeRemoteReturn(() => {
      if (!Object.keys(failedThumbsRef.current).length) return;
      failedThumbsRef.current = {};
      setFailedThumbs({});
      setReturned((count) => count + 1);
    });
  }, [active, localTransport, failedThumbsRef, setFailedThumbs]);
  // biome-ignore lint/correctness/useExhaustiveDependencies: the refs and setters in `state` are stable; the fallbacks and the PC's return restart the loop
  useEffect(() => {
    if (!active || laneReady === null) return undefined;
    return startStudioThumbnailHydration({
      api,
      assetUrl,
      captureVideoPoster,
      localTransport,
      visibleAssets,
      ...state,
    });
  }, [active, api, assetUrl, captureVideoPoster, laneReady, localTransport, returned, thumbFallbacks, visibleAssets]);
}
