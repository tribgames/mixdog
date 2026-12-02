// The Studio pane's status over time (StudioView.tsx): the heartbeat while a
// job runs, and the one ready report once its surface is settled.
import { useEffect, useState } from 'react';
import { reportStudioLoadStage } from './renderer-load-metrics';
import type { MediaKind } from './studio-support';

/** The pending tiles print an elapsed clock, so the pane needs a heartbeat
 *  while a job runs (polling alone updates it only every 1.5s, which read as
 *  a stalled timer). */
export function useStudioJobClock(active: boolean, generating: boolean): void {
  const [, setProgressTick] = useState(0);
  useEffect(() => {
    if (!active || !generating) return undefined;
    const timer = window.setInterval(() => setProgressTick((value) => value + 1), 500);
    return () => window.clearInterval(timer);
  }, [active, generating]);
}

/** The composer shows the model and the options a run would send from its first frame, so only the loads are
 *  waited for. */
export function useStudioReadyReport({
  active,
  gridMotionReady,
  gallerySettled,
  catalogSettled,
  kindsOffered,
  kind,
  bootMetricToken,
  onReady,
}: {
  active: boolean;
  gridMotionReady: boolean;
  gallerySettled: boolean;
  catalogSettled: boolean;
  kindsOffered: readonly MediaKind[];
  kind: MediaKind;
  bootMetricToken: number;
  /** Read when ready (a ref: the caller's callback changes every render). */
  onReady: { current?: () => void };
}): void {
  const kindSettled = kindsOffered.length === 0 || kindsOffered.includes(kind);
  const studioSurfaceReady = active && gridMotionReady && gallerySettled && catalogSettled && kindSettled;
  // biome-ignore lint/correctness/useExhaustiveDependencies: onReady is a ref
  useEffect(() => {
    if (!studioSurfaceReady) return;
    reportStudioLoadStage('shell', '', false, bootMetricToken);
    reportStudioLoadStage('interactive', '', true, bootMetricToken);
    onReady.current?.();
  }, [bootMetricToken, studioSurfaceReady]);
}
