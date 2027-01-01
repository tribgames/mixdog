import {
  type ComponentProps,
  type UIEvent,
  useCallback,
  useEffect,
  useLayoutEffect,
  useMemo,
  useRef,
  useState,
} from 'react';
import { StudioSlotsProvider } from './studio-attach-drag';
import { t } from './i18n';
import { useSeen, useViewKept } from './unseen';
import {
  isMobileDeviceSurface,
  isMobileRemoteSurface,
  isPhoneSurfaceMarked,
  usePhoneSurfaceMarked,
} from './mobile-surface';
import { rawNotice, type ScreenNotice } from './ErrorNotice';
import { StudioCleanupBar } from './studio-cleanup';
import { ensureStudioLoad, reportStudioLoadStage } from './renderer-load-metrics';
import { holdStudioAssetReferences, type StudioReferenceStore } from './studio-draft-cache';
import { studioGridColumns, studioTargetRowHeight } from './studio-gallery-layout';
import { posterFromVideo } from './studio-media-decode';
import { requestOptions } from './studio-request-options';
import { type MediaAsset, type MediaKind, modelControls, type StudioApi } from './studio-support';
import type { AttachmentOpenFile } from './attachment-context-menu';
import type { StudioAreaDraft } from './studio-area-editor';
import { useStudioPrice } from './studio-price';
import { useDreaminaConnector } from './dreamina-connector';
import { useSessionRailSlot } from './session-rail-layout';
import type { StudioModelEntry } from './studio-route-menu-model';
import { useStudioDetailView, useStudioDraft, useStudioGridMotion } from './studio-pane-state';
import { StudioGallery } from './studio-gallery';
import { useStudioAssetGallery } from './studio-asset-gallery';
import { useStudioMediaJobs } from './studio-media-state';
import { useStudioMediaUrls } from './studio-media-urls';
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
import { EAGER_THUMB_COUNT, mediaFile, TILE_SIZES, studioRouteRows } from './studio-pane-support';
import { useStudioLaneCatalog, useStudioLaneChoice, useStudioLoad } from './studio-pane-catalog';
import { useStudioDetailPaging } from './studio-pane-detail';
import { useStudioJobClock, useStudioReadyReport } from './studio-pane-status';
import { useStudioThumbnailHydration, useStudioThumbnailState } from './studio-pane-thumbnails';
import { studioDropHandlers } from './studio-pane-chrome';
import { studioModelEntries } from './studio-pane-models';
import { useStudioTileSize } from './studio-pane-persisted';
import {
  createStudioAssetActions,
  deleteStudioAsset,
  useStudioCompletedJobRequests,
  useStudioDeferredDeletes,
} from './studio-pane-asset-actions';
import { studioAssetModelLabel, studioAssetVoiceLabel } from './studio-pane-asset-labels';
import { type StudioDraftSnapshot, useStudioAssetPictureIndex, useStudioAssetRoutes } from './studio-pane-asset-routes';
import { useStudioPaneAttachments } from './studio-pane-attachments';
import { StudioPaneDock } from './studio-pane-dock';
import { useStudioPaneDrag } from './studio-pane-drag';
import { useStudioPaneEdits } from './studio-pane-edits';
import { useStudioPaneObserver } from './studio-pane-geometry';
import { useStudioJobReveal } from './studio-pane-job-reveal';
import { createStudioMediaActions } from './studio-pane-media-actions';
import { useStudioSelectedPreview } from './studio-pane-preview';
import type { StudioRecentItem } from './studio-pane-references';
import { createStudioGenerationActions, readStudioReference, showStartAnswer } from './studio-pane-generation';
import {
  type StudioPaneState,
  useStudioArrival,
  useStudioScrollPlace,
  useStudioStanding,
} from './studio-pane-handover';
import { useStudioGridRows } from './studio-pane-layout';
import { useStudioPaneNotices } from './studio-pane-notices';
import { StudioPaneOverlays } from './studio-pane-overlays';
import { useStudioRouteSync } from './studio-pane-route';
import { useStudioSelection } from './studio-pane-selection';
import { useStudioPaneStrip } from './studio-pane-strip';
import { createStudioPaneWork } from './studio-pane-work';
import { hostHandover, mediaJobHostFor } from './studio-media-job-host';
import { useStudioSharpPictures } from './studio-sharp-pictures';
import { onStudioNote, studioStandsAlone } from './studio-windows';

/** The Studio pane. Parked, it is a hidden surface: the menus and popovers over it close with it. */
export function StudioPane(props: Omit<ComponentProps<typeof StudioPaneSurface>, 'arrival' | 'resumes'>) {
  const shown = useSurfaceActive() && props.active !== false;
  const { seq, state, resumes } = useStudioArrival(shown);
  return (
    <SurfaceActiveContext.Provider value={shown}>
      <StudioPaneSurface key={seq} {...props} arrival={state} resumes={resumes} />
    </SurfaceActiveContext.Provider>
  );
}

function StudioPaneSurface({
  api = window.mixdogDesktop,
  active = true,
  tabKey,
  paneLeafId = '',
  focused = true,
  onReady,
  captureVideoPoster = posterFromVideo,
  referenceStore,
  onOpenFile,
  arrival,
  resumes,
}: {
  api?: StudioApi;
  active?: boolean;
  /** This pane's tab key: identifies it for the rail panel and its session rail slot. */
  tabKey?: string;
  /** The pane's leaf: its session panel holds the Studio's settings while open. */
  paneLeafId?: string;
  /** The pane's leaf is the focused one. */
  focused?: boolean;
  onReady?: () => void;
  captureVideoPoster?: typeof posterFromVideo;
  referenceStore?: StudioReferenceStore;
  /** Opens a staged file in the app's editor, where a picked attachment's preview shows. */
  onOpenFile?: AttachmentOpenFile;
  /** What the pane showed and held in the window it comes from; read as the pane is made. */
  arrival: StudioPaneState | null;
  /** The stored draft is what the pane goes on from, its model too. */
  resumes: boolean;
}) {
  const [arrived] = useState(arrival);
  const [work] = useState(() => createStudioPaneWork());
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
  } = useStudioDraft(active, api, arrived?.draft, resumes);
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
    snapshot: gallerySnapshot,
    syncAssetKind,
    visibleAssets: galleryAssets,
  } = useStudioAssetGallery(api, kind, boardId, arrived?.gallery);
  const [error, setError] = useState<ScreenNotice>('');
  const recountBoards = () => refreshStudioBoards(api).catch(() => {});
  const deferredDeletes = useStudioDeferredDeletes(
    async (asset) => {
      try {
        await deleteStudioAsset(api, asset, referenceStore);
        removeAsset(asset);
        await recountBoards();
      } catch (reason) {
        setError(rawNotice(reason));
      }
    },
    undefined,
    arrived?.hidden
  );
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
    active && focused,
    arrived
  );
  useEffect(
    () =>
      onStudioNote('deleted', ({ ids }) => {
        const gone = new Set(ids);
        for (const asset of assets) if (gone.has(asset.id)) removeAsset(asset);
        setSelected((current) => (current && gone.has(current.id) ? null : current));
      }),
    [assets, removeAsset, setSelected]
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
  const endHover = useCallback((assetId: string) => setHoverId((current) => (current === assetId ? '' : current)), []);
  const [tileSize, updateTileSize] = useStudioTileSize();
  const { jobs, runningKey, setJobs } = useStudioMediaJobs({
    active,
    api,
    arrived,
    assets,
    referenceStore,
    refreshAssetKind,
    setError,
  });
  // Media bytes ride local IPC on the desktop and the LAN bridge / relay in
  // the web app. Only a local host may fall back to shrinking a full-size
  // asset here; remotely that transfer is exactly the cost being removed.
  const { assetUrl, laneReady, localTransport, markUrlBroken } = useStudioMediaUrls(api, active);
  const mediaForeground = useSeen(active, studioRootRef);
  const mediaKept = useViewKept(active, studioRootRef);
  const gridRef = useRef<HTMLDivElement>(null);
  const resultsRef = useRef<HTMLDivElement>(null);
  const promptRef = useRef<HTMLTextAreaElement>(null);
  const onReadyRef = useRef(onReady);
  onReadyRef.current = onReady;
  const { gridWidth, gridMeasured, gridMotionReady } = useStudioGridMotion(active, gridRef);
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
  // Typing goes on where the words that came along end.
  useLayoutEffect(() => {
    const field = promptRef.current;
    if (arrived) field?.setSelectionRange(field.value.length, field.value.length);
  }, [arrived]);
  useEffect(() => {
    if (!mediaForeground) setHoverId('');
  }, [mediaForeground]);
  // biome-ignore lint/correctness/useExhaustiveDependencies: a board switch is the trigger; the hover belongs to the old board's tile.
  useEffect(() => {
    setHoverId('');
  }, [boardId]);
  const { available, kindsOffered, lane, lanePending, spec, activeModel } = useStudioLaneChoice({
    lanes,
    kind,
    setKind,
    laneId,
    model,
  });

  useStudioRouteSync({
    activeModel,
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
  const [painting, setPaintingAsset] = useState<MediaAsset | null>(arrived?.painting ?? null);
  const areaDraft = useRef<StudioAreaDraft | null>(arrived?.area ?? null);
  // Each opening of the editor starts clean.
  const setPainting = useCallback((next: MediaAsset | null) => {
    areaDraft.current = null;
    setPaintingAsset(next);
  }, []);
  const preview = useStudioSelectedPreview(api, assetUrl, laneReady, painting ?? selected, setError);
  // The works open now keep their pictures and mask where a memory budget would let older ones go.
  const selectedId = selected?.id ?? '';
  const paintingId = painting?.id ?? '';
  useEffect(() => holdStudioAssetReferences(selectedId), [selectedId]);
  useEffect(() => holdStudioAssetReferences(paintingId), [paintingId]);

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
  const {
    applyStateRef,
    currentAttachments,
    displayClips,
    fileInput,
    handleClearKept,
    handleSlotMove,
    handleSlotRemove,
    keptCount,
    keptItems,
    missing,
    openAttach,
    recent,
    recentFiles,
    room,
    setAttachments,
    showNotice,
    shown,
    slotContextRef,
    takePendingAttachTarget,
    way,
    wayChoice,
  } = useStudioPaneAttachments({
    active,
    activeModel,
    arrived: arrived?.attachments,
    assetUrl,
    controls,
    kind,
    lane,
    options,
    referenceStore,
    setOptions,
    thumbs: thumbnails.thumbs,
  });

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
    work,
  });
  const handlePickedFiles = useCallback(
    async (files: FileList | File[]) => {
      await addFiles(files, false, takePendingAttachTarget());
    },
    [addFiles, takePendingAttachTarget]
  );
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
    initialChecked: arrived?.checked,
    kind,
    referenceStore,
    reloadAssetKind,
    selected,
    setError,
    setHoverId,
    setJobs,
    setSelected,
  });

  const { copyPrompt, hoverPreview, openAsset, openAssetFolder, readDisplayPicture, readOriginalMedia, saveAsset } =
    createStudioMediaActions({
      api,
      assetUrl,
      setCopiedAssetId,
      setError,
      setHoverId,
    });
  const { sharpOf, retainSharp } = useStudioSharpPictures(readDisplayPicture);
  const retainThumbnails = thumbnails.retain;
  useEffect(() => {
    const ids = new Set(assets.map((asset) => asset.id));
    retainThumbnails(ids);
    retainSharp((id) => ids.has(id));
  }, [assets, retainThumbnails, retainSharp]);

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
  const getJobRequest = useStudioCompletedJobRequests(jobs, api);
  const readOriginalMediaRef = useRef(readOriginalMedia);
  readOriginalMediaRef.current = readOriginalMedia;
  const readPicture = useCallback(
    async (asset: MediaAsset) =>
      (await readStudioReference(mediaFile(asset, await readOriginalMediaRef.current(asset)))).base64,
    []
  );
  const { rememberPicture, shownPictureIds } = useStudioAssetPictureIndex({
    attachments: currentAttachments,
    setAttachments,
    readPicture,
  });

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
  const modelLabelOf = (asset: MediaAsset) => studioAssetModelLabel(lanes, asset);
  const {
    connectorLane,
    editAsset,
    editCreditLimit,
    editEngine,
    editEnginePick,
    editEngines,
    editImage,
    paintingPreview,
    paintingUrl,
    setEditEnginePick,
  } = useStudioPaneEdits({
    activeModel,
    assetUrl,
    creditLimit: dreamina.status?.creditLimit ?? null,
    initialEngine: arrived?.editEngine,
    lane,
    lanes,
    painting,
    preview,
    readOriginalMedia,
    setError,
    setKind,
    setPainting,
    setSelected,
    startQueuedRequest,
  });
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
    shownPictureIds,
    getDraft,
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
  const voiceLabelOf = (asset: MediaAsset) => studioAssetVoiceLabel(lanes, asset);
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
  const cleanUpGallery: typeof cleanUp = (filter, confirmText) =>
    void Promise.resolve(cleanUp(filter, confirmText)).then(recountBoards);
  const chooseKind = (next: MediaKind) => {
    exitSelection();
    setKind(next);
  };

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
  // composer-aligned inner width (gaps included), or to a phone's own grid width.
  const phone = usePhoneSurfaceMarked();
  const rowHeight = studioTargetRowHeight(studioGridColumns(tileSize, phone), phone ? gridWidth : undefined);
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
    phone,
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
  // another leaves them under the composer. Hidden, the Studio follows no panel: each navigation moves it.
  const railSlot = useSessionRailSlot(active ? paneLeafId : '');
  const railHost = active && tabKey && railSlot.draftId === tabKey ? railSlot.element : null;
  const railTaken = Boolean(railHost) && !railSlot.covered;

  const { sizing, endSizing } = useStudioPaneStrip({
    pane: active && !selected && !painting ? paneLeafId : '',
    balance,
    total: kindTotals[kind] ?? visibleAssets.length,
    visibleCount: visibleAssets.length,
    selecting,
    onSelecting: (next) => (next ? setSelecting(true) : exitSelection()),
    onCleanUp: cleanUpGallery,
  });

  const { block, errorNotice, modelEmptyText, selectingNotice, spend, warningNotice } = useStudioPaneNotices({
    availableCount: available.length,
    balance,
    catalogErrorText,
    catalogSettled,
    creditLimit: dreamina.status?.creditLimit ?? null,
    error,
    failure,
    galleryLoading,
    kind,
    lane,
    lanes,
    loading,
    missing,
    pendingJobsCount: pendingJobs.length,
    priceCredits: price.credits,
    retry,
    setError,
    visibleAssetsCount: visibleAssets.length,
  });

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
  const { retryJob } = useStudioJobReveal({
    boardId,
    boardJobs,
    dismissJob,
    jobs,
    kind,
    layoutSections,
    resultsRef,
    startQueuedRequest,
  });
  const { dragGhost, dragHub, dragTile, recentRefusal, workMenu } = useStudioPaneDrag({
    active,
    activeModel,
    api,
    addDroppedFiles,
    addItems,
    assets,
    assetUrl,
    controls,
    kind,
    lane,
    localTransport,
    modelEntries,
    openAsset,
    openDetail,
    options,
    railHost,
    referenceActionState,
    rememberRecent: recentFiles.remember,
    saveAsset,
    setAttachments,
    slotContextRef,
    studioRootRef,
    takeAsReference,
    thumbs: thumbnails.thumbs,
    way,
  });

  const scrollPlace = useStudioScrollPlace({
    arrived: arrived?.scroll ?? null,
    layoutSections,
    measured: gridMeasured,
    resultsRef,
    settled: gridMotionReady,
  });
  useStudioStanding({
    active,
    focused,
    work,
    read: () => ({
      draft: { kind, routes, options, prompt },
      attachments: currentAttachments,
      jobs,
      host: hostHandover(mediaJobHostFor(api), new Set(jobs.map((entry) => entry.id))),
      gallery: gallerySnapshot(),
      scroll: scrollPlace(),
      selected,
      promptOpen,
      painting,
      area: painting ? areaDraft.current : null,
      editEngine: editEnginePick,
      checked: selecting ? [...checkedIds] : null,
      hidden: [...hiddenIds],
    }),
    // This window ends without letting the pane go: what it was about to delete goes now.
    leaving: () => {
      if (studioStandsAlone()) void work.run(deferredDeletes.flush());
    },
    takeAnswer: (answer) => showStartAnswer(answer, setJobs, setError),
  });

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
            <div className="studio-stage-host">
              <StudioGallery
                assetUrl={assetUrl}
                balance={balance}
                boards={boards}
                openBoard={openBoard}
                onMoveToBoard={moveToBoard}
                onNewBoard={(asset) => void moveToNewBoard([asset.id])}
                makeVideoState={makeVideoState}
                onMakeVideo={(asset) => void work.run(makeVideo(asset))}
                onCopyPrompt={(asset) => void copyPrompt(asset)}
                onOpenFolder={(asset) => void openAssetFolder(asset)}
                onSelectFrom={selectFrom}
                checkedIds={checkedIds}
                cleanup={
                  <StudioCleanupBar
                    selecting={selecting}
                    visibleCount={visibleAssets.length}
                    onCleanUp={cleanUpGallery}
                  />
                }
                modelLabel={modelLabelOf}
                onRegenerate={(asset) => void work.run(regenerate(asset))}
                onSave={(asset) => void saveAsset(asset)}
                onSelectMode={() => setSelecting(true)}
                onUseAsReference={(asset) => void work.run(takeAsReference(asset))}
                referenceActionState={referenceActionState}
                durations={thumbnails.durations}
                eagerThumbnailCount={EAGER_THUMB_COUNT}
                failedThumbs={thumbnails.failedThumbs}
                wasThumbLoaded={thumbnails.wasLoaded}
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
                onHoverEnd={endHover}
                onHoverStart={(asset) => void hoverPreview(asset)}
                onKindChange={chooseKind}
                onOpen={openDetail}
                onResultsScroll={handleResultsScroll}
                onRetry={retryJob}
                onThumbnailError={(assetId) => markUrlBroken(assetId, 'thumb')}
                onThumbnailLoad={thumbnails.onLoad}
                onThumbnailStall={thumbnails.onStall}
                onTileSizeChange={updateTileSize}
                onToggleChecked={toggleChecked}
                sharpOf={sharpOf}
                sizing={sizing}
                onSizingEnd={endSizing}
                draggingId={dragHub.source?.from === 'asset' ? dragHub.source.asset.id : ''}
                onTileDragStart={dragTile}
              />
            </div>
            <StudioPaneDock
              active={active}
              activeModel={activeModel}
              allChecked={allChecked}
              balance={balance}
              block={block}
              boardId={boardId}
              boards={boards}
              checkedIds={checkedIds}
              cleanUp={cleanUp}
              controls={controls}
              deselectAll={deselectAll}
              displayClips={displayClips}
              downloadChecked={downloadChecked}
              dropping={dropping}
              durationSlider={durationSlider}
              errorNotice={errorNotice}
              exitSelection={exitSelection}
              fileInput={fileInput}
              focused={focused}
              generate={generate}
              handleAddRecent={handleAddRecent}
              handleClearKept={handleClearKept}
              handlePickedFiles={handlePickedFiles}
              handleSlotMove={handleSlotMove}
              handleSlotRemove={handleSlotRemove}
              keptCount={keptCount}
              keptItems={keptItems}
              kind={kind}
              kindsOffered={kindsOffered}
              lane={lane}
              modelEmptyText={modelEmptyText}
              modelEntries={modelEntries}
              moveChecked={moveChecked}
              moveToNewBoard={moveToNewBoard}
              onAddFiles={addFiles}
              onForgetRecent={recentFiles.forget}
              onKindChange={chooseKind}
              onOpenReference={openReference}
              onPromptChange={setPrompt}
              onSelectBoard={openStudioBoard}
              onSelectModel={selectModel}
              openAttach={openAttach}
              options={options}
              price={price}
              prompt={prompt}
              promptRef={promptRef}
              railHost={railHost}
              railTaken={railTaken}
              recent={recent}
              recentRefusal={recentRefusal}
              recountBoards={recountBoards}
              references={currentAttachments.pictures}
              room={room}
              routeRows={routeRows}
              selectAll={selectAll}
              selecting={selecting}
              selectingNotice={selectingNotice}
              spend={spend}
              visibleCount={visibleAssets.length}
              warningNotice={warningNotice}
              wayChoice={wayChoice}
            />
            <StudioPaneOverlays
              active={active}
              areaDraft={areaDraft}
              assetUrl={assetUrl}
              connectorLane={connectorLane}
              copiedAssetId={copiedAssetId}
              copyPrompt={copyPrompt}
              dreaminaCreditLimit={dreamina.status?.creditLimit ?? null}
              editAsset={(...edit) => work.run(editAsset(...edit))}
              editCreditLimit={editCreditLimit}
              editEngine={editEngine}
              editEngines={editEngines}
              editImage={editImage}
              focused={focused}
              localTransport={localTransport}
              makeVideo={(asset) => work.run(makeVideo(asset))}
              makeVideoState={makeVideoState}
              markUrlBroken={markUrlBroken}
              mediaForeground={mediaForeground}
              mediaKept={mediaKept}
              modelLabelOf={modelLabelOf}
              nextAsset={nextAsset}
              openAsset={openAsset}
              openAssetFolder={openAssetFolder}
              painting={painting}
              paintingPreview={paintingPreview}
              paintingUrl={paintingUrl}
              preview={preview}
              previousAsset={previousAsset}
              promptOpen={promptOpen}
              referenceActionState={referenceActionState}
              regenerate={(asset) => work.run(regenerate(asset))}
              remove={remove}
              reusePrompt={(asset) => work.run(reusePrompt(asset))}
              saveAsset={saveAsset}
              selected={selected}
              selectedLane={selectedLane}
              setEditEnginePick={setEditEnginePick}
              setPainting={setPainting}
              setSelected={setSelected}
              takeAsReference={(asset) => work.run(takeAsReference(asset))}
              thumbs={thumbnails.thumbs}
              togglePrompt={togglePrompt}
              visibleAssets={visibleAssets}
              voiceLabelOf={voiceLabelOf}
            />
          </div>
        </div>
      </div>
    </StudioSlotsProvider>
  );
}
