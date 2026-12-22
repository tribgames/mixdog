import { useCallback, useEffect, useMemo, useRef, useState } from 'react';

import { subscribeRemoteReturn } from './remote-connection-state';
import { useMediaSessionEpoch } from './remote-file-preview';
import { mediaTransportIsLocal, mediaUrl, mediaVariantKey, probeMediaLane, type StudioApi } from './studio-support';

/** Any asset id: the URL it is given changes exactly when the lane's session, route or credential does. */
const LANE_SAMPLE_ASSET = 'lane';

export function useStudioMediaUrls(api: StudioApi, active: boolean) {
  const localTransport = useMemo(() => mediaTransportIsLocal(), []);
  const [laneReady, setLaneReady] = useState<boolean | null>(localTransport ? true : null);
  const [urlBroken, setUrlBroken] = useState<Record<string, boolean>>({});
  const urlBrokenRef = useRef<Record<string, boolean>>({});
  const failCounts = useRef<Record<string, number>>({});
  const probing = useRef(false);
  // Bumped when the PC can be reached again and something here failed meanwhile; a healthy lane is left alone.
  const [returned, setReturned] = useState(0);
  const laneReadyRef = useRef(laneReady);
  laneReadyRef.current = laneReady;
  useEffect(() => {
    if (localTransport) return undefined;
    return subscribeRemoteReturn(() => {
      if (laneReadyRef.current === false || Object.keys(urlBrokenRef.current).length) setReturned((count) => count + 1);
    });
  }, [localTransport]);
  // A lane URL names the media session it was made on: a new session (a reconnect) makes every URL again, and what failed while the
  // last one ended is tried again on the new one. A resumed session, or a media-session notice that left the URLs as they were (the
  // page's return), makes nothing again: a URL an asset would get is the lane's identity.
  const mediaSession = useMediaSessionEpoch();
  // biome-ignore lint/correctness/useExhaustiveDependencies: a media-session notice or the PC's return is when the lane may have changed.
  const lane = useMemo(() => mediaUrl(api, LANE_SAMPLE_ASSET, 'thumb'), [api, mediaSession, returned]);

  // biome-ignore lint/correctness/useExhaustiveDependencies: a new lane only makes the URLs again.
  const assetUrl = useCallback(
    (assetId: string, variant: string): string =>
      laneReady === true && !urlBroken[mediaVariantKey(assetId, variant)] ? mediaUrl(api, assetId, variant) : '',
    [api, laneReady, urlBroken, lane]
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

  // biome-ignore lint/correctness/useExhaustiveDependencies: a new lane probes again, and so does the PC's return after a failure.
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
  }, [active, api, localTransport, lane, returned]);

  return { assetUrl, laneReady, localTransport, markUrlBroken };
}
