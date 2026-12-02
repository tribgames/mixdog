import {
  type ComponentProps,
  type DragEvent,
  type UIEvent,
  useCallback,
  useEffect,
  useLayoutEffect,
  useMemo,
  useRef,
  useState,
} from 'react';
import {
  type StudioDragSource,
  type StudioDropFit,
  StudioSlotsProvider,
  studioDragInputs,
  studioSlotHolding,
  useStudioDragHub,
} from './studio-attach-drag';
import { t } from './i18n';
import { useForegroundMedia } from './media-lifecycle';
import { isMobileDeviceSurface, isMobileRemoteSurface, isPhoneSurfaceMarked } from './mobile-surface';
import { rawNotice, type ScreenNotice, screenNoticeText } from './ErrorNotice';
import { openConnectorsTab } from './connector-connect';
import { openProviderSettings } from './open-provider-settings-event';
import {
  type StudioNotice,
  StudioNoticeLine,
  studioMissingText,
  studioNoProviderText,
  studioNoticeText,
  studioSpendNotice,
} from './studio-composer-notice';
import { StudioCleanupBar, StudioSelectionBar } from './studio-cleanup';
import { ensureStudioLoad, reportStudioLoadStage } from './renderer-load-metrics';
import type { StudioReferenceStore } from './studio-draft-cache';
import {
  EMPTY_STUDIO_ATTACHMENTS,
  laneSpec,
  type MediaAsset,
  modelControls,
  posterFromVideo,
  requestOptions,
  studioAllAttachments,
  studioEditEngine,
  studioEditEngines,
  studioEditLabel,
  studioFitAttachments,
  studioKeptCount,
  studioMergeAttachments,
  studioPickWay,
  studioReworkLabel,
  studioShownAttachments,
  studioShowsClip,
  studioShowsPicture,
  studioSlotClearKept,
  studioSlotMove,
  studioSlotRemove,
  studioTargetRowHeight,
  studioVideoWay,
  studioVideoWays,
  studioWayFor,
  studioWayReworks,
  studioWayRoom,
  type StudioApi,
  type StudioAttachments,
  type StudioClip,
  type StudioEdit,
  type StudioSavedSlots,
  type StudioInput,
  type StudioSlotContext,
  type StudioSlotTarget,
} from './studio-support';
import type { StudioKeptItem, StudioWayChoice } from './studio-reference-ways';
import type { ScmContextMenuItem } from './ScmContextMenu';
import type { AttachmentOpenFile } from './attachment-context-menu';
import { StudioAreaEditor } from './studio-area-editor';
import { useStudioPrice } from './studio-price';
import { useDreaminaConnector } from './dreamina-connector';
import { useSessionRailSlot } from './session-rail-layout';
import { StudioRail } from './studio-rail';
import type { StudioModelEntry } from './StudioRouteMenu';
import { useStudioDetailView, useStudioDraft, useStudioGridMotion } from './studio-pane-state';
import { StudioComposer } from './studio-composer';
import { StudioGallery } from './studio-gallery';
import { StudioDetailViewer } from './studio-media-components';
import {
  useStudioAssetGallery,
  useStudioMediaJobs,
  useStudioMediaUrls,
  type StudioMediaJob,
  type StudioReference,
} from './studio-media-state';
import { useStudioBoardSync } from './studio-pane-boards';
import { useStudioPanelRegistration } from './studio-panel-bridge';
import { promptAction } from './app-confirm';
import {
  createStudioBoard,
  moveStudioAssets,
  openStudioBoard,
  refreshStudioBoards,
  useStudioBoards,
  useStudioBoardsWatch,
} from './studio-boards';
import { SurfaceActiveContext, useSurfaceActive } from './surface-activity';
import { shouldFocusSurfaceInput, touchPrimaryPointer } from './surface-input-focus';
import { EAGER_THUMB_COUNT, mediaFile, TILE_SIZES, studioRouteRows, studioWayLabel } from './studio-pane-support';
import { type StudioLoadPart, useStudioLaneCatalog, useStudioLaneChoice, useStudioLoad } from './studio-pane-catalog';
import { useStudioDetailPaging } from './studio-pane-detail';
import { useStudioJobClock, useStudioReadyReport } from './studio-pane-status';
import { retainRecordKeys, useStudioThumbnailHydration, useStudioThumbnailState } from './studio-pane-thumbnails';
import { StudioHeader, studioDropHandlers } from './studio-pane-chrome';
import { studioModelEntries } from './studio-pane-models';
import { useStudioTileSize } from './studio-pane-persisted';
import { studioPreviewFor, useStudioSelectedPreview } from './studio-pane-preview';
import {
  createStudioAssetActions,
  deleteStudioAsset,
  useStudioCompletedJobRequests,
  useStudioDeferredDeletes,
} from './studio-pane-asset-actions';
import { type StudioDraftSnapshot, useStudioAssetPictureIndex, useStudioAssetRoutes } from './studio-pane-asset-routes';
import { useStudioPaneObserver } from './studio-pane-geometry';
import { createStudioMediaActions } from './studio-pane-media-actions';
import { type StudioRecentItem, useStudioDraftReferences } from './studio-pane-references';
import { createStudioGenerationActions, readStudioReference } from './studio-pane-generation';
import { useComposerNotice } from './use-composer-notice';
import { useStudioGridRows } from './studio-pane-layout';
import { useStudioRouteSync } from './studio-pane-route';
import { useStudioSelection } from './studio-pane-selection';

/** The Studio pane. Parked, it is a hidden surface: the menus and popovers over it close with it. */
export function StudioPane(props: ComponentProps<typeof StudioPaneSurface>) {
  const shown = useSurfaceActive() && props.active !== false;
  return (
    <SurfaceActiveContext.Provider value={shown}>
      <StudioPaneSurface {...props} />
    </SurfaceActiveContext.Provider>
  );
}

function StudioPaneSurface({
  api = window.mixdogDesktop,
  active = true,
  tabKey,
  paneLeafId = '',
  focused = true,
  sidebarOpen = false,
  onToggleSidebar,
  onReady,
  captureVideoPoster = posterFromVideo,
  referenceStore,
  onOpenFile,
}: {
  api?: StudioApi;
  active?: boolean;
  /** This pane's tab key: identifies it for the rail panel and its session rail slot. */
  tabKey?: string;
  /** The pane's leaf: its session panel holds the Studio's settings while open. */
  paneLeafId?: string;
  /** The pane's leaf is the focused one. */
  focused?: boolean;
  sidebarOpen?: boolean;
  onToggleSidebar?: () => void;
  onReady?: () => void;
  captureVideoPoster?: typeof posterFromVideo;
  referenceStore?: StudioReferenceStore;
  /** Opens a staged file in the app's editor, where a picked attachment's preview shows. */
  onOpenFile?: AttachmentOpenFile;
}) {
  const bootMetricToken = ensureStudioLoad();
  reportStudioLoadStage('module', '', false, bootMetricToken);
  const {
    kind,
    setKind,
    laneId,
    setLaneId,
    model,
    setModel,
    routes,
    setRoutes,
    options,
    setOptions,
    prompt,
    setPrompt,
  } = useStudioDraft(active);
  // The open board (shared with the rail panel): the gallery shows only its
  // results and new runs join it; '' is "전체", every result.
  const { boards, openId: boardId, total: allCount, loaded: boardsLoaded } = useStudioBoards(api, active);
  useStudioBoardsWatch(api, active);
  const {
    assets,
    kindTotals,
    loadedTotal,
    loadMoreAssets,
    moveAssets,
    reloadAssetKind,
    removeAsset,
    refreshAssetKind,
    syncAssetKind,
    visibleAssets: galleryAssets,
  } = useStudioAssetGallery(api, kind, boardId);
  const [error, setError] = useState<ScreenNotice>('');
  const recountBoards = () => refreshStudioBoards(api).catch(() => {});
  const deferredDeletes = useStudioDeferredDeletes(async (asset) => {
    try {
      await deleteStudioAsset(api, asset, referenceStore);
      removeAsset(asset);
      await recountBoards();
    } catch (reason) {
      setError(rawNotice(reason));
    }
  });
  const { hiddenIds } = deferredDeletes;
  // A work deleted a moment ago stays out of sight while its Undo is offered, even when a reload brings it back.
  const visibleAssets = useMemo(
    () => (hiddenIds.size ? galleryAssets.filter((asset) => !hiddenIds.has(asset.id)) : galleryAssets),
    [galleryAssets, hiddenIds]
  );
  const studioRootRef = useRef<HTMLDivElement>(null);
  const { selected, setSelected, promptOpen, togglePrompt, openDetail } = useStudioDetailView(
    visibleAssets,
    studioRootRef,
    active && focused
  );
  const thumbnails = useStudioThumbnailState();
  const [copiedAssetId, setCopiedAssetId] = useState('');
  // Tile hover chrome follows the Studio PANE, not the window — a split
  // leaf can be narrow while the window is still wide.
  const [narrowPane, setNarrowPane] = useState(false);
  const [dropping, setDropping] = useState(false);
  // Hover preview: exactly one <video> is mounted at a time (a grid full of
  // live decoders is what took the window down before).
  const [hoverId, setHoverId] = useState('');
  const [fullUrls, setFullUrls] = useState<Record<string, string>>({});
  const [tileSize, updateTileSize] = useStudioTileSize();
  // Pictures, videos and audio clips shared across kinds, models and ways.
  const [attachments, setAttachments] = useState<StudioAttachments<StudioReference>>(() => EMPTY_STUDIO_ATTACHMENTS);
  const fileInput = useRef<HTMLInputElement>(null);
  const { jobs, runningKey, setJobs } = useStudioMediaJobs({
    active,
    api,
    assets,
    referenceStore,
    refreshAssetKind,
    setError,
  });
  // Media bytes ride local IPC on the desktop and the LAN bridge / relay in
  // the web app. Only a local host may fall back to shrinking a full-size
  // asset here; remotely that transfer is exactly the cost being removed.
  const { assetUrl, laneReady, localTransport, markUrlBroken } = useStudioMediaUrls(api, active);
  const mediaForeground = useForegroundMedia(active);
  const gridRef = useRef<HTMLDivElement>(null);
  const resultsRef = useRef<HTMLDivElement>(null);
  const promptRef = useRef<HTMLTextAreaElement>(null);
  const onReadyRef = useRef(onReady);
  onReadyRef.current = onReady;
  const { gridWidth, gridMotionReady } = useStudioGridMotion(active, gridRef);
  const { lanes, loadLanes, catalogErrorText } = useStudioLaneCatalog(api, active, setError);
  // A connector lane (Dreamina) spends the account's credits: its balance shows over the gallery and
  // is read again once the runs that spent it have ended.
  const connectorOffered = lanes.some((entry) => entry.authType === 'connector');
  const dreamina = useDreaminaConnector(active && connectorOffered);
  const refreshDreamina = dreamina.refresh;
  const ranBefore = useRef(false);
  useEffect(() => {
    const running = Boolean(runningKey);
    if (ranBefore.current && !running && active && connectorOffered) void refreshDreamina();
    ranBefore.current = running;
  }, [active, connectorOffered, refreshDreamina, runningKey]);
  const balance = dreamina.status?.connected ? (dreamina.status.account?.credits ?? null) : null;

  useStudioPaneObserver(studioRootRef, setNarrowPane);

  const { loading, gallerySettled, catalogSettled, failure, retry } = useStudioLoad({
    active,
    refreshAssetKind,
    loadLanes,
    resetThumbnails: thumbnails.reset,
    setError,
    ensureMetricToken: ensureStudioLoad,
  });

  useLayoutEffect(() => {
    if (
      !active ||
      touchPrimaryPointer() ||
      isPhoneSurfaceMarked() ||
      isMobileRemoteSurface() ||
      isMobileDeviceSurface()
    ) {
      return;
    }
    promptRef.current?.focus();
  }, [active]);
  useEffect(() => {
    if (!mediaForeground) setHoverId('');
  }, [mediaForeground]);
  // biome-ignore lint/correctness/useExhaustiveDependencies: a board switch is the trigger; the hover belongs to the old board's tile.
  useEffect(() => {
    setHoverId('');
  }, [boardId]);
  const retainThumbnails = thumbnails.retain;
  useEffect(() => {
    retainThumbnails(new Set(assets.map((asset) => asset.id)));
  }, [assets, retainThumbnails]);
  // A hover preview's data URL lives only while its tile is hovered.
  useEffect(() => {
    setFullUrls((current) => retainRecordKeys(current, (id) => id === hoverId));
  }, [hoverId, fullUrls]);
  const { available, kindsOffered, lane, lanePending, spec, activeModel } = useStudioLaneChoice({
    lanes,
    kind,
    setKind,
    laneId,
    model,
  });

  useStudioRouteSync({
    active,
    activeModel,
    api,
    kind,
    lane,
    laneId,
    lanePending,
    model,
    setOptions,
    spec,
  });

  // The picture open in the area editor. While it is open the preview is its picture, whatever the viewer
  // under it shows or whether the viewer is still open (a board switch, a work opened from the panel).
  const [painting, setPainting] = useState<MediaAsset | null>(null);
  const preview = useStudioSelectedPreview(api, assetUrl, laneReady, painting ?? selected, setError);

  useStudioThumbnailHydration({
    state: thumbnails.hydration,
    active,
    api,
    assetUrl,
    captureVideoPoster,
    laneReady,
    localTransport,
    visibleAssets,
  });

  useStudioJobClock(active, Boolean(runningKey));
  // Controls belong to the MODEL: Veo takes 4/6/8s, Grok takes a 1-15s range,
  // Omni takes none — a lane-wide guess would offer rejected values.
  const controls = modelControls(spec, activeModel);
  // A video is made one way at a time; switching kind, model or way keeps every attachment and only
  // re-partitions what fits into the active slots versus what stays kept out of sight.
  const way = studioVideoWay(controls, kind, options);
  const room = studioWayRoom(controls, kind, way);
  const rework = studioWayReworks(controls, way);
  const slotContext: StudioSlotContext = { room, way, rework };
  const slotContextRef = useRef(slotContext);
  slotContextRef.current = slotContext;
  const roomKey = `${kind}|${lane?.id || ''}|${activeModel}|${way}|${rework ? 1 : 0}|${room.image}|${room.video}|${room.audio}|${room.total ?? ''}`;
  const [fittedKey, setFittedKey] = useState(roomKey);
  let currentAttachments = attachments;
  if (fittedKey !== roomKey) {
    currentAttachments = studioFitAttachments(attachments, slotContext);
    setFittedKey(roomKey);
    setAttachments(currentAttachments);
  }
  const applyStateRef = useRef({ attachments: currentAttachments, controls, kind, options });
  applyStateRef.current = { attachments: currentAttachments, controls, kind, options };
  const allHeld = useMemo(() => studioAllAttachments(currentAttachments), [currentAttachments]);
  const shown = useMemo(() => studioShownAttachments(currentAttachments), [currentAttachments]);
  const keptCount = studioKeptCount(currentAttachments);
  const missing = studioMissingText(controls, way, {
    references: currentAttachments.pictures,
    clips: shown.clips,
  });
  // A studio video shows the gallery's still of it.
  const withPoster = useCallback(
    (clip: StudioClip): StudioClip => {
      if (clip.kind !== 'video' || clip.poster || !clip.assetId) return clip;
      const poster = thumbnails.thumbs[clip.assetId] || assetUrl(clip.assetId, 'thumb');
      return poster ? { ...clip, poster } : clip;
    },
    [assetUrl, thumbnails.thumbs]
  );
  const displayClips = useMemo(() => shown.clips.map(withPoster), [shown.clips, withPoster]);
  const hydrateAttachments = useCallback(
    (cachedRefs: StudioReference[], cachedClips: StudioClip[], saved: StudioSavedSlots) => {
      setAttachments((current) =>
        studioMergeAttachments(current, cachedRefs, cachedClips, slotContextRef.current, saved)
      );
    },
    []
  );
  const { showNotice } = useComposerNotice();
  const announceUnsaved = useCallback(
    () => showNotice(t('Large files stay attached for this session, but are not kept after a restart.'), 'info'),
    [showNotice]
  );
  const recentFiles = useStudioDraftReferences(
    active,
    referenceStore,
    allHeld.references,
    allHeld.clips,
    {
      frameLayout: currentAttachments.frameLayout,
      sourceEmptied: currentAttachments.sourceEmptied,
      arranged: currentAttachments.arranged,
    },
    hydrateAttachments,
    announceUnsaved
  );
  // Recent offers what the slots do not show now (a kept item comes back from it), shown as the slots show it.
  const recent = useMemo(
    () =>
      recentFiles.recent.flatMap((entry): StudioRecentItem[] => {
        if (entry.kind === 'image') return studioShowsPicture(currentAttachments, entry.item) ? [] : [entry];
        if (studioShowsClip(currentAttachments, entry.item)) return [];
        return [entry.kind === 'video' ? { kind: 'video', item: withPoster(entry.item) } : entry];
      }),
    [currentAttachments, recentFiles.recent, withPoster]
  );
  const ways = studioVideoWays(controls, kind);
  const wayChoice: StudioWayChoice | null = ways.length
    ? {
        ways: ways.map((id) => ({ id, label: studioWayLabel(controls, id) })),
        way,
        rework,
        minReferences: controls.minReferences ?? 0,
        required: (controls.minReferences ?? 0) > 0,
        onPick: (next) => setOptions((current) => studioPickWay(current, controls, next)),
      }
    : null;

  const price = useStudioPrice({
    api,
    lane,
    kind,
    model: activeModel,
    options: requestOptions(controls, kind, options, shown.references.length),
    prompt,
    references: shown.references,
    clips: shown.clips,
  });

  const {
    addAssetClip,
    addDroppedFiles,
    addFiles,
    addItems,
    cancel,
    dismissJob,
    generate,
    openReference,
    startQueuedRequest,
  } = createStudioGenerationActions({
    activeModel,
    api,
    attachments: currentAttachments,
    boardId,
    captureVideoPoster,
    controls,
    getApplyState: () => applyStateRef.current,
    kind,
    lane,
    options,
    prompt,
    setAttachments,
    setError,
    setJobs,
    setOptions,
    showNotice,
  });
  const pendingAttachTargetRef = useRef<StudioSlotTarget | null>(null);
  const clearAttachCancelRef = useRef<(() => void) | null>(null);
  const clearPendingAttach = useCallback(() => {
    pendingAttachTargetRef.current = null;
    clearAttachCancelRef.current?.();
    clearAttachCancelRef.current = null;
  }, []);
  const openAttach = useCallback(
    (target?: StudioSlotTarget) => {
      clearPendingAttach();
      pendingAttachTargetRef.current = target ?? null;
      const input = fileInput.current;
      if (!input) return;
      const onCancel = () => clearPendingAttach();
      input.addEventListener('cancel', onCancel, { once: true });
      clearAttachCancelRef.current = () => input.removeEventListener('cancel', onCancel);
      input.click();
    },
    [clearPendingAttach]
  );
  const handlePickedFiles = useCallback(
    async (files: FileList | File[]) => {
      const target = pendingAttachTargetRef.current;
      clearPendingAttach();
      await addFiles(files, false, target);
    },
    [addFiles, clearPendingAttach]
  );
  useEffect(() => clearPendingAttach, [clearPendingAttach]);
  const handleSlotMove = useCallback(
    (from: StudioSlotTarget, to: StudioSlotTarget, position: 'before' | 'after' = 'before') => {
      setAttachments((current) => studioSlotMove(current, slotContextRef.current, from, to, position).state);
    },
    []
  );
  const handleSlotRemove = useCallback((target: StudioSlotTarget) => {
    setAttachments((current) => studioSlotRemove(current, slotContextRef.current, target).state);
  }, []);
  const handleClearKept = useCallback(() => {
    setAttachments((current) => studioSlotClearKept(current));
  }, []);
  const handleAddRecent = (entry: StudioRecentItem) => void addItems([entry]);

  const {
    checkedIds,
    cleanUp,
    deselectAll,
    exitSelection,
    selectAll,
    selectFrom,
    selecting,
    setSelecting,
    toggleChecked,
  } = useStudioSelection({
    api,
    boardId,
    kind,
    referenceStore,
    reloadAssetKind,
    selected,
    setError,
    setHoverId,
    setJobs,
    setSelected,
  });

  const { copyPrompt, hoverPreview, openAsset, openAssetFolder, readOriginalMedia, saveAsset } =
    createStudioMediaActions({
      api,
      assetUrl,
      fullUrls,
      localTransport,
      setCopiedAssetId,
      setError,
      setFullUrls,
      setHoverId,
    });

  const draftRef = useRef<StudioDraftSnapshot>({
    kind,
    laneId,
    model,
    routes,
    options,
    prompt,
    attachments: currentAttachments,
  });
  draftRef.current = { kind, laneId, model, routes, options, prompt, attachments: currentAttachments };
  const getDraft = () => draftRef.current;
  const getJobRequest = useStudioCompletedJobRequests(jobs);
  const { pictureBase64ById, rememberPicture } = useStudioAssetPictureIndex();

  const { addAssetReference, regenerate, remove, reusePrompt, startVideoFrom } = createStudioAssetActions({
    addFiles,
    deferredDeletes,
    getDraft,
    getJobRequest,
    jobs,
    lanes,
    promptRef,
    readOriginalMedia,
    referenceStore,
    rememberPicture,
    selected,
    setAttachments,
    setError,
    setHoverId,
    setJobs,
    setKind,
    setLaneId,
    setModel,
    setOptions,
    setPrompt,
    setRoutes,
    setSelected,
    startQueuedRequest,
  });

  useStudioPanelRegistration(tabKey, active, focused, jobs);
  const { boardJobs, boardReading } = useStudioBoardSync({
    active,
    allCount,
    api,
    boardId,
    boards,
    boardsLoaded,
    exitSelection,
    jobs,
    kindTotals,
    loadedTotal,
    moveAssets,
    refreshAssetKind,
    runningKey,
    setError,
    setSelected,
    syncAssetKind,
  });
  const galleryLoading = loading || boardReading;
  const moveToBoard = (asset: MediaAsset, target: string) =>
    void moveStudioAssets(api, [asset.id], target).catch((reason) => setError(rawNotice(reason)));
  /** Names a new board and moves `ids` into it; false when no board was made. */
  const moveToNewBoard = async (ids: readonly string[]): Promise<boolean> => {
    const name = (
      await promptAction(t('New board'), {
        value: '',
        label: t('Board name'),
        maxLength: 120,
        confirmLabel: t('Create'),
      })
    )?.trim();
    if (!name) return false;
    try {
      const board = await createStudioBoard(api, name);
      if (!board) return false;
      await moveStudioAssets(api, ids, board.id);
      return true;
    } catch (reason) {
      setError(rawNotice(reason));
      return false;
    }
  };
  const modelLabelOf = (asset: MediaAsset) => {
    const rework = studioReworkLabel(asset.model);
    if (rework) return rework;
    const label =
      laneSpec(lanes.find((entry) => entry.id === asset.lane) ?? null, asset.kind)?.models.find(
        (entry) => entry.id === asset.model
      )?.label || asset.model;
    return asset.edit ? `${studioEditLabel(asset.edit.id)} · ${label}` : label;
  };
  // Dreamina reworks a finished image or video when it is connected; each rework is a run of its own.
  const connectorLane = lanes.find((entry) => entry.authType === 'connector' && entry.authenticated) ?? null;
  const editAsset = async (asset: MediaAsset, model: string, editOptions: Record<string, string>) => {
    try {
      if (!connectorLane) return;
      // A video is reworked from the studio's own file, sent by its id.
      const sources =
        asset.kind === 'video'
          ? {
              references: [],
              clips: [{ kind: 'video' as const, mime: asset.mime, name: asset.prompt, assetId: asset.id }],
            }
          : { references: [await readStudioReference(mediaFile(asset, await readOriginalMedia(asset)))] };
      setSelected(null);
      setKind(asset.kind);
      await startQueuedRequest({
        lane: connectorLane.id,
        kind: asset.kind,
        model,
        prompt: asset.prompt,
        options: editOptions,
        ...sources,
      });
    } catch (reason) {
      setError(rawNotice(reason));
    }
  };
  // A picture is edited by any signed-in image model that edits: the one picked for edits, else the model
  // in use, else the first.
  const editEngines = useMemo(() => studioEditEngines(lanes), [lanes]);
  const [editEnginePick, setEditEnginePick] = useState('');
  const editEngine = studioEditEngine(editEngines, editEnginePick, { lane: lane?.id || '', model: activeModel });
  const editCreditLimit = editEngine?.connector ? (dreamina.status?.creditLimit ?? null) : null;
  // Only its own picture: while it is still on its way the editor waits, never showing the work paged from.
  const paintingPreview = studioPreviewFor(preview, painting?.id ?? '');
  const paintingUrl = painting ? assetUrl(painting.id, 'display') || paintingPreview.url : '';
  const editImage = async (asset: MediaAsset, edit: Omit<StudioEdit, 'assetId'>) => {
    if (!editEngine) return;
    setPainting(null);
    setSelected(null);
    setKind('image');
    await startQueuedRequest({
      lane: editEngine.lane,
      kind: 'image',
      model: editEngine.model,
      prompt: asset.prompt.trim() || studioEditLabel(edit.id),
      options: {},
      references: [],
      edit: { ...edit, assetId: asset.id },
    });
  };
  // A studio work's clip shows as the gallery shows it: a video's still and the clip's length.
  const clipLookOf = (asset: MediaAsset) => ({
    poster: asset.kind === 'video' ? thumbnails.thumbs[asset.id] || assetUrl(asset.id, 'thumb') : undefined,
    seconds: asset.durationSeconds || thumbnails.durations[asset.id],
  });
  const { makeVideo, makeVideoState, referenceActionState, takeAsReference } = useStudioAssetRoutes({
    lanes,
    lane,
    laneId,
    model,
    routes,
    videoRoute: routes.video,
    kind,
    options,
    prompt,
    attachments: currentAttachments,
    getDraft,
    pictureBase64ById,
    controls,
    clipLookOf,
    addAssetClip,
    addAssetReference,
    startVideoFrom,
    setKind,
    setLaneId,
    setModel,
    setRoutes,
    setOptions,
    setPrompt,
    setAttachments,
    setSelected,
    promptRef,
  });
  // The voice a work was asked to speak in, by the name its model gives it.
  const voiceLabelOf = (asset: MediaAsset) => {
    const recorded = (asset.options || {}) as Record<string, unknown>;
    const voices = Array.isArray(recorded.voices) ? recorded.voices : [];
    const id = String(recorded.voice || voices[0] || '');
    if (!id) return '';
    const spec = laneSpec(lanes.find((entry) => entry.id === asset.lane) ?? null, asset.kind);
    return modelControls(spec, asset.model).voices?.find((voice) => voice.id === id)?.label || id;
  };
  // Select all checks every work in the tab, loaded or not: one not loaded yet saves by its id, its kind the
  // tab's and its type the one its bytes arrive with.
  const downloadChecked = async () => {
    const loaded = new Map(assets.map((asset) => [asset.id, asset]));
    for (const id of checkedIds) {
      if (hiddenIds.has(id)) continue;
      await saveAsset(
        loaded.get(id) ?? { id, kind, lane: '', model: '', prompt: '', mime: '', bytes: 0, createdAt: 0 }
      );
    }
  };
  const moveChecked = (target: string) =>
    void moveStudioAssets(api, [...checkedIds], target)
      .then(exitSelection)
      .catch((reason) => setError(rawNotice(reason)));
  const allChecked = checkedIds.size > 0 && checkedIds.size >= (kindTotals[kind] ?? visibleAssets.length);
  const openBoard = boards.find((board) => board.id === boardId) ?? null;

  useStudioReadyReport({
    active,
    gridMotionReady,
    gallerySettled,
    catalogSettled,
    kindsOffered,
    kind,
    bootMetricToken,
    onReady: onReadyRef,
  });
  // Only a missing lane disables the composer: a run in flight must not, since
  // Generate queues the next one.
  const disabled = !lane;
  // Justified rows: the density step is a COLUMN count, mapped to Task's
  // composer-aligned inner width (gaps included).
  const rowHeight = studioTargetRowHeight(tileSize);
  const modelEntries = useMemo(() => studioModelEntries(available, kind, lanes), [available, kind, lanes]);
  const handleResultsScroll = useCallback(
    (event: UIEvent<HTMLDivElement>) => {
      const element = event.currentTarget;
      const remaining = element.scrollHeight - element.scrollTop - element.clientHeight;
      if (remaining > Math.max(240, element.clientHeight * 0.5)) return;
      void loadMoreAssets(kind).catch((reason) => setError(rawNotice(reason)));
    },
    [kind, loadMoreAssets]
  );
  const { layoutSections, pendingJobs } = useStudioGridRows({
    frameRatiosSource: thumbnails.ratios,
    gridWidth,
    jobs: boardJobs,
    kind,
    rowHeight,
    visibleAssets,
  });
  const { routeRows, durationSlider } = studioRouteRows({
    controls,
    disabled,
    kind,
    way,
    options,
    setOptions,
    referenceCount: shown.references.length,
  });
  // The pane's session panel holds the settings while it is open for this tab; a panel covered by
  // another leaves them under the composer.
  const railSlot = useSessionRailSlot(paneLeafId);
  const railHost = active && tabKey && railSlot.draftId === tabKey ? railSlot.element : null;
  const railTaken = Boolean(railHost) && !railSlot.covered;

  // One line on the composer's top edge: why Generate cannot run, or what went wrong.
  const spend =
    lane?.authType === 'connector'
      ? studioSpendNotice(price.credits, dreamina.status?.creditLimit ?? null, balance, openConnectorsTab)
      : null;
  const noProvider = studioNoProviderText(kind);
  let block: StudioNotice | null = null;
  if (!lane) {
    block = catalogSettled
      ? {
          tone: 'warning',
          text: noProvider,
          action: { label: t('Connect providers'), onPress: openProviderSettings },
          // An empty gallery already says so over its blank.
          onAsk: visibleAssets.length === 0 && pendingJobs.length === 0 && !galleryLoading,
        }
      : { tone: 'info', text: t('Loading models…') };
  } else if (missing) {
    block = { tone: 'warning', text: missing };
  } else {
    block = spend;
  }
  const catalogFailed = Boolean(catalogErrorText) && screenNoticeText(error) === catalogErrorText;
  const loadFailed = error && failure?.notice === error ? failure.parts : null;
  const reload: readonly StudioLoadPart[] | null = loadFailed ?? (catalogFailed ? ['models'] : null);
  let reloadLabel = t('Reload gallery');
  if (reload?.length === 2) reloadLabel = t('Reload models and gallery');
  else if (reload?.[0] === 'models') reloadLabel = t('Reload models');
  const errorNotice: StudioNotice | null = error
    ? {
        tone: 'danger',
        // A catalog failure reads as the runtime wrote it (lane, auth, reason).
        ...(catalogFailed ? { text: catalogErrorText } : studioNoticeText(error)),
        action: reload ? { label: reloadLabel, disabled: loading, onPress: () => retry(reload) } : undefined,
        onDismiss: () => setError(''),
      }
    : null;
  const [dismissedWarnings, setDismissedWarnings] = useState<ReadonlySet<string>>(() => new Set());
  const warned = lanes.find(
    (entry) => entry.catalogWarning && !dismissedWarnings.has(`${entry.id}:${entry.catalogWarning}`)
  );
  const warningNotice: StudioNotice | null = warned
    ? {
        tone: 'warning',
        text: `${warned.label}: ${warned.catalogWarning}`,
        onDismiss: () =>
          setDismissedWarnings((current) => new Set(current).add(`${warned.id}:${warned.catalogWarning}`)),
      }
    : null;
  const modelEmptyText = catalogSettled ? noProvider : t('Loading models…');
  const selectingNotice = errorNotice ?? warningNotice;

  const selectModel = (entry: StudioModelEntry) => {
    setLaneId(entry.lane);
    setModel(entry.model);
  };
  const { previousAsset, nextAsset, selectedLane } = useStudioDetailPaging({
    selected,
    visibleAssets,
    lanes,
    kind,
    loadMoreAssets,
    setError,
  });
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
    results.scrollTop = Math.max(0, results.scrollTop + place.top - box.top - 40);
  }, [revealId, layoutSections, kind, boardId]);

  // What a dragged or recent file meets: the way in use, the way letting go switches to, or the reason it
  // stays out.
  const modelName =
    modelEntries.find((entry) => entry.lane === lane?.id && entry.model === activeModel)?.label || activeModel;
  const refusalOf = (input: StudioInput) => {
    if (input === 'image') return t('{{model}} does not take images', { model: modelName });
    return input === 'video'
      ? t('{{model}} does not take videos', { model: modelName })
      : t('{{model}} does not take audio', { model: modelName });
  };
  const fitOf = (source: StudioDragSource): StudioDropFit | null => {
    // Files known only once dropped are let in; the drop decides what joins and says what stays out.
    if (source.from === 'files' && source.unknown) return { fit: 'here' };
    const inputs = studioDragInputs(source);
    if (!inputs.length) {
      return source.from === 'files' && source.other
        ? { fit: 'refuse', reason: t('{{model}} does not take this kind of file', { model: modelName }) }
        : null;
    }
    const target = studioWayFor(controls, kind, options, inputs);
    if (target === null) return { fit: 'refuse', reason: refusalOf(inputs[0]) };
    const fit: StudioDropFit =
      target === way ? { fit: 'here' } : { fit: 'switch', way: target, label: studioWayLabel(controls, target) };
    // A work Use as reference refuses (already attached, no room), and a recent file or files with no room left for
    // any kind they carry, are refused the same way while dragged; refused only for room, they still replace a held
    // one of their kind in the way in use.
    // Files stand for the kinds the way takes; the rest stay out on the drop.
    const targetRoom = studioWayRoom(controls, kind, target);
    const states =
      source.from === 'asset'
        ? [referenceActionState(source.asset)]
        : inputs.filter((input) => targetRoom[input] > 0).map((input) => referenceActionState({ id: '', kind: input }));
    if (states.some((state) => state.enabled || state.busy)) return fit;
    const [state] = states;
    return state.full && fit.fit === 'here'
      ? { fit: 'here', full: state.reason }
      : { fit: 'refuse', reason: state.reason };
  };
  const recentRefusal = (input: StudioInput) =>
    studioWayFor(controls, kind, options, [input]) === null ? refusalOf(input) : null;
  const keptItems: StudioKeptItem[] = [
    ...currentAttachments.keptPictures.map((picture) => ({ input: 'image' as const, look: picture.url })),
    ...[...currentAttachments.keptVideos, ...currentAttachments.keptAudios]
      .map(withPoster)
      .map((clip) => ({ input: clip.kind, look: clip.poster, seconds: clip.seconds })),
  ].map((item) => {
    // The way that sends it: one taking more of its kind than the way in use, which holds it back.
    const shownInWay = room[item.input];
    const sends = ways.find((entry) => entry !== way && studioWayRoom(controls, kind, entry)[item.input] > shownInWay);
    return sends ? { ...item, way: studioWayLabel(controls, sends) } : item;
  });
  const { hub: dragHub, ghost: dragGhost } = useStudioDragHub({
    active,
    within: (node) => Boolean(studioRootRef.current?.contains(node) || railHost?.contains(node)),
    fitOf,
    onPlace: (entry, target) => void addItems([entry], target),
    onAsset: (asset, target) => void takeAsReference(asset, target),
    onFiles: (transfer, target) => void addDroppedFiles(transfer, target),
    // Only this computer's media lane serves a work's original to a drop outside the app.
    originalUrl: (assetId) => (localTransport ? assetUrl(assetId, 'original') : ''),
    // Dragged out of the slots: its slot stays empty and it leads the recent files. Only the item dragged
    // leaves, wherever an add during the drag put it.
    onRemove: (target, item) => {
      setAttachments((current) => {
        const holding = studioSlotHolding(current, target, item);
        return holding ? studioSlotRemove(current, slotContextRef.current, holding).state : current;
      });
      recentFiles.remember([item]);
    },
  });
  // A clip attached from the gallery: its work opens in the detail view and saves from its original.
  const workMenu = (clip: StudioClip): ScmContextMenuItem[] => {
    const listed = assets.find((entry) => entry.id === clip.assetId);
    const asset: MediaAsset = listed ?? {
      id: clip.assetId ?? '',
      kind: clip.kind,
      lane: '',
      model: '',
      prompt: clip.name,
      mime: clip.mime,
      bytes: 0,
      createdAt: 0,
    };
    return [
      {
        id: 'open',
        label: t('Open'),
        onSelect: () => (listed ? openDetail(asset) : void openAsset(asset)),
      },
      { id: 'save', label: t('Save file as…'), onSelect: () => void saveAsset(asset) },
    ];
  };
  const dragTile = (event: DragEvent<HTMLElement>, asset: MediaAsset) => {
    // A picture's own drag data would read as a file from outside.
    event.dataTransfer.clearData();
    const look = asset.kind === 'audio' ? undefined : thumbnails.thumbs[asset.id] || assetUrl(asset.id, 'thumb');
    dragHub.begin(event, { from: 'asset', asset, look });
  };

  return (
    <StudioSlotsProvider hub={dragHub} workMenu={workMenu} openFile={onOpenFile}>
      {/* biome-ignore lint/a11y/useKeyWithClickEvents lint/a11y/noStaticElementInteractions: a click on empty surface focuses the prompt, which the keyboard reaches directly */}
      <div
        className="studio-root stable-surface-preserved"
        ref={studioRootRef}
        data-surface-active={active ? 'true' : 'false'}
        inert={active ? undefined : true}
        aria-hidden={active ? undefined : true}
        {...studioDropHandlers(setDropping, dragHub)}
        onClick={(event) => {
          if (active && shouldFocusSurfaceInput(event)) {
            promptRef.current?.focus({ preventScroll: true });
          }
        }}
      >
        {dragGhost}
        <div className="studio-pane">
          <div className="studio-shell">
            <StudioHeader sidebarOpen={sidebarOpen} onToggleSidebar={onToggleSidebar} />
            <div className="studio-stage-host">
              <StudioGallery
                assetUrl={assetUrl}
                balance={balance}
                boards={boards}
                openBoard={openBoard}
                onMoveToBoard={moveToBoard}
                onNewBoard={(asset) => void moveToNewBoard([asset.id])}
                makeVideoState={makeVideoState}
                onMakeVideo={(asset) => void makeVideo(asset)}
                onCopyPrompt={(asset) => void copyPrompt(asset)}
                onOpenFolder={(asset) => void openAssetFolder(asset)}
                onSelectFrom={selectFrom}
                checkedIds={checkedIds}
                cleanup={
                  <StudioCleanupBar
                    selecting={selecting}
                    visibleCount={visibleAssets.length}
                    onCleanUp={(filter, confirmText) =>
                      void Promise.resolve(cleanUp(filter, confirmText)).then(recountBoards)
                    }
                  />
                }
                modelLabel={modelLabelOf}
                onRegenerate={(asset) => void regenerate(asset)}
                onSave={(asset) => void saveAsset(asset)}
                onSelectMode={() => setSelecting(true)}
                onUseAsReference={(asset) => void takeAsReference(asset)}
                referenceActionState={referenceActionState}
                durations={thumbnails.durations}
                eagerThumbnailCount={EAGER_THUMB_COUNT}
                failedThumbs={thumbnails.failedThumbs}
                fullUrls={fullUrls}
                gridMotionReady={gridMotionReady}
                gridRef={gridRef}
                gridWidth={gridWidth}
                hasAvailableLane={available.length > 0}
                hoverId={hoverId}
                kind={kind}
                kindCounts={kindTotals}
                kindsOffered={kindsOffered}
                layoutSections={layoutSections}
                loading={galleryLoading}
                localTransport={localTransport}
                mediaForeground={mediaForeground}
                narrowPane={narrowPane}
                pendingJobs={pendingJobs}
                resultsRef={resultsRef}
                rowHeight={rowHeight}
                selectedId={selected?.id || ''}
                selecting={selecting}
                thumbs={thumbnails.thumbs}
                tileSize={tileSize}
                tileSizes={TILE_SIZES}
                visibleAssets={visibleAssets}
                onCancel={(id) => void cancel(id)}
                onDelete={remove}
                onDismiss={dismissJob}
                onHoverEnd={() => setHoverId('')}
                onHoverStart={(asset) => void hoverPreview(asset)}
                onKindChange={(next) => {
                  exitSelection();
                  setKind(next);
                }}
                onOpen={openDetail}
                onResultsScroll={handleResultsScroll}
                onRetry={retryJob}
                onThumbnailError={(assetId) => markUrlBroken(assetId, 'thumb')}
                onThumbnailLoad={thumbnails.onLoad}
                onThumbnailStall={thumbnails.onStall}
                onTileSizeChange={updateTileSize}
                onToggleChecked={toggleChecked}
                draggingId={dragHub.source?.from === 'asset' ? dragHub.source.asset.id : ''}
                onTileDragStart={dragTile}
              />
            </div>
            <div className="studio-dock">
              {/* Progress AND job failures live on the pending tile; the composer's top edge holds only
              pane-level notices, over the selection bar while it has the composer's place. */}
              {selecting && (
                <>
                  {selectingNotice && <StudioNoticeLine notice={selectingNotice} />}
                  <StudioSelectionBar
                    ownsPage={active && focused}
                    boards={boards}
                    selectedCount={checkedIds.size}
                    visibleCount={visibleAssets.length}
                    allSelected={allChecked}
                    onSelectAll={() => void selectAll()}
                    onDeselectAll={deselectAll}
                    onMoveToBoard={moveChecked}
                    onNewBoard={() =>
                      void moveToNewBoard([...checkedIds]).then((moved) => {
                        if (moved) exitSelection();
                      })
                    }
                    onDownload={() => void downloadChecked()}
                    onDelete={() =>
                      void Promise.resolve(
                        cleanUp({ ids: [...checkedIds] }, (total) =>
                          t('Delete {{total}} selected items permanently? This cannot be undone.', { total })
                        )
                      ).then(recountBoards)
                    }
                    onExit={exitSelection}
                  />
                  <div className="studio-composer-controls" />
                </>
              )}
              <StudioComposer
                hidden={selecting}
                block={block}
                error={errorNotice}
                warning={warningNotice}
                dropping={dropping}
                fileInput={fileInput}
                keptCount={keptCount}
                kept={keptItems}
                kind={kind}
                price={price}
                priceOver={Boolean(spend)}
                lane={lane?.id || ''}
                model={activeModel}
                modelEmptyText={modelEmptyText}
                modelEntries={modelEntries}
                prompt={prompt}
                promptRef={promptRef}
                railTaken={railTaken}
                references={currentAttachments.pictures}
                clips={displayClips}
                room={room}
                ways={wayChoice}
                routeRows={routeRows}
                slider={durationSlider}
                recent={recent}
                recentRefusal={recentRefusal}
                onAddRecent={handleAddRecent}
                onForgetRecent={recentFiles.forget}
                onAttach={openAttach}
                onClearKept={handleClearKept}
                onFiles={addFiles}
                onPickedFiles={handlePickedFiles}
                onGenerate={() => void generate()}
                onOpenReference={openReference}
                onPromptChange={setPrompt}
                onSlotMove={handleSlotMove}
                onSlotRemove={handleSlotRemove}
                boards={boards}
                boardId={boardId}
                onSelectBoard={openStudioBoard}
                onSelectModel={selectModel}
              />
            </div>
            {railHost && (
              <StudioRail
                host={railHost}
                boards={boards}
                boardId={boardId}
                onSelectBoard={openStudioBoard}
                modelEntries={modelEntries}
                modelEmptyText={modelEmptyText}
                lane={lane?.id || ''}
                model={activeModel}
                onSelectModel={selectModel}
                rows={routeRows}
                slider={durationSlider}
                references={currentAttachments.pictures}
                clips={displayClips}
                keptCount={keptCount}
                kept={keptItems}
                onClearKept={handleClearKept}
                room={room}
                ways={wayChoice}
                onAttach={openAttach}
                recent={recent}
                recentRefusal={recentRefusal}
                onAddRecent={handleAddRecent}
                onForgetRecent={recentFiles.forget}
                onOpenReference={openReference}
                onSlotMove={handleSlotMove}
                onSlotRemove={handleSlotRemove}
                credits={
                  lane?.authType === 'connector'
                    ? {
                        price,
                        count: Math.min(controls.maxCount ?? 1, Math.max(1, options.count)),
                        countLabel: routeRows.find((row) => row.id === 'count')?.valueLabel ?? '',
                        over: Boolean(spend),
                      }
                    : null
                }
              />
            )}
            {selected && (
              <StudioDetailViewer
                asset={selected}
                assets={visibleAssets}
                assetUrl={assetUrl}
                makeVideo={makeVideoState(selected)}
                referenceAction={referenceActionState(selected)}
                copied={copiedAssetId === selected.id}
                edits={connectorLane ? { creditLimit: dreamina.status?.creditLimit ?? null } : null}
                imageEdits={
                  editEngine ? { engines: editEngines, engine: editEngine, creditLimit: editCreditLimit } : null
                }
                filmThumb={(asset) => thumbnails.thumbs[asset.id] || assetUrl(asset.id, 'thumb')}
                localTransport={localTransport}
                mediaForeground={mediaForeground}
                modelLabel={modelLabelOf(selected)}
                onEdit={(asset, model, editOptions) => void editAsset(asset, model, editOptions)}
                onEditImage={(asset, edit) => void editImage(asset, edit)}
                onPaint={setPainting}
                onPickEditEngine={setEditEnginePick}
                onMakeVideo={(asset) => void makeVideo(asset)}
                onSelectAsset={setSelected}
                previewUrl={studioPreviewFor(preview, selected.id).url}
                promptOpen={promptOpen}
                providerLabel={selectedLane?.label || selected.lane}
                thumbUrl={thumbnails.thumbs[selected.id] || ''}
                voiceLabel={voiceLabelOf(selected)}
                onClose={() => setSelected(null)}
                onCopyPrompt={(asset) => void copyPrompt(asset)}
                onNext={nextAsset ? () => setSelected(nextAsset) : undefined}
                onOpenAsset={(asset) => void openAsset(asset)}
                onOpenFolder={(asset) => void openAssetFolder(asset)}
                onPrevious={previousAsset ? () => setSelected(previousAsset) : undefined}
                onRegenerate={(asset) => void regenerate(asset)}
                onRemove={(asset) => {
                  // The viewer moves on to the next work, or the one before at the end, instead of closing.
                  const neighbour = nextAsset ?? previousAsset;
                  remove(asset);
                  if (neighbour) setSelected(neighbour);
                }}
                onReusePrompt={(asset) => void reusePrompt(asset)}
                onSave={(asset) => void saveAsset(asset)}
                onTogglePrompt={togglePrompt}
                onUrlBroken={markUrlBroken}
                onUseAsReference={(asset) => void takeAsReference(asset)}
              />
            )}
            {painting && editEngine && (
              <StudioAreaEditor
                key={painting.id}
                ownsPage={active && focused}
                url={paintingUrl}
                pending={!paintingUrl && !paintingPreview.failed}
                engine={editEngine}
                creditLimit={editCreditLimit}
                onCancel={() => setPainting(null)}
                onSubmit={(edit) => void editImage(painting, edit)}
              />
            )}
          </div>
        </div>
      </div>
    </StudioSlotsProvider>
  );
}
