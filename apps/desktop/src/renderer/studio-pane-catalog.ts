// The Studio pane's (StudioView.tsx) provider lanes: the lane catalog, the
// pane's load (gallery and catalog, each committing on arrival), and which
// kind, lane and model the composer runs on.
import { type Dispatch, type SetStateAction, useCallback, useEffect, useMemo, useRef, useState } from 'react';
import { CONNECTORS_CHANGED_EVENT } from './connector-connect';
import { reportStudioLoadStage } from './renderer-load-metrics';
import {
  laneSpec,
  listMediaLanes,
  MEDIA_CATALOG_POLL_MS,
  MEDIA_KINDS,
  type MediaAsset,
  type MediaKind,
  type MediaLane,
  resolveStudioModel,
  type StudioApi,
} from './studio-support';
import { rawNotice, type ScreenNotice, screenNoticeText } from './ErrorNotice';
import { onStudioNote, studioStandsAlone, tellStudioWindows } from './studio-windows';

// Connectors are connected in the main window, where the Studio may not stand.
let toldByAnother = false;
if (typeof window !== 'undefined') {
  window.addEventListener(CONNECTORS_CHANGED_EVENT, () => {
    if (!toldByAnother) tellStudioWindows({ type: 'connectors' });
  });
}
onStudioNote('connectors', () => {
  toldByAnother = true;
  window.dispatchEvent(new Event(CONNECTORS_CHANGED_EVENT));
  toldByAnother = false;
});

/** The lanes' catalog failures as one pane error ('' when none failed). */
function catalogErrorsText(lanes: readonly MediaLane[]): string {
  return lanes
    .map((lane) => lane.catalogError)
    .filter(Boolean)
    .join('\n');
}

/** A slow gateway catalog (NanoGPT) answers `catalogPending`; it is asked again until it lands or fails. */
export function useStudioLaneCatalog(
  api: StudioApi,
  active: boolean,
  setError: Dispatch<SetStateAction<ScreenNotice>>
) {
  const [lanes, setLanes] = useState<MediaLane[]>([]);
  const loadSeqRef = useRef(0);
  const lastCatalogErrorRef = useRef('');
  const loadLanes = useCallback(async () => {
    const seq = ++loadSeqRef.current;
    let next: MediaLane[];
    try {
      next = await listMediaLanes(api);
    } catch (reason) {
      if (seq !== loadSeqRef.current) {
        if (lastCatalogErrorRef.current) throw new Error(lastCatalogErrorRef.current);
        return;
      }
      throw reason;
    }
    if (seq !== loadSeqRef.current) {
      if (lastCatalogErrorRef.current) throw new Error(lastCatalogErrorRef.current);
      return;
    }
    setLanes(next);
    const errors = catalogErrorsText(next);
    const previousError = lastCatalogErrorRef.current;
    lastCatalogErrorRef.current = errors;
    if (errors) throw new Error(errors);
    if (previousError) {
      setError((current) => (screenNoticeText(current) === previousError ? '' : current));
    }
  }, [api, setError]);
  const catalogPending = lanes.some((entry) => entry.catalogPending);
  // biome-ignore lint/correctness/useExhaustiveDependencies: every new lane list re-arms the poll while a catalog is still pending
  useEffect(() => {
    if (!active || !catalogPending) return undefined;
    const timer = window.setTimeout(() => {
      void loadLanes().catch((reason) => setError(rawNotice(reason)));
    }, MEDIA_CATALOG_POLL_MS);
    return () => window.clearTimeout(timer);
  }, [active, catalogPending, lanes, loadLanes]);
  // A connector lane (Dreamina) opens or closes with its connection.
  useEffect(() => {
    const reload = () => void loadLanes().catch((reason) => setError(rawNotice(reason)));
    window.addEventListener(CONNECTORS_CHANGED_EVENT, reload);
    // Providers are signed in to in the main window: a Studio of its own looks again as the user comes back to it.
    const alone = studioStandsAlone();
    if (alone) window.addEventListener('focus', reload);
    return () => {
      window.removeEventListener(CONNECTORS_CHANGED_EVENT, reload);
      if (alone) window.removeEventListener('focus', reload);
    };
  }, [loadLanes, setError]);
  return { lanes, loadLanes, catalogErrorText: catalogErrorsText(lanes) };
}

/** What the pane loads: the gallery's works and the lanes' model catalogs. */
export type StudioLoadPart = 'gallery' | 'models';
const STUDIO_LOAD_PARTS: readonly StudioLoadPart[] = ['gallery', 'models'];

export function useStudioLoad({
  active,
  refreshAssetKind,
  loadLanes,
  resetThumbnails,
  setError,
  ensureMetricToken,
}: {
  active: boolean;
  refreshAssetKind(kind: MediaKind): Promise<MediaAsset[]>;
  loadLanes(): Promise<void>;
  /** A thumbnail failure is terminal for one pass, not for the pane. */
  resetThumbnails(): void;
  setError(error: ScreenNotice): void;
  ensureMetricToken(): number;
}) {
  const [loading, setLoading] = useState(true);
  const [gallerySettled, setGallerySettled] = useState(false);
  const [catalogSettled, setCatalogSettled] = useState(false);
  // The notice the last load raised and what failed in it, so Retry loads only that again.
  const [failure, setFailure] = useState<{ notice: ScreenNotice; parts: StudioLoadPart[] } | null>(null);
  const load = useCallback(
    async (metricToken?: number, parts: readonly StudioLoadPart[] = STUDIO_LOAD_PARTS) => {
      const loadGallery = () => {
        resetThumbnails();
        return Promise.all(MEDIA_KINDS.map((assetKind) => refreshAssetKind(assetKind)))
          .then((pages) => {
            const count = pages.reduce((total, rows) => total + rows.length, 0);
            reportStudioLoadStage('assets', `count=${count}`, false, metricToken);
          })
          .finally(() => setGallerySettled(true));
      };
      let catalogSuperseded = false;
      const onConnectorChange = () => {
        catalogSuperseded = true;
      };
      window.addEventListener(CONNECTORS_CHANGED_EVENT, onConnectorChange);
      try {
        const gallery = parts.includes('gallery') ? loadGallery() : Promise.resolve();
        const catalog = parts.includes('models')
          ? loadLanes().finally(() => setCatalogSettled(true))
          : Promise.resolve();
        const settled = await Promise.allSettled([gallery, catalog]);
        const effective = settled.map((result, index) =>
          index === 1 && catalogSuperseded ? ({ status: 'fulfilled', value: undefined } as const) : result
        );
        const failedParts = STUDIO_LOAD_PARTS.filter((_, index) => effective[index].status === 'rejected');
        const failed = effective.find((result): result is PromiseRejectedResult => result.status === 'rejected');
        const notice = failed ? rawNotice(failed.reason) : '';
        setFailure(failedParts.length ? { notice, parts: failedParts } : null);
        if (!catalogSuperseded || failedParts.length > 0) setError(notice);
        setLoading(false);
      } finally {
        window.removeEventListener(CONNECTORS_CHANGED_EVENT, onConnectorChange);
      }
    },
    [loadLanes, refreshAssetKind, resetThumbnails, setError]
  );
  // biome-ignore lint/correctness/useExhaustiveDependencies: the metric token is taken per entry, not a dependency
  useEffect(() => {
    if (active) {
      const metricToken = ensureMetricToken();
      void load(metricToken);
    }
  }, [active, load]);
  return {
    loading,
    gallerySettled,
    catalogSettled,
    failure,
    /** Loads `parts` again, every part by default. */
    retry(parts: readonly StudioLoadPart[] = STUDIO_LOAD_PARTS) {
      setLoading(true);
      void load(undefined, parts);
    },
  };
}

export function useStudioLaneChoice({
  lanes,
  kind,
  setKind,
  laneId,
  model,
}: {
  lanes: readonly MediaLane[];
  kind: MediaKind;
  setKind(kind: MediaKind): void;
  laneId: string;
  model: string;
}) {
  const available = useMemo(
    () => lanes.filter((lane) => lane.authenticated && lane.kinds.includes(kind)),
    [lanes, kind]
  );
  // Which kinds have ANY authenticated lane: the toggle only offers what the
  // signed-in providers can actually produce (and hides entirely for one).
  const kindsOffered = useMemo(
    () => MEDIA_KINDS.filter((entry) => lanes.some((lane) => lane.authenticated && lane.kinds.includes(entry))),
    [lanes]
  );
  const kindPending = useMemo(
    () => lanes.some((entry) => entry.authenticated && entry.catalogPending && entry.supportedKinds?.includes(kind)),
    [kind, lanes]
  );
  // biome-ignore lint/correctness/useExhaustiveDependencies: setKind is a state setter
  useEffect(() => {
    if (kindsOffered.length && !kindsOffered.includes(kind) && !kindPending) setKind(kindsOffered[0]);
  }, [kind, kindPending, kindsOffered]);
  const lanePending = useMemo(
    () =>
      Boolean(
        laneId &&
          lanes.some(
            (entry) =>
              entry.id === laneId && entry.authenticated && entry.catalogPending && entry.supportedKinds?.includes(kind)
          )
      ),
    [kind, laneId, lanes]
  );
  const lane = useMemo(
    () => (laneId ? available.find((entry) => entry.id === laneId) || null : null),
    [available, laneId]
  );
  const spec = laneSpec(lane, kind);
  return { available, kindsOffered, lane, lanePending, spec, activeModel: resolveStudioModel(spec, model) };
}
