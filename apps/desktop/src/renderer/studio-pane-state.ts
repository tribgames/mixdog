// The Studio pane's own state groups (StudioView.tsx): the composer draft that
// survives restarts, the open detail viewer, and the gallery grid's width and
// entry motion.
import { type RefObject, useCallback, useEffect, useLayoutEffect, useRef, useState } from 'react';
import { useMobileBack } from './mobile-back';
import { readStudioDraftMetadata, type StudioKindRoute, writeStudioDraftMetadata } from './studio-draft-cache';
import { useStudioDetailKeyboardNav } from './studio-pane-detail-nav';
import { useStudioGridWidth } from './studio-pane-geometry';
import {
  DEFAULT_STUDIO_OPTIONS,
  STUDIO_GRID_MAX_WIDTH,
  type MediaAsset,
  type MediaKind,
  type StudioOptions,
} from './studio-support';

/** The composer draft — mode, per-kind lane and model, options, prompt — restored from
 *  the last session and saved while the pane is active. */
export function useStudioDraft(active: boolean) {
  const [restoredDraft] = useState(() => readStudioDraftMetadata());
  const [route, setRoute] = useState<{
    kind: MediaKind;
    routes: Partial<Record<MediaKind, StudioKindRoute>>;
  }>(() => {
    const kind = restoredDraft?.kind || 'image';
    const routes: Partial<Record<MediaKind, StudioKindRoute>> = { ...(restoredDraft?.routes ?? {}) };
    if (restoredDraft && (restoredDraft.laneId || restoredDraft.model) && !routes[kind]) {
      routes[kind] = { laneId: restoredDraft.laneId, model: restoredDraft.model };
    }
    return { kind, routes };
  });
  const kind = route.kind;
  const laneId = route.routes[kind]?.laneId ?? '';
  const model = route.routes[kind]?.model ?? '';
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
    ...(restoredDraft?.options || {}),
  }));
  const [prompt, setPrompt] = useState(restoredDraft?.prompt || '');
  useEffect(() => {
    if (!active) return;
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
  ownsPage: boolean
) {
  const [selected, setSelected] = useState<MediaAsset | null>(null);
  // ABB: the media detail viewer closes on hardware back.
  useMobileBack(Boolean(selected), () => setSelected(null));
  useStudioDetailKeyboardNav(selected, visibleAssets, setSelected, paneRef, ownsPage);
  // Compact detail sheet: the prompt is clamped to two lines and expands on tap.
  const [promptOpen, setPromptOpen] = useState(false);
  // ABB: an expanded prompt folds before the detail itself closes.
  useMobileBack(Boolean(selected) && promptOpen, () => setPromptOpen(false));
  // A newly opened asset starts with its prompt collapsed again.
  // biome-ignore lint/correctness/useExhaustiveDependencies: the collapse must rerun when the opened asset id changes, though the effect body reads no dependency
  useEffect(() => {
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

/** The gallery grid's measured width, and whether its tiles may animate yet:
 *  the entry frame paints at settled geometry, without motion. */
export function useStudioGridMotion(active: boolean, gridRef: RefObject<HTMLDivElement | null>) {
  const [gridWidth, setGridWidth] = useState(STUDIO_GRID_MAX_WIDTH);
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
  useStudioGridWidth(active, gridRef, gridMotionFrame, setGridMotionReady, setGridWidth);
  return { gridWidth, gridMotionReady };
}
