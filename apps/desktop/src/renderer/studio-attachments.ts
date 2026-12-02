import {
  decomposeFrameSlots,
  layoutFromPictures,
  mergeFrameLayout,
  nextFrameTarget,
  packFrameSlots,
  projectFramePictures,
  pruneFrameLayout,
  readFrameSlot,
  replaceFrameLayoutKey,
  sameFrameTarget,
  studioFrameSlots,
  validFrameTarget,
  writeFrameSlot,
  type StudioFrameLayout,
  type StudioFrameSlot,
  type StudioPictureLike,
} from './studio-frame-slots';
import {
  studioRoomSize,
  studioVideoWay,
  studioWayFor,
  studioWayReworks,
  studioWayRoom,
} from './studio-request-options';
import type { MediaControls, MediaKind, StudioClip, StudioInput, StudioOptions, StudioRoom } from './studio-support';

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
