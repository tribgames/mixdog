import {
  type Dispatch,
  type RefObject,
  type SetStateAction,
  useCallback,
  useEffect,
  useMemo,
  useRef,
  useState,
} from 'react';
import { showDesktopToast } from './desktop-toasts';
import { t } from './i18n';
import {
  type StudioAttachments,
  type StudioSlotContext,
  type StudioSlotTarget,
  studioAttachmentsTakeOneMore,
  studioFitAttachments,
  studioShowsClip,
  studioSlotAdd,
  studioVisibleRoomSpare,
} from './studio-attachments';
import { onStudioAssetReferencesRemoved, type StudioKindRoute } from './studio-draft-cache';
import type { StudioPictureLike } from './studio-frame-slots';
import type { StudioReference } from './studio-media-types';
import {
  studioModelRoom,
  studioPickWay,
  studioRoomSize,
  studioVideoWays,
  studioWayFor,
  studioWayRoom,
} from './studio-request-options';
import {
  laneSpec,
  type MediaAsset,
  type MediaKind,
  type MediaLane,
  modelControls,
  resolveStudioModel,
  type StudioClip,
  type StudioOptions,
} from './studio-support';

type MediaControls = ReturnType<typeof modelControls>;

/** Availability and busy state of a gallery/detail action button or menu entry. */
export interface StudioActionState {
  enabled: boolean;
  busy?: boolean;
  /** Plain-language reason when disabled or busy; empty when enabled. */
  reason: string;
  /** Refused only because the model has no room left for one more of its kind. */
  full?: boolean;
}

/** A composer draft snapshot captured before a draft-replacing action so Undo restores it intact. */
export interface StudioDraftSnapshot {
  kind: MediaKind;
  laneId: string;
  model: string;
  routes?: Partial<Record<MediaKind, StudioKindRoute>>;
  options: StudioOptions;
  prompt: string;
  attachments: StudioAttachments<StudioReference>;
}

interface StudioDraftSetters {
  setKind(kind: MediaKind): void;
  setLaneId(laneId: string): void;
  setModel(model: string): void;
  setRoutes?: (routes: Partial<Record<MediaKind, StudioKindRoute>>) => void;
  setOptions: Dispatch<SetStateAction<StudioOptions>>;
  setPrompt(prompt: string): void;
  setAttachments: Dispatch<SetStateAction<StudioAttachments<StudioReference>>>;
}

interface StudioSoundVideoTarget {
  lane: string;
  model: string;
  modelLabel: string;
  controls: MediaControls;
  way: string;
}

interface StudioPictureVideoTarget {
  lane: string;
  model: string;
  modelLabel: string;
}

export type StudioReuseRoute =
  | {
      available: true;
      lane: string;
      laneLabel: string;
      model: string;
      modelLabel: string;
      switched: boolean;
      signedOut: boolean;
      originalLaneLabel: string;
    }
  | {
      available: false;
      signedOut: boolean;
      originalLaneLabel: string;
    };

function cloneStudioAttachments(attachments: StudioAttachments<StudioReference>): StudioAttachments<StudioReference> {
  return {
    pictures: attachments.pictures.map((ref) => (ref ? { ...ref } : null)),
    videos: attachments.videos.map((clip) => ({ ...clip })),
    audios: attachments.audios.map((clip) => ({ ...clip })),
    keptPictures: attachments.keptPictures.map((ref) => ({ ...ref })),
    keptVideos: attachments.keptVideos.map((clip) => ({ ...clip })),
    keptAudios: attachments.keptAudios.map((clip) => ({ ...clip })),
    ...(attachments.frameLayout
      ? { frameLayout: { ...attachments.frameLayout, keyframes: [...attachments.frameLayout.keyframes] } }
      : {}),
    ...(attachments.sourceEmptied ? { sourceEmptied: true } : {}),
    ...(attachments.arranged ? { arranged: { ...attachments.arranged } } : {}),
  };
}

function cloneStudioRoutes(
  routes: Partial<Record<MediaKind, StudioKindRoute>>
): Partial<Record<MediaKind, StudioKindRoute>> {
  const next: Partial<Record<MediaKind, StudioKindRoute>> = {};
  for (const key of ['image', 'video', 'audio'] as const) {
    const entry = routes[key];
    if (entry) next[key] = { laneId: entry.laneId, model: entry.model };
  }
  return next;
}

export function cloneStudioDraft(draft: StudioDraftSnapshot): StudioDraftSnapshot {
  return {
    kind: draft.kind,
    laneId: draft.laneId,
    model: draft.model,
    ...(draft.routes ? { routes: cloneStudioRoutes(draft.routes) } : {}),
    options: { ...draft.options },
    prompt: draft.prompt,
    attachments: cloneStudioAttachments(draft.attachments),
  };
}

export function restoreStudioDraft(snapshot: StudioDraftSnapshot, setters: StudioDraftSetters): void {
  setters.setKind(snapshot.kind);
  if (snapshot.routes && setters.setRoutes) {
    const restored = cloneStudioRoutes(snapshot.routes);
    if ((snapshot.laneId || snapshot.model) && !restored[snapshot.kind]) {
      restored[snapshot.kind] = { laneId: snapshot.laneId, model: snapshot.model };
    }
    setters.setRoutes(restored);
  } else {
    setters.setLaneId(snapshot.laneId);
    setters.setModel(snapshot.model);
  }
  setters.setOptions(() => ({ ...snapshot.options }));
  setters.setPrompt(snapshot.prompt);
  setters.setAttachments(cloneStudioAttachments(snapshot.attachments));
}

/** Expected picture and clip counts recorded on an asset (0 when absent on older assets). */
export function studioAssetExpectedInputs(asset: MediaAsset): { references: number; clips: number } {
  const count = (value: unknown) => {
    const parsed = Number(value);
    return Number.isFinite(parsed) && parsed > 0 ? Math.trunc(parsed) : 0;
  };
  return {
    references: count(asset.referenceCount),
    clips: count(asset.clipCount),
  };
}

/** First signed-in video model with a way that follows audio clips. */
function studioSoundVideoTarget(lanes: readonly MediaLane[]): StudioSoundVideoTarget | null {
  for (const entry of lanes) {
    const spec = entry.authenticated ? laneSpec(entry, 'video') : null;
    for (const option of spec?.models ?? []) {
      const found = modelControls(spec, option.id);
      const way = studioVideoWays(found, 'video').find((id) => studioWayRoom(found, 'video', id).audio > 0);
      if (way) {
        return { lane: entry.id, model: option.id, modelLabel: option.label || option.id, controls: found, way };
      }
    }
  }
  return null;
}

/** A video model that takes pictures: the one the video kind opens on when it takes pictures, else the first signed-in one. */
function studioPictureVideoTarget(
  lanes: readonly MediaLane[],
  laneId: string,
  model: string,
  videoRoute?: { laneId?: string; model?: string }
): StudioPictureVideoTarget | null {
  const videoLanes = lanes.filter((entry) => entry.authenticated && entry.kinds.includes('video'));
  const opened = videoLanes.find((entry) => entry.id === (videoRoute?.laneId || laneId)) ?? videoLanes[0];
  const choices = [
    ...(opened
      ? [{ lane: opened, model: resolveStudioModel(laneSpec(opened, 'video'), videoRoute?.model || model) }]
      : []),
    ...videoLanes.flatMap((entry) =>
      (laneSpec(entry, 'video')?.models ?? []).map((option) => ({ lane: entry, model: option.id }))
    ),
  ];
  const found = choices.find(
    (choice) => studioModelRoom(modelControls(laneSpec(choice.lane, 'video'), choice.model), 'video').image > 0
  );
  if (!found) return null;
  const spec = laneSpec(found.lane, 'video');
  const modelLabel = spec?.models.find((entry) => entry.id === found.model)?.label || found.model;
  return { lane: found.lane.id, model: found.model, modelLabel };
}

function uniqueLaneLabels(lanes: readonly MediaLane[]): string[] {
  const seen = new Set<string>();
  const labels: string[] = [];
  for (const lane of lanes) {
    const label = lane.label.trim() || lane.id;
    if (!label || seen.has(label)) continue;
    seen.add(label);
    labels.push(label);
  }
  return labels;
}

/** A picture's content digest: two 32-bit hashes of its base64. Equal digests only name a picture worth comparing;
 *  the bytes decide. */
export function studioPictureDigest(base64: string): string {
  let first = 0x811c9dc5;
  let second = 0x9747b28c;
  for (let index = 0; index < base64.length; index += 1) {
    const code = base64.charCodeAt(index);
    first = Math.imul(first ^ code, 0x01000193);
    second = Math.imul(second ^ code, 0x5bd1e995);
    second ^= second >>> 15;
  }
  return `${(first >>> 0).toString(36)}.${(second >>> 0).toString(36)}`;
}

/** Whether `asset` already shows in the current slots; a kept one comes back when it is added again. */
function studioAssetAlreadyAttached<R extends StudioPictureLike = StudioReference>(
  attachments: StudioAttachments<R>,
  asset: Pick<MediaAsset, 'id' | 'kind'>
): boolean {
  if (asset.kind === 'video' || asset.kind === 'audio') {
    return studioShowsClip(attachments, { kind: asset.kind, assetId: asset.id, mime: '', name: '' });
  }
  return attachments.pictures.some((entry) => entry !== null && (entry as { assetId?: string }).assetId === asset.id);
}

/** `attachments` with the picture of `base64` marked as read from gallery work `assetId`, so it still counts
 *  as that work after a restart; `unmarkedOnly` leaves a picture that stands for another work as it is. */
export function studioMarkPictureAsset(
  attachments: StudioAttachments<StudioReference>,
  base64: string,
  assetId: string,
  unmarkedOnly = false
): StudioAttachments<StudioReference> {
  const mark = (entry: StudioReference): StudioReference =>
    entry.base64 === base64 && entry.assetId !== assetId && !(unmarkedOnly && entry.assetId)
      ? { ...entry, assetId }
      : entry;
  const pictures = attachments.pictures.map((entry) => entry && mark(entry));
  const keptPictures = attachments.keptPictures.map(mark);
  const changed =
    pictures.some((entry, index) => entry !== attachments.pictures[index]) ||
    keptPictures.some((entry, index) => entry !== attachments.keptPictures[index]);
  return changed ? { ...attachments, pictures, keptPictures } : attachments;
}

/** One rule for "Use as reference" across the gallery tile, its right-click menu, and detail view. */
export function studioReferenceActionState<R extends StudioPictureLike = StudioReference>({
  controls,
  hasLane,
  kind,
  options,
  attachments,
  assetKind,
  assetId,
  shownCopy = false,
  busy = false,
}: {
  controls: MediaControls;
  hasLane: boolean;
  kind: MediaKind;
  options: Pick<StudioOptions, 'referenceMode' | 'videoOperation'>;
  attachments: StudioAttachments<R>;
  assetKind: MediaKind;
  assetId?: string;
  /** The work's bytes are confirmed to be those of a picture shown for another work. */
  shownCopy?: boolean;
  busy?: boolean;
}): StudioActionState {
  if (busy) return { enabled: false, busy: true, reason: t('Loading original…') };
  if (!hasLane) {
    return {
      enabled: false,
      reason: t('No model available.'),
    };
  }
  const way = studioWayFor(controls, kind, options, [assetKind]);
  if (way === null) {
    let reason = t("This model doesn't support reference images.");
    if (assetKind === 'video') reason = t("This model doesn't support reference videos.");
    else if (assetKind === 'audio') reason = t("This model doesn't support reference audio.");
    return { enabled: false, reason };
  }
  if (assetId && (shownCopy || studioAssetAlreadyAttached(attachments, { id: assetId, kind: assetKind }))) {
    return { enabled: false, reason: t('Already attached.') };
  }
  if (!studioAttachmentsTakeOneMore(controls, kind, options, assetKind, attachments)) {
    let reason = t('Reference image slots full.');
    if (assetKind === 'video') {
      reason = t('Reference video slots full.');
    } else if (assetKind === 'audio') {
      reason = t('Reference audio slots full.');
    }
    return { enabled: false, full: true, reason };
  }
  return { enabled: true, busy: false, reason: '' };
}

/** Whether a lane's video models take audio-clip input (`maxAudioReferences`), not merely video output. */
function laneSupportsAudioToVideo(entry: MediaLane): boolean {
  const spec = laneSpec(entry, 'video');
  if (spec) {
    return spec.models.some((option) => {
      const found = modelControls(spec, option.id);
      return studioVideoWays(found, 'video').some((id) => studioWayRoom(found, 'video', id).audio > 0);
    });
  }
  // Signed-out lanes carry no model catalog yet; only connector lanes (Dreamina) offer video models with audio input.
  return Boolean(entry.supportedKinds?.includes('video') && entry.authType === 'connector');
}

/** Availability and disabled reason (naming which provider to sign in to) for "To video". */
export function studioMakeVideoState({
  lanes,
  soundVideo,
  pictureVideo,
  assetKind,
  busy = false,
}: {
  lanes: readonly MediaLane[];
  soundVideo: StudioSoundVideoTarget | null;
  pictureVideo: StudioPictureVideoTarget | null;
  assetKind: MediaKind;
  busy?: boolean;
}): StudioActionState {
  if (assetKind === 'video') return { enabled: false, reason: '' };
  if (busy) return { enabled: false, busy: true, reason: t('Loading original…') };
  const isAudio = assetKind === 'audio';
  if (isAudio ? soundVideo : pictureVideo) return { enabled: true, busy: false, reason: '' };
  if (lanes.some((entry) => entry.authenticated && entry.supportedKinds?.includes('video') && entry.catalogPending)) {
    return { enabled: false, reason: t('Loading video models…') };
  }
  const signedOut = lanes.filter(
    (entry) =>
      !entry.authenticated && (isAudio ? laneSupportsAudioToVideo(entry) : entry.supportedKinds?.includes('video'))
  );
  const cleanCandidates = signedOut.filter((entry) => !entry.unavailableReason);
  const providers = uniqueLaneLabels(cleanCandidates.length ? cleanCandidates : signedOut);
  if (providers.length) {
    return {
      enabled: false,
      reason: isAudio
        ? t('Sign in to {{providers}} to make a video from audio.', { providers: providers.join(', ') })
        : t('Sign in to {{providers}} to make a video from an image.', { providers: providers.join(', ') }),
    };
  }
  return {
    enabled: false,
    reason: isAudio
      ? t('No connected video model supports audio.')
      : t('No connected video model supports images.'),
  };
}

/** Resolves the route Reuse prompt will land on, reporting when a signed-out provider or missing model caused a switch. */
export function resolveStudioReuseRoute(
  lanes: readonly MediaLane[],
  asset: Pick<MediaAsset, 'kind' | 'lane' | 'model'>
): StudioReuseRoute {
  const available = lanes.filter((entry) => entry.authenticated && entry.kinds.includes(asset.kind));
  const original = available.find((entry) => entry.id === asset.lane) ?? null;
  if (original) {
    const spec = laneSpec(original, asset.kind);
    const exact = spec?.models.find((entry) => entry.id === asset.model);
    if (exact) {
      return {
        available: true,
        lane: original.id,
        laneLabel: original.label,
        model: exact.id,
        modelLabel: exact.label || exact.id,
        switched: false,
        signedOut: false,
        originalLaneLabel: original.label,
      };
    }
    const fallbackModel = resolveStudioModel(spec, asset.model);
    const fallbackLabel = spec?.models.find((entry) => entry.id === fallbackModel)?.label || fallbackModel;
    return {
      available: true,
      lane: original.id,
      laneLabel: original.label,
      model: fallbackModel,
      modelLabel: fallbackLabel,
      switched: true,
      signedOut: false,
      originalLaneLabel: original.label,
    };
  }
  const recorded = lanes.find((entry) => entry.id === asset.lane) ?? null;
  const originalLaneLabel = recorded?.label || asset.lane;
  const signedOut = !recorded?.authenticated;
  const fallback = available[0] ?? null;
  if (!fallback) {
    return { available: false, signedOut, originalLaneLabel };
  }
  const fallbackSpec = laneSpec(fallback, asset.kind);
  const fallbackModel = resolveStudioModel(fallbackSpec, '');
  const fallbackLabel = fallbackSpec?.models.find((entry) => entry.id === fallbackModel)?.label || fallbackModel;
  return {
    available: true,
    lane: fallback.id,
    laneLabel: fallback.label,
    model: fallbackModel,
    modelLabel: fallbackLabel,
    switched: true,
    signedOut,
    originalLaneLabel,
  };
}

/** Why `assetId` (an audio clip) cannot join `target` right now, or '' when it fits without dropping any held sound. */
function studioSoundVideoRoomError<R extends StudioPictureLike = StudioReference>(
  target: StudioSoundVideoTarget,
  attachments: StudioAttachments<R>,
  assetId: string
): string {
  const soundContext: StudioSlotContext = {
    room: studioWayRoom(target.controls, 'video', target.way),
    way: target.way,
    rework: false,
  };
  const fitted = studioFitAttachments(attachments, soundContext);
  if (fitted.audios.some((clip) => clip.assetId === assetId)) return '';
  const spare = studioVisibleRoomSpare(fitted, soundContext);
  if (spare.audio <= 0) {
    return soundContext.room.audio === 1
      ? t('{{model}} already has an audio clip. Remove it first.', { model: target.modelLabel })
      : t('{{model}} is at its {{limit}}-clip audio limit. Remove one first.', {
          model: target.modelLabel,
          limit: soundContext.room.audio,
        });
  }
  if (spare.total <= 0) {
    return t('{{model}} reference slots full (max {{limit}}). Remove one first.', {
      model: target.modelLabel,
      limit: soundContext.room.total ?? studioRoomSize(soundContext.room),
    });
  }
  return '';
}

interface StudioAssetRoutesInput extends StudioDraftSetters {
  lanes: readonly MediaLane[];
  lane: MediaLane | null;
  laneId: string;
  model: string;
  routes?: Partial<Record<MediaKind, StudioKindRoute>>;
  videoRoute?: { laneId?: string; model?: string };
  kind: MediaKind;
  options: StudioOptions;
  prompt: string;
  attachments: StudioAttachments<StudioReference>;
  /** Live draft reader used at replacement time so Undo preserves edits made before/during async work. */
  getDraft?: () => StudioDraftSnapshot;
  controls: MediaControls;
  clipLookOf: (asset: MediaAsset) => Pick<StudioClip, 'poster' | 'seconds'>;
  addAssetClip: (
    asset: MediaAsset,
    look: Pick<StudioClip, 'poster' | 'seconds'>,
    target?: StudioSlotTarget | null
  ) => boolean;
  addAssetReference: (asset: MediaAsset, target?: StudioSlotTarget | null) => Promise<void>;
  startVideoFrom: (asset: MediaAsset, target: { lane: string; model: string }) => Promise<void>;
  setSelected(asset: MediaAsset | null): void;
  promptRef: RefObject<HTMLTextAreaElement | null>;
  busyReferenceIds?: ReadonlySet<string>;
  setBusyReferenceIds?: Dispatch<SetStateAction<ReadonlySet<string>>>;
  busyVideoIds?: ReadonlySet<string>;
  setBusyVideoIds?: Dispatch<SetStateAction<ReadonlySet<string>>>;
  /** Gallery works whose picture is shown as another work of the same bytes. */
  shownPictureIds?: ReadonlySet<string>;
  showToast?: typeof showDesktopToast;
}

function addBusyId(setBusy: Dispatch<SetStateAction<ReadonlySet<string>>> | undefined, id: string): void {
  setBusy?.((current) => {
    if (current.has(id)) return current;
    const next = new Set(current);
    next.add(id);
    return next;
  });
}

function removeBusyId(setBusy: Dispatch<SetStateAction<ReadonlySet<string>>> | undefined, id: string): void {
  setBusy?.((current) => {
    if (!current.has(id)) return current;
    const next = new Set(current);
    next.delete(id);
    return next;
  });
}

function buildStudioAssetRoutes(
  {
    lanes,
    lane,
    laneId,
    model,
    routes,
    kind,
    options,
    prompt,
    attachments,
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
    busyReferenceIds,
    setBusyReferenceIds,
    busyVideoIds,
    setBusyVideoIds,
    shownPictureIds,
    showToast = showDesktopToast,
  }: StudioAssetRoutesInput,
  soundVideo: StudioSoundVideoTarget | null,
  pictureVideo: StudioPictureVideoTarget | null
) {
  const referenceActionState = (asset: Pick<MediaAsset, 'id' | 'kind'>): StudioActionState =>
    studioReferenceActionState({
      controls,
      hasLane: Boolean(lane),
      kind,
      options,
      attachments,
      assetKind: asset.kind,
      assetId: asset.id,
      shownCopy: Boolean(shownPictureIds?.has(asset.id)),
      busy: Boolean(busyReferenceIds?.has(asset.id)),
    });

  const makeVideoState = (asset: Pick<MediaAsset, 'id' | 'kind'>): StudioActionState =>
    studioMakeVideoState({
      lanes,
      soundVideo,
      pictureVideo,
      assetKind: asset.kind,
      busy: Boolean(busyVideoIds?.has(asset.id)),
    });

  /** `target`: the slot a work dropped on fills or replaces, which a full set of slots allows too. */
  const takeAsReference = async (asset: MediaAsset, target?: StudioSlotTarget | null): Promise<void> => {
    const state = referenceActionState(asset);
    if ((!state.enabled && !target) || state.busy) return;
    if (asset.kind === 'image') {
      addBusyId(setBusyReferenceIds, asset.id);
      try {
        await addAssetReference(asset, target);
      } finally {
        removeBusyId(setBusyReferenceIds, asset.id);
      }
      return;
    }
    if (addAssetClip(asset, clipLookOf(asset), target)) {
      setSelected(null);
      promptRef.current?.focus({ preventScroll: true });
    }
  };

  const makeVideo = async (asset: MediaAsset): Promise<void> => {
    const state = makeVideoState(asset);
    if (!state.enabled || state.busy) return;
    if (asset.kind === 'audio') {
      if (!soundVideo) return;
      const liveDraft = getDraft ? getDraft() : { kind, laneId, model, routes, options, prompt, attachments };
      const roomError = studioSoundVideoRoomError(soundVideo, liveDraft.attachments, asset.id);
      if (roomError) {
        showToast(roomError, 'warn', { groupKey: `studio-sound-room:${asset.id}` });
        return;
      }
      const previous = cloneStudioDraft(liveDraft);
      const soundContext: StudioSlotContext = {
        room: studioWayRoom(soundVideo.controls, 'video', soundVideo.way),
        way: soundVideo.way,
        rework: false,
      };
      setKind('video');
      setLaneId(soundVideo.lane);
      setModel(soundVideo.model);
      setOptions((current) => studioPickWay(current, soundVideo.controls, soundVideo.way));
      setSelected(null);
      const sound: StudioClip = {
        kind: 'audio',
        mime: asset.mime,
        name: asset.prompt,
        assetId: asset.id,
        ...clipLookOf(asset),
      };
      // Room was checked against the fitted slots above, so adding never drops a held sound.
      setAttachments((current) => {
        const fitted = studioFitAttachments(current, soundContext);
        if (studioShowsClip(fitted, sound)) return fitted;
        return studioSlotAdd(fitted, soundContext, [{ kind: 'audio', item: sound }]).state;
      });
      promptRef.current?.focus({ preventScroll: true });
      showToast(t('Switched to video with this audio.'), 'info', {
        groupKey: 'studio-draft-replace',
        action: {
          label: t('Undo'),
          run: () =>
            restoreStudioDraft(previous, {
              setKind,
              setLaneId,
              setModel,
              setRoutes,
              setOptions,
              setPrompt,
              setAttachments,
            }),
        },
      });
      return;
    }
    if (!pictureVideo) return;
    addBusyId(setBusyVideoIds, asset.id);
    try {
      await startVideoFrom(asset, pictureVideo);
    } finally {
      removeBusyId(setBusyVideoIds, asset.id);
    }
  };

  return {
    soundVideo,
    pictureVideo,
    referenceActionState,
    makeVideoState,
    takeAsReference,
    makeVideo,
  };
}

/** Pure factory for the Studio asset-route actions (`makeVideo`, `takeAsReference`, `referenceActionState`, `makeVideoState`). */
export function createStudioAssetRoutes(input: StudioAssetRoutesInput) {
  return buildStudioAssetRoutes(
    input,
    studioSoundVideoTarget(input.lanes),
    studioPictureVideoTarget(input.lanes, input.laneId, input.model, input.videoRoute ?? input.routes?.video)
  );
}

interface RememberedPicture {
  asset: MediaAsset;
  digest: string;
  length: number;
  /** The work a shown picture of these very bytes stands for, when that is another one. */
  copyOf?: string;
}

/** Pictures read from the gallery in this session, kept as a digest each, never as bytes, until their work is deleted.
 *  A shown picture of the same length and digest is only a candidate: the work's original is read again and, when its
 *  bytes are the same, the picture is marked as that work, or, when it already stands for another work, this work is
 *  recorded as its copy. Either one then shows "Use as reference" disabled across tiles, menus, and detail view. */
export function useStudioAssetPictureIndex({
  attachments,
  setAttachments,
  readPicture,
  digestOf = studioPictureDigest,
}: {
  attachments: StudioAttachments<StudioReference>;
  setAttachments: Dispatch<SetStateAction<StudioAttachments<StudioReference>>>;
  /** A gallery picture's base64, read again from the asset store. */
  readPicture: (asset: MediaAsset) => Promise<string>;
  digestOf?: (base64: string) => string;
}) {
  const [remembered, setRemembered] = useState<ReadonlyMap<string, RememberedPicture>>(() => new Map());
  const digests = useRef(new WeakMap<StudioReference, string>());
  const compared = useRef(new WeakMap<StudioReference, Set<string>>());
  const rememberPicture = useCallback(
    (asset: MediaAsset, base64: string) => {
      if (!asset.id || !base64) return;
      const digest = digestOf(base64);
      setRemembered((current) => {
        const held = current.get(asset.id);
        if (held?.digest === digest && held.length === base64.length) return current;
        return new Map(current).set(asset.id, { asset, digest, length: base64.length });
      });
    },
    [digestOf]
  );
  useEffect(
    () =>
      onStudioAssetReferencesRemoved((assetId) =>
        setRemembered((current) => {
          if (!current.has(assetId)) return current;
          const next = new Map(current);
          next.delete(assetId);
          return next;
        })
      ),
    []
  );
  useEffect(() => {
    for (const [assetId, { asset, digest, length }] of remembered) {
      if (attachments.pictures.some((entry) => entry?.assetId === assetId)) continue;
      for (const entry of attachments.pictures) {
        if (!entry || entry.base64.length !== length) continue;
        const seen = compared.current.get(entry) ?? new Set<string>();
        if (seen.has(assetId)) continue;
        let entryDigest = digests.current.get(entry);
        if (entryDigest === undefined) {
          entryDigest = digestOf(entry.base64);
          digests.current.set(entry, entryDigest);
        }
        if (entryDigest !== digest) continue;
        seen.add(assetId);
        compared.current.set(entry, seen);
        const { base64, assetId: shownAs } = entry;
        void readPicture(asset).then(
          (read) => {
            if (read !== base64) return;
            // Marking a picture that stands for a work already would only hand it back and forth between copies.
            if (!shownAs) {
              setAttachments((current) => studioMarkPictureAsset(current, base64, assetId, true));
              return;
            }
            setRemembered((current) => {
              const held = current.get(assetId);
              return held && held.copyOf !== shownAs ? new Map(current).set(assetId, { ...held, copyOf: shownAs }) : current;
            });
          },
          () => undefined
        );
      }
    }
  }, [attachments, digestOf, readPicture, remembered, setAttachments]);
  const shownPictureIds = useMemo(() => {
    const marked = new Set(attachments.pictures.map((entry) => entry?.assetId));
    const shown = new Set<string>();
    for (const [assetId, { copyOf }] of remembered) if (copyOf && marked.has(copyOf)) shown.add(assetId);
    return shown;
  }, [attachments, remembered]);
  return { rememberPicture, shownPictureIds };
}

/** React hook wrapper for `StudioView.tsx` that tracks per-asset busy download state for "Use as reference" and "To video". */
export function useStudioAssetRoutes(
  input: Omit<StudioAssetRoutesInput, 'busyReferenceIds' | 'setBusyReferenceIds' | 'busyVideoIds' | 'setBusyVideoIds'>
) {
  const [busyReferenceIds, setBusyReferenceIds] = useState<ReadonlySet<string>>(() => new Set());
  const [busyVideoIds, setBusyVideoIds] = useState<ReadonlySet<string>>(() => new Set());
  const soundVideo = useMemo(() => studioSoundVideoTarget(input.lanes), [input.lanes]);
  const videoRoute = input.videoRoute ?? input.routes?.video;
  const videoLaneId = videoRoute?.laneId;
  const videoModel = videoRoute?.model;
  const pictureVideo = useMemo(
    () => studioPictureVideoTarget(input.lanes, input.laneId, input.model, { laneId: videoLaneId, model: videoModel }),
    [input.lanes, input.laneId, input.model, videoLaneId, videoModel]
  );
  const routes = buildStudioAssetRoutes(
    {
      ...input,
      busyReferenceIds,
      setBusyReferenceIds,
      busyVideoIds,
      setBusyVideoIds,
    },
    soundVideo,
    pictureVideo
  );
  return {
    ...routes,
    busyReferenceIds,
    busyVideoIds,
  };
}
