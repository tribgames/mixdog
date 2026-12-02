import {
  DESKTOP_READ_CAPABILITIES,
  type DesktopApi,
  type DesktopCapability,
  type DesktopReadCapability,
} from '../shared/contract';
import { readGlobalCapabilities } from './global-capability-reads';
import { t } from './i18n';
import { isRemoteHostRenderer } from './remote-ui-projection';

export type MediaKind = 'image' | 'video' | 'audio';
export const MEDIA_KINDS: MediaKind[] = ['image', 'video', 'audio'];

export function mediaKindLabel(kind: MediaKind): string {
  if (kind === 'audio') return t('Audio');
  return kind === 'video' ? t('Video') : t('Image');
}

/** How many results of a kind one run returns, in words. */
export function mediaCountLabel(kind: MediaKind, count: number): string {
  if (kind === 'audio') return t('{{count}} clips', { count });
  return kind === 'video' ? t('{{count}} videos', { count }) : t('{{count}} images', { count });
}
export type StudioApi = Partial<
  Pick<
    DesktopApi,
    | 'invokeCapability'
    | 'readCapabilities'
    | 'mediaUrl'
    | 'openAttachmentImage'
    | 'openMediaAsset'
    | 'openMediaFolder'
    | 'sections'
  >
>;
export type RecordValue = Record<string, unknown>;

interface MediaModel {
  id: string;
  label: string;
  description?: string;
  requestModel?: string;
  /** The brand the lane lists the model under, where it lists several: a gateway's maker, a model line. */
  brand?: string;
  /** Effective controls for this model (lane defaults + model overrides). */
  controls?: MediaControls;
  /** The edits an image model makes of a finished picture. */
  edits?: MediaModelEdits;
}

/** What an image model can do to a finished picture, as the runtime judges it from the model's controls. */
export interface MediaModelEdits {
  cutout?: Record<string, never>;
  upscale?: { resolutions: string[] };
  area?: Record<string, never>;
  retouch?: Record<string, never>;
  expand?: { ratios: string[] };
}

export type StudioEditId = keyof MediaModelEdits;

/** One edit of a studio picture: the edit, the picture by its id, and what the edit takes. */
export interface StudioEdit {
  id: StudioEditId;
  assetId: string;
  /** The size an upscale reaches. */
  resolution?: string;
  /** The aspect ratio a widened frame takes. */
  ratio?: string;
  /** What changes, in words. */
  instruction?: string;
  /** The painted area as a PNG data URL: its opaque pixels are the area. */
  mask?: string;
}

export interface MediaReferenceLimits {
  resolution?: string[];
  durationRange?: [number, number];
}

export interface MediaControls {
  aspectRatio?: string[];
  resolution?: string[];
  size?: string[];
  quality?: string[];
  background?: string[];
  /** Thinking levels a Gemini image model offers; Auto leaves it to the model. */
  thinking?: string[];
  /** Whether a video keeps the sound generated with it. */
  audio?: string[];
  durationRange?: [number, number];
  durations?: number[];
  /** Discrete clip lengths accepted at a specific resolution (e.g. Veo at 1080p takes 8 s only). */
  durationsByResolution?: Record<string, number[]>;
  /** Clip length range when pinning a first and a last frame (e.g. Gemini Omni: 3–10 s). */
  firstLastFrameDurationRange?: [number, number];
  /** Tighter resolution or length limits when a video uses references, multiple frames or voices. */
  referenceLimits?: MediaReferenceLimits;
  /** How many reference images this model accepts. */
  maxReferences?: number;
  /** The fewest pictures a run takes: the model starts from a picture. */
  minReferences?: number;
  /** How many results one generation may return at once. */
  maxCount?: number;
  /** How a video reads its pictures: as frames it pins, or as references it follows. */
  referenceModes?: string[];
  /** The most frames a video pins: a first, keyframes between and a last. */
  maxFrames?: number;
  /** The file formats an image engine writes; a GIF holds `frameRange` frames. */
  format?: string[];
  frameRange?: [number, number];
  /** Google Search grounding: off, the web, or the web and its pictures. */
  search?: string[];
  /** The voices speech reads in, or a video lends its people (up to `maxVoices`). */
  voices?: StudioVoice[];
  maxVoices?: number;
  /** The speech reads only in one of `voices`: there is no Auto. */
  voiceRequired?: boolean;
  /** Video and audio clips a generation can follow. */
  maxVideoReferences?: number;
  maxAudioReferences?: number;
  /** How many references of all types a reference way takes together, when fewer than its types add up to. */
  maxTotalReferences?: number;
  /** What the model can do to one video it is given, and how many seconds an extension adds. */
  videoOperations?: string[];
  extendRange?: [number, number];
}

export interface StudioVoice {
  id: string;
  label: string;
}

/** A video or an audio clip a run follows or reworks: a studio work sent by its id, or a picked file. */
export interface StudioClip {
  kind: 'video' | 'audio';
  mime: string;
  name: string;
  assetId?: string;
  base64?: string;
  /** What its slot shows: a video's first frame and the clip's length in seconds. */
  poster?: string;
  seconds?: number;
}

/** A file a run takes: a picture, or a video or an audio clip. */
export type StudioInput = 'image' | StudioClip['kind'];

/** How many of each input a run takes, and how many in all when that is fewer than they add up to. */
export type StudioRoom = Record<StudioInput, number> & { total?: number };

/** The ways a video model makes its clip: how it reads its pictures, then what it does to one video. */
export function studioVideoWays(controls: MediaControls, kind: MediaKind): string[] {
  return kind === 'video' ? [...(controls.referenceModes ?? []), ...(controls.videoOperations ?? [])] : [];
}

/** Whether `way` reworks one video (an edit or an extension) instead of reading pictures. */
export function studioWayReworks(controls: MediaControls, way: string): boolean {
  return Boolean(way && controls.videoOperations?.includes(way));
}

/** The way in use: the rework or the reference mode picked, else the model's first way. */
export function studioVideoWay(
  controls: MediaControls,
  kind: MediaKind,
  options: Pick<StudioOptions, 'referenceMode' | 'videoOperation'>
): string {
  const ways = studioVideoWays(controls, kind);
  if (ways.includes(options.videoOperation)) return options.videoOperation;
  return ways.includes(options.referenceMode) ? options.referenceMode : ways[0] || '';
}

/** What a run takes in `way`: frames are pictures only, a rework its one video, and any other way the
 *  model's references. Image and audio runs have no ways and take the model's references. */
export function studioWayRoom(controls: MediaControls, kind: MediaKind, way: string): StudioRoom {
  const references = {
    image: controls.maxReferences ?? (kind === 'video' ? 7 : 5),
    video: controls.maxVideoReferences ?? 0,
    audio: controls.maxAudioReferences ?? 0,
  };
  if (kind !== 'video') return references;
  if (way === 'first_last_frame') return { image: controls.maxFrames ?? 1, video: 0, audio: 0 };
  if (studioWayReworks(controls, way)) return { image: 0, video: 1, audio: 0 };
  if (!way) return { image: 0, video: 0, audio: 0 };
  return controls.maxTotalReferences ? { ...references, total: controls.maxTotalReferences } : references;
}

/** The most of each input any way of the model takes: what the composer keeps across ways. */
export function studioModelRoom(controls: MediaControls, kind: MediaKind): StudioRoom {
  if (kind !== 'video') return studioWayRoom(controls, kind, '');
  const rooms = studioVideoWays(controls, kind).map((way) => studioWayRoom(controls, kind, way));
  const most = (input: StudioInput) => Math.max(0, ...rooms.map((room) => room[input]));
  return { image: most('image'), video: most('video'), audio: most('audio') };
}

/** How many inputs `room` takes in all. */
export function studioRoomSize(room: StudioRoom): number {
  return Math.min(room.image + room.video + room.audio, room.total ?? Number.POSITIVE_INFINITY);
}

/** The way new `inputs` join: the way in use when it takes all of them, else the first way that does; failing
 *  that, the way in use or else the first way that takes any of them; null when none does. */
export function studioWayFor(
  controls: MediaControls,
  kind: MediaKind,
  options: Pick<StudioOptions, 'referenceMode' | 'videoOperation'>,
  inputs: readonly StudioInput[]
): string | null {
  const takes = (way: string, input: StudioInput) => studioWayRoom(controls, kind, way)[input] > 0;
  const current = studioVideoWay(controls, kind, options);
  const ways = [current, ...studioVideoWays(controls, kind).filter((way) => way !== current)];
  return (
    ways.find((way) => inputs.every((input) => takes(way, input))) ??
    ways.find((way) => inputs.some((input) => takes(way, input))) ??
    null
  );
}

/** The options with `way` in use: a rework as the video task, a reference mode with none. */
export function studioPickWay(options: StudioOptions, controls: MediaControls, way: string): StudioOptions {
  if (studioWayReworks(controls, way)) return { ...options, videoOperation: way };
  return { ...options, referenceMode: way, videoOperation: '' };
}

/** The options a saved run restores over `current`: its own way, not one left from the run before. */
export function studioRestoredOptions(current: StudioOptions, recorded: Partial<StudioOptions> = {}): StudioOptions {
  return { ...current, referenceMode: '', videoOperation: '', ...recorded };
}

/** A picture with base64 content identity. */
export interface StudioPictureLike {
  base64: string;
}

/** Remembered frame slots by picture base64 key. `null` is a slot the user emptied, which held pictures never
 *  refill; an absent `first` or `last`, or a keyframe past the list's end, was never filled and takes a held
 *  picture once the room shows it. */
export interface StudioFrameLayout {
  first?: string | null;
  keyframes: (string | null)[];
  last?: string | null;
}

/** What the composer holds across kinds, models and ways.
 *  `pictures`, `videos` and `audios` are the current way's visible slots (a `null` in `pictures` is an
 *  emptied frame slot holding its place). `kept*` hold attachments the current room does not show; they are
 *  never sent, never pop in on removal or into a slot the user emptied, and return when a room shows them or
 *  the user adds one again. */
export interface StudioAttachments<R extends StudioPictureLike = StudioPictureLike> {
  pictures: (R | null)[];
  videos: StudioClip[];
  audios: StudioClip[];
  keptPictures: R[];
  keptVideos: StudioClip[];
  keptAudios: StudioClip[];
  frameLayout?: StudioFrameLayout;
  /** The user emptied a rework way's source video; held videos stay kept until one is put there. */
  sourceEmptied?: boolean;
  /** How the user last left each list; a refit keeps it. */
  arranged?: Partial<Record<StudioInput, StudioArrangement>>;
}

/** How the user last left a list of slots: how many it showed, in a room of how many. Kept items fill only room
 *  beyond it, never a place the user emptied. */
export interface StudioArrangement {
  room: number;
  shown: number;
}

/** The slot places a draft keeps beside its attachments. */
export type StudioSavedSlots = Pick<StudioAttachments, 'frameLayout' | 'sourceEmptied' | 'arranged'>;

export const EMPTY_STUDIO_ATTACHMENTS: StudioAttachments<never> = {
  pictures: [],
  videos: [],
  audios: [],
  keptPictures: [],
  keptVideos: [],
  keptAudios: [],
};

/** The active room and way that pure slot operations act against. */
export interface StudioSlotContext {
  room: StudioRoom;
  way: string;
  rework: boolean;
}

export type StudioFrameSlot =
  | { kind: 'frame'; role: 'first' }
  | { kind: 'frame'; role: 'last' }
  | { kind: 'frame'; role: 'keyframe'; index: number };

/** One addressed slot in the composer or session panel. */
export type StudioSlotTarget =
  | StudioFrameSlot
  | { kind: 'image'; index: number }
  | { kind: 'video'; index: number }
  | { kind: 'audio'; index: number };

/** An attachment handed to `studioSlotPut` or `studioSlotAdd`. */
export type StudioSlotItem<R extends StudioPictureLike = StudioPictureLike> =
  | { kind: 'image'; item: R }
  | { kind: 'video'; item: StudioClip }
  | { kind: 'audio'; item: StudioClip };

export type StudioSlotOutcome = 'ok' | 'duplicate' | 'full' | 'invalid' | 'noop';

export interface StudioSlotResult<R extends StudioPictureLike = StudioPictureLike> {
  state: StudioAttachments<R>;
  outcome: StudioSlotOutcome;
}

/** The pinned-frame slots read from `pictures`, and which empty slots must be filled before Generate runs. */
export interface StudioFrameSlots<R = unknown> {
  first: R | null;
  keyframes: (R | null)[];
  last: R | null;
  firstRequired: boolean;
  lastRequired: boolean;
  requiredKeyframes: number[];
  canAddKeyframe: boolean;
  valid: boolean;
}

function sameStudioPicture(a: StudioPictureLike, b: StudioPictureLike): boolean {
  return Boolean(a.base64 && a.base64 === b.base64);
}

export function sameStudioClip(a: StudioClip, b: StudioClip): boolean {
  if (a.kind !== b.kind) return false;
  if (a.assetId || b.assetId) return Boolean(a.assetId && a.assetId === b.assetId);
  return Boolean(a.base64 && a.base64 === b.base64);
}

export function studioSlotContext(
  controls: MediaControls,
  kind: MediaKind,
  options: Pick<StudioOptions, 'referenceMode' | 'videoOperation'>
): StudioSlotContext {
  const way = studioVideoWay(controls, kind, options);
  return { room: studioWayRoom(controls, kind, way), way, rework: studioWayReworks(controls, way) };
}

function decomposeFrameSlots<R>(pictures: readonly (R | null)[]): {
  first: R | null;
  keyframes: (R | null)[];
  last: R | null;
} {
  if (!pictures.length) return { first: null, keyframes: [], last: null };
  if (pictures.length === 1) return { first: pictures[0] ?? null, keyframes: [], last: null };
  return {
    first: pictures[0] ?? null,
    keyframes: pictures.slice(1, -1).map((item) => item ?? null),
    last: pictures[pictures.length - 1] ?? null,
  };
}

function packFrameSlots<R>(first: R | null, keyframes: readonly (R | null)[], last: R | null): (R | null)[] {
  const trimmed = [...keyframes];
  while (trimmed.length > 0 && trimmed[trimmed.length - 1] === null) trimmed.pop();
  if (trimmed.length > 0) return [first, ...trimmed, last];
  if (last !== null) return [first, last];
  if (first !== null) return [first];
  return [];
}

/** Frame slots and validity for `first_last_frame`: an empty First before Last, an empty Last after
 *  keyframes, or an empty keyframe before a later keyframe cannot be sent as shown. */
export function studioFrameSlots<R>(
  pictures: readonly (R | null)[],
  controls: Pick<MediaControls, 'minReferences'>,
  room: Pick<StudioRoom, 'image'>
): StudioFrameSlots<R> {
  const maxFrames = Math.max(0, room.image);
  const minRefs = controls.minReferences ?? 0;
  if (maxFrames === 0) {
    return {
      first: null,
      keyframes: [],
      last: null,
      firstRequired: false,
      lastRequired: false,
      requiredKeyframes: [],
      canAddKeyframe: false,
      valid: minRefs === 0,
    };
  }
  if (maxFrames === 1) {
    const first = pictures[0] ?? null;
    const firstRequired = !first && minRefs > 0;
    return {
      first,
      keyframes: [],
      last: null,
      firstRequired,
      lastRequired: false,
      requiredKeyframes: [],
      canAddKeyframe: false,
      valid: !firstRequired && (first ? 1 : 0) >= minRefs,
    };
  }
  const { first, keyframes, last } = decomposeFrameSlots(pictures.slice(0, maxFrames));
  const shownKeyframes = maxFrames === 2 ? [] : keyframes;
  const hasKeyframes = shownKeyframes.some((entry) => entry !== null);
  const firstRequired = first === null && (minRefs > 0 || last !== null || hasKeyframes);
  const lastRequired = last === null && (hasKeyframes || minRefs >= 2);
  const requiredKeyframes = shownKeyframes.flatMap((entry, index) => (entry === null ? [index] : []));
  const filled =
    (first !== null ? 1 : 0) + (last !== null ? 1 : 0) + shownKeyframes.filter((entry) => entry !== null).length;
  const canAddKeyframe = maxFrames > 2 && (last !== null || hasKeyframes) && 2 + shownKeyframes.length < maxFrames;
  const valid = !firstRequired && !lastRequired && requiredKeyframes.length === 0 && filled >= minRefs;
  return {
    first,
    keyframes: shownKeyframes,
    last,
    firstRequired,
    lastRequired,
    requiredKeyframes,
    canAddKeyframe,
    valid,
  };
}

/** Every picture and clip currently attached, both shown and kept, in order. */
export function studioAllAttachments<R extends StudioPictureLike>(
  state: StudioAttachments<R>
): { references: R[]; clips: StudioClip[] } {
  const references = [...state.pictures.filter((entry): entry is R => entry !== null), ...state.keptPictures];
  const clips = [...state.videos, ...state.keptVideos, ...state.audios, ...state.keptAudios];
  return { references, clips };
}

/** What the current slots show and send. */
export function studioShownAttachments<R extends StudioPictureLike>(
  state: StudioAttachments<R>
): { references: R[]; clips: StudioClip[]; count: number } {
  const references = state.pictures.filter((entry): entry is R => entry !== null);
  const clips = [...state.videos, ...state.audios];
  return { references, clips, count: references.length + clips.length };
}

/** How many attached items are held out of sight by the current kind, model or way. */
export function studioKeptCount<R extends StudioPictureLike>(state: StudioAttachments<R>): number {
  return state.keptPictures.length + state.keptVideos.length + state.keptAudios.length;
}

/** Whether the current slots show `picture`; a kept one is held but not shown. */
export function studioShowsPicture<R extends StudioPictureLike>(
  state: StudioAttachments<R>,
  picture: StudioPictureLike
): boolean {
  return state.pictures.some((entry) => entry !== null && sameStudioPicture(entry, picture));
}

/** Whether the current slots show `clip`; a kept one is held but not shown. */
export function studioShowsClip<R extends StudioPictureLike>(state: StudioAttachments<R>, clip: StudioClip): boolean {
  return (clip.kind === 'video' ? state.videos : state.audios).some((entry) => sameStudioClip(entry, clip));
}

/** Whether the current slots show `entry`; a kept one is held but not shown. */
export function studioShowsItem<R extends StudioPictureLike>(
  state: StudioAttachments<R>,
  entry: StudioSlotItem<StudioPictureLike>
): boolean {
  return entry.kind === 'image' ? studioShowsPicture(state, entry.item) : studioShowsClip(state, entry.item);
}

/** Whether `entry` is attached, shown or kept. */
export function studioHoldsItem<R extends StudioPictureLike>(
  state: StudioAttachments<R>,
  entry: StudioSlotItem<StudioPictureLike>
): boolean {
  return entry.kind === 'image' ? studioHasPicture(state, entry.item) : studioHasClip(state, entry.item);
}

function studioHasPicture<R extends StudioPictureLike>(
  state: StudioAttachments<R>,
  picture: StudioPictureLike
): boolean {
  return studioShowsPicture(state, picture) || state.keptPictures.some((entry) => sameStudioPicture(entry, picture));
}

function studioHasClip<R extends StudioPictureLike>(state: StudioAttachments<R>, clip: StudioClip): boolean {
  const kept = clip.kind === 'video' ? state.keptVideos : state.keptAudios;
  return studioShowsClip(state, clip) || kept.some((entry) => sameStudioClip(entry, clip));
}

function dedupePictures<R extends StudioPictureLike>(items: readonly R[]): R[] {
  const unique: R[] = [];
  for (const item of items) {
    if (item.base64 && !unique.some((entry) => sameStudioPicture(entry, item))) unique.push(item);
  }
  return unique;
}

function dedupeClips(items: readonly StudioClip[]): StudioClip[] {
  const unique: StudioClip[] = [];
  for (const item of items) {
    if (!unique.some((entry) => sameStudioClip(entry, item))) unique.push(item);
  }
  return unique;
}

function frameLayoutOf(
  first: string | null | undefined,
  keyframes: (string | null)[],
  last: string | null | undefined
): StudioFrameLayout | undefined {
  if (first === undefined && last === undefined && !keyframes.length) return undefined;
  return {
    ...(first !== undefined ? { first } : {}),
    keyframes,
    ...(last !== undefined ? { last } : {}),
  };
}

function heldPictureKeys<R extends StudioPictureLike>(held: readonly (R | null)[]): Set<string> {
  const keys = new Set<string>();
  for (const picture of held) {
    if (picture?.base64) keys.add(picture.base64);
  }
  return keys;
}

/** The layout `pictures` shows, where a `null` inside the shown slots is a slot the user emptied. */
function layoutFromPictures<R extends StudioPictureLike>(
  pictures: readonly (R | null)[]
): StudioFrameLayout | undefined {
  if (!pictures.some((entry) => entry !== null)) return undefined;
  const { first, keyframes, last } = decomposeFrameSlots(pictures);
  return frameLayoutOf(
    first?.base64 ?? null,
    keyframes.map((entry) => entry?.base64 ?? null),
    pictures.length > 1 ? (last?.base64 ?? null) : undefined
  );
}

/** `layout` against the pictures still held: a slot whose picture is gone stays emptied, the last one's too. */
function pruneFrameLayout<R extends StudioPictureLike>(
  layout: StudioFrameLayout | undefined,
  heldPictures: readonly (R | null)[]
): StudioFrameLayout | undefined {
  if (!layout) return undefined;
  const keys = heldPictureKeys(heldPictures);
  const keep = (key: string | null): string | null => (key !== null && keys.has(key) ? key : null);
  return frameLayoutOf(
    layout.first === undefined ? undefined : keep(layout.first),
    layout.keyframes.map(keep),
    layout.last === undefined ? undefined : keep(layout.last)
  );
}

/** The layout once a room of `maxFrames` shows `frames`: a shown picture takes its slot, a slot keeps a
 *  picture still held and shown nowhere else, and a slot whose picture was removed or moved stays emptied. */
function mergeFrameLayout<R extends StudioPictureLike>(
  prev: StudioFrameLayout | undefined,
  frames: { first: R | null; keyframes: readonly (R | null)[]; last: R | null },
  maxFrames: number,
  held: readonly (R | null)[]
): StudioFrameLayout | undefined {
  const keys = heldPictureKeys(held);
  const shownKeyframes = Math.min(frames.keyframes.length, Math.max(0, maxFrames - 2));
  const placed = new Set<string>();
  if (maxFrames >= 1 && frames.first) placed.add(frames.first.base64);
  if (maxFrames >= 2 && frames.last) placed.add(frames.last.base64);
  for (const entry of frames.keyframes.slice(0, shownKeyframes)) {
    if (entry) placed.add(entry.base64);
  }
  const kept = (before: string | null | undefined): string | null | undefined => {
    if (before === undefined) return undefined;
    return before !== null && keys.has(before) && !placed.has(before) ? before : null;
  };
  const prevKeyframes = prev?.keyframes ?? [];
  const keyframes: (string | null)[] = [];
  for (let index = 0; index < Math.max(prevKeyframes.length, shownKeyframes); index += 1) {
    const shown = index < shownKeyframes ? frames.keyframes[index] : null;
    keyframes.push(shown ? shown.base64 : (kept(prevKeyframes[index]) ?? null));
  }
  const first = maxFrames >= 1 && frames.first ? frames.first.base64 : kept(prev?.first);
  const last = maxFrames >= 2 && frames.last ? frames.last.base64 : kept(prev?.last);
  return frameLayoutOf(first, keyframes, last);
}

function projectFramePictures<R extends StudioPictureLike>(
  allPictures: readonly R[],
  cap: number,
  savedLayout: StudioFrameLayout | undefined
): { pictures: (R | null)[]; keptPictures: R[]; frameLayout: StudioFrameLayout | undefined } {
  const layout = pruneFrameLayout(savedLayout, allPictures);
  if (cap <= 0) {
    return { pictures: [], keptPictures: [...allPictures], frameLayout: layout };
  }
  if (!layout) {
    const shown = allPictures.slice(0, cap);
    return { pictures: shown, keptPictures: allPictures.slice(cap), frameLayout: layoutFromPictures(shown) };
  }
  const byKey = new Map(allPictures.map((picture) => [picture.base64, picture]));
  const used = new Set<string>();
  const place = (key: string | null | undefined): R | null => {
    const picture = key ? byKey.get(key) : undefined;
    if (!picture || used.has(picture.base64)) return null;
    used.add(picture.base64);
    return picture;
  };
  let first = place(layout.first);
  let last = cap >= 2 ? place(layout.last) : null;
  const keyframes = cap > 2 ? layout.keyframes.slice(0, cap - 2).map((key) => place(key)) : [];
  // Slots never filled take held pictures in the order an add fills them; an emptied slot stays empty.
  const rest = allPictures.filter((picture) => !used.has(picture.base64));
  const next = (): R | null => {
    if (used.size >= cap) return null;
    const picture = rest.shift() ?? null;
    if (picture) used.add(picture.base64);
    return picture;
  };
  if (layout.first === undefined) first = next();
  if (cap >= 2 && layout.last === undefined && first !== null) last = next();
  // Keyframes the user emptied at the end mean no more keyframes, so held pictures add none after them.
  if (cap > 2 && last !== null && layout.keyframes[layout.keyframes.length - 1] !== null) {
    while (keyframes.length < cap - 2) {
      const picture = next();
      if (!picture) break;
      keyframes.push(picture);
    }
  }
  return {
    pictures: packFrameSlots(first, keyframes, last),
    keptPictures: allPictures.filter((picture) => !used.has(picture.base64)),
    frameLayout: mergeFrameLayout(layout, { first, keyframes, last }, cap, allPictures),
  };
}

/** Partitions flat `references` and `clips` into visible slots and kept items for `context`. */
export function studioAttachmentsFrom<R extends StudioPictureLike>(
  references: readonly R[],
  clips: readonly StudioClip[],
  context: Pick<StudioSlotContext, 'room'> & Partial<Pick<StudioSlotContext, 'way' | 'rework'>>,
  saved: StudioSavedSlots = {}
): StudioAttachments<R> {
  const allPictures = dedupePictures(references);
  const allVideos = dedupeClips(clips.filter((clip) => clip.kind === 'video'));
  const allAudios = dedupeClips(clips.filter((clip) => clip.kind === 'audio'));
  let left = studioRoomSize(context.room);
  // A list shows what the user left in it first, then fills only room its arrangement did not have.
  const split = <T>(items: T[], cap: number, arranged?: StudioArrangement): [T[], T[]] => {
    const open = arranged
      ? Math.min(arranged.shown, cap) + Math.max(0, cap - Math.max(arranged.room, arranged.shown))
      : cap;
    const take = Math.min(Math.max(0, open), left, items.length);
    left -= take;
    return [items.slice(0, take), items.slice(take)];
  };
  let pictures: (R | null)[];
  let keptPictures: R[];
  let frameLayout: StudioFrameLayout | undefined;
  if (context.way === 'first_last_frame') {
    const cap = Math.min(Math.max(0, context.room.image), left);
    const projected = projectFramePictures(allPictures, cap, saved.frameLayout);
    pictures = projected.pictures;
    keptPictures = projected.keptPictures;
    frameLayout = projected.frameLayout;
    left -= pictures.filter((entry) => entry !== null).length;
  } else {
    [pictures, keptPictures] = split(allPictures, context.room.image, saved.arranged?.image);
    frameLayout = pruneFrameLayout(saved.frameLayout, allPictures);
  }
  const sourceEmptied = Boolean(saved.sourceEmptied);
  const [videos, keptVideos] = split(
    allVideos,
    context.rework && sourceEmptied ? 0 : context.room.video,
    saved.arranged?.video
  );
  const [audios, keptAudios] = split(allAudios, context.room.audio, saved.arranged?.audio);
  return {
    pictures,
    videos,
    audios,
    keptPictures,
    keptVideos,
    keptAudios,
    ...(frameLayout ? { frameLayout } : {}),
    ...(sourceEmptied ? { sourceEmptied } : {}),
    ...(saved.arranged ? { arranged: saved.arranged } : {}),
  };
}

/** Re-partitions every held attachment for a newly picked kind, model or way without dropping any. */
export function studioFitAttachments<R extends StudioPictureLike>(
  state: StudioAttachments<R>,
  context: Pick<StudioSlotContext, 'room'> & Partial<Pick<StudioSlotContext, 'way' | 'rework'>>
): StudioAttachments<R> {
  const { references, clips } = studioAllAttachments(state);
  const frameLayout =
    state.frameLayout ?? (state.pictures.includes(null) ? layoutFromPictures(state.pictures) : undefined);
  return studioAttachmentsFrom(references, clips, context, {
    frameLayout,
    sourceEmptied: state.sourceEmptied,
    arranged: state.arranged,
  });
}

/** The restored draft, with what the user attached before it came back added on top as fresh adds. */
export function studioMergeAttachments<R extends StudioPictureLike>(
  current: StudioAttachments<R>,
  cachedRefs: readonly R[],
  cachedClips: readonly StudioClip[],
  context: StudioSlotContext,
  saved?: StudioSavedSlots
): StudioAttachments<R> {
  const early = studioAllAttachments(current);
  let next = studioAttachmentsFrom(cachedRefs, cachedClips, context, saved);
  const entries: StudioSlotItem<R>[] = [
    ...early.references.map((item): StudioSlotItem<R> => ({ kind: 'image', item })),
    ...early.clips.map((item): StudioSlotItem<R> => ({ kind: item.kind, item })),
  ];
  for (const entry of entries) {
    const result = studioSlotAdd(next, context, [entry]);
    next = result.state;
    if (result.added || result.duplicates) continue;
    if (entry.kind === 'image') {
      if (!studioHasPicture(next, entry.item)) next = { ...next, keptPictures: [...next.keptPictures, entry.item] };
    } else if (!studioHasClip(next, entry.item)) {
      next =
        entry.kind === 'video'
          ? { ...next, keptVideos: [...next.keptVideos, entry.item] }
          : { ...next, keptAudios: [...next.keptAudios, entry.item] };
    }
  }
  return next;
}

/** Free room counted against visible slots only: hidden items never refuse new attachments. */
export function studioVisibleRoomSpare<R extends StudioPictureLike>(
  state: StudioAttachments<R>,
  context: StudioSlotContext
): { image: number; video: number; audio: number; total: number } {
  const shownPictures = state.pictures.filter((entry) => entry !== null).length;
  const shownVideos = state.videos.length;
  const shownAudios = state.audios.length;
  const total =
    context.room.total === undefined
      ? Number.POSITIVE_INFINITY
      : Math.max(0, context.room.total - shownPictures - shownVideos - shownAudios);
  return {
    image: Math.max(0, context.room.image - shownPictures),
    video: context.rework ? (context.room.video > 0 ? 1 : 0) : Math.max(0, context.room.video - shownVideos),
    audio: Math.max(0, context.room.audio - shownAudios),
    total,
  };
}

/** Whether one more `input` has room in the way it would join, ignoring hidden items in the current way. */
export function studioAttachmentsTakeOneMore<R extends StudioPictureLike>(
  controls: MediaControls,
  kind: MediaKind,
  options: Pick<StudioOptions, 'referenceMode' | 'videoOperation'>,
  input: StudioInput,
  state: StudioAttachments<R>
): boolean {
  const way = studioWayFor(controls, kind, options, [input]);
  if (way === null) return false;
  if (studioWayReworks(controls, way)) return true;
  const currentWay = studioVideoWay(controls, kind, options);
  const targetContext: StudioSlotContext = {
    room: studioWayRoom(controls, kind, way),
    way,
    rework: false,
  };
  const base = way === currentWay ? state : studioFitAttachments(state, targetContext);
  const spare = studioVisibleRoomSpare(base, targetContext);
  return spare[input] > 0 && spare.total > 0;
}

function validFrameTarget(target: StudioFrameSlot, maxFrames: number, keyframeCount: number): boolean {
  if (target.role === 'first') return maxFrames >= 1;
  if (target.role === 'last') return maxFrames >= 2;
  return (
    maxFrames > 2 &&
    Number.isInteger(target.index) &&
    target.index >= 0 &&
    target.index < maxFrames - 2 &&
    target.index <= keyframeCount
  );
}

function readFrameSlot<R>(
  frames: { first: R | null; keyframes: (R | null)[]; last: R | null },
  target: StudioFrameSlot
): R | null {
  if (target.role === 'first') return frames.first;
  if (target.role === 'last') return frames.last;
  return frames.keyframes[target.index] ?? null;
}

function writeFrameSlot<R>(
  frames: { first: R | null; keyframes: (R | null)[]; last: R | null },
  target: StudioFrameSlot,
  value: R | null
): { first: R | null; keyframes: (R | null)[]; last: R | null } {
  if (target.role === 'first') return { ...frames, first: value };
  if (target.role === 'last') return { ...frames, last: value };
  const keyframes = [...frames.keyframes];
  while (keyframes.length < target.index) keyframes.push(null);
  keyframes[target.index] = value;
  return { ...frames, keyframes };
}

/** What `target` holds, as a picture key or clip id ('' when empty), to check that an addressed slot still holds
 *  what the user saw when they picked a file for it. */
export function studioSlotOccupant<R extends StudioPictureLike>(
  state: StudioAttachments<R>,
  target: StudioSlotTarget
): string {
  if (target.kind === 'frame') return readFrameSlot(decomposeFrameSlots(state.pictures), target)?.base64 ?? '';
  if (target.kind === 'image') return state.pictures[target.index]?.base64 ?? '';
  const clip = (target.kind === 'video' ? state.videos : state.audios)[target.index];
  return clip ? clip.assetId || clip.base64 || '' : '';
}

function sameFrameTarget(a: StudioFrameSlot, b: StudioFrameSlot): boolean {
  if (a.role !== b.role) return false;
  return a.role !== 'keyframe' || b.role !== 'keyframe' || a.index === b.index;
}

function reorderList<T>(items: readonly T[], from: number, to: number, position: 'before' | 'after'): T[] | null {
  if (
    !Number.isInteger(from) ||
    !Number.isInteger(to) ||
    from < 0 ||
    to < 0 ||
    from >= items.length ||
    to >= items.length ||
    from === to
  ) {
    return null;
  }
  const next = [...items];
  const [moved] = next.splice(from, 1);
  const insertAt = to - (from < to ? 1 : 0) + (position === 'after' ? 1 : 0);
  if (insertAt === from) return null;
  next.splice(insertAt, 0, moved);
  return next;
}

/** `state` showing `frames`, its layout following them. */
function withFrames<R extends StudioPictureLike>(
  state: StudioAttachments<R>,
  frames: { first: R | null; keyframes: (R | null)[]; last: R | null },
  maxFrames: number
): StudioAttachments<R> {
  const pictures = packFrameSlots(frames.first, frames.keyframes, frames.last);
  const frameLayout = mergeFrameLayout(state.frameLayout, frames, maxFrames, [...pictures, ...state.keptPictures]);
  return { ...state, pictures, frameLayout };
}

/** `layout` with `incoming` taking the frame slot of the picture it replaced in a list, so it keeps that place. */
function replaceFrameLayoutKey<R extends StudioPictureLike>(
  layout: StudioFrameLayout | undefined,
  replaced: R | null | undefined,
  incoming: R,
  held: readonly (R | null)[]
): StudioFrameLayout | undefined {
  if (!layout || !replaced) return pruneFrameLayout(layout, held);
  const swap = (key: string | null): string | null => {
    if (key === replaced.base64) return incoming.base64;
    return key === incoming.base64 ? null : key;
  };
  const swapped = frameLayoutOf(
    layout.first === undefined ? undefined : swap(layout.first),
    layout.keyframes.map(swap),
    layout.last === undefined ? undefined : swap(layout.last)
  );
  return pruneFrameLayout(swapped, held);
}

/** `state` with its rework source marked emptied or not; the mark lasts until a video is put there. */
function markSourceEmptied<R extends StudioPictureLike>(
  state: StudioAttachments<R>,
  emptied: boolean
): StudioAttachments<R> {
  if (Boolean(state.sourceEmptied) === emptied) return state;
  if (emptied) return { ...state, sourceEmptied: true };
  const { sourceEmptied: _cleared, ...rest } = state;
  return rest;
}

/** A slot change the user made, its list arranged as it now stands (see `StudioArrangement`). */
function arrangedBy<R extends StudioPictureLike>(
  state: StudioAttachments<R>,
  context: StudioSlotContext,
  target: StudioSlotTarget
): StudioSlotResult<R> {
  const input: StudioInput = target.kind === 'frame' ? 'image' : target.kind;
  const shown =
    input === 'image'
      ? state.pictures.filter((entry) => entry !== null).length
      : (input === 'video' ? state.videos : state.audios).length;
  return {
    state: { ...state, arranged: { ...state.arranged, [input]: { room: context.room[input], shown } } },
    outcome: 'ok',
  };
}

/** Puts a picture or clip into `target`, filling an empty slot or replacing a filled one. A shown picture or
 *  clip is a duplicate; a kept one leaves kept for the slot. Other slots and kept items never shift. */
export function studioSlotPut<R extends StudioPictureLike>(
  state: StudioAttachments<R>,
  context: StudioSlotContext,
  target: StudioSlotTarget,
  entry: StudioSlotItem<R>
): StudioSlotResult<R> {
  if (target.kind === 'frame') {
    if (context.way !== 'first_last_frame' || entry.kind !== 'image') return { state, outcome: 'invalid' };
    const frames = decomposeFrameSlots(state.pictures);
    if (!validFrameTarget(target, context.room.image, frames.keyframes.length)) return { state, outcome: 'invalid' };
    if (studioShowsPicture(state, entry.item)) return { state, outcome: 'duplicate' };
    if (readFrameSlot(frames, target) === null) {
      const spare = studioVisibleRoomSpare(state, context);
      if (spare.image <= 0 || spare.total <= 0) return { state, outcome: 'full' };
    }
    const keptPictures = state.keptPictures.filter((picture) => !sameStudioPicture(picture, entry.item));
    return arrangedBy(
      withFrames({ ...state, keptPictures }, writeFrameSlot(frames, target, entry.item), context.room.image),
      context,
      target
    );
  }
  if (target.kind === 'image') {
    if (context.way === 'first_last_frame' || entry.kind !== 'image' || context.room.image <= 0) {
      return { state, outcome: 'invalid' };
    }
    if (!Number.isInteger(target.index) || target.index < 0 || target.index > state.pictures.length) {
      return { state, outcome: 'invalid' };
    }
    if (studioShowsPicture(state, entry.item)) return { state, outcome: 'duplicate' };
    const keptPictures = state.keptPictures.filter((picture) => !sameStudioPicture(picture, entry.item));
    if (target.index < state.pictures.length) {
      const pictures = [...state.pictures];
      const replaced = pictures[target.index];
      pictures[target.index] = entry.item;
      const frameLayout = replaceFrameLayoutKey(state.frameLayout, replaced, entry.item, [
        ...pictures,
        ...keptPictures,
      ]);
      return arrangedBy({ ...state, pictures, keptPictures, frameLayout }, context, target);
    }
    const spare = studioVisibleRoomSpare(state, context);
    if (spare.image <= 0 || spare.total <= 0) return { state, outcome: 'full' };
    return arrangedBy({ ...state, pictures: [...state.pictures, entry.item], keptPictures }, context, target);
  }
  if (entry.kind !== target.kind || entry.item.kind !== target.kind || context.room[target.kind] <= 0) {
    return { state, outcome: 'invalid' };
  }
  const list = target.kind === 'video' ? state.videos : state.audios;
  if (!Number.isInteger(target.index) || target.index < 0 || target.index > list.length) {
    return { state, outcome: 'invalid' };
  }
  if (studioShowsClip(state, entry.item)) return { state, outcome: 'duplicate' };
  const kept = (target.kind === 'video' ? state.keptVideos : state.keptAudios).filter(
    (clip) => !sameStudioClip(clip, entry.item)
  );
  const reworkSource = context.rework && target.kind === 'video';
  const update = (next: StudioClip[], nextKept: StudioClip[]): StudioAttachments<R> => {
    if (target.kind === 'audio') return { ...state, audios: next, keptAudios: nextKept };
    const videos = { ...state, videos: next, keptVideos: nextKept };
    return reworkSource ? markSourceEmptied(videos, false) : videos;
  };
  if (target.index < list.length) {
    const next = [...list];
    const replaced = next[target.index];
    next[target.index] = entry.item;
    return arrangedBy(update(next, reworkSource ? [replaced, ...kept] : kept), context, target);
  }
  const spare = studioVisibleRoomSpare(state, context);
  if (spare[target.kind] <= 0 || spare.total <= 0) return { state, outcome: 'full' };
  return arrangedBy(update([...list, entry.item], kept), context, target);
}

/** Moves between slots: frame→frame always swaps (either half, filled or empty); image, video and audio
 *  slots reorder within their own type. */
export function studioSlotMove<R extends StudioPictureLike>(
  state: StudioAttachments<R>,
  context: StudioSlotContext,
  from: StudioSlotTarget,
  to: StudioSlotTarget,
  position: 'before' | 'after' = 'before'
): StudioSlotResult<R> {
  if (from.kind !== to.kind) return { state, outcome: 'invalid' };
  if (from.kind === 'frame' && to.kind === 'frame') {
    if (context.way !== 'first_last_frame') return { state, outcome: 'invalid' };
    const frames = decomposeFrameSlots(state.pictures);
    if (
      !validFrameTarget(from, context.room.image, frames.keyframes.length) ||
      !validFrameTarget(to, context.room.image, frames.keyframes.length)
    ) {
      return { state, outcome: 'invalid' };
    }
    if (sameFrameTarget(from, to)) return { state, outcome: 'noop' };
    const fromVal = readFrameSlot(frames, from);
    const toVal = readFrameSlot(frames, to);
    if (fromVal === null && toVal === null) return { state, outcome: 'noop' };
    const swapped = writeFrameSlot(writeFrameSlot(frames, from, toVal), to, fromVal);
    return { state: withFrames(state, swapped, context.room.image), outcome: 'ok' };
  }
  if (from.kind === 'image' && to.kind === 'image') {
    if (context.way === 'first_last_frame') return { state, outcome: 'invalid' };
    const next = reorderList(state.pictures, from.index, to.index, position);
    return next ? { state: { ...state, pictures: next }, outcome: 'ok' } : { state, outcome: 'noop' };
  }
  if (from.kind === 'video' && to.kind === 'video') {
    const next = reorderList(state.videos, from.index, to.index, position);
    return next ? { state: { ...state, videos: next }, outcome: 'ok' } : { state, outcome: 'noop' };
  }
  if (from.kind === 'audio' && to.kind === 'audio') {
    const next = reorderList(state.audios, from.index, to.index, position);
    return next ? { state: { ...state, audios: next }, outcome: 'ok' } : { state, outcome: 'noop' };
  }
  return { state, outcome: 'invalid' };
}

/** Removes the attachment in `target`. Frames hold their place with `null`, and hidden kept items never
 *  pop into view. */
export function studioSlotRemove<R extends StudioPictureLike>(
  state: StudioAttachments<R>,
  context: StudioSlotContext,
  target: StudioSlotTarget
): StudioSlotResult<R> {
  if (target.kind === 'frame') {
    if (context.way !== 'first_last_frame') return { state, outcome: 'invalid' };
    const frames = decomposeFrameSlots(state.pictures);
    if (!validFrameTarget(target, context.room.image, frames.keyframes.length)) return { state, outcome: 'invalid' };
    if (readFrameSlot(frames, target) === null) return { state, outcome: 'noop' };
    return arrangedBy(withFrames(state, writeFrameSlot(frames, target, null), context.room.image), context, target);
  }
  if (target.kind === 'image') {
    if (context.way === 'first_last_frame') return { state, outcome: 'invalid' };
    if (!Number.isInteger(target.index) || target.index < 0 || target.index >= state.pictures.length) {
      return { state, outcome: 'noop' };
    }
    const pictures = state.pictures.filter((_, index) => index !== target.index);
    return arrangedBy(
      { ...state, pictures, frameLayout: pruneFrameLayout(state.frameLayout, [...pictures, ...state.keptPictures]) },
      context,
      target
    );
  }
  if (target.kind === 'video') {
    if (!Number.isInteger(target.index) || target.index < 0 || target.index >= state.videos.length) {
      return { state, outcome: 'noop' };
    }
    const videos = state.videos.filter((_, index) => index !== target.index);
    // An emptied rework source stays empty: a kept video never takes its place on its own.
    return arrangedBy(
      markSourceEmptied({ ...state, videos }, context.rework || Boolean(state.sourceEmptied)),
      context,
      target
    );
  }
  if (!Number.isInteger(target.index) || target.index < 0 || target.index >= state.audios.length) {
    return { state, outcome: 'noop' };
  }
  return arrangedBy({ ...state, audios: state.audios.filter((_, index) => index !== target.index) }, context, target);
}

/** Next open frame slot to land a newly added picture: First, then any empty keyframe, then Last, then a
 *  new keyframe before Last. */
function nextFrameTarget<R extends StudioPictureLike>(
  pictures: readonly (R | null)[],
  maxFrames: number
): StudioFrameSlot | null {
  if (maxFrames <= 0) return null;
  const frames = decomposeFrameSlots(pictures);
  if (frames.first === null) return { kind: 'frame', role: 'first' };
  const emptyKeyframe = frames.keyframes.indexOf(null);
  if (emptyKeyframe >= 0) return { kind: 'frame', role: 'keyframe', index: emptyKeyframe };
  if (maxFrames >= 2 && frames.last === null) return { kind: 'frame', role: 'last' };
  if (maxFrames > 2 && 2 + frames.keyframes.length < maxFrames) {
    return { kind: 'frame', role: 'keyframe', index: frames.keyframes.length };
  }
  return null;
}

/** Adds `entries` into visible slots for `context`, refusing duplicates and respecting visible room only. A rework
 *  way's one source takes the first new video, in place of a held one unless `openOnly`: then, as everywhere else,
 *  only an open place is filled. */
export function studioSlotAdd<R extends StudioPictureLike>(
  state: StudioAttachments<R>,
  context: StudioSlotContext,
  entries: readonly StudioSlotItem<R>[],
  openOnly = false
): { state: StudioAttachments<R>; added: number; duplicates: number; skipped: number } {
  let next = state;
  let added = 0;
  let duplicates = 0;
  let skipped = 0;
  let sourceTaken = false;
  for (const entry of entries) {
    let target: StudioSlotTarget | null = null;
    if (entry.kind === 'image') {
      target =
        context.way === 'first_last_frame'
          ? nextFrameTarget(next.pictures, context.room.image)
          : { kind: 'image', index: next.pictures.length };
    } else if (entry.kind === 'video') {
      if (!context.rework) target = { kind: 'video', index: next.videos.length };
      else if (!sourceTaken && !(openOnly && next.videos.length)) target = { kind: 'video', index: 0 };
    } else {
      target = { kind: 'audio', index: next.audios.length };
    }
    if (!target) {
      if (studioShowsItem(next, entry)) duplicates += 1;
      else skipped += 1;
      continue;
    }
    const result = studioSlotPut(next, context, target, entry);
    if (result.outcome === 'ok') {
      next = result.state;
      added += 1;
      if (entry.kind === 'video' && context.rework) sourceTaken = true;
    } else if (result.outcome === 'duplicate') {
      duplicates += 1;
    } else {
      skipped += 1;
    }
  }
  return { state: next, added, duplicates, skipped };
}

/** Clears every hidden attachment while leaving visible slots untouched. */
export function studioSlotClearKept<R extends StudioPictureLike>(state: StudioAttachments<R>): StudioAttachments<R> {
  if (!studioKeptCount(state)) return state;
  return {
    ...state,
    keptPictures: [],
    keptVideos: [],
    keptAudios: [],
    frameLayout: pruneFrameLayout(state.frameLayout, state.pictures),
  };
}

/** Whether a run still lacks what its way needs: a rework its video, a frame layout with a required empty
 *  slot, or a model that starts from a picture its first one. */
export function studioWayMissing(
  controls: MediaControls,
  way: string,
  inputs: { references: readonly (unknown | null)[]; clips: readonly StudioClip[] }
): boolean {
  if (studioWayReworks(controls, way)) return !inputs.clips.some((clip) => clip.kind === 'video');
  if (way === 'first_last_frame') {
    return !studioFrameSlots(inputs.references, controls, studioWayRoom(controls, 'video', way)).valid;
  }
  return inputs.references.filter((entry) => entry !== null).length < (controls.minReferences ?? 0);
}

/** The clips as the runtime reads them (`mediaReferences`). */
export function mediaReferencesOf(clips: readonly StudioClip[]): RecordValue[] {
  return clips.map((clip) =>
    clip.assetId ? { assetId: clip.assetId } : { base64: clip.base64 || '', mime: clip.mime, name: clip.name }
  );
}

interface MediaKindSpec {
  models: MediaModel[];
  defaultModel: string;
  controls: MediaControls;
}

export interface MediaLane {
  id: string;
  label: string;
  authType: string;
  authProvider: string;
  authenticated: boolean;
  /** Plain-language cause when `authenticated` is false for a reason other than sign-in. */
  unavailableReason?: string;
  catalogError?: string;
  catalogErrorCode?: string;
  catalogWarning?: string;
  /** The catalog is still loading (slower than the listing budget). */
  catalogPending?: boolean;
  /** What the lane generates once signed in (`kinds` is its live catalog). */
  supportedKinds?: MediaKind[];
  kinds: MediaKind[];
  image: MediaKindSpec | null;
  video: MediaKindSpec | null;
  audio?: MediaKindSpec | null;
}

// How long one lane listing waits for a provider catalog before reporting it
// as still loading (a gateway catalog such as NanoGPT's can take most of a
// minute), and how soon a still-loading catalog is asked again.
const MEDIA_CATALOG_BUDGET_MS = 6_000;
export const MEDIA_CATALOG_POLL_MS = 1_000;

/** Lane listing bounded by the catalog budget: slower lanes come back
 *  `catalogPending`, and asking again joins their in-flight request. */
export async function listMediaLanes(api: StudioApi | undefined): Promise<MediaLane[]> {
  const rows = await callCapability(api, 'listMediaLanes', [{ budgetMs: MEDIA_CATALOG_BUDGET_MS }]);
  return Array.isArray(rows) ? (rows as MediaLane[]) : [];
}

/** Why a signed-in lane that supports `kind` has no models to offer yet
 *  (loading or failed), or '' when it has them or does not apply. */
export function laneCatalogStatus(lane: MediaLane, kind: MediaKind): string {
  if (!lane.authenticated || lane.kinds.includes(kind) || !lane.supportedKinds?.includes(kind)) return '';
  if (lane.catalogPending) return t('Loading models…');
  return lane.catalogError ? t("Couldn't load models") : '';
}

export interface MediaJob {
  id: string;
  /** `queued`: waiting for a free slot of its provider, which runs a few generations at once. */
  status: 'queued' | 'running' | 'done' | 'failed' | 'canceled';
  kind: MediaKind;
  lane: string;
  model: string;
  options?: Partial<StudioOptions>;
  progress: number;
  assetId: string | null;
  /** Every result of the generation, the first being `assetId`. */
  assetIds?: string[];
  error: string | null;
  /** `error` is the app's own sentence, not the runtime's failure text. */
  errorWorded?: boolean;
  /** Epoch ms the run began, null while queued; drives the elapsed-time rail. */
  startedAt?: number | null;
}

export interface MediaAsset {
  id: string;
  kind: MediaKind;
  lane: string;
  model: string;
  prompt: string;
  options?: Partial<StudioOptions>;
  mime: string;
  bytes: number;
  createdAt: number;
  durationSeconds?: number;
  /** The Studio board holding this result, absent when none. */
  boardId?: string;
  /** The generation that made it: results of one generation share it. */
  jobId?: string;
  /** Its place among the results of a generation that returned several. */
  outputIndex?: number;
  /** Its share of the credits its generation spent. */
  credits?: number;
  revisedPrompt?: string;
  /** The lyrics and structure a song came with. */
  lyrics?: string;
  /** The Google Search suggestions a grounded picture must be shown with (HTML Google renders). */
  searchSuggestions?: string;
  /** A Dreamina draft kept on its canvas, and the resolutions it can be rendered at in full. */
  dreaminaDraft?: { projectId: string; nodeId: string; resolutions: string[] };
  /** The edit that made this picture from another, all of it but a painted area. */
  edit?: Omit<StudioEdit, 'mask'>;
  /** How many reference pictures the generation took; absent on assets created before this field. */
  referenceCount?: number;
  /** How many reference/rework clips the generation took; absent on assets created before this field. */
  clipCount?: number;
}

export interface StudioOptions {
  aspectRatio: string;
  resolution: string;
  size: string;
  quality: string;
  background: string;
  thinking: string;
  audio: string;
  duration: number;
  /** Results one generation returns. */
  count: number;
  referenceMode: string;
  /** The file format an image engine writes ('' = its first), and a GIF's frames. */
  format: string;
  frames: number;
  search: string;
  /** The voice speech reads in, or the one a video's people speak in ('' = the model's own). */
  voice: string;
  /** Edit or extend the one video attached instead of making a new one ('' = a new one). */
  videoOperation: string;
}

/** `variant` is what the host produced, not what was asked: without sharp/ffmpeg it reports `available: false` or returns the original marked `downgraded`. */
export interface MediaAssetRead {
  base64?: string;
  mime?: string;
  variant?: string;
  available?: boolean;
  downgraded?: boolean;
  durationSeconds?: number;
}

/** True when media bytes ride local IPC (desktop), false behind the LAN
 *  bridge / relay. Only a local host may afford shrinking a full-size asset
 *  in the renderer; over the wire that IS the cost being removed. */
export function mediaTransportIsLocal(): boolean {
  return !isRemoteHostRenderer();
}

/** Direct byte-lane URL for an asset/rendition, or '' when this host has none. */
export function mediaUrl(api: StudioApi | undefined, assetId: string, variant: string): string {
  try {
    return api?.mediaUrl?.(assetId, variant) || '';
  } catch {
    return '';
  }
}

export function mediaVariantKey(assetId: string, variant: string): string {
  return `${assetId}:${variant}`;
}

export async function probeMediaLane(api: StudioApi | undefined): Promise<boolean> {
  if (mediaTransportIsLocal()) return true;
  const url = mediaUrl(api, 'healthz', 'original');
  if (!url) return false;
  try {
    const response = await fetch(url, { cache: 'no-store' });
    return response.ok;
  } catch {
    return false;
  }
}

export const DEFAULT_STUDIO_OPTIONS: StudioOptions = {
  aspectRatio: 'auto',
  resolution: '',
  size: 'auto',
  quality: 'auto',
  background: 'auto',
  thinking: 'auto',
  audio: 'on',
  duration: 5,
  count: 1,
  referenceMode: '',
  format: '',
  frames: 9,
  search: 'off',
  voice: '',
  videoOperation: '',
};

/** An audio tile is a wide strip: no picture sets its shape. */
const AUDIO_TILE_RATIO = 2;

export function mediaFrameRatio(
  media: Pick<MediaAsset, 'kind' | 'options'> | Pick<MediaJob, 'kind' | 'options'>
): number {
  if (media.kind === 'audio') return AUDIO_TILE_RATIO;
  return parseAspect(String(media.options?.aspectRatio || '')) || (media.kind === 'video' ? 16 / 9 : 1);
}

/** Dreamina's reworks of a finished image or video, run as models of its lane with the work as the one source. */
export const STUDIO_EDIT_UPSCALE = 'edit:upscale';
export const STUDIO_EDIT_CUTOUT = 'edit:cutout';
export const STUDIO_EDIT_INTERPOLATE = 'edit:interpolate';
export const STUDIO_EDIT_DEPTH = 'edit:depth';
export const STUDIO_EDIT_PROMOTE = 'edit:promote';

/** A rework's name by the model id it ran under; null for any other model. */
export function studioReworkLabel(model: string): string | null {
  if (model === STUDIO_EDIT_UPSCALE) return t('Upscale');
  if (model === STUDIO_EDIT_CUTOUT) return t('Remove background');
  if (model === STUDIO_EDIT_INTERPOLATE) return t('Smooth motion');
  if (model === STUDIO_EDIT_DEPTH) return t('Depth video');
  if (model === STUDIO_EDIT_PROMOTE) return t('Full render');
  return null;
}

/** How many results a run asked for. */
export function mediaJobCount(job: Pick<MediaJob, 'options'>): number {
  return Math.max(1, Math.round(Number(job.options?.count)) || 1);
}

/** A run that has not settled: waiting for its slot or generating. */
export function mediaJobInFlight(job: Pick<MediaJob, 'status'>): boolean {
  return job.status === 'queued' || job.status === 'running';
}

/** Keep the generation slot until its indexed asset can replace it in place. */
export function shouldKeepMediaJobSlot(job: MediaJob | null, assets: MediaAsset[], kind: MediaKind): boolean {
  if (!job || job.kind !== kind) return false;
  if (mediaJobInFlight(job) || job.status === 'failed') return true;
  return job.status === 'done' && (!job.assetId || !assets.some((asset) => asset.id === job.assetId));
}

type StudioLimitInput = Pick<StudioOptions, 'referenceMode' | 'videoOperation'> & Partial<Pick<StudioOptions, 'voice'>>;
type StudioDurationInput = Pick<StudioOptions, 'duration' | 'referenceMode' | 'videoOperation'> &
  Partial<Pick<StudioOptions, 'resolution' | 'voice'>>;

/** `value` when `listed` has it, else the first listed one. */
function listedValue(listed: readonly string[], value: string): string {
  return listed.includes(value) ? value : listed[0];
}

function studioSentVoice(controls: MediaControls, voice: string | undefined): string {
  const voices = controls.voices ?? [];
  let chosen = voice && voices.some((entry) => entry.id === voice) ? voice : '';
  if (!chosen && controls.voiceRequired) chosen = voices[0]?.id ?? '';
  return chosen;
}

function tighterRange(
  base: readonly [number, number] | undefined,
  limit: readonly [number, number] | undefined
): [number, number] | undefined {
  if (!limit) return base ? [base[0], base[1]] : undefined;
  if (!base) return [limit[0], limit[1]];
  const min = Math.max(base[0], limit[0]);
  const max = Math.min(base[1], limit[1]);
  return min <= max ? [min, max] : [limit[0], limit[1]];
}

function usesReferenceLimits(
  controls: MediaControls,
  kind: MediaKind,
  options: StudioLimitInput,
  referenceCount?: number
): boolean {
  if (kind !== 'video' || !controls.referenceLimits) return false;
  const way = studioVideoWay(controls, kind, options);
  if (studioWayReworks(controls, way)) return false;
  if (controls.maxVoices && studioSentVoice(controls, options.voice)) return true;
  if (way === 'references') return referenceCount === undefined || referenceCount > 0;
  if (way === 'first_last_frame' && (controls.maxFrames ?? 1) > 1) {
    return referenceCount === undefined || referenceCount > 1;
  }
  return false;
}

function usesFirstLastFrameDurationRange(
  controls: MediaControls,
  kind: MediaKind,
  options: Pick<StudioOptions, 'referenceMode' | 'videoOperation'>,
  referenceCount?: number
): boolean {
  if (kind !== 'video' || !controls.firstLastFrameDurationRange) return false;
  const way = studioVideoWay(controls, kind, options);
  if (studioWayReworks(controls, way) || way !== 'first_last_frame') return false;
  return referenceCount === undefined || referenceCount >= 2;
}

/** The resolutions `controls` accepts for this run, narrowed by `referenceLimits` when active. */
export function studioResolutionsFor(
  controls: MediaControls,
  kind: MediaKind,
  options: StudioLimitInput,
  referenceCount?: number
): string[] | undefined {
  const base = controls.resolution;
  if (!usesReferenceLimits(controls, kind, options, referenceCount)) return base;
  const limit = controls.referenceLimits?.resolution;
  if (!limit?.length) return base;
  if (!base?.length) return limit;
  const filtered = base.filter((value) => limit.includes(value));
  return filtered.length ? filtered : limit;
}

/** Discrete clip lengths `controls` accepts for this run, narrowed by `durationsByResolution` when active. */
export function studioDurationsFor(
  controls: MediaControls,
  kind: MediaKind,
  options: StudioLimitInput & Partial<Pick<StudioOptions, 'resolution'>>,
  referenceCount?: number
): number[] | undefined {
  const way = studioVideoWay(controls, kind, options);
  const operation = studioWayReworks(controls, way) ? way : '';
  if (operation || kind === 'image') return undefined;
  const resolutions = studioResolutionsFor(controls, kind, options, referenceCount);
  const resolution = resolutions?.length
    ? listedValue(resolutions, options.resolution ?? '')
    : (options.resolution ?? '');
  const byResolution = resolution ? controls.durationsByResolution?.[resolution] : undefined;
  if (byResolution?.length) return byResolution;
  return controls.durations?.length ? controls.durations : undefined;
}

/** The continuous clip length range `controls` accepts for this run, or undefined when none applies. */
export function studioDurationRangeFor(
  controls: MediaControls,
  kind: MediaKind,
  options: StudioLimitInput,
  referenceCount?: number
): [number, number] | undefined {
  if (kind === 'image') return undefined;
  const way = studioVideoWay(controls, kind, options);
  const operation = studioWayReworks(controls, way) ? way : '';
  if (operation === 'extend') return controls.extendRange;
  if (operation) return undefined;
  let range: [number, number] | undefined = controls.durationRange
    ? [controls.durationRange[0], controls.durationRange[1]]
    : undefined;
  if (usesFirstLastFrameDurationRange(controls, kind, options, referenceCount)) {
    range = tighterRange(range, controls.firstLastFrameDurationRange);
  }
  if (usesReferenceLimits(controls, kind, options, referenceCount)) {
    range = tighterRange(range, controls.referenceLimits?.durationRange);
  }
  return range;
}

/** The clip length `requestOptions` sends for `controls`, or null when this run takes no duration. */
export function studioDurationFor(
  controls: MediaControls,
  kind: MediaKind,
  options: StudioDurationInput,
  referenceCount?: number
): number | null {
  const durations = studioDurationsFor(controls, kind, options, referenceCount);
  if (durations?.length) {
    return durations.includes(options.duration) ? options.duration : durations[0];
  }
  const range = studioDurationRangeFor(controls, kind, options, referenceCount);
  if (range) {
    const [min, max] = range;
    return Math.min(max, Math.max(min, options.duration));
  }
  return null;
}

/** The options as a run of `controls` sends them: each control the model lists at a value it lists (a remembered
 *  value it does not list falls back to its first), the rest as kept. The composer's chips show these, while
 *  `options` keeps the remembered values for the next model that lists them. */
export function studioSentOptions(
  controls: MediaControls,
  kind: MediaKind,
  options: StudioOptions,
  referenceCount?: number
): StudioOptions {
  const listed = (values: readonly string[] | undefined, value: string) =>
    values?.length ? listedValue(values, value) : value;
  const resolutions = studioResolutionsFor(controls, kind, options, referenceCount);
  const voice = studioSentVoice(controls, options.voice);
  const [fewestFrames, mostFrames] = controls.frameRange ?? [0, 0];
  return {
    ...options,
    aspectRatio: listed(controls.aspectRatio, options.aspectRatio),
    resolution: listed(resolutions, options.resolution),
    size: listed(controls.size, options.size),
    quality: listed(controls.quality, options.quality),
    background: listed(controls.background, options.background),
    thinking: listed(controls.thinking, options.thinking),
    audio: listed(controls.audio, options.audio),
    format: listed(controls.format, options.format),
    frames: controls.frameRange
      ? Math.min(mostFrames, Math.max(fewestFrames, Math.round(options.frames) || fewestFrames))
      : options.frames,
    // A search the model does not list is not sent: the run goes without it.
    search: controls.search?.includes(options.search) ? options.search : 'off',
    voice,
    count: controls.maxCount ? Math.min(controls.maxCount, Math.max(1, Math.round(options.count) || 1)) : options.count,
    duration: studioDurationFor(controls, kind, options, referenceCount) ?? options.duration,
  };
}

/** Only send controls the selected MODEL actually declares, with values it lists. A video names its way: the
 *  rework of its one video, or how its pictures are read. */
export function requestOptions(
  controls: MediaControls,
  kind: MediaKind,
  options: StudioOptions,
  referenceCount?: number
): RecordValue {
  const payload: RecordValue = {};
  const way = studioVideoWay(controls, kind, options);
  const operation = studioWayReworks(controls, way) ? way : '';
  if (operation) payload.videoOperation = operation;
  else if (way) payload.referenceMode = way;
  const sent = studioSentOptions(controls, kind, options, referenceCount);
  const resolutions = studioResolutionsFor(controls, kind, options, referenceCount);
  if (controls.aspectRatio?.length) payload.aspectRatio = sent.aspectRatio;
  if (resolutions?.length) payload.resolution = sent.resolution;
  if (controls.size?.length) payload.size = sent.size;
  if (controls.quality?.length) payload.quality = sent.quality;
  if (controls.background?.length) payload.background = sent.background;
  if (controls.thinking?.length) payload.thinking = sent.thinking;
  if (controls.format?.length) {
    payload.format = sent.format;
    if (sent.format === 'gif' && controls.frameRange) payload.frames = sent.frames;
  }
  if (controls.search?.length && sent.search !== 'off') payload.search = sent.search;
  if (sent.voice && kind === 'audio') payload.voice = sent.voice;
  if (sent.voice && kind === 'video' && controls.maxVoices) payload.voices = [sent.voice];
  if (kind === 'video' && controls.audio?.length) payload.audio = sent.audio;
  if (controls.maxCount) payload.count = sent.count;
  const duration = studioDurationFor(controls, kind, options, referenceCount);
  if (duration !== null) payload.duration = duration;
  return payload;
}

/** Controls for the selected model, falling back to the lane defaults. */
export function modelControls(spec: MediaKindSpec | null, model: string): MediaControls {
  if (!spec) return {};
  return spec.models.find((entry) => entry.id === model)?.controls || spec.controls || {};
}

export function laneSpec(lane: MediaLane | null, kind: MediaKind): MediaKindSpec | null {
  if (!lane) return null;
  if (kind === 'audio') return lane.audio ?? null;
  return kind === 'video' ? lane.video : lane.image;
}

/** A signed-in image model that edits finished pictures, with the edits it makes. */
export interface StudioEditEngine {
  lane: string;
  laneLabel: string;
  /** Its runs spend the account's connector credits (Dreamina). */
  connector: boolean;
  model: string;
  label: string;
  edits: MediaModelEdits;
}

export function studioEditEngineKey(engine: Pick<StudioEditEngine, 'lane' | 'model'>): string {
  return `${engine.lane}/${engine.model}`;
}

/** Every signed-in image model that makes at least one edit, in catalog order. */
export function studioEditEngines(lanes: readonly MediaLane[]): StudioEditEngine[] {
  return lanes.flatMap((lane) => {
    const spec = lane.authenticated ? laneSpec(lane, 'image') : null;
    return (spec?.models ?? []).flatMap((model) =>
      model.edits && Object.keys(model.edits).length
        ? [
            {
              lane: lane.id,
              laneLabel: lane.label,
              connector: lane.authType === 'connector',
              model: model.id,
              label: model.label,
              edits: model.edits,
            },
          ]
        : []
    );
  });
}

/** An edit's name, as the detail panel and a result's model row show it. */
export function studioEditLabel(id: StudioEditId): string {
  switch (id) {
    case 'cutout':
      return t('Remove background');
    case 'upscale':
      return t('Upscale');
    case 'area':
      return t('Edit an area');
    case 'retouch':
      return t('Edit with a prompt');
    case 'expand':
      return t('Expand image');
  }
}

/** The engine an edit runs on: the one picked for edits before, else the model in use, else the first. */
export function studioEditEngine(
  engines: readonly StudioEditEngine[],
  picked: string,
  inUse: Pick<StudioEditEngine, 'lane' | 'model'>
): StudioEditEngine | null {
  const keyed = (key: string) => engines.find((engine) => studioEditEngineKey(engine) === key);
  return keyed(picked) ?? keyed(studioEditEngineKey(inUse)) ?? engines[0] ?? null;
}

/** Resolve a model that belongs to the active media contract before paint. */
export function resolveStudioModel(spec: MediaKindSpec | null, model: string): string {
  if (!spec) return '';
  if (spec.models.some((entry) => entry.id === model)) return model;
  if (spec.models.some((entry) => entry.id === spec.defaultModel)) return spec.defaultModel;
  return spec.models[0]?.id || '';
}

/** Lane vocabulary as it reads: auto in the user's words, 1k → 1K, xhigh → XHigh, 480p → 480p. */
export function pillLabel(value: string): string {
  if (value === 'auto') return t('Auto');
  if (value === 'xhigh') return 'XHigh';
  if (/^\d+k$/i.test(value)) return value.toUpperCase();
  if (/^[a-z]/.test(value)) return value.charAt(0).toUpperCase() + value.slice(1);
  return value;
}

export function formatBytes(bytes: number): string {
  if (!Number.isFinite(bytes) || bytes <= 0) return '';
  if (bytes < 1024 * 1024) return `${Math.round(bytes / 1024)} KB`;
  return `${(bytes / (1024 * 1024)).toFixed(1)} MB`;
}

export function assetLabel(asset: MediaAsset): string {
  const parts = [asset.model, formatBytes(asset.bytes)];
  if (asset.durationSeconds) parts.push(`${asset.durationSeconds}s`);
  return parts.filter(Boolean).join(' · ');
}

const STUDIO_READ_CAPABILITIES = new Set<DesktopCapability>(DESKTOP_READ_CAPABILITIES);

/** Studio requests are global. Read-only calls need the value, not the
 * accompanying control snapshot; commands retain their original transport. */
export async function callCapability(
  api: StudioApi | undefined,
  capability: DesktopCapability,
  args: unknown[] = []
): Promise<unknown> {
  if (STUDIO_READ_CAPABILITIES.has(capability)) {
    return (
      await readGlobalCapabilities(api, [
        {
          capability: capability as DesktopReadCapability,
          args,
        },
      ])
    )[0];
  }
  if (!api?.invokeCapability) return undefined;
  const result = await api.invokeCapability({ capability, args });
  return result?.value;
}

/** '16:9' → 1.78; 'auto' or anything unparsable → 0 (caller picks a default). */
function parseAspect(value: string): number {
  const match = /^(\d+)\s*:\s*(\d+)$/.exec(String(value || '').trim());
  if (!match) return 0;
  const width = Number(match[1]);
  const height = Number(match[2]);
  return width > 0 && height > 0 ? width / height : 0;
}

export interface JustifiedTile {
  asset: MediaAsset;
  width: number;
  height: number;
}

// Task uses an 800px outer column with a 32px composer inset on each side.
// Studio tiles occupy that same inner line, rather than protruding to the
// outer column edges.
export const STUDIO_GRID_MAX_WIDTH = 736;
export const STUDIO_GRID_GAP = 12;

/** Exact target height for a gallery density step. Keeping the fractional
 *  pixel is important: rounding 3-up down by one third made three square
 *  tiles total 735px, so the row solver incorrectly admitted a fourth tile. */
export function studioTargetRowHeight(columns: number, width = STUDIO_GRID_MAX_WIDTH, gap = STUDIO_GRID_GAP): number {
  const count = Math.max(1, Math.trunc(columns) || 1);
  return Math.max(1, (Math.max(1, width) - gap * (count - 1)) / count);
}

export function justifiedRows(
  assets: MediaAsset[],
  ratios: Record<string, number>,
  containerWidth: number,
  targetHeight: number,
  gap = 12,
  packingWidth = containerWidth
): JustifiedTile[][] {
  const width = Math.max(1, containerWidth);
  const packWidth = Math.max(1, packingWidth);
  const rows: JustifiedTile[][] = [];
  let current: MediaAsset[] = [];
  let ratioSum = 0;
  // Height of the last SOLVED row: the trailing row matches it instead of the
  // raw target, otherwise a short last row towers over the rows above it.
  let solvedHeight = 0;

  const flush = (isLast: boolean) => {
    if (!current.length) return;
    const gaps = gap * (current.length - 1);
    let height = (width - gaps) / ratioSum;
    if (isLast) {
      const cap = solvedHeight || targetHeight;
      if (height > cap) height = cap;
    } else {
      solvedHeight = height;
    }
    rows.push(
      current.map((asset) => ({
        asset,
        width: (ratios[asset.id] || 1) * height,
        height,
      }))
    );
    current = [];
    ratioSum = 0;
  };

  for (const asset of assets) {
    current.push(asset);
    ratioSum += ratios[asset.id] || 1;
    const gaps = gap * (current.length - 1);
    // A dock animation changes the solved width every frame. Packing against
    // a stable width keeps the same assets in each row while their dimensions
    // interpolate, instead of throwing a tile between rows mid-transition.
    if (ratioSum * targetHeight + gaps >= packWidth) flush(false);
  }
  flush(true);
  return rows;
}

interface VideoPoster {
  url: string;
  /** Clip length in seconds, read off the decoded metadata. */
  duration: number;
}

/** Full-resolution stills held the grid in GPU memory and a repaint storm took the window down; tiles need ~420px. */
export function thumbFromImage(dataUrl: string, maxEdge = 420, signal?: AbortSignal): Promise<string> {
  return new Promise((resolve, reject) => {
    const image = new Image();
    const cleanup = () => {
      image.onload = null;
      image.onerror = null;
      signal?.removeEventListener('abort', abort);
    };
    const abort = () => {
      cleanup();
      image.src = '';
      reject(new Error('thumbnail decode cancelled'));
    };
    if (signal?.aborted) {
      abort();
      return;
    }
    signal?.addEventListener('abort', abort, { once: true });
    image.crossOrigin = 'anonymous';
    image.onerror = () => {
      cleanup();
      reject(new Error('thumbnail decode failed'));
    };
    image.onload = () => {
      cleanup();
      try {
        const scale = Math.min(1, maxEdge / Math.max(image.naturalWidth, image.naturalHeight));
        const canvas = document.createElement('canvas');
        canvas.width = Math.max(1, Math.round(image.naturalWidth * scale));
        canvas.height = Math.max(1, Math.round(image.naturalHeight * scale));
        const context = canvas.getContext('2d');
        if (!context) throw new Error('no 2d context');
        context.drawImage(image, 0, 0, canvas.width, canvas.height);
        resolve(canvas.toDataURL('image/jpeg', 0.78));
      } catch (reason) {
        reject(reason);
      }
    };
    image.src = dataUrl;
  });
}

/** A live <video> per tile kept a decoder alive and blacked out the window on Windows; a one-shot canvas grab leaves only images. */
export function posterFromVideo(sourceUrl: string, maxEdge = 420): Promise<VideoPoster> {
  return new Promise((resolve, reject) => {
    const video = document.createElement('video');
    video.muted = true;
    video.playsInline = true;
    video.preload = 'auto';
    video.crossOrigin = 'anonymous';
    const cleanup = () => {
      video.removeAttribute('src');
      video.load();
    };
    const fail = (reason: unknown) => {
      cleanup();
      reject(reason instanceof Error ? reason : new Error('poster capture failed'));
    };
    video.onerror = () => fail(new Error('video decode failed'));
    video.onloadeddata = () => {
      try {
        video.currentTime = Math.min(0.1, (video.duration || 1) / 2);
      } catch (reason) {
        fail(reason);
      }
    };
    video.onseeked = () => {
      try {
        const scale = Math.min(1, maxEdge / Math.max(video.videoWidth || 1, video.videoHeight || 1));
        const canvas = document.createElement('canvas');
        canvas.width = Math.max(1, Math.round((video.videoWidth || maxEdge) * scale));
        canvas.height = Math.max(1, Math.round((video.videoHeight || maxEdge) * scale));
        const context = canvas.getContext('2d');
        if (!context) throw new Error('canvas unavailable');
        context.drawImage(video, 0, 0, canvas.width, canvas.height);
        const poster = canvas.toDataURL('image/jpeg', 0.72);
        const duration = Number.isFinite(video.duration) ? Math.round(video.duration) : 0;
        cleanup();
        resolve({ url: poster, duration });
      } catch (reason) {
        fail(reason);
      }
    };
    video.src = sourceUrl;
  });
}

/** A length as a clock reads it: 72 seconds is 1:12. */
export function studioClock(seconds: number): string {
  const whole = Math.round(seconds);
  return `${Math.floor(whole / 60)}:${String(whole % 60).padStart(2, '0')}`;
}

/** A sound's length in seconds, read off its metadata; 0 when it does not decode. */
export function soundLength(sourceUrl: string): Promise<number> {
  return new Promise((resolve) => {
    const audio = new Audio();
    const settle = (seconds: number) => {
      audio.onloadedmetadata = null;
      audio.onerror = null;
      audio.removeAttribute('src');
      audio.load();
      resolve(seconds);
    };
    audio.preload = 'metadata';
    audio.onloadedmetadata = () => settle(Number.isFinite(audio.duration) ? Math.round(audio.duration) : 0);
    audio.onerror = () => settle(0);
    audio.src = sourceUrl;
  });
}
