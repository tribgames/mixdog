// The Studio pane's own state groups (StudioView.tsx): the composer draft that
// survives restarts, the open detail viewer, and the gallery grid's width and
// entry motion.
import { type RefObject, useCallback, useEffect, useLayoutEffect, useRef, useState } from 'react';
import { useMobileBack } from './mobile-back';
import { recordOrNull as record } from './record-utils';
import {
  readStudioDraftMetadata,
  readStudioRoutePreference,
  type StudioKindRoute,
  writeStudioDraftMetadata,
  writeStudioRoutePreference,
} from './studio-draft-cache';
import { useStudioDetailKeyboardNav } from './studio-pane-detail-nav';
import { useStudioGridWidth } from './studio-pane-geometry';
import { STUDIO_GRID_MAX_WIDTH } from './studio-gallery-layout';
import {
  callCapability,
  DEFAULT_STUDIO_OPTIONS,
  MEDIA_KINDS,
  type MediaAsset,
  type MediaKind,
  type StudioApi,
  type StudioOptions,
} from './studio-support';

/** The draft another window's pane had. */
export type StudioArrivedDraft = {
  kind: MediaKind;
  routes: Partial<Record<MediaKind, StudioKindRoute>>;
  options: StudioOptions;
  prompt: string;
};

/** The composer draft — mode, per-kind lane and model, options, prompt — restored from
 *  the last session and saved while the pane is active. */
export function useStudioDraft(
  active: boolean,
  api?: StudioApi,
  arrived: StudioArrivedDraft | null = null,
  /** The stored draft is what another load of the pane was left with, the choice made last. */
  resumes = false
) {
  const [restoredDraft] = useState(() => (arrived ? null : readStudioDraftMetadata()));
  const [route, setRoute] = useState<{
    kind: MediaKind;
    routes: Partial<Record<MediaKind, StudioKindRoute>>;
  }>(() => {
    if (arrived) return { kind: arrived.kind, routes: arrived.routes };
    const restoredRoute = readStudioRoutePreference();
    const draftRoutes: Partial<Record<MediaKind, StudioKindRoute>> = { ...(restoredDraft?.routes ?? {}) };
    if (restoredDraft && (restoredDraft.laneId || restoredDraft.model) && !draftRoutes[restoredDraft.kind]) {
      draftRoutes[restoredDraft.kind] = { laneId: restoredDraft.laneId, model: restoredDraft.model };
    }
    const routes: Partial<Record<MediaKind, StudioKindRoute>> = {
      ...draftRoutes,
      ...(restoredRoute?.routes ?? {}),
    };
    const kind = restoredRoute?.kind ?? restoredDraft?.kind ?? 'image';
    return { kind, routes };
  });
  const kind = route.kind;
  const laneId = route.routes[kind]?.laneId ?? '';
  const model = route.routes[kind]?.model ?? '';
  const hydratedDefaultsForApi = useRef<StudioApi | null>(null);
  // What came from another window is the choice made last: only a default changed after that replaces it.
  const keepsChoice = useRef(arrived !== null || resumes);
  const lastCoreDefaults = useRef<Partial<Record<MediaKind, StudioKindRoute>>>({});
  useEffect(() => {
    if (!active || !api) return;
    const firstHydration = hydratedDefaultsForApi.current !== api;
    let cancelled = false;
    void Promise.all(
      MEDIA_KINDS.map(async (entry) => {
        try {
          const value = await callCapability(api, 'getMediaDefault', [entry]);
          const raw = record(value);
          const lane = typeof raw?.lane === 'string' ? raw.lane.trim() : '';
          const modelName = typeof raw?.model === 'string' ? raw.model.trim() : '';
          return lane ? ([entry, { laneId: lane, model: modelName }] as const) : null;
        } catch {
          return null;
        }
      })
    ).then((results) => {
      if (cancelled) return;
      hydratedDefaultsForApi.current = api;
      const updates: Array<readonly [MediaKind, StudioKindRoute]> = [];
      for (const item of results) {
        if (!item) continue;
        const [entry, saved] = item;
        const prev = lastCoreDefaults.current[entry];
        const changed = !prev || prev.laneId !== saved.laneId || prev.model !== saved.model;
        lastCoreDefaults.current[entry] = saved;
        if (firstHydration || changed) updates.push([entry, saved]);
      }
      if (keepsChoice.current) {
        keepsChoice.current = false;
        return;
      }
      if (!updates.length) return;
      setRoute((current) => {
        let changed = false;
        const nextRoutes = { ...current.routes };
        for (const [entry, saved] of updates) {
          const existing = nextRoutes[entry];
          if (existing?.laneId !== saved.laneId || existing?.model !== saved.model) {
            nextRoutes[entry] = saved;
            changed = true;
          }
        }
        return changed ? { ...current, routes: nextRoutes } : current;
      });
    });
    return () => {
      cancelled = true;
    };
  }, [active, api]);
  const setKind = useCallback((next: MediaKind) => {
    setRoute((current) => (current.kind === next ? current : { ...current, kind: next }));
  }, []);
  const setLaneId = useCallback((nextLaneId: string) => {
    setRoute((current) => {
      const entry = current.routes[current.kind];
      if (entry?.laneId === nextLaneId) return current;
      return {
        ...current,
        routes: {
          ...current.routes,
          [current.kind]: { laneId: nextLaneId, model: entry?.model ?? '' },
        },
      };
    });
  }, []);
  const setModel = useCallback((nextModel: string) => {
    setRoute((current) => {
      const entry = current.routes[current.kind];
      if (entry?.model === nextModel) return current;
      return {
        ...current,
        routes: {
          ...current.routes,
          [current.kind]: { laneId: entry?.laneId ?? '', model: nextModel },
        },
      };
    });
  }, []);
  const setRoutes = useCallback((nextRoutes: Partial<Record<MediaKind, StudioKindRoute>>) => {
    setRoute((current) => ({ ...current, routes: { ...nextRoutes } }));
  }, []);
  const [options, setOptions] = useState<StudioOptions>(() => ({
    ...DEFAULT_STUDIO_OPTIONS,
    ...((arrived ?? restoredDraft)?.options || {}),
  }));
  const [prompt, setPrompt] = useState((arrived ?? restoredDraft)?.prompt || '');
  useEffect(() => {
    if (!active) return;
    writeStudioRoutePreference({ kind, routes: route.routes });
    writeStudioDraftMetadata({ kind, laneId, model, routes: route.routes, options, prompt });
  }, [active, kind, laneId, model, options, prompt, route.routes]);
  return {
    kind,
    setKind,
    laneId,
    setLaneId,
    model,
    setModel,
    routes: route.routes,
    setRoutes,
    options,
    setOptions,
    prompt,
    setPrompt,
  };
}

/** The media detail viewer: the opened asset, arrow-key paging, and its
 *  prompt, clamped to two lines until tapped. `paneRef` and `ownsPage` (this
 *  pane is shown and focused) decide which Escape is the viewer's. */
export function useStudioDetailView(
  visibleAssets: readonly MediaAsset[],
  paneRef: RefObject<HTMLElement | null>,
  ownsPage: boolean,
  arrived: { selected: MediaAsset | null; promptOpen: boolean } | null = null
) {
  const [selected, setSelected] = useState<MediaAsset | null>(arrived?.selected ?? null);
  // ABB: the media detail viewer closes on hardware back.
  useMobileBack(Boolean(selected), () => setSelected(null));
  useStudioDetailKeyboardNav(selected, visibleAssets, setSelected, paneRef, ownsPage);
  // Compact detail sheet: the prompt is clamped to two lines and expands on tap.
  const [promptOpen, setPromptOpen] = useState(arrived?.promptOpen ?? false);
  const promptOf = useRef(selected?.id);
  // ABB: an expanded prompt folds before the detail itself closes.
  useMobileBack(Boolean(selected) && promptOpen, () => setPromptOpen(false));
  // A newly opened asset starts with its prompt collapsed again.
  useEffect(() => {
    if (promptOf.current === selected?.id) return;
    promptOf.current = selected?.id;
    setPromptOpen(false);
  }, [selected?.id]);
  return {
    selected,
    setSelected,
    promptOpen,
    togglePrompt: () => setPromptOpen((current) => !current),
    openDetail(asset: MediaAsset) {
      setPromptOpen(false);
      setSelected(asset);
    },
  };
}

/** The gallery grid's width, whether it is measured (it has a box), and whether its tiles may animate yet:
 *  the entry frame paints at settled geometry, without motion. */
export function useStudioGridMotion(active: boolean, gridRef: RefObject<HTMLDivElement | null>) {
  const [measuredWidth, setMeasuredWidth] = useState(0);
  const gridMotionFrame = useRef<number | null>(null);
  const [gridMotionReady, setGridMotionReady] = useState(false);
  useEffect(
    () => () => {
      if (gridMotionFrame.current !== null) window.cancelAnimationFrame(gridMotionFrame.current);
    },
    []
  );
  // The next Studio entry must paint directly at its settled geometry.
  useLayoutEffect(() => {
    if (!active) setGridMotionReady(false);
  }, [active]);
  useStudioGridWidth(active, gridRef, gridMotionFrame, setGridMotionReady, setMeasuredWidth);
  return { gridWidth: measuredWidth || STUDIO_GRID_MAX_WIDTH, gridMeasured: measuredWidth > 0, gridMotionReady };
}
